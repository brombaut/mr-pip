//! Tool plumbing only: no built-in tools and no filesystem/permission policy.
//! Handlers must use async work, observe cancellation, and finish cleanup before
//! returning. Callers must await dispatch to completion, not drop its future:
//! dropping a future cannot truthfully finalize side effects or history (#24).
use schemars::{JsonSchema, schema_for};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};
use tokio::sync::watch;

pub type ToolFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Sticky cancellation shared by the loop, permission waits, and handlers.
#[derive(Clone, Default)]
pub struct Cancellation(watch::Sender<bool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn cancelled(&self) {
        let mut receiver = self.0.subscribe();
        let _ = receiver.wait_for(|cancelled| *cancelled).await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Approved,
    Denied,
    Unavailable,
    Cancelled,
}

/// Show the exact proposed action. Dropping the returned future MUST invalidate
/// its prompt; implementations must not leave detached input readers/prompts.
/// A terminal implementation and concrete action/path policy belong to #14.
pub trait Confirmation: Send + Sync {
    fn confirm(&self, action: String) -> ToolFuture<Approval>;
}

#[derive(Clone)]
pub struct ToolContext {
    /// Configuration, NOT a validated path or sandbox. File handlers must enforce
    /// the workspace policy (#11); approval must never bypass that validation.
    pub workspace: PathBuf,
    /// None fails closed rather than silently approving an action.
    pub confirmation: Option<Arc<dyn Confirmation>>,
    pub cancellation: Cancellation,
}

impl ToolContext {
    pub async fn confirm(&self, action: String) -> Approval {
        if self.cancellation.is_cancelled() {
            return Approval::Cancelled;
        }
        let Some(confirmation) = &self.confirmation else {
            return Approval::Unavailable;
        };
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Approval::Cancelled,
            approval = confirmation.confirm(action) => approval,
        }
    }
}

/// Structured, transport-independent outcomes; adapters encode these truthfully
/// in their native result protocol. Interruption is not a promise of rollback.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    Success {
        output: Value,
    },
    Rejected {
        reason: String,
    },
    Error {
        message: String,
    },
    Interrupted {
        output: Value,
        reason: String,
        side_effects_uncertain: bool,
    },
}

impl ToolOutcome {
    fn not_executed() -> Self {
        Self::Interrupted {
            output: Value::Null,
            reason: "cancelled; not executed".into(),
            side_effects_uncertain: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Native Responses arguments remain a JSON string until dispatch, so malformed
/// arguments can produce a matched recoverable error instead of losing a call.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub call_id: String,
    pub outcome: ToolOutcome,
}

type Handler = Box<dyn Fn(Value, ToolContext) -> ToolFuture<ToolOutcome> + Send + Sync>;

#[derive(Default)]
pub struct ToolRegistry {
    tools: Vec<(ToolDefinition, Handler)>,
}

impl ToolRegistry {
    /// Input structs should use serde(deny_unknown_fields). Deserialize performs
    /// runtime validation; additional semantic constraints belong in the handler.
    /// Derive JsonSchema and Deserialize on the SAME type to keep them aligned.
    pub fn register<I, F, Fut>(
        &mut self,
        name: &str,
        description: &str,
        handler: F,
    ) -> Result<(), &'static str>
    where
        I: JsonSchema + DeserializeOwned + Send + 'static,
        F: Fn(I, ToolContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ToolOutcome> + Send + 'static,
    {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            || description.trim().is_empty()
        {
            return Err("tool needs a valid name and nonblank description");
        }
        if self
            .tools
            .iter()
            .any(|(definition, _)| definition.name == name)
        {
            return Err("duplicate tool name");
        }
        let input_schema = schema_for!(I).to_value();
        if input_schema.get("type").and_then(Value::as_str) != Some("object") {
            return Err("tool input must have an object schema");
        }
        self.tools.push((
            ToolDefinition {
                name: name.into(),
                description: description.into(),
                input_schema,
            },
            Box::new(
                move |input, context| match serde_json::from_value::<I>(input) {
                    Ok(input) => Box::pin(handler(input, context)),
                    // Do not echo arguments (which may contain sensitive data).
                    Err(_) => Box::pin(async {
                        ToolOutcome::Error {
                            message: "invalid tool input".into(),
                        }
                    }),
                },
            ),
        ));
        Ok(())
    }

    pub fn definitions(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.tools.iter().map(|(definition, _)| definition)
    }

    pub async fn dispatch(&self, call: &ToolCall, context: &ToolContext) -> ToolResult {
        let outcome = if context.cancellation.is_cancelled() {
            ToolOutcome::not_executed()
        } else if let Some((_, handler)) =
            self.tools.iter().find(|(tool, _)| tool.name == call.name)
        {
            match serde_json::from_str::<Value>(&call.arguments) {
                Ok(input) if input.is_object() => handler(input, context.clone()).await,
                _ => ToolOutcome::Error {
                    message: "tool arguments must be a JSON object".into(),
                },
            }
        } else {
            ToolOutcome::Error {
                message: "unknown tool".into(),
            }
        };
        ToolResult {
            call_id: call.call_id.clone(),
            outcome,
        }
    }

    /// Sequentially finalize every accepted call, including unstarted calls after
    /// cancellation. Keep completed outcomes, never retry. The loop (#10) must
    /// validate call IDs and atomically commit these results with native calls.
    pub async fn dispatch_all(&self, calls: &[ToolCall], context: &ToolContext) -> Vec<ToolResult> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            results.push(self.dispatch(call, context).await);
        }
        results
    }
}
