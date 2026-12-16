//! The frontend-neutral part of a chat (#45): how a turn starts and ends, and
//! how approvals reach the user. A frontend (today only the terminal) supplies
//! input, shows events, answers prompts and decides when to cancel; the rules
//! for history, the session log and approvals live here so every frontend gets
//! the same ones.
use crate::agent::{Agent, AgentEvent, ModelClient, WRITERS};
use crate::api::{Api, ApiError, Cost, Response, Usage};
use crate::config::{self, ConfigFile, Prices};
use crate::session::{Resumed, Session};
use crate::tools::{
    Approval, Cancellation, Confirmation, ToolDefinition, ToolEvent, ToolFuture, ToolOutcome,
};
use crate::view::short_count;
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use tokio::sync::{
    mpsc::{self, Receiver, Sender},
    oneshot,
};

/// A proposed action waiting for the user. `action` is the exact text to show.
/// When the tool stops waiting (its confirm future is dropped), the prompt is
/// closed and can no longer approve anything.
pub struct Prompt {
    pub action: String,
    /// The crew member asking, as labelled on screen (#116); `None`: Mr. Pip.
    pub agent: Option<String>,
    reply: oneshot::Sender<Approval>,
}

impl Prompt {
    pub fn is_closed(&self) -> bool {
        self.reply.is_closed()
    }

    pub async fn closed(&mut self) {
        self.reply.closed().await
    }

    /// Log the decision with the action it answers, then deliver it. `by` is
    /// who decided: `user`, or the flag that answered for them (#69).
    pub fn answer(self, approval: Approval, by: &str, session: Option<&Session>) -> io::Result<()> {
        if let Some(session) = session {
            session.record_approval(&self.action, approval, by)?;
        }
        let _ = self.reply.send(approval);
        Ok(())
    }
}

/// Tools ask here; the frontend reads the matching `Receiver<Prompt>`.
pub struct Approvals(Sender<Prompt>);

impl Approvals {
    pub fn new() -> (Self, Receiver<Prompt>) {
        let (sender, receiver) = mpsc::channel(1);
        (Self(sender), receiver)
    }

    /// Prompts queue here one at a time, so crew members asking at once
    /// (#116) each wait their turn.
    fn ask(&self, agent: Option<String>, action: String) -> ToolFuture<Approval> {
        let sender = self.0.clone();
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            let prompt = Prompt {
                action,
                agent,
                reply,
            };
            if sender.send(prompt).await.is_err() {
                return Approval::Unavailable;
            }
            answer.await.unwrap_or(Approval::Unavailable)
        })
    }
}

impl Confirmation for Approvals {
    fn confirm(&self, action: String) -> ToolFuture<Approval> {
        self.ask(None, action)
    }

    fn confirm_for(&self, agent: &str, action: String) -> ToolFuture<Approval> {
        self.ask(Some(agent.to_owned()), action)
    }
}

/// A turn that ran but is not settled yet: pass it to `finish`.
#[must_use]
pub struct Turn {
    committed: usize,
    response: Result<Response, ApiError>,
    /// The message sent; `None` for `/compact`.
    message: Option<String>,
    /// If cancelled, the turn stays in history instead of being taken back:
    /// something changed (#40), Mr. Pip set goals from it, or (set by the
    /// frontend) the user already typed what to do instead (#123).
    pub keep: bool,
    /// The first failed log or display write; it cancelled the turn.
    failed: Option<io::Error>,
    /// A `/compact` that replaced history (#46).
    compacted: bool,
    /// This turn's (input, output) tokens.
    pub tokens: (u64, u64),
}

/// Why the frontend stopped a turn, if it did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Not stopped by the frontend.
    Normal,
    /// The user cancelled the turn (Esc) and the chat goes on.
    Cancelled,
    /// Shutting down (Ctrl-C).
    Interrupted,
}

pub enum Outcome {
    Reply(Response),
    Failed(ApiError),
    /// `kept`: the turn stayed in history (`Turn::keep`), with a note that it
    /// was stopped.
    /// Otherwise it was removed whole and the message can be given back.
    Cancelled {
        kept: bool,
    },
    Interrupted,
}

/// Tools that ask before acting; what they do can't be taken back (#40).
const APPROVED_TOOLS: [&str; 3] = ["bash", "edit_file", "remember"];
/// Tools behind an approval prompt; web_fetch only reads (#59).
const ASKS_FIRST: [&str; 4] = ["bash", "edit_file", "web_fetch", "remember"];

/// Token counts over some requests (#47). `reasoning` and `cached` stay `None`
/// until the provider reports them.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tokens {
    pub requests: u64,
    pub input: u64,
    pub output: u64,
    pub reasoning: Option<u64>,
    pub cached: Option<u64>,
}

impl Tokens {
    /// Responses reports `*_tokens_details`; Anthropic `cache_read_input_tokens`.
    pub fn add(&mut self, usage: &Usage) {
        let detail = |key: &str, field: &str| {
            usage
                .extra
                .get(key)
                .and_then(|d| d.get(field))
                .and_then(Value::as_u64)
        };
        let cached = detail("input_tokens_details", "cached_tokens").or(usage
            .extra
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64));
        self.merge(&Tokens {
            requests: 1,
            input: usage.input_tokens,
            output: usage.output_tokens,
            reasoning: detail("output_tokens_details", "reasoning_tokens"),
            cached,
        });
    }

    fn merge(&mut self, other: &Tokens) {
        let plus = |a: Option<u64>, b: Option<u64>| b.map(|b| a.unwrap_or(0) + b).or(a);
        self.requests += other.requests;
        self.input += other.input;
        self.output += other.output;
        self.reasoning = plus(self.reasoning, other.reasoning);
        self.cached = plus(self.cached, other.cached);
    }
}

/// What one request cost (#84): a numeric `usage.cost` the provider reported
/// (OpenRouter does, in USD), else an estimate from the longest `[prices]`
/// prefix of the replying model. Neither: unknown, never zero. Responses counts
/// cache reads and writes inside `input_tokens`, Anthropic counts cache reads and writes
/// beside it; reasoning is already inside `output_tokens`.
pub fn cost(model: &str, usage: &Usage, prices: &Prices) -> Option<Cost> {
    if let Some(usd) = usage.extra.get("cost").and_then(Value::as_f64) {
        return Some(Cost { usd, exact: true });
    }
    let (_, [input, output, cached, write]) = prices
        .iter()
        .filter(|(prefix, _)| model.starts_with(prefix.as_str()))
        .max_by_key(|(prefix, _)| prefix.len())?;
    let count = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0) as f64;
    let details = usage.extra.get("input_tokens_details");
    let read = count(details.and_then(|d| d.get("cached_tokens")));
    let written = count(details.and_then(|d| d.get("cache_write_tokens")));
    let usd = (usage.input_tokens as f64 - read - written).max(0.0) * input
        + (read + count(usage.extra.get("cache_read_input_tokens"))) * cached
        + (written + count(usage.extra.get("cache_creation_input_tokens"))) * write
        + usage.output_tokens as f64 * output;
    Some(Cost {
        usd: usd / 1e6,
        exact: false,
    })
}

/// Cost over some requests (#84), kept apart by where it came from.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Spend {
    pub exact: f64,
    pub estimated: f64,
    /// Requests behind each, and those with neither a reported cost nor a price.
    pub reported: u64,
    pub priced: u64,
    pub unknown: u64,
}

impl Spend {
    fn add(&mut self, cost: Option<Cost>) {
        match cost {
            Some(Cost { usd, exact: true }) => {
                (self.exact, self.reported) = (self.exact + usd, self.reported + 1)
            }
            Some(Cost { usd, .. }) => {
                (self.estimated, self.priced) = (self.estimated + usd, self.priced + 1)
            }
            None => self.unknown += 1,
        }
    }

    fn merge(&mut self, other: &Spend) {
        self.exact += other.exact;
        self.estimated += other.estimated;
        self.reported += other.reported;
        self.priced += other.priced;
        self.unknown += other.unknown;
    }

    /// `$0.23`; `~` when any of it is estimated, `+` when some requests have
    /// no known cost; `cost unknown` when none do. `None` before any request.
    fn brief(&self) -> Option<String> {
        match (self.reported + self.priced, self.unknown) {
            (0, 0) => None,
            (0, _) => Some("cost unknown".into()),
            _ => Some(format!(
                "{}{}{}",
                if self.priced > 0 { "~" } else { "" },
                dollars(self.exact + self.estimated),
                if self.unknown > 0 { "+" } else { "" }
            )),
        }
    }

    /// For `/usage`: where the amount came from, in USD.
    fn detail(&self) -> String {
        let mut parts = Vec::new();
        if self.reported > 0 {
            parts.push(format!("{} reported by the provider", dollars(self.exact)));
        }
        if self.priced > 0 {
            parts.push(format!(
                "~{} estimated from price settings",
                dollars(self.estimated)
            ));
        }
        if self.unknown > 0 {
            parts.push(format!(
                "{} with no known cost",
                plural(self.unknown, "request")
            ));
        }
        parts.join(", ")
    }
}

