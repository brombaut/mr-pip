//! The optional strong/weak model router (#85), ported from
//! agent-scaffold-router's decision logic: a keyword heuristic on the user's
//! message, `!strong` / `!weak` overrides, and one-way escalation inside a
//! turn. Pure: no I/O. The agent applies it to the orchestrator only.
use crate::api::Item;
use std::collections::HashMap;

/// What the router decides with, and the last thing it decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Router {
    pub strong: String,
    pub weak: String,
    /// Off after `/model <x>` pins a model, until `/model auto`.
    pub auto: bool,
    /// The tier and reason of the last decision, for `/model`.
    pub last: Option<(&'static str, String)>,
}

impl Router {
    pub fn new(strong: String, weak: String) -> Self {
        Self {
            strong,
            weak,
            auto: true,
            last: None,
        }
    }

    pub fn model(&self, tier: &str) -> &str {
        if tier == "strong" {
            &self.strong
        } else {
            &self.weak
        }
    }
}

const STRONG_KEYWORDS: [&str; 13] = [
    "architect",
    "design",
    "refactor",
    "debug",
    "investigate",
    "why",
    "root cause",
    "race",
    "deadlock",
    "performance",
    "security",
    "migrate",
    "plan",
];
const WEAK_KEYWORDS: [&str; 8] = [
    "rename",
    "typo",
    "format",
    "lint",
    "run the tests",
    "commit",
    "list",
    "show me",
];
const STRONG_THRESHOLD: i32 = 3;
const MAX_TOOL_ERRORS: usize = 3;
const MAX_REPEATS: usize = 3;

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `phrase` as whole words, ignoring case (the router's `\b…\b`).
fn contains_phrase(lower: &str, phrase: &str) -> bool {
    lower.match_indices(phrase).any(|(at, _)| {
        let before = lower[..at].chars().next_back().is_none_or(|c| !word(c));
        let after = lower[at + phrase.len()..]
            .chars()
            .next()
            .is_none_or(|c| !word(c));
        before && after
    })
}

/// The tier for a user message and why: long text, strong keywords, many
/// file paths and a big code block push to strong; weak keywords pull back.
pub fn score(text: &str) -> (&'static str, String) {
    let lower = text.to_lowercase();
    let (mut score, mut signals) = (0, Vec::new());
    if text.chars().count() > 2000 {
        score += 2;
        signals.push("len>2000".to_owned());
    }
    for keyword in STRONG_KEYWORDS
        .iter()
        .filter(|k| contains_phrase(&lower, k))
        .take(2)
    {
        score += 2;
        signals.push(format!("keyword:{keyword}"));
    }
    // ponytail: a run of path characters with a `.ext` counts once, where the
    // router's regex could find two in one run; close enough for a heuristic.
    let paths: std::collections::HashSet<&str> = text
        .split(|c: char| !(word(c) || matches!(c, '.' | '/' | '-')))
        .filter(|run| {
            run.char_indices()
                .any(|(at, c)| c == '.' && at > 0 && run[at + 1..].chars().next().is_some_and(word))
        })
        .collect();
    if paths.len() >= 3 {
        score += 1;
        signals.push(format!("files={}", paths.len()));
    }
    let big_block = text
        .split("```")
        .skip(1)
        .step_by(2)
        .filter_map(|block| block.split_once('\n'))
        .any(|(_, code)| code.split('\n').count() > 50);
    if big_block {
        score += 1;
        signals.push("code>50".into());
    }
    for keyword in WEAK_KEYWORDS
        .iter()
        .filter(|k| contains_phrase(&lower, k))
        .take(2)
    {
        score -= 1;
        signals.push(format!("weak:{keyword}"));
    }
    let tier = if score >= STRONG_THRESHOLD {
        "strong"
    } else {
        "weak"
    };
    (
        tier,
        format!("heuristic:score={score}[{}]", signals.join(",")),
    )
}

/// A leading `!strong` / `!weak` forces the turn's tier; the token (and the
/// spaces after it) comes out of the message before it reaches history.
pub fn strip_override(text: &str) -> (Option<&'static str>, String) {
    let body = text.trim_start();
    let lead = &text[..text.len() - body.len()];
    for tier in ["strong", "weak"] {
        if let Some(rest) = body.strip_prefix('!').and_then(|b| b.strip_prefix(tier))
            && !rest.chars().next().is_some_and(word)
        {
            return (
                Some(tier),
                format!("{lead}{}", rest.trim_start_matches([' ', '\t'])),
            );
        }
    }
    (None, text.to_owned())
}

/// Why a weak turn should move to strong, from its items so far: three
/// failing tool results in a row, or the same call made three times.
pub fn escalation(turn: &[Item]) -> Option<String> {
    let mut streak = 0;
    let mut calls: HashMap<(String, String), usize> = HashMap::new();
    for item in turn {
        match item["type"].as_str() {
            Some("function_call_output") => {
                let output = match &item["output"] {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                streak = if looks_failed(&output) { streak + 1 } else { 0 };
                if streak >= MAX_TOOL_ERRORS {
                    return Some(format!("escalate:tool_errors={streak}"));
                }
            }
            Some("function_call") => {
                let name = item["name"].as_str().unwrap_or("?").to_owned();
                let arguments = item["arguments"].as_str().unwrap_or("").to_owned();
                let count = calls.entry((name.clone(), arguments)).or_default();
                *count += 1;
                if *count >= MAX_REPEATS {
                    return Some(format!("escalate:repeat_call={name} x{count}"));
                }
            }
            _ => {}
        }
    }
    None
}

/// The router's `(error|exception)\b|\b(traceback|failed|exit code [1-9])\b`:
/// `TypeError` counts, `0 errors` does not.
fn looks_failed(output: &str) -> bool {
    let lower = output.to_lowercase();
    let ends_word = |at: usize| lower[at..].chars().next().is_none_or(|c| !word(c));
    let suffix = ["error", "exception"].iter().any(|w| {
        lower
            .match_indices(w)
            .any(|(at, _)| ends_word(at + w.len()))
    });
    suffix
        || ["traceback", "failed"]
            .iter()
            .any(|w| contains_phrase(&lower, w))
        || ('1'..='9').any(|d| contains_phrase(&lower, &format!("exit code {d}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scores_like_the_router() {
        assert_eq!(
            score("fix the typo in README"),
            ("weak", "heuristic:score=-1[weak:typo]".into())
        );
        assert_eq!(
            score("Why does this deadlock? Debug it."),
            (
                "strong",
                "heuristic:score=4[keyword:debug,keyword:why]".into()
            )
        );
        // Whole words only: "planet" is not "plan", "listing" not "list".
        assert_eq!(score("planet listing").1, "heuristic:score=0[]");
        assert_eq!(
            score("design: look at src/a.rs, src/b.rs and Cargo.toml").1,
            "heuristic:score=3[keyword:design,files=3]"
        );
        let block = format!("```rust\n{}```", "x\n".repeat(51));
        assert_eq!(score(&block).1, "heuristic:score=1[code>50]");
        assert_eq!(score(&"a".repeat(2001)).0, "weak");
        assert_eq!(score(&format!("plan {}", "a ".repeat(1000))).0, "strong");
    }

    #[test]
    fn overrides_are_stripped_and_need_a_word_boundary() {
        assert_eq!(
            strip_override("!weak  rename x"),
            (Some("weak"), "rename x".into())
        );
        assert_eq!(
            strip_override(" !strong\tdo it"),
            (Some("strong"), " do it".into())
        );
        assert_eq!(strip_override("!strong"), (Some("strong"), "".into()));
        assert_eq!(
            strip_override("!strongest x"),
            (None, "!strongest x".into())
        );
        assert_eq!(strip_override("x !weak"), (None, "x !weak".into()));
    }

    #[test]
    fn escalates_on_three_failures_in_a_row_or_a_thrice_repeated_call() {
        let out = |text: &str| json!({"type": "function_call_output", "output": text});
        let call = |args: &str| json!({"type": "function_call", "name": "bash", "arguments": args});
        let failing = [
            out("TypeError: x"),
            out("exit code 2"),
            out("Traceback (most recent)"),
        ];
        assert_eq!(
            escalation(&failing).as_deref(),
            Some("escalate:tool_errors=3")
        );
        // A success breaks the streak; "0 errors" and "exit code 0" are fine.
        let mixed = [
            out("error"),
            out("0 errors"),
            out("failed"),
            out("exit code 0"),
            out("error"),
        ];
        assert_eq!(escalation(&mixed), None);
        let repeated = [
            call("{\"a\":1}"),
            call("{\"a\":2}"),
            call("{\"a\":1}"),
            call("{\"a\":1}"),
        ];
        assert_eq!(
            escalation(&repeated).as_deref(),
            Some("escalate:repeat_call=bash x3")
        );
        assert_eq!(escalation(&repeated[..3]), None);
    }
}
