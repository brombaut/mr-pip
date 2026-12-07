//! Every chat is appended live to `~/.mrpip/sessions/<id>.jsonl` (#41): one JSON
//! object per line, written with a single append as each event happens, so a
//! crash still leaves a usable log. Every line has `ts` (Unix ms) and `type`:
//! `session_start`/`resume`/`switch` (settings, never the key; `switch` is a
//! `/crew <name>`, #133), `user`, `request`,
//! `response` (the full reply), `assistant_text`, `tool_call`, `approval`,
//! `tool_result`, `command` (a slash command, #44), `config` (a config file
//! edit applied mid-session, #87), `turn` and `compact`. A `turn` line ends each user turn with its status
//! and the history items it committed; `--resume` replays exactly those. A
//! `compact` line (#46) holds the whole history after `/compact` and replaces
//! everything before it.
use crate::{
    agent::AgentEvent,
    api::{Cost, Item, Usage},
    goals::{self, Goal},
    tools::{Approval, ToolEvent},
};
use serde_json::{Value, json};
use std::{
    fmt, fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub const SESSIONS_PATH: &str = "~/.mrpip/sessions";

pub struct Session {
    file: fs::File,
    pub id: String,
}

/// What a resumed session needs: its first line, the committed history, and
/// the usage and logged cost of every request (for `/usage`, #47, #84).
/// A logged request's usage and cost.
pub type Logged = (Usage, Option<Cost>);

pub struct Resumed {
    pub session: Session,
    /// The latest settings: `session_start`'s, or a later `resume` or `switch`'s
    /// (#133), so a resume picks up the config last used.
    pub start: Value,
    pub history: Vec<Item>,
    /// The goals as last set (#123), from the log's own `goals` calls: they
    /// outlive the history they were set in.
    pub goals: Vec<Goal>,
    pub usage: Vec<Logged>,
}

impl Session {
    /// Creates a new `0600` file (never reusing or following an existing one).
    pub fn create(start: Value) -> Result<Self, SessionError> {
        let dir = sessions_dir()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        // `/new` (#44) can start another session in the same second.
        static CREATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let mut id = format!("{}-{:x}", utc_stamp(now.as_secs()), std::process::id());
        match CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
            0 => {}
            n => id += &format!("-{n}"),
        }
        let file = fs::OpenOptions::new()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(format!("{id}.jsonl")))
            .map_err(|_| SessionError::Unwritable)?;
        let session = Self { file, id };
        session
            .record("session_start", start)
            .map_err(|_| SessionError::Unwritable)?;
        Ok(session)
    }

    /// `id` is a file stem from `~/.mrpip/sessions`, or `last` for the newest.
    pub fn resume(id: &str) -> Result<Resumed, SessionError> {
        let dir = sessions_dir()?;
        let id = if id == "last" {
            ids(&dir)?.pop().ok_or(SessionError::NotFound)?
        } else if id.is_empty() || id.starts_with('.') || id.contains('/') {
            return Err(SessionError::NotFound);
        } else {
            id.to_owned()
        };
        let mut file = open(&dir, &id, true).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => SessionError::NotFound,
            _ => SessionError::Unreadable,
        })?;
        let metadata = file.metadata().map_err(|_| SessionError::Unreadable)?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(SessionError::Permissions);
        }
        let mut text = String::new();
        file.read_to_string(&mut text)
            .map_err(|_| SessionError::Unreadable)?;
        let (start, history, usage, goals) = parse(&text)?;
        // A crash can leave a partial last line; don't glue the next record onto it.
        if !text.is_empty() && !text.ends_with('\n') {
            file.write_all(b"\n")
                .map_err(|_| SessionError::Unwritable)?;
        }
        Ok(Resumed {
            session: Self { file, id },
            start,
            history,
            goals,
            usage,
        })
    }

    /// The newest `limit` sessions, newest first, as (id, first user message).
    pub fn list(limit: usize) -> Result<Vec<(String, String)>, SessionError> {
        let dir = sessions_dir()?;
        let mut ids = ids(&dir)?;
        ids.reverse();
        ids.truncate(limit);
        Ok(ids
            .into_iter()
            .map(|id| {
                // ponytail: reads whole files; fine for `limit` logs of chat size.
                let mut text = String::new();
                let first = open(&dir, &id, false)
                    .and_then(|mut file| file.read_to_string(&mut text))
                    .ok()
                    .and_then(|_| {
                        text.lines().find_map(|line| {
                            let value: Value = serde_json::from_str(line).ok()?;
                            let user = value["type"] == "user";
                            user.then(|| value["text"].as_str().map(str::to_owned))?
                        })
                    })
                    .unwrap_or_default();
                (id, first)
            })
            .collect())
    }

    /// One `write` per line on an `O_APPEND` file: a line is never interleaved.
    pub fn record(&self, kind: &str, fields: Value) -> io::Result<()> {
        let mut line = json!({
            "ts": SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64,
            "type": kind,
        });
        if let (Value::Object(line), Value::Object(fields)) = (&mut line, fields) {
            line.extend(fields);
        }
        let mut line = line.to_string();
        line.push('\n');
        (&self.file).write_all(line.as_bytes())
    }

    /// `cost`: a `Response` event's cost, logged with it so a resume restores
    /// what was charged, not today's prices (#84); `null` when unknown.
    pub fn record_event(&self, event: &AgentEvent<'_>, cost: Option<Cost>) -> io::Result<()> {
        self.record_as("mrpip", event, cost)
    }

    /// Every event line says whose it is (#76): `mrpip` or a crew member.
    fn record_as(&self, agent: &str, event: &AgentEvent<'_>, cost: Option<Cost>) -> io::Result<()> {
        let (kind, mut fields) = match event {
            AgentEvent::AssistantText(text) => ("assistant_text", json!({"text": text})),
            AgentEvent::TextDelta(_)
            | AgentEvent::UnseenDelta(_)
            | AgentEvent::Task(_)
            | AgentEvent::Stopped(_) => {
                return Ok(());
            }
            AgentEvent::Request(items) => ("request", json!({"history_items": items})),
            AgentEvent::Steered(text) => ("steer", json!({"text": text})),
            AgentEvent::Retry {
                attempt,
                wait,
                error,
            } => (
                "retry",
                json!({"attempt": attempt, "wait_ms": wait.as_millis() as u64, "error": error}),
            ),
            AgentEvent::Response(reply) => ("response", json!({"reply": reply, "cost": cost})),
            AgentEvent::Tool(ToolEvent::Requested(call)) => (
                "tool_call",
                json!({"name": call.name, "call_id": call.call_id, "arguments": call.arguments}),
            ),
            AgentEvent::Tool(ToolEvent::Finished(call, outcome)) => (
                "tool_result",
                json!({"name": call.name, "call_id": call.call_id, "outcome": outcome}),
            ),
            AgentEvent::Crew(name, inner) => return self.record_as(name, inner, cost),
            // Replaces everything before it when resumed, as after `/compact`.
            AgentEvent::Compacted { reason, items } => {
                ("compact", json!({"reason": reason, "items": items}))
            }
            // A crew member's whole history: it is in no `turn` line.
            AgentEvent::Transcript(items) => ("transcript", json!({"items": items})),
        };
        fields["agent"] = agent.into();
        self.record(kind, fields)
    }

    pub fn record_approval(&self, action: &str, approval: Approval, by: &str) -> io::Result<()> {
        let decision = format!("{approval:?}").to_ascii_lowercase();
        self.record(
            "approval",
            json!({"action": action, "decision": decision, "by": by}),
        )
    }
}