/// Cents, or four decimals below a cent so a cheap request is not `$0.00`.
fn dollars(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

/// Tool outcome counts, in this order (#47).
const OUTCOMES: [&str; 4] = ["ok", "failed", "denied", "interrupted"];

/// One crew member's share of the session, for `/crew` (#105).
#[derive(Default, Clone, Copy)]
struct Member {
    delegations: u64,
    tokens: Tokens,
    spend: Spend,
}

/// What this chat session has used, for `/usage` and `/tools` (#47). `/new` and
/// `/resume` start it over; a resumed session's earlier requests are in `resumed`.
/// Every request counts once, as it arrives: the crew's, `/compact`'s, and those
/// of a cancelled or failed turn whose history was rolled back (#84).
#[derive(Default)]
pub struct Stats {
    turns: u64,
    /// Live requests by the model that answered them.
    models: BTreeMap<String, Tokens>,
    spend: BTreeMap<String, Spend>,
    prices: Prices,
    /// Input tokens of the largest and of the latest request.
    largest: u64,
    last: u64,
    tools: BTreeMap<String, [u64; 4]>,
    /// Live requests by who made them: `pip` (the orchestrator, `/compact`
    /// too) or a crew member's name (#105).
    crew: BTreeMap<String, Member>,
    /// Crew runs under way, by label (`socks#2`), with their latest request's
    /// input tokens: each one's own context, for the status bar (#135).
    running: BTreeMap<String, u64>,
    /// From the `response` lines of a resumed session's log; never counted live.
    resumed: Tokens,
    /// Their logged costs, which do count in the session's cost.
    resumed_spend: Spend,
}

impl Stats {
    pub fn new(prices: Prices) -> Self {
        Self {
            prices,
            ..Self::default()
        }
    }

    /// Rates for requests from now on (#87); logged costs stay as charged.
    pub fn set_prices(&mut self, prices: Prices) {
        self.prices = prices;
    }

    /// A fresh session's stats with the same prices (`/new`).
    pub fn fresh(&self) -> Self {
        Self::new(self.prices.clone())
    }

    pub fn resumed(prices: Prices, usage: &[(Usage, Option<Cost>)]) -> Self {
        let mut stats = Self::new(prices);
        for (usage, cost) in usage {
            stats.resumed.add(usage);
            stats.resumed_spend.add(*cost);
        }
        stats
    }

    /// Counts the event; a response's cost, for the log, is returned.
    fn record(&mut self, event: &AgentEvent<'_>) -> Option<Cost> {
        self.count("pip", event)
    }

    /// `record`, for the requests of `who`.
    fn count(&mut self, who: &str, event: &AgentEvent<'_>) -> Option<Cost> {
        match event {
            // The crew's tokens and calls count (#76), but the context gauge
            // (`last`, `largest`) is the orchestrator's alone.
            AgentEvent::Crew(label, inner) => {
                // `socks#2` is socks running alongside another (#116).
                let name = label.split('#').next().unwrap_or(label);
                // Each delegation ends with one transcript (#105).
                if let AgentEvent::Transcript(_) = **inner {
                    self.crew.entry(name.to_owned()).or_default().delegations += 1;
                }
                match **inner {
                    AgentEvent::Task(_) => {
                        self.running.insert(label.to_string(), 0);
                    }
                    AgentEvent::Response(reply) => {
                        if let Some(tokens) = self.running.get_mut(*label) {
                            *tokens = reply.usage.input_tokens;
                        }
                    }
                    AgentEvent::Stopped(_) => {
                        self.running.remove(*label);
                    }
                    _ => {}
                }
                let gauge = (self.last, self.largest);
                let cost = self.count(name, inner);
                (self.last, self.largest) = gauge;
                return cost;
            }
            AgentEvent::Response(reply) => {
                self.models
                    .entry(reply.model.clone())
                    .or_default()
                    .add(&reply.usage);
                self.last = reply.usage.input_tokens;
                self.largest = self.largest.max(self.last);
                let cost = cost(&reply.model, &reply.usage, &self.prices);
                self.spend.entry(reply.model.clone()).or_default().add(cost);
                let member = self.crew.entry(who.to_owned()).or_default();
                member.tokens.add(&reply.usage);
                member.spend.add(cost);
                return cost;
            }
            // Unknown until the next request: it was the summary's (#112).
            AgentEvent::Compacted { .. } => self.last = 0,
            AgentEvent::Tool(ToolEvent::Finished(call, outcome)) => {
                let index = match outcome {
                    ToolOutcome::Success { .. } => 0,
                    ToolOutcome::Failed { .. } | ToolOutcome::Error { .. } => 1,
                    ToolOutcome::Rejected { .. } => 2,
                    ToolOutcome::Interrupted { .. } => 3,
                };
                self.tools.entry(call.name.clone()).or_default()[index] += 1;
            }
            _ => {}
        }
        None
    }

    /// Live and resumed: what the whole session has cost.
    fn total_spend(&self) -> Spend {
        let mut total = self.resumed_spend;
        for spend in self.spend.values() {
            total.merge(spend);
        }
        total
    }

    /// The status bar's share (#53): the session's cost (#84), first so a
    /// narrow terminal cuts the other numbers; how much context Mr. Pip's own
    /// conversation takes up (with a `context_window`, its share too); the
    /// crew's tokens in and out; and each running crew member's own context
    /// (#135). The session's in and out totals are in `/usage`.
    pub fn brief(&self, window: Option<u64>) -> String {
        let mut parts: Vec<String> = self.total_spend().brief().into_iter().collect();
        if self.last > 0 {
            let used = short_count(self.last);
            parts.push(match window.filter(|window| *window > 0) {
                Some(window) => format!("{used} context ({}%)", self.last * 100 / window),
                None => format!("{used} context"),
            });
        }
        let crew: u64 = (self.crew.iter())
            .filter(|(who, _)| *who != "pip")
            .map(|(_, member)| member.tokens.input + member.tokens.output)
            .sum();
        if crew > 0 {
            parts.push(format!("crew {}", short_count(crew)));
        }
        for (label, tokens) in self.running.iter().filter(|(_, tokens)| **tokens > 0) {
            parts.push(format!("{label} {} context", short_count(*tokens)));
        }
        parts.join(" · ")
    }

    /// `window`: the `context_window` setting, if any.
    fn usage(&self, window: Option<u64>) -> String {
        let mut total = Tokens::default();
        for tokens in self.models.values() {
            total.merge(tokens);
        }
        let mut lines = vec![format!(
            "{:<10}{} ({})",
            "turns",
            self.turns,
            plural(total.requests, "request")
        )];
        if total.requests > 0 {
            let detail = |text: &str, value: Option<u64>| {
                value.map_or(String::new(), |value| format!(", {value} {text}"))
            };
            lines.extend([
                format!(
                    "{:<10}{} tokens{}",
                    "input",
                    total.input,
                    detail("cached", total.cached)
                ),
                format!(
                    "{:<10}{} tokens{}",
                    "output",
                    total.output,
                    detail("reasoning", total.reasoning)
                ),
                format!(
                    "{:<10}{} input tokens in one request",
                    "largest", self.largest
                ),
                // ponytail: one window for every model; per-model windows if /model switches size.
                format!(
                    "{:<10}{} input tokens in the latest request{}",
                    "last",
                    self.last,
                    match window {
                        Some(window) => format!(
                            ", {}% of the {window}-token context window",
                            self.last * 100 / window
                        ),
                        None => " (set context_window to see it as a share)".into(),
                    }
                ),
            ]);
            let width = self
                .models
                .keys()
                .map(|model| model.len())
                .max()
                .unwrap_or(0);
            for (model, tokens) in &self.models {
                let spend = self.spend.get(model).copied().unwrap_or_default();
                lines.push(format!(
                    "  {model:<width$}  {}, {} in, {} out, {}",
                    plural(tokens.requests, "request"),
                    tokens.input,
                    tokens.output,
                    spend.brief().unwrap_or_default()
                ));
            }
        }
        if self.resumed.requests > 0 {
            lines.push(format!(
                "{:<10}{}, {} in, {} out, {} (earlier, from the session log; in the cost, not the token totals)",
                "resumed",
                plural(self.resumed.requests, "request"),
                self.resumed.input,
                self.resumed.output,
                self.resumed_spend.brief().unwrap_or_default()
            ));
        }
        let spend = self.total_spend();
        if let Some(brief) = spend.brief() {
            lines.push(format!("{:<10}{brief} USD: {}", "cost", spend.detail()));
            if spend.unknown > 0 {
                lines.push(format!(
                    "{:<10}add [prices] to the config to estimate the rest",
                    ""
                ));
            }
        }
        lines.join("\n")
    }

    /// `/context` (#110): what fills the context window, by source. Estimated
    /// at four characters a token; the latest request's reported input is the
    /// real total to check it against.
    fn context<C: ModelClient>(&self, agent: &Agent<C>, settings: &Value) -> String {
        let tokens = |text: &str| text.chars().count() as u64 / 4;
        let prompt = agent.instructions().unwrap_or("");
        let (files, skills) = match (settings["tools"] == true, settings["workspace"].as_str()) {
            (true, Some(workspace)) => {
                let home = std::env::var_os("HOME").map(PathBuf::from);
                let (files, _) = instruction_files(Path::new(workspace), home.as_deref());
                let skills = crate::skills::prompt_section(Path::new(workspace), home.as_deref());
                (files, skills)
            }
            _ => (Vec::new(), String::new()),
        };
        // What the prompt holds now: a file edited since startup is not in it.
        let files: Vec<(String, u64)> = files
            .into_iter()
            .filter(|(_, text)| prompt.contains(text.as_str()))
            .map(|(path, text)| (path.display().to_string(), tokens(&text)))
            .collect();
        let skills = if prompt.contains(&skills) {
            tokens(&skills)
        } else {
            0
        };
        let tools: Vec<(String, u64)> = agent
            .tool_definitions()
            .zip(crate::responses::function_tool_declarations(
                agent.tool_definitions(),
            ))
            .map(|(tool, declaration)| (tool.name.clone(), tokens(&declaration.to_string())))
            .collect();
        let conversation = tokens(&serde_json::to_string(agent.history()).unwrap_or_default());
        let total = |rows: &[(String, u64)]| rows.iter().map(|(_, count)| count).sum::<u64>();
        let instructions = total(&files);
        // The rest of the prompt: system.md, the environment and git status.
        let system = tokens(prompt).saturating_sub(instructions + skills);
        let used = system + total(&tools) + instructions + skills + conversation;
        let window = settings["context_window"]
            .as_u64()
            .filter(|window| *window > 0);
        let mut rows = vec![("system prompt".to_owned(), system, 0)];
        rows.push((format!("tools ({})", tools.len()), total(&tools), 0));
        rows.extend(tools.into_iter().map(|(name, count)| (name, count, 1)));
        rows.push(("instruction files".into(), instructions, 0));
        rows.extend(files.into_iter().map(|(path, count)| (path, count, 1)));
        rows.push(("skills listing".into(), skills, 0));
        rows.push(("conversation".into(), conversation, 0));
        if let Some(window) = window {
            rows.push(("free".into(), window.saturating_sub(used), 0));
        }
        let of = window.unwrap_or(used).max(1) as f64;
        let share = |count: u64| format!("{:.1}%", count as f64 * 100.0 / of);
        let mut lines = vec![match window {
            Some(window) => format!(
                "~{used} of {window} tokens ({}), estimated at 4 characters a token",
                share(used)
            ),
            None => format!(
                "~{used} tokens, estimated at 4 characters a token; set context_window to see the free space"
            ),
        }];
        lines.push(match self.last {
            0 => "no request yet to check it against".into(),
            last => format!("the latest request's input was {last} tokens, as reported"),
        });
        let label = rows
            .iter()
            .map(|(label, _, depth)| label.len() + 2 * depth)
            .max()
            .unwrap_or(0);
        let digits = rows
            .iter()
            .map(|(_, count, _)| count.to_string().len())
            .max()
            .unwrap_or(0)
            + 1;
        for (name, count, depth) in rows {
            let name = format!("{}{name}", "  ".repeat(depth));
            let (tilde, share) = (format!("~{count}"), share(count));
            lines.push(format!("  {name:<label$}  {tilde:>digits$}  {share:>6}"));
        }
        lines.join("\n")
    }

    /// `/crew` (#105): a row per member with its job, model, tools and live share.
    fn crew<C: ModelClient>(&self, agent: &Agent<C>) -> String {
        let mut rows = vec![
            [
                "member",
                "job",
                "model",
                "tools",
                "delegations",
                "requests",
                "input",
                "cached",
                "output",
                "cost",
            ]
            .map(String::from),
        ];
        for (name, model, tools, job) in members(agent) {
            let member = self.crew.get(name).copied().unwrap_or_default();
            let tokens = member.tokens;
            rows.push([
                name.to_owned(),
                job,
                model,
                tools.to_owned(),
                if name == "pip" {
                    "-".into()
                } else {
                    member.delegations.to_string()
                },
                tokens.requests.to_string(),
                tokens.input.to_string(),
                tokens
                    .cached
                    .map_or("-".into(), |cached| cached.to_string()),
                tokens.output.to_string(),
                member.spend.brief().unwrap_or_else(|| "-".into()),
            ]);
        }
        let mut lines = table(&rows);
        if agent.crew().is_empty() {
            lines.push("no crew: delegation needs tools".into());
        }
        // A critic on the worker's model tends to miss what it missed (#114).
        let model = |name| {
            let role = agent.crew().iter().find(|role| role.name == name)?;
            Some(role.model.as_deref().unwrap_or(agent.model()))
        };
        if let (Some(worker), Some(critic)) = (model("mittens"), model("garfield"))
            && worker == critic
        {
            lines.push(format!(
                "warning: garfield reviews mittens' work on the same model ({critic}); set garfield under [models] to a different one for a better review"
            ));
        }
        if self.resumed.requests > 0 {
            lines.push(format!(
                "{} from before the resume are not split by member; see /usage",
                plural(self.resumed.requests, "request")
            ));
        }
        lines.join("\n")
    }

    fn tools<C: ModelClient>(&self, agent: &Agent<C>, settings: &Value) -> String {
        if settings["tools"] != true {
            return "tools are off (--no-tools)".into();
        }
        let mut lines = vec![
            format!("{:<10}{}", "workspace", settings["workspace"].as_str().unwrap_or("?")),
            "bash, edit_file, web_fetch and remember ask first. bash is NOT a sandbox: an approved command can reach any path or the network.".into(),
        ];
        // "ask", "guarded" (--purr) or "all" (--dangerously-purr).
        let approve = settings["approve"].as_str().unwrap_or("ask");
        match approve {
            "all" => lines[1] = "--dangerously-purr: bash, edit_file, web_fetch and remember run WITHOUT asking and NOTHING is checked but a few catastrophic bash commands, which still ask (rm -r of / or home, mkfs, writes onto a device, force pushes to main or master). bash is NOT a sandbox: a command can reach any path or the network and change or delete anything you can.".into(),
            "guarded" => lines[1] = "--purr: edit_file, web_fetch and remember run WITHOUT asking; so does bash, unless the guard flags the command (a known destructive command, or one it cannot analyse). The guard is a short denylist, NOT a sandbox: an unflagged command can still reach any path or the network.".into(),
            _ => {}
        }
        match settings["web_search"].as_str() {
            Some("hosted") => lines.push("web_search (no approval): run by the provider (web_search = hosted); queries go to it and its search service".into()),
            Some("local") => lines.push("web_search runs without asking (web_search = local); queries go to Exa (exa.ai).".into()),
            _ => {}
        }
        // Then what only the crew has: mittens' bash and edit_file (#116).
        let own = agent.tool_definitions().map(|tool| (tool, ""));
        let crew = agent.crew().iter().flat_map(|role| {
            let tools = role.registry.iter().flat_map(|tools| tools.definitions());
            tools.map(|tool| (tool, role.name))
        });
        let crew = crew.filter(|(tool, _)| WRITERS.contains(&tool.name.as_str()));
        for (tool, only) in own.chain(crew) {
            let name = tool.name.as_str();
            let summary = tool.description.split(". ").next().unwrap_or("");
            let approval = if approve == "all" && ASKS_FIRST.contains(&name) {
                "auto-approved by --dangerously-purr"
            } else if approve == "guarded" && name == "bash" {
                "auto-approved by --purr unless the guard asks"
            } else if approve == "guarded" && ASKS_FIRST.contains(&name) {
                "auto-approved by --purr"
            } else if ASKS_FIRST.contains(&name) {
                "asks first"
            } else {
                "no approval"
            };
            lines.push(format!(
                "{name} ({}{approval}): {}",
                if only.is_empty() {
                    String::new()
                } else {
                    format!("{only} only, ")
                },
                summary.trim_end_matches('.')
            ));
            if let Some(limits) = limits(name) {
                lines.push(format!("  limits: {limits}"));
            }
            let counts = self.tools.get(name).copied().unwrap_or_default();
            let parts: Vec<_> = OUTCOMES
                .iter()
                .zip(counts)
                .filter(|(_, count)| *count > 0)
                .map(|(label, count)| format!("{count} {label}"))
                .collect();
            lines.push(match counts.iter().sum::<u64>() {
                0 => "  calls: none yet".into(),
                calls => format!("  calls: {calls} ({})", parts.join(", ")),
            });
        }
        lines.join("\n")
    }
}

fn plural(count: u64, word: &str) -> String {
    match count {
        1 => format!("1 {word}"),
        _ => format!("{count} {word}s"),
    }
}

fn limits(tool: &str) -> Option<String> {
    use crate::{bash, code_search, edit_file, list_files, read_file, web_fetch, web_search};
    Some(match tool {
        "read_file" => format!(
            "{} bytes returned, {} with max_lines, {} bytes per file",
            read_file::DEFAULT_READ_BYTES,
            read_file::MAX_READ_BYTES,
            read_file::MAX_FILE_BYTES
        ),
        "list_files" => format!(
            "{} entries, {} output bytes",
            list_files::MAX_LIST_ENTRIES,
            list_files::MAX_LIST_OUTPUT_BYTES
        ),
        "code_search" => format!(
            "{} s timeout, {} output bytes",
            code_search::TIMEOUT.as_secs(),
            code_search::MAX_OUTPUT_BYTES
        ),
        "bash" => format!(
            "{} s timeout, first {} and last {} bytes each of stdout and stderr",
            bash::TIMEOUT.as_secs(),
            bash::HEAD_BYTES,
            bash::TAIL_BYTES
        ),
        "edit_file" => format!("{} bytes per file", edit_file::MAX_EDIT_BYTES),
        "web_fetch" => format!(
            "{} s timeout, {} bytes downloaded, {} bytes of text returned",
            web_fetch::TIMEOUT.as_secs(),
            web_fetch::MAX_DOWNLOAD_BYTES,
            web_fetch::MAX_TEXT_BYTES
        ),
        "web_search" => format!(
            "{} s timeout, {} results, {} bytes of text returned",
            web_search::TIMEOUT.as_secs(),
            web_search::RESULTS,
            web_search::MAX_TEXT_BYTES
        ),
        _ => return None,
    })
}

/// What a turn sends: the user's message, or a request to compact history (#46).
#[derive(Clone, Copy)]
pub enum Ask<'a> {
    Message(&'a str),
    Compact,
}

const COMPACT_PROMPT: &str = include_str!("../prompts/compact.md").trim_ascii_end();

/// Ends a cancelled turn that stays in history (#123).
pub(crate) const STOPPED_NOTE: &str = include_str!("../prompts/stopped-note.md").trim_ascii_end();
pub(crate) const COMPACT_NOTE: &str = include_str!("../prompts/compact-note.md").trim_ascii_end();

const SYSTEM: &str = include_str!("../prompts/system.md").trim_ascii_end();

const SYSTEM_TOOLS: &str = include_str!("../prompts/system-tools.md").trim_ascii_end();

/// What each member is for, in a few words the user sees (#118).
fn job(name: &str) -> &'static str {
    match name {
        "pip" => "Coordinates the work",
        "socks" => "Explores the codebase",
        "mittens" => "Makes and tests changes",
        "garfield" => "Reviews plans and diffs",
        "cheshire" => "Advises on tough decisions",
        "stan" => "Checks goals are really done",
        "chester" => "Changes Mr. Pip's own config",
        _ => "",
    }
}

