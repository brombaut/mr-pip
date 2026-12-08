//! A single read-only capability, not a general filesystem abstraction.
use crate::{
    tools::{ToolContext, ToolOutcome, ToolRegistry},
    workspace::{Roots, approve_read, blocking, confined_open, reopen_readable, valid_relative},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::{fs::File, io::Read, path::Path};

/// Sent to the model when it doesn't say how much it wants (#122).
pub const DEFAULT_READ_BYTES: usize = 16 * 1024;
/// Sent at most, with `max_lines`.
pub const MAX_READ_BYTES: usize = 65_536;
/// Read from disk at most, to find the lines asked for.
pub const MAX_FILE_BYTES: usize = 16 << 20;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Workspace-relative path, or ~/… or an absolute path in the workspace or home directory. No '..' or symlinks.
    path: String,
    /// First line to return, counted from 1 as in code_search results. Omit to start at the top.
    #[serde(default)]
    start_line: Option<usize>,
    /// Most lines to return. Omit for as many whole lines as fit in 16384 bytes; set it to allow up to 65536 bytes.
    #[serde(default)]
    max_lines: Option<usize>,
}

/// The whole file, or an error if it is over `limit` bytes.
pub(crate) fn read(root: &File, path: &str, limit: usize) -> Result<String, String> {
    if !valid_relative(path) {
        return Err(
            "path must be a nonempty workspace-relative file path without '.' or '..' segments"
                .into(),
        );
    }
    let file = confined_open(root, Path::new(path), false)?;
    let metadata = match file.metadata() {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return Err("path is not a readable regular file".into()),
    };
    let oversize = || format!("file exceeds the limit of {limit} bytes; no content returned");
    if metadata.len() > limit as u64 {
        return Err(oversize());
    }
    let unreadable = |_| "cannot read workspace file".to_owned();
    let file = reopen_readable(&file).map_err(unreadable)?;
    let mut bytes = Vec::new();
    // Bound the actual read too: metadata can become stale while a file grows.
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read workspace file")?;
    if bytes.len() > limit {
        return Err(oversize());
    }
    String::from_utf8(bytes).map_err(|_| "file is not valid UTF-8; no content returned".into())
}

/// The lines asked for, whole, as many as fit (#122). Anything less than the
/// whole file says which lines these are and where the next ones start.
fn section(text: &str, start_line: Option<usize>, max_lines: Option<usize>) -> ToolOutcome {
    let start = start_line.unwrap_or(1);
    if start == 0 || max_lines == Some(0) {
        return ToolOutcome::error("start_line and max_lines must be at least 1");
    }
    let total = text.split_inclusive('\n').count();
    if start > total.max(1) {
        return ToolOutcome::error(format!(
            "start_line is past the end; the file has {total} lines"
        ));
    }
    let cap = match max_lines {
        Some(_) => MAX_READ_BYTES,
        None => DEFAULT_READ_BYTES,
    };
    let (mut content, mut count, mut cut) = (String::new(), 0, false);
    for line in text
        .split_inclusive('\n')
        .skip(start - 1)
        .take(max_lines.unwrap_or(usize::MAX))
    {
        if content.len() + line.len() > cap {
            // A line too long on its own (minified code) is cut, or reading
            // could never get past it.
            if count == 0 {
                content.push_str(&line[..line.floor_char_boundary(cap)]);
                (count, cut) = (1, true);
            }
            break;
        }
        content.push_str(line);
        count += 1;
    }
    let end = start - 1 + count;
    let more = end < total;
    let mut output = json!({"content": content, "truncated": more || cut});
    if more || cut || start > 1 {
        output["start_line"] = start.into();
        output["end_line"] = end.into();
        output["total_lines"] = total.into();
    }
    if more {
        output["next_start_line"] = (end + 1).into();
    }
    if cut {
        output["note"] = format!(
            "line {start} is longer than {cap} bytes and was cut; use code_search to find text in the rest of it"
        )
        .into();
    }
    ToolOutcome::Success { output }
}

/// Reject symlinks in the configured workspace itself AND all its ancestors.
/// No raw OS errors or canonical filenames are exposed to the model/caller.
/// No fallback to racy canonicalize/open if openat2 is unavailable or blocked.
pub fn register_read_file(
    registry: &mut ToolRegistry,
    workspace: &Path,
) -> Result<(), &'static str> {
    let roots = Roots::pin(workspace)?;
    registry.register::<Input, _, _>(
        "read_file",
        include_str!("../prompts/tools/read_file.md").trim_end(),
        move |input, context: ToolContext| {
            let roots = roots.clone();
            async move {
                let place = match roots.locate(&input.path, false) {
                    Ok(place) => place,
                    Err(message) => return ToolOutcome::error(message),
                };
                let action = format!("read_file {}", place.shown(&place.relative));
                if let Some(refused) = approve_read(&place, &context, action).await {
                    return refused;
                }
                blocking(&context, move || {
                    match read(&place.root, &place.relative, MAX_FILE_BYTES) {
                        Ok(text) => section(
                            &crate::config::hide_keys(&text),
                            input.start_line,
                            input.max_lines,
                        ),
                        Err(message) => ToolOutcome::error(message),
                    }
                })
                .await
            }
        },
    )
}