type Parsed = (Value, Vec<Item>, Vec<Logged>, Vec<Goal>);

/// First line must be `session_start`; history is every `turn`'s items in
/// order. Only an unterminated last line (a crash mid-write) may be malformed.
/// Usage is only for display, so a `response` line without it is skipped; a
/// missing or `null` cost is unknown, never zero.
fn parse(text: &str) -> Result<Parsed, SessionError> {
    let mut lines = text.split_terminator('\n').peekable();
    let mut start = None;
    let mut history = Vec::new();
    let mut usage = Vec::new();
    let mut goals = Vec::new();
    while let Some(line) = lines.next() {
        let last_partial = lines.peek().is_none() && !text.ends_with('\n');
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) if last_partial => break,
            Err(_) => return Err(SessionError::Corrupt),
        };
        match (value["type"].as_str(), &start) {
            (Some("session_start"), None) => start = Some(value),
            (_, None) => return Err(SessionError::Corrupt),
            (Some("resume" | "switch"), Some(_)) => start = Some(value),
            (Some("turn"), Some(_)) => {
                let items = serde_json::from_value::<Vec<Item>>(value["items"].clone())
                    .map_err(|_| SessionError::Corrupt)?;
                history.extend(items);
            }
            (Some("compact"), Some(_)) => {
                history = serde_json::from_value::<Vec<Item>>(value["items"].clone())
                    .map_err(|_| SessionError::Corrupt)?;
            }
            (Some("tool_call"), Some(_)) if value["name"] == "goals" => {
                if let Some(list) = value["arguments"].as_str().and_then(goals::parse) {
                    goals = list;
                }
            }
            (Some("response"), Some(_)) => {
                if let Ok(logged) = serde_json::from_value(value["reply"]["usage"].clone()) {
                    usage.push((logged, serde_json::from_value(value["cost"].clone()).ok()));
                }
            }
            _ => {}
        }
    }
    Ok((start.ok_or(SessionError::Corrupt)?, history, usage, goals))
}

/// Session ids, oldest first: stems start with a UTC timestamp, so they sort by time.
fn ids(dir: &std::path::Path) -> Result<Vec<String>, SessionError> {
    let mut ids: Vec<String> = fs::read_dir(dir)
        .map_err(|_| SessionError::Unreadable)?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".jsonl").map(str::to_owned)
        })
        .collect();
    ids.sort();
    Ok(ids)
}

fn open(dir: &std::path::Path, id: &str, append: bool) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .append(append)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(dir.join(format!("{id}.jsonl")))
}