fn api_name(api: Api) -> &'static str {
    match api {
        Api::Anthropic => "anthropic",
        Api::Responses => "responses",
    }
}

/// A user's own member's description, cut at 40 characters (#125, #148).
fn short(description: &str) -> String {
    let mut about: String = description.chars().take(40).collect();
    if about.len() < description.len() {
        about.push('…');
    }
    about
}

/// Pip, then the crew: name, model, what their tools can do, and their job.
/// A user's own member's job is its description, cut short, and its file (#125).
pub(crate) fn members<C: ModelClient>(
    agent: &Agent<C>,
) -> Vec<(&'static str, String, &'static str, String)> {
    fn reach<'a>(tools: impl Iterator<Item = &'a ToolDefinition>) -> &'static str {
        let names: Vec<&str> = tools.map(|tool| tool.name.as_str()).collect();
        match names {
            _ if names.is_empty() => "none",
            _ if names.iter().any(|name| WRITERS.contains(name)) => "read+write",
            _ => "read-only",
        }
    }
    // A protocol of its own shows beside the model (#149).
    let on = |model: &str, api: Option<Api>| match api {
        Some(api) => format!("{model} ({})", api_name(api)),
        None => model.to_owned(),
    };
    let mut members = vec![(
        "pip",
        on(agent.model(), agent.api()),
        reach(agent.tool_definitions()),
        job("pip").to_owned(),
    )];
    for role in agent.crew() {
        let job = match &role.custom {
            Some(custom) => format!("{} ({})", short(&custom.description), custom.source),
            None => job(role.name).to_owned(),
        };
        members.push((
            role.name,
            on(role.model.as_deref().unwrap_or("same as Pip"), role.api),
            role.registry
                .as_ref()
                .map_or("none", |registry| reach(registry.definitions())),
            job,
        ));
    }
    members
}

/// Who is on the crew, for the start screen (#128): `/crew` without the
/// session's numbers. Empty without a crew. What a narrow screen can lose is last.
pub(crate) fn roster<C: ModelClient>(agent: &Agent<C>) -> Vec<String> {
    if agent.crew().is_empty() {
        return Vec::new();
    }
    let rows: Vec<_> = members(agent)
        .into_iter()
        .map(|(name, model, tools, job)| [name.into(), model, tools.into(), job])
        .collect();
    table(&rows)
}

/// Rows with their cells lined up in columns.
fn table<const N: usize>(rows: &[[String; N]]) -> Vec<String> {
    let widths: [usize; N] = std::array::from_fn(|column| {
        let cells = rows.iter().map(|row| row[column].chars().count());
        cells.max().unwrap_or(0)
    });
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect();
            cells.join("  ").trim_end().to_owned()
        })
        .collect()
}

/// A crew member's system prompt (#76): its role file and where it works.
pub fn crew_prompt(name: &str, workspace: &Path, today: &str) -> String {
    let role = match name {
        "socks" => include_str!("../prompts/crew/socks.md"),
        "mittens" => include_str!("../prompts/crew/mittens.md"),
        "garfield" => include_str!("../prompts/crew/garfield.md"),
        "stan" => include_str!("../prompts/crew/stan.md"),
        "chester" => return with_environment(&chester_prompt(), workspace, today),
        _ => include_str!("../prompts/crew/cheshire.md"),
    };
    with_environment(role, workspace, today)
}

/// Chester's prompt (#140): its role, then the config reference of this very
/// build, so the keys and rules it knows are the ones the running version
/// reads: docs/reference/setup.md and the members section of tools.md.
pub(crate) fn chester_prompt() -> String {
    let tools = include_str!("../docs/reference/tools.md");
    let members = tools
        .split_once("### Your own crew members")
        .map(|(_, rest)| rest.split("\n## ").next().unwrap_or(rest))
        .unwrap_or_default();
    format!(
        "{}\n\n# Config reference\n\n{}\n\n## Your own crew members{}",
        include_str!("../prompts/crew/chester.md").trim_end(),
        include_str!("../docs/reference/setup.md").trim_end(),
        members.trim_end()
    )
}

fn with_environment(role: &str, workspace: &Path, today: &str) -> String {
    format!(
        "{}\n\n# Environment\n- Workspace: {}\n- OS: {}\n- Today's date (UTC): {today}",
        role.trim_ascii_end(),
        workspace.display(),
        std::env::consts::OS
    )
}

/// Builds the user's own crew members (#125) as roles, at startup and
/// again when the config changes.
pub type Members = Box<dyn Fn(&[config::Member]) -> Vec<crate::agent::Role>>;

/// A user's crew member's system prompt (#125): `prompts/crew/member.md`
/// around the member's own `prompt`, and where it works.
pub fn member_prompt(member: &config::Member, workspace: &Path, today: &str) -> String {
    let tools = if member.read_only {
        "Your tools are read-only: you can't change files or run commands."
    } else {
        "You have no tools: work from the brief alone."
    };
    let mut name = member.name.clone();
    name[..1].make_ascii_uppercase();
    let role = include_str!("../prompts/crew/member.md")
        .replace("{name}", &name)
        .replace("{tools}", tools)
        .replace("{prompt}", &member.prompt);
    with_environment(&role, workspace, today)
}

/// The system prompt (#55): `prompts/system.md`, the tool rules when tools are
/// on (`workspace` is then where they run), and this session's environment.
pub fn system_prompt(workspace: Option<&Path>, today: &str) -> String {
    let place = match workspace {
        Some(workspace) => format!(
            "{SYSTEM_TOOLS}

# Environment
- Workspace (tools run here): {}",
            workspace.display()
        ),
        None => "# Environment
- Tools are off: you can't read files or run commands, so ask the user to paste what you need."
            .into(),
    };
    format!(
        "{SYSTEM}

{place}
- OS: {}
- Today's date (UTC): {today}",
        std::env::consts::OS
    )
}

/// Line for the Environment section (#71): this run's approval level, so
/// the model knows which calls a person sees before they run.
// Reads outside the workspace ask too (#150).
pub fn approvals(approve: &str) -> &'static str {
    match approve {
        "all" => {
            "\n- Approvals: off (`--dangerously-purr`). bash, edit_file, web_fetch, remember and file reads outside the workspace run without asking and nothing checks them, except that a few catastrophic bash commands still ask the user, so take extra care with anything that changes or deletes."
        }
        "guarded" => {
            "\n- Approvals: automatic (`--purr`). edit_file, web_fetch, remember and file reads outside the workspace run without asking, except home files that may hold credentials; so does bash, unless a denylist flags the command, and then the user is asked. Most calls run unseen, so take care."
        }
        _ => {
            "\n- Approvals: the user approves each bash, edit_file and web_fetch call, and each file read outside the workspace; remember notes, edits to AGENTS.md or CLAUDE.md and your own config run without asking."
        }
    }
}

/// Binaries worth telling the model about (#71): ones that change what it
/// reaches for. Not ones every system has (`sed`, `grep`) or ones bash can't
/// drive with stdin closed (`vim`, `fzf`).
const CLI_TOOLS: &[&str] = &[
    "gh",
    "glab",
    "rg",
    "fd",
    "tree",
    "ast-grep",
    "jq",
    "yq",
    "sqlite3",
    "curl",
    "wget",
    "make",
    "just",
    "cmake",
    "ninja",
    "cargo",
    "rustc",
    "rustfmt",
    "cargo-clippy",
    "cargo-nextest",
    "node",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "bun",
    "deno",
    "python3",
    "uv",
    "pip",
    "pipx",
    "poetry",
    "pytest",
    "ruff",
    "mypy",
    "go",
    "gofmt",
    "golangci-lint",
    "java",
    "mvn",
    "gradle",
    "ruby",
    "bundle",
    "php",
    "composer",
    "dotnet",
    "gcc",
    "clang",
    "swift",
    "zig",
    "docker",
    "podman",
    "docker-compose",
    "kubectl",
    "helm",
    "terraform",
    "aws",
    "gcloud",
    "az",
    "flyctl",
    "vercel",
    "wrangler",
    "psql",
    "mysql",
    "redis-cli",
    "mongosh",
    "shellcheck",
    "shfmt",
    "prettier",
    "eslint",
    "biome",
    "patch",
    "tar",
    "unzip",
    "zip",
    "rsync",
    "ssh",
    "openssl",
    "hyperfine",
    "tokei",
    "pandoc",
];

/// Line for the Environment section (#71): which of `CLI_TOOLS` are on `path`
/// (the `PATH` value). Names are looked up as executable files; nothing is run.
pub fn cli_tools(path: Option<&std::ffi::OsStr>) -> String {
    use std::os::unix::fs::PermissionsExt;
    let dirs: Vec<PathBuf> = path
        .map(|path| std::env::split_paths(path).collect())
        .unwrap_or_default();
    let found: Vec<&str> = CLI_TOOLS
        .iter()
        .copied()
        .filter(|name| {
            dirs.iter().any(|dir| {
                // An empty PATH entry means the current directory; skip it.
                dir.is_absolute()
                    && std::fs::metadata(dir.join(name))
                        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
            })
        })
        .collect();
    if found.is_empty() {
        return "\n- CLI tools found on PATH: none of the ones checked for".into();
    }
    format!("\n- CLI tools found on PATH: {}", found.join(", "))
}

/// Lines for the Environment section (#58), appended after `system_prompt`'s:
/// a git snapshot of `workspace` taken once at startup. A missing git, a
/// non-repo, or a slow repo is one line, never an error.
pub async fn git_snapshot(workspace: &Path) -> String {
    if git(workspace, &["rev-parse", "--is-inside-work-tree"])
        .await
        .as_deref()
        != Some("true\n")
    {
        return "\n- Git: not a git repository".into();
    }
    let (branch, status, log) = tokio::join!(
        git(workspace, &["branch", "--show-current"]),
        git(workspace, &["status", "--short"]),
        git(workspace, &["log", "--oneline", "-5"]),
    );
    let branch = branch.unwrap_or_default();
    let status = status.unwrap_or_default();
    let log = log.unwrap_or_default();
    format!(
        "\n- Git: a repository. This is a snapshot from session start; it won't update, so run git for the current state.
- Current branch: {}
- Status (`git status --short`):{}
- Recent commits:{}",
        match branch.trim() {
            "" => "(detached HEAD)",
            name => name,
        },
        match status.trim_end() {
            "" => " clean".into(),
            status => format!("\n{status}"),
        },
        match log.trim_end() {
            "" => " none".into(),
            log => format!("\n{log}"),
        },
    )
}

