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

impl Approval {
    /// The user's typed answer: only an explicit `y` or `yes` approves.
    /// `None` (input ended) means no one can answer.
    pub fn from_answer(answer: Option<&str>) -> Self {
        match answer.map(|answer| answer.trim().to_ascii_lowercase()) {
            Some(answer) if answer == "y" || answer == "yes" => Self::Approved,
            Some(_) => Self::Denied,
            None => Self::Unavailable,
        }
    }
}

/// Show the exact proposed action. Dropping the returned future MUST invalidate
/// its prompt; implementations must not leave detached input readers/prompts.
/// A terminal implementation and concrete action/path policy belong to #14.
pub trait Confirmation: Send + Sync {
    fn confirm(&self, action: String) -> ToolFuture<Approval>;

    /// `confirm`, asked on behalf of crew member `agent` (#116) so the prompt
    /// can say whose action it is. Without a way to show that, just ask.
    fn confirm_for(&self, _agent: &str, action: String) -> ToolFuture<Approval> {
        self.confirm(action)
    }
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
    /// The action ran and reported failure (e.g. a nonzero exit); `output`
    /// carries what it produced so the model can see why.
    Failed {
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
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }

    /// The outcome of an action (`what`: "command", "edit") the user did not
    /// approve; `None` when approved.
    pub fn unless_approved(approval: Approval, what: &str) -> Option<Self> {
        let reason = match approval {
            Approval::Approved => return None,
            Approval::Cancelled => return Some(Self::not_executed()),
            Approval::Denied => format!("the user denied this {what}; it was not carried out"),
            Approval::Unavailable => {
                format!("no confirmation available; the {what} was not carried out")
            }
        };
        Some(Self::Rejected { reason })
    }

    pub fn not_executed() -> Self {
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

/// Synchronous observation only; contains private inputs/results. Display callers
/// must allowlist fields, never serialize these values wholesale.
#[derive(Clone, Copy)]
pub enum ToolEvent<'a> {
    Requested(&'a ToolCall),
    Finished(&'a ToolCall, &'a ToolOutcome),
}

type Handler = Box<dyn Fn(Value, ToolContext) -> ToolFuture<ToolOutcome> + Send + Sync>;

#[derive(Default)]
pub struct ToolRegistry {
    tools: Vec<(ToolDefinition, Handler)>,
}

// Never display Serde's free-form error or path: both can contain argument
// values (enum variants, map keys, custom Deserialize errors, etc.). Only schema
// field names and array indices may enter the model-facing validation location.
fn validation_error(
    error: serde_path_to_error::Error<serde_json::Error>,
    root: &Value,
) -> ToolOutcome {
    fn resolve<'a>(schema: &'a Value, root: &'a Value) -> &'a Value {
        schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|reference| reference.strip_prefix('#'))
            .and_then(|pointer| root.pointer(pointer))
            .unwrap_or(schema)
    }

    let mut schema = resolve(root, root);
    let mut path = "$".to_owned();
    for segment in error.path() {
        match segment {
            serde_path_to_error::Segment::Map { key } => {
                let Some(property) = schema.get("properties").and_then(|p| p.get(key)) else {
                    path.push_str("[redacted field]");
                    // A map value may have a schema even though its key is private.
                    // Do not report the enclosing object's type as the expected value.
                    schema = resolve(&schema["additionalProperties"], root);
                    continue;
                };
                path.push_str(&format!("[{}]", Value::String(key.clone())));
                schema = resolve(property, root);
            }
            serde_path_to_error::Segment::Seq { index } => {
                path.push_str(&format!("[{index}]"));
                schema = resolve(&schema["items"], root);
            }
            _ => {
                path.push_str("[redacted segment]");
                break;
            }
        }
    }

    let detail = error.inner().to_string();
    let (category, action) = if let Some(field) = detail
        .strip_prefix("missing field `")
        .and_then(|s| s.strip_suffix('`'))
        .filter(|field| {
            schema
                .get("properties")
                .and_then(|p| p.get(field))
                .is_some()
        }) {
        (
            "missing_field",
            format!("supply required field {}", Value::from(field)),
        )
    } else if detail.starts_with("unknown field `") {
        (
            "unknown_field",
            "remove unrecognized fields; use only fields declared in the input schema".into(),
        )
    } else if detail.starts_with("invalid type:") {
        // Type keywords are schema metadata, never the offending value.
        let expected = schema.get("type").map(Value::to_string);
        (
            "invalid_type",
            expected.map_or_else(
                || "use the type declared in the input schema".into(),
                |expected| {
                    format!("expected {expected}; use the type declared in the input schema")
                },
            ),
        )
    } else {
        ("invalid_value", "use a value allowed by the input schema; check ranges, enum choices, and tool constraints".into())
    };
    ToolOutcome::Error {
        message: format!("invalid tool input: category={category}; path={path}; {action}"),
    }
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
        let validation_schema = input_schema.clone();
        self.tools.push((
            ToolDefinition {
                name: name.into(),
                description: description.into(),
                input_schema,
            },
            Box::new(
                move |input, context| match serde_path_to_error::deserialize::<_, I>(input) {
                    Ok(input) => Box::pin(handler(input, context)),
                    Err(error) => {
                        let outcome = validation_error(error, &validation_schema);
                        Box::pin(async { outcome })
                    }
                },
            ),
        ));
        Ok(())
    }

    /// One tool's definition, to describe what changes at runtime (#125).
    pub fn definition_mut(&mut self, name: &str) -> Option<&mut ToolDefinition> {
        self.tools
            .iter_mut()
            .map(|(definition, _)| definition)
            .find(|definition| definition.name == name)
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
                Ok(_) => ToolOutcome::Error {
                    message: "invalid tool input: category=invalid_type; path=$; tool arguments must be a JSON object".into(),
                },
                Err(error) => ToolOutcome::Error {
                    message: format!(
                        "invalid tool input: category=invalid_json; path=$; supply a valid JSON object (line {}, column {})",
                        error.line(), error.column(),
                    ),
                },
            }
        } else {
            let available: Vec<_> = self.definitions().map(|tool| tool.name.as_str()).collect();
            ToolOutcome::Error {
                // JSON quoting keeps model-generated names unambiguous, including
                // control characters. This is model-facing, not terminal output.
                message: format!(
                    "unknown tool {}; available tools: {}; choose a listed tool name",
                    Value::String(call.name.clone()),
                    serde_json::to_string(&available).expect("tool names are strings"),
                ),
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
        self.dispatch_all_with_events(calls, context, &mut |_| {})
            .await
    }

    pub async fn dispatch_all_with_events(
        &self,
        calls: &[ToolCall],
        context: &ToolContext,
        events: &mut impl FnMut(ToolEvent<'_>),
    ) -> Vec<ToolResult> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            // Let terminal shutdown signal the token even when preceding handlers
            // complete immediately. This is not permission to drop dispatch.
            tokio::task::yield_now().await;
            events(ToolEvent::Requested(call));
            let result = self.dispatch(call, context).await;
            events(ToolEvent::Finished(call, &result.outcome));
            results.push(result);
        }
        results
    }
}