/// `~/.mrpip/sessions`, created `0700`; refused if other users can access it.
fn sessions_dir() -> Result<PathBuf, SessionError> {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .ok_or(SessionError::NoHome)?;
    let dir = PathBuf::from(home).join(".mrpip/sessions");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|_| SessionError::Unwritable)?;
    let metadata = fs::symlink_metadata(&dir).map_err(|_| SessionError::Unwritable)?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(SessionError::Permissions);
    }
    Ok(dir)
}

/// Today's date in UTC, `YYYY-MM-DD`, for the system prompt (#55).
pub fn today() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let stamp = utc_stamp(secs);
    format!("{}-{}-{}", &stamp[..4], &stamp[4..6], &stamp[6..8])
}

/// `YYYYMMDD-HHMMSS` in UTC (Hinnant's civil-from-days), so ids sort by time.
fn utc_stamp(secs: u64) -> String {
    let (days, rem) = ((secs / 86400) as i64, secs % 86400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionError {
    NoHome,
    Unwritable,
    Unreadable,
    Permissions,
    NotFound,
    Corrupt,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let off = "(or set `sessions = false` in ~/.mrpip/config)";
        match self {
            Self::NoHome => write!(f, "cannot save the session: HOME is not set {off}"),
            Self::Unwritable => write!(f, "cannot write to {SESSIONS_PATH} {off}"),
            Self::Unreadable => write!(f, "cannot read the session in {SESSIONS_PATH}"),
            Self::Permissions => write!(
                f,
                "{SESSIONS_PATH} holds conversation logs but other users can access it; run `chmod -R go= {SESSIONS_PATH}`"
            ),
            Self::NotFound => write!(
                f,
                "no such session; ids are the file names in {SESSIONS_PATH} without .jsonl, or `last`"
            ),
            Self::Corrupt => write!(f, "the saved session is malformed and cannot be resumed"),
        }
    }
}

impl std::error::Error for SessionError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_stamp_matches_known_dates() {
        assert_eq!(utc_stamp(0), "19700101-000000");
        assert_eq!(utc_stamp(951_782_400), "20000229-000000");
        assert_eq!(utc_stamp(1_793_965_845), "20261106-115045");
    }

    #[test]
    fn parse_replays_turns_and_tolerates_only_a_partial_last_line() {
        let start = r#"{"type":"session_start","api":"responses"}"#;
        let turn = r#"{"type":"turn","status":"ok","items":[{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}]}"#;
        let text = format!(
            "{start}\n{{\"type\":\"user\",\"text\":\"hi\"}}\n{turn}\n{turn}\n{{\"type\":\"tu"
        );
        let (value, history, ..) = parse(&text).unwrap();
        assert_eq!(value["api"], "responses");
        assert_eq!(history.len(), 2);
        assert_eq!(history[0], crate::api::user_message("hi"));
        // The same garbage anywhere else, or a missing start line, is refused.
        assert_eq!(
            parse(&format!("{start}\n{{\"type\":\"tu\n{turn}\n")).err(),
            Some(SessionError::Corrupt)
        );
        assert_eq!(
            parse(&format!("{turn}\n")).err(),
            Some(SessionError::Corrupt)
        );
        assert_eq!(parse("").err(), Some(SessionError::Corrupt));
    }

    #[test]
    fn parse_collects_logged_usage_and_skips_lines_without_it() {
        let text = concat!(
            "{\"type\":\"session_start\"}\n",
            "{\"type\":\"response\",\"reply\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":2}},\"cost\":{\"usd\":0.5,\"exact\":true}}\n",
            "{\"type\":\"response\",\"reply\":{}}\n",
            "{\"type\":\"response\",\"reply\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":1}},\"cost\":null}\n",
        );
        let (_, _, usage, _) = parse(text).unwrap();
        assert_eq!(usage.len(), 2);
        assert_eq!(
            usage[0].1,
            Some(Cost {
                usd: 0.5,
                exact: true
            })
        );
        assert_eq!(usage[1].1, None);
        // A compact line replaces the history before it; later turns extend it.
        let turn = |text: &str| {
            format!(
                r#"{{"type":"turn","items":[{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{text}"}}]}}]}}"#
            )
        };
        let compact = r#"{"type":"compact","items":[{"type":"message","role":"user","content":[{"type":"input_text","text":"note"}]}]}"#;
        let text = format!(
            "{{\"type\":\"session_start\"}}\n{}\n{compact}\n{}\n",
            turn("old"),
            turn("new")
        );
        // Goals outlive the compaction (#123); a list the tool refused is not one.
        let goals = |text: &str| {
            let arguments = json!({"goals": [{"goal": text, "status": "done"}]}).to_string();
            json!({"type": "tool_call", "name": "goals", "arguments": arguments})
        };
        let text = text.replacen('\n', &format!("\n{}\n{}\n", goals("Ship"), goals(" ")), 1);
        let (_, history, _, kept) = parse(&text).unwrap();
        assert_eq!(goals::text(&kept, ""), "[done] Ship");
        assert_eq!(
            history,
            [
                crate::api::user_message("note"),
                crate::api::user_message("new")
            ]
        );
        assert_eq!((usage[0].0.input_tokens, usage[0].0.output_tokens), (4, 2));
    }
}