/// Run git without a shell, the way `code_search` runs rg: no system or global
/// git config, no `MRPIP_API_KEY`, a short timeout. Stdout is cut to 2 KiB at a
/// line break; `None` if git is missing, fails or is too slow.
// ponytail: repo-local config can still run clean filters during `status`
// (fsmonitor is turned off); drop `status` for untrusted repos if that matters.
async fn git(workspace: &Path, args: &[&str]) -> Option<String> {
    use crate::code_search::capture;
    use std::process::Stdio;
    use tokio::{process::Command, time::timeout};
    const LIMIT: usize = 2048;
    let mut command = Command::new("git");
    for name in crate::config::key_env_vars() {
        command.env_remove(name);
    }
    command
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let run = async { (capture(stdout).await, child.wait().await) };
    let ((mut bytes, _), status) = timeout(std::time::Duration::from_secs(1), run).await.ok()?;
    if !status.ok()?.success() {
        return None;
    }
    if bytes.len() > LIMIT {
        bytes.truncate(
            bytes[..LIMIT]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |i| i + 1),
        );
        bytes.extend_from_slice(b"(cut at 2 KiB)\n");
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The `# Project instructions` section (#57), appended last, read once at
/// startup: `AGENTS.md` (else `CLAUDE.md`) in the workspace and each parent up
/// to the git root (only the workspace if there is none), then
/// `~/.agents/AGENTS.md`. Nearest first; 32 KiB in all, cut at a line break.
/// Every directory, including parents outside the workspace, is opened with
/// `workspace::pin` and each file beneath it with `confined_open`, so no
/// symlink is followed anywhere on the way. Missing or unreadable files are
/// skipped; with none found this is empty.
pub fn project_instructions(workspace: &Path, home: Option<&Path>) -> String {
    let (files, cut) = instruction_files(workspace, home);
    if files.is_empty() {
        return String::new();
    }
    let mut out: String = files
        .iter()
        .map(|(path, text)| format!("\n\n## {}\n{text}", path.display()))
        .collect();
    if cut {
        out += "\n(cut here: project instructions are capped at 32 KiB, so the rest of this file and any files after it were left out)";
    }
    format!(
        "\n\n# Project instructions\nThese files hold the user's and the project's rules for this work, not Mr. Pip's own. The file nearest the workspace comes first, and wins when two disagree.{out}"
    )
}

/// The cap on all instruction files together; `remember` refuses a note
/// that would not fit under it (#96).
pub const INSTRUCTIONS_LIMIT: usize = 32 * 1024;

/// The files behind `project_instructions`, as (path, text), read fresh; and
/// whether the last one was cut at the cap. `/memory` shows the same list.
pub fn instruction_files(workspace: &Path, home: Option<&Path>) -> (Vec<(PathBuf, String)>, bool) {
    use crate::workspace::{confined_open, pin, reopen_readable};
    use std::io::Read;
    const BOTH: &[&str] = &["AGENTS.md", "CLAUDE.md"];
    let Ok(workspace) = std::path::absolute(workspace) else {
        return (Vec::new(), false);
    };
    let mut dirs: Vec<(PathBuf, &[&str])> = Vec::new();
    let mut git_root = false;
    for dir in workspace.ancestors() {
        dirs.push((dir.to_path_buf(), BOTH));
        if dir.join(".git").symlink_metadata().is_ok() {
            git_root = true;
            break;
        }
    }
    if !git_root {
        dirs.truncate(1);
    }
    dirs.extend(home.map(|home| (home.join(".agents"), &["AGENTS.md"][..])));
    let read = |dir: &Path, name: &str| -> Option<Vec<u8>> {
        let file = confined_open(&*pin(dir).ok()?, Path::new(name), false).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        reopen_readable(&file)
            .ok()?
            .take(INSTRUCTIONS_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(bytes).filter(|bytes| !bytes.trim_ascii().is_empty())
    };
    let mut out = Vec::new();
    let mut room = INSTRUCTIONS_LIMIT;
    for (dir, names) in &dirs {
        let Some((name, mut bytes)) = names.iter().find_map(|name| Some((name, read(dir, name)?)))
        else {
            continue;
        };
        let cut = bytes.len() > room;
        if cut {
            bytes.truncate(
                bytes[..room]
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map_or(0, |i| i + 1),
            );
        }
        room -= bytes.len();
        out.push((
            dir.join(name),
            String::from_utf8_lossy(&bytes).trim_end().to_owned(),
        ));
        if cut {
            return (out, true);
        }
    }
    (out, false)
}

/// How full the context may get before a message compacts it first (#112).
const COMPACT_AT_PERCENT: u64 = 80;
/// The latest user turns an automatic compaction keeps verbatim (#112).
const KEEP_TURNS: usize = 2;

/// Compact on the user's behalf (#112): the summary is logged, not shown.
async fn auto_compact<C: ModelClient>(
    agent: &mut Agent<C>,
    keep: usize,
    reason: &str,
    cancellation: &Cancellation,
    observe: &mut impl FnMut(AgentEvent<'_>),
) -> Result<(), ApiError> {
    let mut quiet = |event: AgentEvent<'_>| {
        if !matches!(event, AgentEvent::TextDelta(_)) {
            observe(event);
        }
    };
    let note = COMPACT_NOTE;
    let cancellation = cancellation.clone();
    agent
        .compact(COMPACT_PROMPT, note, keep, cancellation, &mut quiet)
        .await?;
    observe(AgentEvent::Compacted {
        reason,
        items: agent.history(),
    });
    Ok(())
}

/// Run one user turn. Every event goes to the session log, then `on_event`
/// with the stats as they stand after counting it (#102). The first failed
/// write cancels the turn; `finish` reports it. With `window` (the
/// `context_window` setting), a message that starts past
/// `COMPACT_AT_PERCENT` compacts history first; with or without it, a request
/// the provider refuses as too long compacts once and is retried (#112).
pub async fn turn<C: ModelClient>(
    agent: &mut Agent<C>,
    session: Option<&Session>,
    stats: &mut Stats,
    ask: Ask<'_>,
    window: Option<u64>,
    cancellation: &Cancellation,
    on_event: &mut impl FnMut(AgentEvent<'_>, &Stats) -> io::Result<()>,
) -> io::Result<Turn> {
    if let Some(session) = session {
        match ask {
            Ask::Message(text) => session.record("user", json!({"text": text}))?,
            Ask::Compact => session.record("command", json!({"text": "/compact"}))?,
        }
    }
    if let Ask::Message(_) = ask {
        stats.turns += 1;
    }
    // A cancelled turn's runs may not have said they stopped.
    stats.running.clear();
    let mut committed = agent.history().len();
    let full = window
        .filter(|window| *window > 0)
        .map(|window| stats.last * 100 / window)
        .filter(|percent| *percent >= COMPACT_AT_PERCENT);
    let (keep, tokens) = (Cell::new(false), Cell::new((0, 0)));
    let mut failed = None;
    let mut observe = |event: AgentEvent<'_>| {
        let cost = stats.record(&event);
        // What a crew member spends and changes counts for the turn too.
        let own = match &event {
            AgentEvent::Crew(_, inner) => **inner,
            event => *event,
        };
        match own {
            AgentEvent::Response(reply) => {
                let (input, output) = tokens.get();
                tokens.set((
                    input + reply.usage.input_tokens,
                    output + reply.usage.output_tokens,
                ));
            }
            AgentEvent::Tool(ToolEvent::Finished(call, outcome))
                if (APPROVED_TOOLS.contains(&call.name.as_str()) || call.name == "goals")
                    && match outcome {
                        ToolOutcome::Success { .. } | ToolOutcome::Failed { .. } => true,
                        ToolOutcome::Interrupted {
                            side_effects_uncertain,
                            ..
                        } => *side_effects_uncertain,
                        ToolOutcome::Error { .. } | ToolOutcome::Rejected { .. } => false,
                    } =>
            {
                keep.set(true);
            }
            _ => {}
        }
        if failed.is_none()
            && let Err(error) = session
                .map_or(Ok(()), |session| session.record_event(&event, cost))
                .and_then(|()| on_event(event, stats))
        {
            failed = Some(error);
            cancellation.cancel();
        }
    };
    let response = match ask {
        Ask::Message(text) => 'message: {
            if let Some(percent) = full {
                let reason = format!("context {percent}% full");
                // A failed summary leaves history as it was: send anyway,
                // or every message would fail the same way.
                match auto_compact(agent, KEEP_TURNS, &reason, cancellation, &mut observe).await {
                    Ok(()) => committed = agent.history().len(),
                    Err(ApiError::Cancelled) => break 'message Err(ApiError::Cancelled),
                    Err(_) => {}
                }
            }
            let reply = agent
                .send_message_with_events(text, cancellation.clone(), &mut observe)
                .await;
            let error = match reply {
                Err(error) if error.is_context_overflow() => error,
                reply => break 'message reply,
            };
            // Read-only rounds of the refused turn go; anything that changed
            // something stays, and is summarized with the rest.
            let turns = if keep.get() {
                0
            } else {
                agent.truncate_history(committed);
                KEEP_TURNS
            };
            let reason = "the provider refused the request as too long";
            match auto_compact(agent, turns, reason, cancellation, &mut observe).await {
                Ok(()) => committed = agent.history().len(),
                Err(ApiError::Cancelled) => break 'message Err(ApiError::Cancelled),
                Err(_) => break 'message Err(error),
            }
            agent
                .send_message_with_events(text, cancellation.clone(), &mut observe)
                .await
        }
        Ask::Compact => {
            agent
                .compact(
                    COMPACT_PROMPT,
                    COMPACT_NOTE,
                    0,
                    cancellation.clone(),
                    &mut observe,
                )
                .await
        }
    };
    Ok(Turn {
        committed,
        compacted: matches!(ask, Ask::Compact) && response.is_ok(),
        response,
        message: match ask {
            Ask::Message(text) => Some(text.to_owned()),
            Ask::Compact => None,
        },
        keep: keep.get(),
        failed,
        tokens: tokens.get(),
    })
}

/// Settle a turn: a cancelled turn is removed from history, or stays with a
/// note that the user stopped it (`Turn::keep`), and the session log gets a `turn` line with what was committed.
pub fn finish<C: ModelClient>(
    agent: &mut Agent<C>,
    session: Option<&Session>,
    turn: Turn,
    ending: Ending,
) -> io::Result<Outcome> {
    let outcome = match (ending, turn.response) {
        (Ending::Interrupted, _) => Outcome::Interrupted,
        (Ending::Cancelled, Err(ApiError::Cancelled)) => {
            if !turn.keep {
                agent.truncate_history(turn.committed);
            } else if let Some(message) = &turn.message {
                // Stopped before its first round was committed.
                if agent.history().len() == turn.committed {
                    agent.note(message);
                }
                agent.note(STOPPED_NOTE);
            }
            Outcome::Cancelled { kept: turn.keep }
        }
        (_, Ok(reply)) => Outcome::Reply(reply),
        (_, Err(error)) => Outcome::Failed(error),
    };
    if let Some(session) = session {
        let (status, error) = match &outcome {
            Outcome::Interrupted => ("interrupted", None),
            Outcome::Cancelled { .. } => ("cancelled", None),
            Outcome::Reply(_) => ("ok", None),
            Outcome::Failed(error) => ("error", Some(error.to_string())),
        };
        if turn.compacted {
            // Replaces everything before it when resumed (#46).
            session.record("compact", json!({"items": agent.history()}))?;
        } else {
            session.record(
                "turn",
                json!({"status": status, "error": error, "items": &agent.history()[turn.committed..]}),
            )?;
        }
    }
    match turn.failed {
        Some(error) => Err(error),
        None => Ok(outcome),
    }
}

/// What the user typed at the prompt (#44).
#[derive(Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// Send this to the model. `//text` sends `/text`.
    Message(&'a str),
    Command(Command<'a>),
    /// Summarize history in its place (#46); runs like a turn.
    Compact,
    /// `/skill <name> [task]` (#83): send the skill's instructions and the task.
    Skill(&'a str, &'a str),
    Exit,
    /// Unknown command or wrong arguments: show it, send nothing.
    Invalid(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command<'a> {
    Help,
    New,
    Resume(&'a str),
    Sessions,
    Model(Option<&'a str>),
    /// `/model <member> <id>`: a crew member's model for this session.
    MemberModel(&'a str, &'a str),
    Config,
    Usage,
    /// `/context` (#110): what fills the context window, by source.
    Context,
    /// `/crew` (#105): each crew member's model, tools and share of the session.
    /// `/crew <name>` picks a saved crew (#133).
    Crew(Option<&'a str>),
    /// `/crews` (#133): every saved crew's models.
    Crews,
    /// `/savecrew <name> [repo] [overwrite]` (#139): save the crew in use.
    SaveCrew {
        name: &'a str,
        repo: bool,
        overwrite: bool,
    },
    Tools,
    Memory,
    /// `/skill` alone: list the skills found.
    Skills,
}

const HELP: &str = "\
/help              list commands
/new               start a fresh session (alias /clear)
/resume [id|last]  switch to a saved session (default: last)
/sessions          list recent saved sessions
/model [member] [id]  pick a model from the provider's list, then who gets it (Mr. Pip by
                   default, or anyone on the crew); with an id, set it. This session only.
/config            show the active settings (never the key)
/usage             show this session's token use and cost
/context           show what fills the context window, by source (estimated)
/crew [name]       show each crew member's job, model, tools, delegations, tokens and cost,
                   or pick a saved crew from the next turn on (default: the top of the config)
/crews             pick a saved crew from a list showing each member's model
/savecrew <name> [repo] [overwrite]  save the crew in use (models and all) as a saved crew,
                   in ~/.mrpip/config, or the repo's .mrpip/config with repo
/tools             show the tools, their limits and this session's calls
/memory            browse the instruction files loaded as memory (n: just the notes)
/skill [name] [task]  browse skills, or send one's instructions with a task
/<skill> [task]    the same as /skill <skill> [task], unless a command has that name
/compact           replace the history with a summary of it, to free context
/exit              quit (alias /quit)
Start a message with // to send one that begins with /.
Keys: esc stops the work, ctrl+enter (or ctrl+g) steers it after the running tool calls,
ctrl+o shows or hides every tool call.";

/// Every command name, aliases too, in `/help` order.
pub const COMMANDS: [&str; 18] = [
    "help", "new", "clear", "resume", "sessions", "model", "config", "usage", "context", "crew",
    "crews", "savecrew", "tools", "memory", "skill", "compact", "exit", "quit",
];

/// How many leading characters of `line` are a known `/command` (#81), for the
/// input box to color; 0 when it does not start with one.
pub fn command_len(line: &str) -> usize {
    let rest = line.trim_start();
    let name = rest
        .strip_prefix('/')
        .and_then(|rest| rest.split(char::is_whitespace).next());
    match name {
        Some(name) if COMMANDS.contains(&name) => {
            line.chars().count() - rest.chars().count() + 1 + name.len()
        }
        _ => 0,
    }
}

/// The lines Tab could make of what is typed (#80): a `/` and the start of
/// a command name, in `/help` order, then of a skill's (#101); or `/skill `
/// and the start of one of `skills` (#83). Empty for ordinary text, `//`, a
/// name already complete, or anything after the name.
pub fn completions(line: &str, skills: &[String]) -> Vec<String> {
    let unfinished = |start: &str| !start.contains(|c: char| c == '/' || c.is_whitespace());
    let Some(start) = line.strip_prefix('/') else {
        return Vec::new();
    };
    let (names, prefix, start) = match start.strip_prefix("skill ") {
        Some(start) => (
            skills.iter().map(String::as_str).collect::<Vec<_>>(),
            "/skill ",
            start,
        ),
        None => (
            COMMANDS
                .into_iter()
                .chain(skills.iter().map(String::as_str))
                .collect(),
            "/",
            start,
        ),
    };
    if !unfinished(start) {
        return Vec::new();
    }
    names
        .into_iter()
        .filter(|name| name.starts_with(start) && *name != start)
        .map(|name| format!("{prefix}{name}"))
        .collect()
}

/// What a typed line is. `skills` are the working skill names, so `/<skill>`
/// runs one (#101) when no command has that name.
pub fn parse<'a>(line: &'a str, skills: &[String]) -> Line<'a> {
    let Some(rest) = line.trim_start().strip_prefix('/') else {
        return Line::Message(line);
    };
    if rest.starts_with('/') {
        return Line::Message(rest);
    }
    // The task after a skill's name is free text, newlines and all.
    if let Some(args) = rest.strip_prefix("skill")
        && (args.is_empty() || args.starts_with(char::is_whitespace))
    {
        return match args.trim().split_once(char::is_whitespace) {
            _ if args.trim().is_empty() => Line::Command(Command::Skills),
            Some((name, task)) => Line::Skill(name, task.trim()),
            None => Line::Skill(args.trim(), ""),
        };
    }
    let first = rest.split(char::is_whitespace).next().unwrap_or("");
    if !COMMANDS.contains(&first) && skills.iter().any(|skill| skill == first) {
        return Line::Skill(first, rest[first.len()..].trim());
    }
    let mut words = rest.split_whitespace();
    let name = words.next().unwrap_or("");
    // A name, then `repo` and `overwrite` in any order (#139).
    if name == "savecrew" {
        let words: Vec<&str> = words.collect();
        let flags = words.get(1..).unwrap_or_default();
        return match words.first() {
            Some(crew)
                if flags
                    .iter()
                    .all(|flag| matches!(*flag, "repo" | "overwrite")) =>
            {
                Line::Command(Command::SaveCrew {
                    name: crew,
                    repo: flags.contains(&"repo"),
                    overwrite: flags.contains(&"overwrite"),
                })
            }
            _ => Line::Invalid("usage: /savecrew <name> [repo] [overwrite]".into()),
        };
    }
    let (arg, extra) = (words.next(), words.next());
    let command = match (name, arg) {
        ("model", Some(member)) if extra.is_some() && words.next().is_none() => {
            Some(Command::MemberModel(member, extra.unwrap_or_default()))
        }
        _ if extra.is_some() => None,
        ("help", None) => Some(Command::Help),
        ("new" | "clear", None) => Some(Command::New),
        ("resume", id) => Some(Command::Resume(id.unwrap_or("last"))),
        ("sessions", None) => Some(Command::Sessions),
        ("model", id) => Some(Command::Model(id)),
        ("config", None) => Some(Command::Config),
        ("usage", None) => Some(Command::Usage),
        ("context", None) => Some(Command::Context),
        ("crew", name) => Some(Command::Crew(name)),
        ("crews", None) => Some(Command::Crews),
        ("tools", None) => Some(Command::Tools),
        ("memory", None) => Some(Command::Memory),
        ("compact", None) => return Line::Compact,
        ("exit" | "quit", None) => return Line::Exit,
        _ => None,
    };
    match command {
        Some(command) => Line::Command(command),
        None if COMMANDS.contains(&name) => {
            Line::Invalid(format!("wrong arguments for /{name}; see /help"))
        }
        None => Line::Invalid(format!(
            "unknown command /{name}; see /help (start with // to send a message that begins with /)"
        )),
    }
}

/// Whether the saved crew `name` (`None`: the top of the file) can take over from
/// this run's `settings` (#133): it passes startup's checks and speaks the
/// same API, since history belongs to one protocol.
pub fn switchable(name: Option<&str>, settings: &Value) -> Result<ConfigFile, String> {
    let file = ConfigFile::load()
        .and_then(|file| file.named(name))
        .and_then(|file| config::check(&file).map(|()| file))
        .map_err(|error| error.to_string())?;
    // Mr. Pip's own protocol is the one his history is in (#149).
    let api = match config::pip_api(&file) {
        Ok(Api::Anthropic) => "anthropic",
        _ => "responses",
    };
    if settings["api"] != api {
        let name = name.unwrap_or(config::DEFAULT_CREW);
        return Err(format!(
            "crew {name} uses the {api} API and this session doesn't; history belongs to one API, so start it with `mrpip --crew {name}`"
        ));
    }
    Ok(file)
}

/// `/savecrew` (#139): the crew in use, as it is now (a `/model` choice
/// included), saved as `[crews.<name>]`. Models and protocols always; the
/// provider settings only where they differ from the top of the file, and
/// never into a repo file. Never a key: `api_key` is left out, and said so.
fn save_crew<C: ModelClient>(
    agent: &Agent<C>,
    settings: &Value,
    name: &str,
    repo: bool,
    overwrite: bool,
) -> Result<String, String> {
    let loaded = ConfigFile::load().map_err(|error| error.to_string())?;
    if !overwrite && loaded.names().any(|crew| crew == name) {
        return Err(format!(
            "crew {name} already exists; add overwrite to replace it, or pick another name"
        ));
    }
    let active = loaded
        .named(settings["crew"].as_str())
        .map_err(|error| error.to_string())?;
    let top = loaded.named(None).map_err(|error| error.to_string())?;
    let differs = |key: &str| {
        let value = config::setting(&active, key);
        (value != config::setting(&top, key))
            .then_some(value)
            .flatten()
    };
    let (mut written, mut notes) = (Vec::new(), Vec::new());
    for key in ["api", "base_url", "api_key_env"] {
        match (differs(key), repo) {
            (Some(value), false) => written.push((key, value)),
            (Some(_), true) => notes.push(format!(
                "{key} left out: a repo file can't set it (#137); it follows ~/.mrpip/config"
            )),
            (None, _) => {}
        }
    }
    if differs("api_key").is_some() {
        notes.push("api_key left out: a saved crew never copies a key; give it api_key_env".into());
    }
    written.push(("default_model", agent.model().to_owned()));
    // The models in use, `/model` picks included; without a crew, the config's.
    let models: Vec<(&str, String)> = ROLES
        .iter()
        .filter_map(|role| {
            let model = match agent.crew().iter().find(|r| r.name == *role) {
                Some(live) => live.model.clone(),
                None => config::role_model(&active, role),
            };
            Some((*role, model?))
        })
        .collect();
    let apis: Vec<(&str, String)> = std::iter::once("pip")
        .chain(ROLES)
        .filter_map(|role| {
            let api = config::role_api(&active, role).ok().flatten()?;
            Some((role, api_name(api).to_owned()))
        })
        .collect();
    let block = config::crew_block(name, &written, &models, &apis);
    let label = config::save_crew(name, &block, repo, overwrite)?;
    let notes: String = notes.iter().map(|note| format!("{note}\n")).collect();
    Ok(format!(
        "saved crew {name} in {label}:\n{block}{notes}/crew {name} picks it; /crews lists it"
    ))
}

/// Each saved crew with the provider and the model each crew member would
/// use (#133); `*` marks `active` (`None`: the top of the file).
pub fn crews(file: &ConfigFile, active: Option<&str>) -> String {
    let active = active.unwrap_or(config::DEFAULT_CREW);
    let mut lines = vec![format!(
        "{:<11}/crew <name> picks one; * is this one",
        "crews"
    )];
    for crew in lineups(file) {
        let mark = if crew.name == active { '*' } else { ' ' };
        lines.push(format!("{mark} {:<9}{}", crew.name, crew.provider));
        for row in crew.rows() {
            lines.push(format!("    {row}"));
        }
    }
    lines.join("\n")
}

/// One saved crew (#133): `api  base_url`, and each member's model and job.
pub struct Lineup {
    pub name: String,
    pub provider: String,
    /// Name, model, and what they do (#148).
    pub members: Vec<(String, String, String)>,
}

impl Lineup {
    /// A row per member: name, model, job, in columns.
    pub fn rows(&self) -> Vec<String> {
        let width = self.members.iter().map(|m| m.1.chars().count()).max();
        self.members
            .iter()
            .map(|(member, model, about)| {
                let width = width.unwrap_or(0);
                format!("{member:<11}{model:<width$}  {about}")
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }
}

/// The top of the file (`default`), then each saved crew, in file order.
pub fn lineups(file: &ConfigFile) -> Vec<Lineup> {
    let names = std::iter::once(config::DEFAULT_CREW).chain(file.names());
    names
        .filter_map(|name| {
            let named = file.named(Some(name)).ok()?;
            let setting = |key: &str| config::setting(&named, key);
            let api = setting("api").unwrap_or_else(|| "responses".into());
            let url = setting("base_url").unwrap_or_else(|| "no base_url".into());
            let pip = setting("default_model").unwrap_or_else(|| "no default_model".into());
            let on = |model: String, api: Option<Api>| match api {
                Some(api) => format!("{model} ({})", api_name(api)),
                None => model,
            };
            let own_api = |role: &str| config::role_api(&named, role).ok().flatten();
            let pip = on(pip, own_api("pip"));
            let roles = ROLES.iter().map(|role| {
                let model = config::role_model(&named, role);
                (
                    role.to_string(),
                    on(model.unwrap_or_else(|| "same as pip".into()), own_api(role)),
                    job(role).to_owned(),
                )
            });
            // The user's own (#125), the same in every crew.
            let own = named.members().iter().map(|member| {
                let model = member.model.clone().unwrap_or_else(|| "same as pip".into());
                (
                    member.name.clone(),
                    on(model, member.api),
                    short(&member.description),
                )
            });
            Some(Lineup {
                name: name.to_owned(),
                provider: format!("{api}  {url}"),
                members: std::iter::once(("pip".into(), pip, job("pip").into()))
                    .chain(roles)
                    .chain(own)
                    .collect(),
            })
        })
        .collect()
}

/// The config files as last read, so they can be reread when one changes
/// (#87, #137).
pub struct Reload {
    modified: [Option<std::time::SystemTime>; 2],
    file: ConfigFile,
    /// The saved crew in use (#133); `None` is the top of the file.
    name: Option<String>,
    /// Rebuilds the user's members when they change (#125); `None` without tools.
    members: Option<Members>,
}

/// What a reload can change live: the models and prices. The rest is fixed
/// for the run (the client, tools, sessions), so a change there is only noted.
const RESTART_ONLY: [&str; 15] = [
    "api.stan",
    "api.chester",
    "api",
    "api.pip",
    "api.socks",
    "api.mittens",
    "api.garfield",
    "api.cheshire",
    "base_url",
    "api_key",
    "api_key_env",
    "max_tokens",
    "sessions",
    "context_window",
    "web_search",
];
const ROLES: [&str; 6] = [
    "socks", "mittens", "garfield", "cheshire", "stan", "chester",
];

impl Reload {
    /// `file` is what the session started with, as config `name` sees it.
    pub fn new(file: ConfigFile, name: Option<String>, members: Option<Members>) -> Self {
        Self {
            modified: config::modified(),
            file,
            name,
            members,
        }
    }

    /// Before each line: reread the file if its mtime moved, and apply what
    /// changed. Lines to show come back; a bad edit is a warning, and the
    /// previous settings stay. A changed model is checked against the
    /// provider's list (#111). `Err` is a failed session log write.
    pub async fn check<C: ModelClient>(
        &mut self,
        agent: &mut Agent<C>,
        settings: &mut Value,
        stats: &mut Stats,
        session: Option<&Session>,
    ) -> io::Result<Vec<String>> {
        let modified = config::modified();
        if modified == self.modified {
            return Ok(Vec::new());
        }
        self.modified = modified;
        match ConfigFile::load().and_then(|file| file.named(self.name.as_deref())) {
            Ok(file) => {
                let old = std::mem::replace(&mut self.file, file);
                let mut lines: Vec<String> = self
                    .file
                    .warnings()
                    .iter()
                    .map(|warning| format!("config: {warning}"))
                    .collect();
                lines.extend(apply(&old, &self.file, agent, settings, stats, session)?);
                // From the next turn, the roster and `delegate` follow the file (#125).
                if let Some(build) = &self.members
                    && old.members() != self.file.members()
                {
                    agent.set_custom_crew(build(self.file.members()));
                    let names: Vec<&str> = self.file.members().iter().map(|m| &*m.name).collect();
                    lines.push(match names.is_empty() {
                        true => "config: no crew members of your own now".into(),
                        false => format!("config: your crew members are now {}", names.join(", ")),
                    });
                    if let Some(session) = session {
                        session.record("config", json!({"applied": {"members": names}}))?;
                    }
                }
                let keys: Vec<String> = model_keys()
                    .into_iter()
                    .filter(|key| config::setting(&old, key) != config::setting(&self.file, key))
                    .collect();
                lines.extend(check_models(agent, &self.file, &keys).await);
                Ok(lines)
            }
            Err(error) => Ok(vec![format!(
                "config: {error}; keeping the previous settings"
            )]),
        }
    }
}

/// Where each setting comes from (#137), for `/config`: `{"default_model": "~/.mrpip/config"}`.
pub fn sources_json(file: &ConfigFile) -> Value {
    config::sources(file)
        .into_iter()
        // A crew model by its TOML path: `models.socks`.
        .map(|(key, from)| (key.replace("model.", "models."), Value::from(from)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Every setting that names a model (#111).
pub fn model_keys() -> Vec<String> {
    std::iter::once("default_model".to_owned())
        .chain(ROLES.iter().map(|role| format!("model.{role}")))
        .collect()
}

/// One warning naming each of `keys` whose model the provider doesn't list
/// (#111), so a typo shows before a request fails on it. Not an error: some
/// providers leave models out of `/models`. No listing: no warning.
pub async fn check_models<C: ModelClient>(
    agent: &Agent<C>,
    file: &ConfigFile,
    keys: &[String],
) -> Option<String> {
    let set: Vec<(&String, String)> = keys
        .iter()
        .filter_map(|key| Some((key, config::setting(file, key)?)))
        .collect();
    if set.is_empty() {
        return None;
    }
    let listed = agent.models().await.ok()?;
    let unknown: Vec<String> = set
        .into_iter()
        .filter(|(_, model)| !listed.contains(model))
        .map(|(key, model)| format!("{model} ({key})"))
        .collect();
    (!unknown.is_empty()).then(|| {
        format!(
            "warning: the provider doesn't list {}; requests that use it may fail",
            unknown.join(", ")
        )
    })
}

/// Only settings whose value changed between `old` and `new` are applied, so
/// an edit elsewhere in the file never undoes a `/model` choice.
fn apply<C: ModelClient>(
    old: &ConfigFile,
    new: &ConfigFile,
    agent: &mut Agent<C>,
    settings: &mut Value,
    stats: &mut Stats,
    session: Option<&Session>,
) -> io::Result<Vec<String>> {
    let changed = |key: &str| {
        let value = config::setting(new, key);
        (value != config::setting(old, key)).then_some(value)
    };
    let (mut lines, mut applied) = (Vec::new(), serde_json::Map::new());
    settings["sources"] = sources_json(new);
    match changed("default_model") {
        Some(Some(model)) if !model.chars().any(char::is_whitespace) => {
            lines.push(format!("config: default_model is now {model}"));
            agent.set_model(&model);
            settings["model"] = model.clone().into();
            applied.insert("default_model".into(), model.into());
        }
        Some(Some(_)) => lines.push(format!(
            "config: default_model must not contain whitespace; keeping {}",
            agent.model()
        )),
        // Removed: keep the model in use.
        Some(None) | None => {}
    }
    for role in ROLES {
        let key = format!("model.{role}");
        if let Some(model) = changed(&key) {
            lines.push(format!(
                "config: {key} is now {}",
                model.as_deref().unwrap_or("the session's model")
            ));
            agent.set_role_model(role, model.clone());
            applied.insert(key, model.into());
        }
    }
    if old.prices() != new.prices() {
        lines.push("config: prices updated".into());
        stats.set_prices(new.prices().clone());
        applied.insert("prices".into(), true.into());
    }
    let fixed: Vec<&str> = RESTART_ONLY
        .into_iter()
        .filter(|key| changed(key).is_some())
        .collect();
    if !fixed.is_empty() {
        lines.push(format!(
            "config: {} changed; restart mrpip to apply",
            fixed.join(", ")
        ));
    }
    if let Some(session) = session.filter(|_| !applied.is_empty()) {
        session.record("config", json!({ "applied": applied }))?;
    }
    Ok(lines)
}

/// Open a saved session for this chat: same api, and tools if it used them.
/// `settings` (never the key) goes in its `resume` line.
pub fn resume(id: &str, settings: &Value) -> Result<Resumed, Box<dyn std::error::Error>> {
    continue_session(Session::resume(id)?, settings)
}

/// A session read back, if this run can carry it on; its `resume` line is written.
pub fn continue_session(
    resumed: Resumed,
    settings: &Value,
) -> Result<Resumed, Box<dyn std::error::Error>> {
    if resumed.start["api"] != settings["api"] {
        return Err("that session used a different api; history is native to one protocol".into());
    }
    if resumed.start["tools"] == true && settings["tools"] != true {
        return Err("that session used tools; resume it without --no-tools".into());
    }
    resumed.session.record("resume", settings.clone())?;
    Ok(resumed)
}

/// Run a command between turns. `Ok(Err(text))` is a failed command to show;
/// `Err` is a failed session log write, which stops the chat like in a turn.
pub async fn command<C: ModelClient>(
    agent: &mut Agent<C>,
    session: &mut Option<Session>,
    stats: &mut Stats,
    settings: &mut Value,
    line: &str,
    command: Command<'_>,
    switch: &mut Option<Option<String>>,
) -> io::Result<Result<String, String>> {
    if let Some(session) = session {
        session.record("command", json!({"text": line}))?;
    }
    Ok(match command {
        Command::Help => Ok(HELP.into()),
        Command::New => {
            if session.is_some() {
                match Session::create(settings.clone()) {
                    Ok(new) => *session = Some(new),
                    Err(error) => return Ok(Err(error.to_string())),
                }
            }
            agent.set_history(Vec::new());
            *stats = stats.fresh();
            Ok(match session {
                Some(session) => format!("new session {}", session.id),
                None => "history cleared (sessions are off, so nothing is saved)".into(),
            })
        }
        Command::Resume(_) if session.is_none() => Err("/resume needs sessions on".into()),
        Command::Resume(id) => resume(id, settings)
            .map(|resumed| {
                let text = format!(
                    "resumed {} ({} items)",
                    resumed.session.id,
                    resumed.history.len()
                );
                agent.set_history(resumed.history);
                agent.set_goals(resumed.goals);
                *stats = Stats::resumed(stats.prices.clone(), &resumed.usage);
                *session = Some(resumed.session);
                // Back to the config it last used (#133), if it still can be.
                let config = resumed.start["crew"].as_str().map(str::to_owned);
                if resumed.start["crew"] == settings["crew"] {
                    text
                } else {
                    match switchable(config.as_deref(), settings) {
                        Ok(_) => {
                            *switch = Some(config);
                            text
                        }
                        Err(error) => format!("{text}; staying on this crew: {error}"),
                    }
                }
            })
            .map_err(|error| error.to_string()),
        Command::Sessions => Session::list(10)
            .map(|sessions| {
                let current = session.as_ref().map(|session| session.id.as_str());
                let lines: Vec<_> = sessions
                    .iter()
                    .map(|(id, first)| {
                        let mark = if Some(id.as_str()) == current {
                            "*"
                        } else {
                            " "
                        };
                        let first: String = first.chars().take(60).collect();
                        format!("{mark} {id}  {first}")
                    })
                    .collect();
                if lines.is_empty() {
                    "no saved sessions".into()
                } else {
                    lines.join("\n")
                }
            })
            .map_err(|error| error.to_string()),
        // Fetched every time; a failure is a note, not an error (#88).
        Command::Model(None) => {
            let current = agent.model();
            let list = match agent.models().await {
                Ok(ids) => ids
                    .iter()
                    .map(|id| format!("\n{} {id}", if id == current { "*" } else { " " }))
                    .collect(),
                Err(error) => format!("\ncouldn't list models: {error}"),
            };
            Ok(format!("model {current}{list}"))
        }
        Command::Model(Some(model)) => {
            agent.set_model(model);
            settings["model"] = model.into();
            Ok(format!("model is now {model}"))
        }
        // For this session only, from the next delegation; `/savecrew` keeps it.
        Command::MemberModel("pip", model) => {
            agent.set_model(model);
            settings["model"] = model.into();
            Ok(format!("model is now {model}"))
        }
        Command::MemberModel(member, model) => {
            if agent.crew().iter().any(|role| role.name == member) {
                agent.set_role_model(member, Some(model.to_owned()));
                Ok(format!("{member}'s model is now {model}"))
            } else {
                let names: Vec<&str> = agent.crew().iter().map(|role| role.name).collect();
                Err(match names.is_empty() {
                    true => "there is no crew without tools".into(),
                    false => format!(
                        "no crew member named {member}; the crew is pip, {}",
                        names.join(", ")
                    ),
                })
            }
        }
        Command::Crew(Some(name)) => switchable(Some(name), settings).map(|_| {
            *switch = Some(
                Some(name)
                    .filter(|name| *name != config::DEFAULT_CREW)
                    .map(str::to_owned),
            );
            format!("switching to crew {name}")
        }),
        Command::Config => {
            let mut lines: Vec<_> = settings
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, _)| *key != "sources")
                .map(|(key, value)| match value.as_str() {
                    Some(text) => format!("{key:<11}{text}"),
                    None => format!("{key:<11}{value}"),
                })
                .collect();
            lines.push(match session {
                Some(session) => format!("{:<11}{}", "session", session.id),
                None => format!("{:<11}not saved", "session"),
            });
            // Where each setting came from (#137); the rest are defaults.
            let sources = settings["sources"].as_object().into_iter().flatten();
            let sources: Vec<_> = sources
                .map(|(key, from)| format!("  {key:<17}{}", from.as_str().unwrap_or_default()))
                .collect();
            if !sources.is_empty() {
                lines.push("set in".into());
                lines.extend(sources);
            }
            Ok(lines.join("\n"))
        }
        Command::Usage => Ok(stats.usage(settings["context_window"].as_u64())),
        Command::Context => Ok(stats.context(agent, settings)),
        Command::Crew(None) => Ok(format!(
            "{:<11}{}\n{}",
            "crew",
            settings["crew"].as_str().unwrap_or(config::DEFAULT_CREW),
            stats.crew(agent)
        )),
        Command::Crews => ConfigFile::load()
            .map(|file| crews(&file, settings["crew"].as_str()))
            .map_err(|error| error.to_string()),
        Command::SaveCrew {
            name,
            repo,
            overwrite,
        } => save_crew(agent, settings, name, repo, overwrite),
        Command::Tools => Ok(stats.tools(agent, settings)),
        Command::Skills => Ok(match settings["workspace"].as_str() {
            Some(workspace) => crate::skills::listing(
                Path::new(workspace),
                std::env::var_os("HOME").map(PathBuf::from).as_deref(),
            ),
            None => "skills need tools (they live in the workspace and ~/.agents/skills)".into(),
        }),
        Command::Memory => {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let files = settings["workspace"]
                .as_str()
                .map_or(Vec::new(), |workspace| {
                    instruction_files(Path::new(workspace), home.as_deref()).0
                });
            let user = home.map(|home| home.join(".agents"));
            let shown: Vec<_> = files
                .iter()
                .map(|(path, text)| {
                    let scope = match &user {
                        Some(user) if path.starts_with(user) => "user",
                        _ => "project",
                    };
                    format!("{} ({scope})\n{text}", path.display())
                })
                .collect();
            Ok(match shown.is_empty() {
                true => "no instruction files are loaded (AGENTS.md or CLAUDE.md in the repo, ~/.agents/AGENTS.md)".into(),
                false => shown.join("\n\n"),
            })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_has_tool_rules_only_with_tools_and_always_the_environment() {
        let with = system_prompt(Some(Path::new("/work/demo")), "2026-11-08");
        let without = system_prompt(None, "2026-11-08");
        for prompt in [&with, &without] {
            assert!(prompt.starts_with("You are Mr. Pip"), "{prompt}");
            assert!(
                prompt.ends_with("- Today's date (UTC): 2026-11-08"),
                "{prompt}"
            );
            assert!(prompt.contains(&format!("- OS: {}", std::env::consts::OS)));
        }
        assert!(with.contains("# Tools\n"));
        assert!(with.contains("- Workspace (tools run here): /work/demo\n"));
        assert!(!without.contains("# Tools") && !without.contains("Workspace"));
        assert!(without.contains("Tools are off"));
    }

    #[test]
    fn approvals_line_names_what_runs_unasked_at_each_level() {
        assert!(approvals("ask").ends_with("and your own config run without asking."));
        assert!(approvals("guarded").contains("unless a denylist flags the command"));
        assert!(approvals("all").contains("nothing checks them"));
        for level in ["ask", "guarded", "all"] {
            assert!(approvals(level).starts_with("\n- Approvals: "));
        }
    }

    #[test]
    fn cli_tools_lists_executables_on_path_in_list_order_without_running_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mrpip-path-{}", std::process::id()));
        let (first, second) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let add = |path: PathBuf, mode: u32| {
            // Would fail if run: only the name and the mode are looked at.
            std::fs::write(&path, "not a program").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        add(second.join("jq"), 0o755);
        add(first.join("gh"), 0o755);
        add(first.join("cargo"), 0o644); // not executable
        add(first.join("vim"), 0o755); // not on the list
        std::fs::create_dir_all(first.join("docker")).unwrap(); // a directory
        let path = std::env::join_paths([&first, &dir.join("missing"), &second]).unwrap();
        let line = cli_tools(Some(&path));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(line, "\n- CLI tools found on PATH: gh, jq");
        let none = "\n- CLI tools found on PATH: none of the ones checked for";
        assert_eq!(cli_tools(None), none);
        assert_eq!(cli_tools(Some(std::ffi::OsStr::new(""))), none);
    }

    #[tokio::test]
    async fn git_snapshot_shows_a_repo_and_one_line_for_a_non_repo() {
        let dir = std::env::temp_dir().join(format!("mrpip-git-{}", std::process::id()));
        let repo = dir.join("repo");
        let plain = dir.join("plain");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        let run = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        run(&["init", "-q", "-b", "trunk"]);
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-q", "-m", "first commit"]);
        std::fs::write(repo.join("a.txt"), "two").unwrap();
        let snapshot = git_snapshot(&repo).await;
        let not_repo = git_snapshot(&plain).await;
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            snapshot.contains("snapshot from session start"),
            "{snapshot}"
        );
        assert!(snapshot.contains("- Current branch: trunk\n"), "{snapshot}");
        assert!(snapshot.contains("\n M a.txt\n"), "{snapshot}");
        assert!(snapshot.ends_with(" first commit"), "{snapshot}");
        assert_eq!(not_repo, "\n- Git: not a git repository");
    }

    #[test]
    fn project_instructions_walk_to_the_git_root_nearest_first() {
        let dir = std::env::temp_dir().join(format!("mrpip-agents-{}", std::process::id()));
        let repo = dir.join("outer/repo");
        let sub = repo.join("sub");
        let home = dir.join("home");
        let plain = dir.join("plain");
        for path in [&sub, &home.join(".agents"), &repo.join(".git"), &plain] {
            std::fs::create_dir_all(path).unwrap();
        }
        let write = |path: PathBuf, text: &str| std::fs::write(path, text).unwrap();
        write(dir.join("outer/AGENTS.md"), "above the git root");
        write(sub.join("AGENTS.md"), "sub agents\n");
        write(sub.join("CLAUDE.md"), "sub claude, shadowed");
        write(repo.join("CLAUDE.md"), "repo claude");
        write(home.join(".agents/AGENTS.md"), "user wide");
        let found = project_instructions(&sub, Some(&home));
        let missing = project_instructions(&home, None);
        // A symlinked AGENTS.md is never followed; CLAUDE.md is the fallback.
        std::os::unix::fs::symlink(dir.join("outer/AGENTS.md"), plain.join("AGENTS.md")).unwrap();
        write(plain.join("CLAUDE.md"), "plain claude");
        let linked = project_instructions(&plain, None);
        std::fs::remove_file(plain.join("AGENTS.md")).unwrap();
        write(plain.join("AGENTS.md"), "x\n".repeat(20_000).as_str());
        let capped = project_instructions(&plain, Some(&home));
        std::fs::remove_dir_all(&dir).unwrap();

        let sections: Vec<&str> = found.split("\n\n## ").skip(1).collect();
        assert_eq!(
            sections,
            [
                format!("{}\nsub agents", sub.join("AGENTS.md").display()),
                format!("{}\nrepo claude", repo.join("CLAUDE.md").display()),
                format!("{}\nuser wide", home.join(".agents/AGENTS.md").display()),
            ],
            "{found}"
        );
        assert!(found.starts_with("\n\n# Project instructions\n"));
        // No git repo and no files: nothing at all.
        assert_eq!(missing, "");
        assert!(linked.ends_with("CLAUDE.md\nplain claude"), "{linked}");
        // Capped at 32 KiB at a line break; the user-wide file after it is dropped.
        assert!(capped.ends_with("x\n(cut here: project instructions are capped at 32 KiB, so the rest of this file and any files after it were left out)"), "{}", &capped[capped.len() - 200..]);
        assert!(capped.matches("x\n").count() == 32 * 1024 / 2 && !capped.contains("user wide"));
    }

    #[test]
    fn command_len_covers_a_known_command_and_nothing_else() {
        for (line, len) in [
            ("/model", 6),
            ("  /model m2", 8),
            ("/quit\nnow", 5),
            ("/mod", 0),
            ("/models", 0),
            ("//model", 0),
            ("/ help", 0),
            ("say /help", 0),
            ("", 0),
        ] {
            assert_eq!(command_len(line), len, "{line:?}");
        }
    }

    /// Cheap drift check (#106): a command added to `COMMANDS` must be in
    /// `/help` and in both command tables in the docs.
    #[test]
    fn every_command_is_in_help_and_the_docs() {
        for (doc, text, mark) in [
            ("/help", HELP, "/"),
            ("README.md", include_str!("../README.md"), "`/"),
            (
                "docs/reference/chat.md",
                include_str!("../docs/reference/chat.md"),
                "`/",
            ),
        ] {
            for name in COMMANDS {
                assert!(
                    text.contains(&format!("{mark}{name}")),
                    "/{name} is not in {doc}"
                );
            }
        }
    }

    #[test]
    fn completions_are_only_for_an_unfinished_command_name() {
        assert_eq!(completions("/co", &[]), ["/config", "/context", "/compact"]);
        assert_eq!(completions("/", &[]).len(), COMMANDS.len());
        let skills = ["review".to_owned(), "release".to_owned()];
        assert_eq!(
            completions("/skill re", &skills),
            ["/skill review", "/skill release"]
        );
        assert_eq!(completions("/skill rev", &skills), ["/skill review"]);
        assert_eq!(
            completions("/re", &skills),
            ["/resume", "/review", "/release"]
        );
        for line in ["/skill review", "/skill review x", "/skill  re"] {
            assert!(completions(line, &skills).is_empty(), "{line:?}");
        }
        for line in ["/model", "/model m", "//co", " /co", "co", "/zz", ""] {
            assert!(completions(line, &[]).is_empty(), "{line:?}");
        }
    }

    #[test]
    fn parse_tells_messages_commands_and_mistakes_apart() {
        assert_eq!(parse("  hello", &[]), Line::Message("  hello"));
        assert_eq!(parse("//etc/hosts?", &[]), Line::Message("/etc/hosts?"));
        assert_eq!(parse(" /help ", &[]), Line::Command(Command::Help));
        assert_eq!(parse("/clear", &[]), Line::Command(Command::New));
        assert_eq!(
            parse("/resume", &[]),
            Line::Command(Command::Resume("last"))
        );
        assert_eq!(
            parse("/resume abc", &[]),
            Line::Command(Command::Resume("abc"))
        );
        assert_eq!(parse("/model", &[]), Line::Command(Command::Model(None)));
        assert_eq!(
            parse("/model m2", &[]),
            Line::Command(Command::Model(Some("m2")))
        );
        assert_eq!(
            parse("/model socks m2", &[]),
            Line::Command(Command::MemberModel("socks", "m2"))
        );
        assert!(matches!(parse("/model a b c", &[]), Line::Invalid(_)));
        assert_eq!(parse("/usage", &[]), Line::Command(Command::Usage));
        assert_eq!(parse("/tools", &[]), Line::Command(Command::Tools));
        assert_eq!(parse("/compact", &[]), Line::Compact);
        assert_eq!(parse("/quit", &[]), Line::Exit);
        assert_eq!(parse("/skill ", &[]), Line::Command(Command::Skills));
        assert_eq!(parse("/skill review", &[]), Line::Skill("review", ""));
        assert_eq!(
            parse("/skill review main.rs\nand tests ", &[]),
            Line::Skill("review", "main.rs\nand tests")
        );
        assert!(matches!(parse("/skills", &[]), Line::Invalid(_)));
        // A skill runs as `/<name>` (#101); a command of the same name wins.
        let skills = ["review".to_owned(), "help".to_owned()];
        assert_eq!(
            parse("/review main.rs\nand tests ", &skills),
            Line::Skill("review", "main.rs\nand tests")
        );
        assert_eq!(parse("/review", &skills), Line::Skill("review", ""));
        assert_eq!(parse("/help", &skills), Line::Command(Command::Help));
        assert!(
            matches!(parse("/reviews", &skills), Line::Invalid(text) if text.starts_with("unknown command"))
        );
        for (line, start) in [
            ("/help me", "wrong arguments for /help"),
            ("/model a b c", "wrong arguments for /model"),
            ("/etc/hosts what is this", "unknown command /etc/hosts"),
            ("/", "unknown command /;"),
            ("/memory now", "wrong arguments for /memory"),
        ] {
            assert!(
                matches!(parse(line, &[]), Line::Invalid(text) if text.starts_with(start)),
                "{line}"
            );
        }
    }

    fn usage(value: Value) -> Usage {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn stats_count_tokens_by_model_and_tool_outcomes() {
        let reply = |model: &str, usage: Usage| Response {
            id: "r".into(),
            model: model.into(),
            status: "completed".into(),
            output: Vec::new(),
            usage,
        };
        let mut stats = Stats::resumed(
            Vec::new(),
            &[(usage(json!({"input_tokens": 5, "output_tokens": 1})), None)],
        );
        stats.turns = 2;
        for reply in [
            reply(
                "big",
                usage(json!({"input_tokens": 100, "output_tokens": 10,
                    "input_tokens_details": {"cached_tokens": 40},
                    "output_tokens_details": {"reasoning_tokens": 7}})),
            ),
            reply(
                "small",
                usage(json!({"input_tokens": 300, "output_tokens": 20})),
            ),
            reply(
                "big",
                usage(json!({"input_tokens": 200, "output_tokens": 5})),
            ),
        ] {
            stats.record(&AgentEvent::Response(&reply));
        }
        let call = |name: &str| crate::tools::ToolCall {
            call_id: "c".into(),
            name: name.into(),
            arguments: "{}".into(),
        };
        let (bash, read) = (call("bash"), call("read_file"));
        for (call, outcome) in [
            (&bash, ToolOutcome::Success { output: json!(1) }),
            (&bash, ToolOutcome::Failed { output: json!(1) }),
            (&bash, ToolOutcome::error("bad input")),
            (
                &bash,
                ToolOutcome::unless_approved(Approval::Denied, "command").unwrap(),
            ),
            (&read, ToolOutcome::not_executed()),
        ] {
            stats.record(&AgentEvent::Tool(ToolEvent::Finished(call, &outcome)));
        }
        assert_eq!(stats.tools["bash"], [1, 2, 1, 0]);
        assert_eq!(stats.tools["read_file"], [0, 0, 0, 1]);
        assert_eq!(
            stats.models["big"],
            Tokens {
                requests: 2,
                input: 300,
                output: 15,
                reasoning: Some(7),
                cached: Some(40)
            }
        );
        let text = stats.usage(Some(1000));
        for line in [
            "turns     2 (3 requests)",
            "input     600 tokens, 40 cached",
            "output    35 tokens, 7 reasoning",
            "largest   300 input tokens in one request",
            "last      200 input tokens in the latest request, 20% of the 1000-token context window",
            "  big    2 requests, 300 in, 15 out, cost unknown",
            "  small  1 request, 300 in, 20 out, cost unknown",
            "resumed   1 request, 5 in, 1 out, cost unknown",
            "cost      cost unknown USD: 4 requests with no known cost",
        ] {
            assert!(text.contains(line), "{line:?} in\n{text}");
        }
        // Without reported details, no "0 cached" claims; nothing live, no totals.
        let fresh = Stats::default().usage(None);
        assert_eq!(fresh, "turns     0 (0 requests)");
        let mut plain = Tokens::default();
        plain.add(&usage(json!({"input_tokens": 1, "output_tokens": 1})));
        assert_eq!((plain.cached, plain.reasoning), (None, None));
        plain.add(&usage(
            json!({"input_tokens": 1, "output_tokens": 1, "cache_read_input_tokens": 3}),
        ));
        assert_eq!(plain.cached, Some(3));
    }

    #[test]
    fn cost_prefers_the_providers_amount_then_estimates_from_the_longest_price() {
        let prices: Prices = vec![
            ("gpt".into(), [100.0, 100.0, 100.0, 100.0]),
            ("gpt-5".into(), [2.0, 10.0, 0.5, 2.5]),
        ];
        let reported = usage(json!({"input_tokens": 9, "output_tokens": 9, "cost": 0.042}));
        assert_eq!(
            cost("gpt-5", &reported, &prices),
            Some(Cost {
                usd: 0.042,
                exact: true
            })
        );
        assert_eq!(
            cost("unpriced", &reported, &Vec::new()),
            Some(Cost {
                usd: 0.042,
                exact: true
            })
        );
        // Responses: 400 of the 1000 input tokens were cached; reasoning sits inside output.
        let responses = usage(json!({"input_tokens": 1000, "output_tokens": 100,
            "input_tokens_details": {"cached_tokens": 400},
            "output_tokens_details": {"reasoning_tokens": 60}}));
        let usd = (600.0 * 2.0 + 400.0 * 0.5 + 100.0 * 10.0) / 1e6;
        assert_eq!(
            cost("gpt-5-2026-08-01", &responses, &prices),
            Some(Cost { usd, exact: false })
        );
        // Anthropic: cache reads and writes are beside input_tokens.
        let anthropic = usage(json!({"input_tokens": 1000, "output_tokens": 100,
            "cache_read_input_tokens": 400, "cache_creation_input_tokens": 200}));
        let usd = (1000.0 * 2.0 + 400.0 * 0.5 + 200.0 * 2.5 + 100.0 * 10.0) / 1e6;
        assert_eq!(
            cost("gpt-5", &anthropic, &prices),
            Some(Cost { usd, exact: false })
        );
        assert_eq!(cost("claude", &responses, &prices), None);
        // Responses counts cache writes inside input_tokens too.
        let written = usage(json!({"input_tokens": 1000, "output_tokens": 100,
            "input_tokens_details": {"cached_tokens": 400, "cache_write_tokens": 500}}));
        let usd = (100.0 * 2.0 + 400.0 * 0.5 + 500.0 * 2.5 + 100.0 * 10.0) / 1e6;
        assert_eq!(
            cost("gpt-5", &written, &prices),
            Some(Cost { usd, exact: false })
        );
    }

    #[test]
    fn session_cost_counts_crew_and_resumed_once_and_marks_estimates_and_gaps() {
        let reply = |model: &str, value: Value| Response {
            id: "r".into(),
            model: model.into(),
            status: "completed".into(),
            output: Vec::new(),
            usage: usage(value),
        };
        let prices: Prices = vec![("cheap".into(), [1.0, 1.0, 1.0, 1.0])];
        let mut stats = Stats::new(prices.clone());
        assert_eq!(stats.brief(None), "");
        let exact = reply(
            "big",
            json!({"input_tokens": 10, "output_tokens": 10, "cost": 0.25}),
        );
        assert_eq!(
            stats.record(&AgentEvent::Response(&exact)),
            Some(Cost {
                usd: 0.25,
                exact: true
            })
        );
        assert_eq!(stats.brief(Some(100)), "$0.25 · 10 context (10%)");
        // A crew member on another model, priced by settings.
        let crew = reply(
            "cheap-1",
            json!({"input_tokens": 500_000, "output_tokens": 0}),
        );
        stats.record(&AgentEvent::Crew("socks", &AgentEvent::Response(&crew)));
        assert_eq!(stats.brief(None), "~$0.75 · 10 context · crew 500.0k");
        let unknown = reply("mystery", json!({"input_tokens": 1, "output_tokens": 1}));
        assert_eq!(stats.record(&AgentEvent::Response(&unknown)), None);
        assert_eq!(stats.brief(None), "~$0.75+ · 1 context · crew 500.0k");
        let text = stats.usage(None);
        for line in [
            "  big      1 request, 10 in, 10 out, $0.25",
            "  cheap-1  1 request, 500000 in, 0 out, ~$0.50",
            "  mystery  1 request, 1 in, 1 out, cost unknown",
            "cost      ~$0.75+ USD: $0.25 reported by the provider, ~$0.50 estimated from price settings, 1 request with no known cost",
            "add [prices] to the config",
        ] {
            assert!(text.contains(line), "{line:?} in\n{text}");
        }
        // /new starts over but keeps the prices.
        let mut fresh = stats.fresh();
        assert_eq!(fresh.brief(None), "");
        assert!(fresh.record(&AgentEvent::Response(&crew)).is_some());
        // A resume restores logged costs (not today's prices) and adds live ones.
        let mut resumed = Stats::resumed(
            prices,
            &[(
                usage(json!({"input_tokens": 1, "output_tokens": 1})),
                Some(Cost {
                    usd: 0.004,
                    exact: true,
                }),
            )],
        );
        assert_eq!(resumed.brief(None), "$0.0040");
        resumed.record(&AgentEvent::Response(&exact));
        assert_eq!(resumed.brief(None), "$0.25 · 10 context");
        assert!(
            resumed
                .usage(None)
                .contains("resumed   1 request, 1 in, 1 out, $0.0040")
        );
    }

    #[test]
    fn context_splits_the_prompt_tools_files_and_history_against_the_window() {
        use crate::tools::{ToolContext, ToolRegistry};
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        struct Empty {}
        let dir = std::env::temp_dir().join(format!("mrpip-context-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "r".repeat(400)).unwrap();
        let mut registry = ToolRegistry::default();
        registry
            .register("fake", "f".repeat(400).as_str(), |_: Empty, _| async {
                ToolOutcome::error("unused")
            })
            .unwrap();
        let context = ToolContext {
            workspace: dir.clone(),
            confirmation: None,
            cancellation: Cancellation::default(),
        };
        let client = crate::responses::ResponsesClient::new("k", "http://127.0.0.1:9").unwrap();
        let mut agent = Agent::with_tools(client, "m", 256, registry, context).unwrap();
        let project = project_instructions(&dir, None);
        agent.set_instructions(format!("{}{project}", "s".repeat(800)));
        agent.set_history(vec![crate::api::user_message("u".repeat(4000))]);
        let settings = json!({"tools": true, "workspace": dir, "context_window": 10_000});
        let mut stats = Stats::default();
        let text = stats.context(&agent, &settings);
        std::fs::remove_dir_all(&dir).unwrap();
        let row = |name: &str| -> u64 {
            let line = text
                .lines()
                .find(|line| line.trim_start().starts_with(name))
                .unwrap();
            let count = line
                .split('~')
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap();
            count.parse().unwrap()
        };
        // The file is its own row and comes out of the prompt, not twice.
        assert_eq!(
            row(&dir.join("AGENTS.md").display().to_string()),
            100,
            "{text}"
        );
        assert_eq!(row("instruction files"), 100);
        assert_eq!(row("system prompt"), (800 + project.len() as u64) / 4 - 100);
        assert!((100..200).contains(&row("fake")), "{text}");
        assert_eq!(row("tools (1)"), row("fake"));
        assert_eq!(row("skills listing"), 0);
        assert!((1000..1020).contains(&row("conversation")), "{text}");
        let used = row("system prompt") + row("tools (1)") + 100 + row("conversation");
        assert_eq!(row("free"), 10_000 - used);
        assert!(
            text.starts_with(&format!("~{used} of 10000 tokens")),
            "{text}"
        );
        assert!(text.contains("no request yet"));
        // Without a window: shares of the total, and no free row.
        stats.last = 1234;
        let text = stats.context(&agent, &json!({"tools": false}));
        assert!(text.contains("set context_window"), "{text}");
        assert!(text.contains("input was 1234 tokens"));
        assert!(
            !text
                .lines()
                .any(|line| line.trim_start().starts_with("free"))
        );
        assert!(text.contains("instruction files"));
    }

    #[tokio::test]
    async fn crew_rows_split_requests_cost_and_delegations_by_member() {
        use crate::agent::Role;
        use crate::tools::ToolRegistry;
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        struct Empty {}
        let tools = |names: &[&str]| {
            let mut registry = ToolRegistry::default();
            for name in names {
                registry
                    .register(name, "fake", |_: Empty, _| async {
                        ToolOutcome::error("unused")
                    })
                    .unwrap();
            }
            registry
        };
        let client = crate::responses::ResponsesClient::new("k", "http://127.0.0.1:9").unwrap();
        let mut agent = Agent::new(client, "big", 256);
        let role = |name, model: Option<&str>, registry| Role {
            name,
            instructions: String::new(),
            model: model.map(Into::into),
            api: None,
            registry,
            custom: None,
        };
        agent.set_crew(vec![
            role("socks", Some("cheap-1"), Some(tools(&["read_file"]))),
            role("mittens", None, Some(tools(&["read_file", "edit_file"]))),
            role("cheshire", None, None),
        ]);
        let reply = |model: &str, value: Value| Response {
            id: "r".into(),
            model: model.into(),
            status: "completed".into(),
            output: Vec::new(),
            usage: usage(value),
        };
        let mut stats = Stats::new(vec![("cheap".into(), [1.0, 1.0, 1.0, 1.0])]);
        let own = reply(
            "big",
            json!({"input_tokens": 10, "output_tokens": 5, "cost": 0.25}),
        );
        let crew = reply(
            "cheap-1",
            json!({"input_tokens": 500_000, "output_tokens": 0, "input_tokens_details": {"cached_tokens": 100}}),
        );
        stats.record(&AgentEvent::Response(&own));
        // A numbered run (#116) counts as socks.
        for label in ["socks", "socks#2"] {
            stats.record(&AgentEvent::Crew(label, &AgentEvent::Response(&crew)));
            stats.record(&AgentEvent::Crew(label, &AgentEvent::Transcript(&[])));
        }
        let text = stats.crew(&agent);
        let rows: Vec<Vec<&str>> = text
            .lines()
            .map(|l| {
                l.split("  ")
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .collect()
            })
            .collect();
        assert_eq!(rows[0][..2], ["member", "job"], "{text}");
        assert_eq!(
            rows[1],
            [
                "pip",
                "Coordinates the work",
                "big",
                "none",
                "-",
                "1",
                "10",
                "-",
                "5",
                "$0.25"
            ]
        );
        assert_eq!(
            rows[2],
            [
                "socks",
                "Explores the codebase",
                "cheap-1",
                "read-only",
                "2",
                "2",
                "1000000",
                "200",
                "0",
                "~$1.00"
            ]
        );
        assert_eq!(
            rows[3],
            [
                "mittens",
                "Makes and tests changes",
                "same as Pip",
                "read+write",
                "0",
                "0",
                "0",
                "-",
                "0",
                "-"
            ]
        );
        assert_eq!(
            rows[4][..4],
            [
                "cheshire",
                "Advises on tough decisions",
                "same as Pip",
                "none"
            ]
        );
        // The session's cost is the members' added up, each request once.
        assert_eq!(stats.brief(None), "~$1.25 · 10 context · crew 1.0M");
        assert!(stats.fresh().crew(&agent).contains("socks"));
        // The start screen's version (#128) has no session numbers.
        assert_eq!(
            roster(&agent),
            [
                "pip       big          none        Coordinates the work",
                "socks     cheap-1      read-only   Explores the codebase",
                "mittens   same as Pip  read+write  Makes and tests changes",
                "cheshire  same as Pip  none        Advises on tough decisions",
            ]
        );
        // `/model <member> <id>` (#139): this session's model for one of them.
        let (mut session, mut settings, mut switch) = (None, json!({}), None);
        let mut run = async |agent: &mut Agent<_>, line: &str| {
            let Line::Command(parsed) = parse(line, &[]) else {
                panic!("{line}")
            };
            command(
                agent,
                &mut session,
                &mut stats.fresh(),
                &mut settings,
                line,
                parsed,
                &mut switch,
            )
            .await
            .unwrap()
        };
        assert_eq!(
            run(&mut agent, "/model mittens strong-1").await.unwrap(),
            "mittens's model is now strong-1"
        );
        assert_eq!(agent.crew()[1].model.as_deref(), Some("strong-1"));
        assert_eq!(
            run(&mut agent, "/model pip big-2").await.unwrap(),
            "model is now big-2"
        );
        assert_eq!(agent.model(), "big-2");
        let refused = run(&mut agent, "/model tom x").await.unwrap_err();
        assert!(
            refused.contains("the crew is pip, socks, mittens, cheshire"),
            "{refused}"
        );
        agent.set_model("big");
        agent.set_role_model("mittens", None);
        agent.set_crew(Vec::new());
        assert!(roster(&agent).is_empty());
        // The critic on the worker's model is flagged, however it got there (#114).
        for (worker, critic, flagged) in [
            (None, None, true),
            (None, Some("big"), true),
            (Some("cheap-1"), Some("cheap-1"), true),
            (Some("cheap-1"), None, false),
            (None, Some("cheap-1"), false),
        ] {
            agent.set_crew(vec![
                role("mittens", worker, None),
                role("garfield", critic, None),
            ]);
            let text = stats.crew(&agent);
            assert_eq!(text.contains("warning: garfield"), flagged, "{text}");
        }
    }

    #[test]
    fn bar_shows_running_crew_context_until_the_run_stops() {
        let reply = |input: u64| Response {
            id: "r".into(),
            model: "m".into(),
            status: "completed".into(),
            output: Vec::new(),
            usage: usage(json!({"input_tokens": input, "output_tokens": 100, "cost": 0.0})),
        };
        let mut stats = Stats::default();
        stats.record(&AgentEvent::Response(&reply(52_000)));
        assert_eq!(stats.brief(Some(100_000)), "$0.00 · 52.0k context (52%)");
        for label in ["socks", "socks#2"] {
            stats.record(&AgentEvent::Crew(label, &AgentEvent::Task("look")));
        }
        // Nothing to show until a run's first reply.
        assert_eq!(stats.brief(None), "$0.00 · 52.0k context");
        stats.record(&AgentEvent::Crew(
            "socks",
            &AgentEvent::Response(&reply(9_000)),
        ));
        stats.record(&AgentEvent::Crew(
            "socks",
            &AgentEvent::Response(&reply(30_000)),
        ));
        stats.record(&AgentEvent::Crew(
            "socks#2",
            &AgentEvent::Response(&reply(4_000)),
        ));
        // Mr. Pip's context is untouched; each run shows its latest request.
        assert_eq!(
            stats.brief(None),
            "$0.00 · 52.0k context · crew 43.3k · socks 30.0k context · socks#2 4.0k context"
        );
        stats.record(&AgentEvent::Crew("socks", &AgentEvent::Stopped("done")));
        assert_eq!(
            stats.brief(None),
            "$0.00 · 52.0k context · crew 43.3k · socks#2 4.0k context"
        );
    }

    #[test]
    fn cost_survives_a_narrow_status_bar_whole() {
        let mut stats = Stats::default();
        let reply = Response {
            id: "r".into(),
            model: "m".into(),
            status: "completed".into(),
            output: Vec::new(),
            usage: usage(json!({"input_tokens": 12_000, "output_tokens": 450, "cost": 0.23})),
        };
        stats.record(&AgentEvent::Response(&reply));
        let brief = stats.brief(Some(100_000));
        assert_eq!(brief, "$0.23 · 12.0k context (12%)");
        let bar = crate::render::status_bar(
            crate::render::Style::detect(false),
            &["m".into(), brief],
            "",
            15,
        );
        assert!(
            bar.lines().nth(1).unwrap().contains("$0.23 · 12"),
            "{bar:?}"
        );
    }
}
