//! Line editing for an interactive terminal (#39). The terminal goes into raw
//! mode (no line buffering or echo), a thread decodes keystrokes, and the chat
//! loop edits and draws the line itself, so it always knows what is typed and
//! can react to Esc mid-turn (#40). Signals stay on: Ctrl-C is still SIGINT,
//! which the chat loop takes as "clear the line, twice to exit" (#79).
//! A newline inside a message: Shift+Enter where the terminal reports it,
//! Alt+Enter, or `\` then Enter anywhere.
use rustix::termios::{self, LocalModes, OptionalActions, SpecialCodeIndex, Termios};
use std::io::{self, BufRead, Write};
use std::os::fd::AsFd;
use tokio::sync::mpsc::{self, Receiver};

/// What the input thread delivers: whole lines (pipes, tests) or keystrokes (a terminal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Line(String),
    Key(Key),
    /// Text pasted into a terminal with bracketed paste on (#91): newlines in
    /// it are part of the message, never Enter.
    Paste(String),
}

impl From<&str> for Input {
    fn from(line: &str) -> Self {
        Self::Line(line.into())
    }
}

impl From<String> for Input {
    fn from(line: String) -> Self {
        Self::Line(line)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    /// Shift+Enter or Alt+Enter: a newline inside the message.
    Newline,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    /// Scroll the explorer (#97); the input line ignores them.
    PageUp,
    PageDown,
    /// Ctrl-U: clear the line.
    Clear,
    /// Completes a slash command (#80); the chat loop handles it.
    Tab,
    /// Ctrl-D: end of input when the line is empty.
    Eof,
    Esc,
    /// Ctrl-O: show or hide every tool call (#119); the chat loop handles it.
    Detail,
    /// Ctrl+Enter, or Ctrl-G where a terminal sends Ctrl+Enter as Enter: steer
    /// Mr. Pip mid-turn (#146). Enter when no turn is running.
    Steer,
}

/// Raw mode for stdin until dropped. Output processing (`\n` → `\r\n`) and
/// signals are left on.
pub struct RawMode(Termios);

impl RawMode {
    pub fn enable() -> io::Result<Self> {
        let stdin = io::stdin();
        let original = termios::tcgetattr(stdin.as_fd())?;
        let mut raw = original.clone();
        raw.local_modes
            .remove(LocalModes::ICANON | LocalModes::ECHO | LocalModes::IEXTEN);
        raw.special_codes[SpecialCodeIndex::VMIN] = 1;
        raw.special_codes[SpecialCodeIndex::VTIME] = 0;
        termios::tcsetattr(stdin.as_fd(), OptionalActions::Now, &raw)?;
        // xterm modifyOtherKeys level 1: keys with no plain encoding, like
        // Shift+Enter, arrive as escape sequences; Ctrl-C and the rest stay as
        // they are. Bracketed paste (#91) marks pasted text so its newlines
        // don't send it. Terminals without either ignore the request.
        let _ = write!(io::stdout(), "\x1b[>4;1m\x1b[?2004h").and_then(|()| io::stdout().flush());
        Ok(Self(original))
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = write!(io::stdout(), "\x1b[>4m\x1b[?2004l").and_then(|()| io::stdout().flush());
        let _ = termios::tcsetattr(io::stdin().as_fd(), OptionalActions::Now, &self.0);
    }
}

/// Decode stdin keystrokes on a detached thread (see `spawn_input` for why).
/// Reads the fd directly: a buffered reader would hide bytes from `poll`.
pub fn spawn_keys() -> io::Result<Receiver<io::Result<Input>>> {
    let (sender, receiver) = mpsc::channel(64);
    std::thread::Builder::new()
        .name("terminal-keys".into())
        .spawn(move || {
            let stdin = io::stdin();
            let fd = stdin.as_fd();
            let byte = || -> io::Result<Option<u8>> {
                let mut buffer = [0u8];
                match rustix::io::read(fd, &mut buffer)? {
                    0 => Ok(None),
                    _ => Ok(Some(buffer[0])),
                }
            };
            // A lone Esc has nothing behind it; an escape sequence arrives at once.
            let pending = || {
                let mut fds = [rustix::event::PollFd::new(
                    &fd,
                    rustix::event::PollFlags::IN,
                )];
                let wait = rustix::time::Timespec {
                    tv_sec: 0,
                    tv_nsec: 30_000_000,
                };
                matches!(rustix::event::poll(&mut fds, Some(&wait)), Ok(n) if n > 0)
            };
            loop {
                let key = match decode(&byte, &pending) {
                    Ok(Some(Some(input))) => Ok(input),
                    Ok(Some(None)) => continue,
                    Ok(None) => break,
                    Err(error) => Err(error),
                };
                let failed = key.is_err();
                if sender.blocking_send(key).is_err() || failed {
                    break;
                }
            }
        })?;
    Ok(receiver)
}

/// `None` at end of input; `Some(None)` for bytes that mean nothing here.
fn decode(
    byte: &impl Fn() -> io::Result<Option<u8>>,
    pending: &impl Fn() -> bool,
) -> io::Result<Option<Option<Input>>> {
    let Some(first) = byte()? else {
        return Ok(None);
    };
    let key = match first {
        b'\r' | b'\n' => Key::Enter,
        0x7f | 0x08 => Key::Backspace,
        0x01 => Key::Home,
        0x05 => Key::End,
        0x02 => Key::Left,
        0x06 => Key::Right,
        0x10 => Key::Up,
        0x0e => Key::Down,
        0x15 => Key::Clear,
        0x04 => Key::Eof,
        0x0f => Key::Detail,
        0x07 => Key::Steer,
        b'\t' => Key::Tab,
        0x1b if !pending() => Key::Esc,
        0x1b => {
            let Some(kind) = byte()? else { return Ok(None) };
            if kind == b'\r' || kind == b'\n' {
                return Ok(Some(Some(Input::Key(Key::Newline)))); // Alt+Enter
            }
            if kind != b'[' && kind != b'O' {
                return Ok(Some(None)); // Alt+key: ignored
            }
            let mut sequence = Vec::new();
            loop {
                let Some(next) = byte()? else { return Ok(None) };
                sequence.push(next);
                if (0x40..=0x7e).contains(&next) || sequence.len() > 8 {
                    break;
                }
            }
            match sequence.as_slice() {
                b"A" => Key::Up,
                b"B" => Key::Down,
                b"C" => Key::Right,
                b"D" => Key::Left,
                b"H" | b"1~" | b"7~" => Key::Home,
                b"F" | b"4~" | b"8~" => Key::End,
                b"3~" => Key::Delete,
                b"5~" => Key::PageUp,
                b"6~" => Key::PageDown,
                // Enter with a modifier: xterm's `27;<mod>;13~` or the CSI u
                // `13;<mod>u`. Ctrl (5) steers (#146); Shift, Alt and the rest
                // make a newline.
                b"200~" => {
                    return paste(byte).map(|text| text.map(|text| Some(Input::Paste(text))));
                }
                sequence => match enter_modifier(sequence) {
                    Some(b"5") => Key::Steer,
                    Some(modifier) if modifier != b"1" => Key::Newline,
                    _ => return Ok(Some(None)),
                },
            }
        }
        byte if byte < 0x20 => return Ok(Some(None)),
        _ => {
            // UTF-8: the lead byte says how many continuation bytes follow.
            let extra = match first {
                0xc0..=0xdf => 1,
                0xe0..=0xef => 2,
                0xf0..=0xf7 => 3,
                _ => 0,
            };
            let mut bytes = vec![first];
            for _ in 0..extra {
                match byte()? {
                    Some(next) => bytes.push(next),
                    None => return Ok(None),
                }
            }
            match std::str::from_utf8(&bytes)
                .ok()
                .and_then(|s| s.chars().next())
            {
                Some(c) => Key::Char(c),
                None => return Ok(Some(None)),
            }
        }
    };
    Ok(Some(Some(Input::Key(key))))
}

/// The rest of a bracketed paste, up to its `ESC [ 201 ~`: line endings become
/// `\n`, and other control bytes (Esc among them) are dropped, so nothing
/// pasted can drive the editor or the terminal. `None` at end of input.
fn paste(byte: &impl Fn() -> io::Result<Option<u8>>) -> io::Result<Option<String>> {
    const END: &[u8] = b"\x1b[201~";
    let mut bytes = Vec::new();
    while !bytes.ends_with(END) {
        match byte()? {
            Some(next) => bytes.push(next),
            None => return Ok(None),
        }
    }
    bytes.truncate(bytes.len() - END.len());
    let text = String::from_utf8_lossy(&bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    Ok(Some(
        text.chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect(),
    ))
}

/// The modifier of an Enter with one, as its digits.
fn enter_modifier(sequence: &[u8]) -> Option<&[u8]> {
    sequence
        .strip_prefix(b"27;")
        .and_then(|rest| rest.strip_suffix(b";13~"))
        .or_else(|| {
            sequence
                .strip_prefix(b"13;")
                .and_then(|rest| rest.strip_suffix(b"u"))
        })
        .filter(|modifier| !modifier.is_empty())
}

pub enum Edit {
    Continue,
    Submit(String),
    Eof,
    Esc,
}

/// One editable line plus history. `draw` edits in place after any prompt (no
/// wrapping); `draw_box` redraws the chat input box, wrapping the line.
/// ponytail: one char = one column; wide characters redraw wrongly until submitted.
#[derive(Default)]
pub struct Editor {
    line: Vec<char>,
    cursor: usize,
    /// Cursor column on screen, relative to the line start; `None` if not drawn.
    shown: Option<usize>,
    /// Where the box was last drawn: the cells used by each row above the
    /// cursor (from the top row), the cursor column and the terminal width;
    /// `None` if not drawn.
    box_at: Option<(Vec<usize>, usize, usize)>,
    history: Vec<String>,
    recall: Option<usize>,
    draft: Vec<char>,
    /// Styling for the start of the line in the box (#81): how many
    /// characters, then the codes that turn the style on and off.
    pub mark: (usize, &'static str, &'static str),
    /// Dim "ghost" text drawn after the line when the cursor is at its end
    /// (#89), then the codes that turn its style on and off. Never part of
    /// the line.
    pub ghost: (String, &'static str, &'static str),
    /// Skill names Tab completes after `/skill ` (#83).
    pub skills: Vec<String>,
    /// The last thing that happened was a Ctrl-C: the next one exits (#79).
    leaving: bool,
}

impl Editor {
    /// Ctrl-C (#79): the first clears the line; another, with no key typed in
    /// between, returns true and the chat exits.
    pub fn interrupt(&mut self) -> bool {
        self.set("");
        self.recall = None;
        std::mem::replace(&mut self.leaving, true)
    }

    /// The next Ctrl-C exits.
    pub fn leaving(&self) -> bool {
        self.leaving
    }

    pub fn key(&mut self, key: Key) -> Edit {
        self.leaving = false;
        match key {
            Key::Char(c) => {
                self.line.insert(self.cursor, c);
                self.cursor += 1;
            }
            Key::Newline => {
                self.line.insert(self.cursor, '\n');
                self.cursor += 1;
            }
            // `\` then Enter: a newline, for terminals that can't report Shift+Enter.
            Key::Enter if self.cursor > 0 && self.line[self.cursor - 1] == '\\' => {
                self.line[self.cursor - 1] = '\n';
            }
            Key::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.line.remove(self.cursor);
            }
            Key::Delete if self.cursor < self.line.len() => {
                self.line.remove(self.cursor);
            }
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(self.line.len()),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.line.len(),
            Key::Clear => self.set(""),
            Key::Up if !self.history.is_empty() => {
                let index = match self.recall {
                    None => {
                        self.draft = std::mem::take(&mut self.line);
                        self.history.len() - 1
                    }
                    Some(index) => index.saturating_sub(1),
                };
                self.recall = Some(index);
                let line = self.history[index].clone();
                self.set(&line);
            }
            Key::Down => {
                if let Some(index) = self.recall {
                    if index + 1 < self.history.len() {
                        self.recall = Some(index + 1);
                        let line = self.history[index + 1].clone();
                        self.set(&line);
                    } else {
                        self.recall = None;
                        self.line = std::mem::take(&mut self.draft);
                        self.cursor = self.line.len();
                    }
                }
            }
            Key::Enter | Key::Steer => {
                let line: String = self.line.drain(..).collect();
                self.cursor = 0;
                self.recall = None;
                self.shown = None;
                return Edit::Submit(line);
            }
            Key::Eof if self.line.is_empty() => return Edit::Eof,
            Key::Esc => return Edit::Esc,
            _ => {}
        }
        Edit::Continue
    }

    /// Pasted text goes in at the cursor as typed, newlines and all (#91).
    pub fn paste(&mut self, text: &str) {
        self.leaving = false;
        let at = self.cursor;
        self.line.splice(at..at, text.chars());
        self.cursor += text.chars().count();
    }

    /// Replace the line (cursor at the end), e.g. to give back a cancelled message.
    pub fn set(&mut self, text: &str) {
        self.line = text.chars().collect();
        self.cursor = self.line.len();
    }

    pub fn remember(&mut self, line: &str) {
        if !line.trim().is_empty() && self.history.last().map(String::as_str) != Some(line) {
            self.history.push(line.to_owned());
        }
    }

    /// The line was not drawn since the last prompt (it was typed mid-turn or
    /// the prompt was just printed): the next draw starts fresh.
    pub fn forget_screen(&mut self) {
        self.shown = None;
        self.box_at = None;
    }

    /// Rows from the drawn box's top row down to the cursor.
    pub fn box_row(&self) -> usize {
        self.box_at.as_ref().map_or(0, |(above, _, _)| above.len())
    }

    /// The ghost text shows: there is some, and the cursor is at the end.
    pub fn shows_ghost(&self) -> bool {
        !self.ghost.0.is_empty() && self.cursor == self.line.len()
    }

    pub fn is_empty(&self) -> bool {
        self.line.is_empty()
    }

    pub fn text(&self) -> String {
        self.line.iter().collect()
    }

    pub fn draw(&mut self, out: &mut impl Write) -> io::Result<()> {
        if let Some(column) = self.shown.filter(|column| *column > 0) {
            write!(out, "\x1b[{column}D")?;
        }
        let line: String = self.line.iter().collect();
        write!(out, "{line}\x1b[K")?;
        let back = self.line.len() - self.cursor;
        if back > 0 {
            write!(out, "\x1b[{back}D")?;
        }
        self.shown = Some(self.cursor);
        out.flush()
    }

    /// Redraw the whole box from its top row: `top`, then the prompt and the
    /// line wrapped at `width` (and at its newlines), then `bottom`; the cursor
    /// ends at its place in the line. Every move is relative, so scrolling at
    /// the screen bottom is fine. `mark` styles the line's start.
    pub fn draw_box(
        &mut self,
        out: &mut impl Write,
        top: &str,
        prompt: &str,
        prompt_cols: usize,
        width: usize,
        bottom: &str,
    ) -> io::Result<()> {
        let mark = self.mark;
        let width = width.max(prompt_cols + 1);
        if let Some((above, column, drawn)) = &self.box_at {
            // After a shrink the terminal reflows each row above the cursor
            // onto several. ponytail: assumes it reflows (most do; xterm
            // truncates instead, and this then erases a few rows too many).
            let up: usize = if width < *drawn {
                let rows = |cells: usize| cells.div_ceil(width).max(1);
                above.iter().map(|cells| rows(*cells)).sum::<usize>() + column / width
            } else {
                above.len()
            };
            if up > 0 {
                write!(out, "\x1b[{up}A")?;
            }
        }
        write!(out, "\r\x1b[J{top}\n{prompt}")?;
        // Cells used by each finished row, starting with the rows of `top`.
        let mut rows = vec![width; top.matches('\n').count() + 1];
        let mut column = prompt_cols;
        let mut at = None;
        for (index, c) in self.line.iter().enumerate() {
            if column == width {
                writeln!(out)?;
                rows.push(column);
                column = 0;
            }
            if index == self.cursor {
                at = Some((rows.len(), column));
            }
            if index == 0 && mark.0 > 0 {
                write!(out, "{}", mark.1)?;
            }
            if *c == '\n' {
                writeln!(out)?;
                rows.push(column);
                column = 0;
            } else {
                // A tab (pasted) takes one cell like any character.
                write!(out, "{}", if *c == '\t' { ' ' } else { *c })?;
                column += 1;
            }
            if index + 1 == mark.0 {
                write!(out, "{}", mark.2)?;
            }
        }
        // The end of the line takes a cell too, so a full last row gets one more.
        if column == width {
            writeln!(out)?;
            rows.push(column);
            column = 0;
        }
        let (row, cursor_column) = at.unwrap_or((rows.len(), column));
        if self.shows_ghost() {
            // Only what fits the row: it must not wrap. The cursor goes back
            // by column below, so the ghost never moves it.
            let (text, on, off) = &self.ghost;
            let fits: String = text.chars().take(width - column).collect();
            write!(out, "{on}{fits}{off}")?;
        }
        write!(out, "\n{bottom}")?;
        let last = rows.len() + bottom.matches('\n').count() + 1;
        write!(out, "\x1b[{}A\r", last - row)?;
        if cursor_column > 0 {
            write!(out, "\x1b[{cursor_column}C")?;
        }
        rows.truncate(row);
        self.box_at = Some((rows, cursor_column, width));
        out.flush()
    }
}

/// Read blocking terminal input without making Tokio wait for stdin at shutdown.
/// The detached thread exits on EOF, an input error, or a closed receiver. If it
/// is blocked reading stdin, process exit (rather than runtime shutdown) ends it.
pub fn spawn_input<R: BufRead + Send + 'static>(
    mut reader: R,
) -> io::Result<Receiver<io::Result<Input>>> {
    let (sender, receiver) = mpsc::channel(1);
    std::thread::Builder::new()
        .name("terminal-input".into())
        .spawn(move || {
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if line.ends_with('\n') {
                            line.pop();
                            if line.ends_with('\r') {
                                line.pop();
                            }
                        }
                        if sender.blocking_send(Ok(Input::Line(line))).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sender.blocking_send(Err(error));
                        break;
                    }
                }
            }
        })?;
    Ok(receiver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{Cursor, Read};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    #[tokio::test]
    async fn input_preserves_spaces_and_strips_crlf_or_lf() {
        let mut input = spawn_input(Cursor::new(b"  hello  \r\nworld\n\n".to_vec())).unwrap();
        assert_eq!(
            input.recv().await.unwrap().unwrap(),
            Input::from("  hello  ")
        );
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("world"));
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from(""));
        assert!(input.recv().await.is_none());
    }

    #[tokio::test]
    async fn input_delivers_final_line_without_newline() {
        let mut input = spawn_input(Cursor::new(b"last line".to_vec())).unwrap();
        assert_eq!(
            input.recv().await.unwrap().unwrap(),
            Input::from("last line")
        );
        assert!(input.recv().await.is_none());
    }

    struct BrokenReader(Arc<AtomicUsize>);

    impl Read for BrokenReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            unreachable!()
        }
    }

    impl BufRead for BrokenReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("input failed"))
        }

        fn consume(&mut self, _: usize) {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn input_sends_one_error_then_closes() {
        let reads = Arc::new(AtomicUsize::new(0));
        let mut input = spawn_input(BrokenReader(reads.clone())).unwrap();
        assert_eq!(
            input.recv().await.unwrap().unwrap_err().to_string(),
            "input failed"
        );
        assert!(input.recv().await.is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    struct ObservedReader {
        data: Cursor<Vec<u8>>,
        reads: std::sync::mpsc::Sender<()>,
    }

    impl Read for ObservedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.data.read(buffer)
        }
    }

    impl BufRead for ObservedReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            self.data.fill_buf()
        }

        fn consume(&mut self, amount: usize) {
            self.data.consume(amount);
        }

        fn read_line(&mut self, line: &mut String) -> io::Result<usize> {
            let result = self.data.read_line(line);
            let _ = self.reads.send(());
            result
        }
    }

    #[tokio::test]
    async fn input_queue_has_one_slot_and_applies_backpressure() {
        let (reads, observed) = std::sync::mpsc::channel();
        let mut input = spawn_input(ObservedReader {
            data: Cursor::new(b"first\nsecond\nthird\n".to_vec()),
            reads,
        })
        .unwrap();
        assert_eq!(input.max_capacity(), 1);
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        // One queued line and one local line blocked in blocking_send: no third read.
        assert!(matches!(
            observed.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("first"));
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("second"));
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("third"));
        assert!(input.recv().await.is_none());
    }

    fn inputs(bytes: &[u8]) -> Vec<Input> {
        let bytes = RefCell::new(bytes.iter().copied());
        let byte = || Ok(bytes.borrow_mut().next());
        let mut inputs = Vec::new();
        // In a test every byte is already "pending", except after the last one.
        let pending = || bytes.borrow().len() > 0;
        while let Some(input) = decode(&byte, &pending).unwrap() {
            inputs.extend(input);
        }
        inputs
    }

    fn keys(bytes: &[u8]) -> Vec<Key> {
        inputs(bytes)
            .into_iter()
            .map(|input| match input {
                Input::Key(key) => key,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_bracketed_paste_is_one_input_with_its_newlines_and_no_escapes() {
        // The decoder reads a byte at a time, so a paste split across reads
        // decodes the same as one read.
        assert_eq!(
            inputs(b"x\x1b[200~a\r\nb\rc\n\td\x1b[31m\x07e\x1b[201~\r"),
            [
                Input::Key(Key::Char('x')),
                Input::Paste("a\nb\nc\n\td[31me".into()),
                Input::Key(Key::Enter),
            ]
        );
        // Cut off before its end marker: end of input, nothing half-pasted.
        assert_eq!(inputs(b"\x1b[200~abc"), []);
        let mut editor = Editor::default();
        typed(&mut editor, "<>");
        editor.key(Key::Left);
        editor.paste("a\nb\nc");
        let mut screen = Vec::new();
        editor.draw_box(&mut screen, "T", "> ", 2, 80, "B").unwrap();
        assert_eq!(
            String::from_utf8(screen).unwrap(),
            "\r\x1b[JT\n> <a\nb\nc>\nB\x1b[1A\r\x1b[1C"
        );
        let Edit::Submit(line) = editor.key(Key::Enter) else {
            panic!()
        };
        assert_eq!(line, "<a\nb\nc>");
    }

    #[test]
    fn decodes_keys_sequences_utf8_and_a_lone_esc() {
        assert_eq!(
            keys("aé\x1b[A\x1b[3~\x1bOH\x7f\r\x04\x15\x01\t\x1b".as_bytes()),
            [
                Key::Char('a'),
                Key::Char('é'),
                Key::Up,
                Key::Delete,
                Key::Home,
                Key::Backspace,
                Key::Enter,
                Key::Eof,
                Key::Clear,
                Key::Home,
                Key::Tab,
                Key::Esc,
            ]
        );
        // Other control bytes, Alt+key and unknown sequences are dropped.
        assert_eq!(keys(b"\x0b\x1bx\x1b[99Zb"), [Key::Char('b')]);
    }

    fn typed(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            editor.key(Key::Char(c));
        }
    }

    #[test]
    fn edits_mid_line_and_recalls_history_keeping_the_draft() {
        let mut editor = Editor::default();
        typed(&mut editor, "helo");
        editor.key(Key::Left);
        typed(&mut editor, "l");
        editor.key(Key::Home);
        editor.key(Key::Delete);
        typed(&mut editor, "H");
        let Edit::Submit(line) = editor.key(Key::Enter) else {
            panic!()
        };
        assert_eq!(line, "Hello");
        editor.remember(&line);
        editor.remember("second");
        typed(&mut editor, "draft");
        editor.key(Key::Up);
        editor.key(Key::Up);
        editor.key(Key::Up);
        let mut screen = Vec::new();
        editor.draw(&mut screen).unwrap();
        assert_eq!(screen, b"Hello\x1b[K");
        editor.key(Key::Down);
        editor.key(Key::Down);
        editor.key(Key::Left);
        screen.clear();
        editor.draw(&mut screen).unwrap();
        // Back to column 0 from the last draw, redraw, then step left once.
        assert_eq!(screen, b"\x1b[5Ddraft\x1b[K\x1b[1D");
        assert!(matches!(editor.key(Key::Eof), Edit::Continue));
        editor.key(Key::Clear);
        assert!(matches!(editor.key(Key::Eof), Edit::Eof));
        assert!(matches!(editor.key(Key::Esc), Edit::Esc));
    }

    #[test]
    fn ctrl_c_clears_the_line_and_only_a_second_one_in_a_row_exits() {
        let mut editor = Editor::default();
        typed(&mut editor, "draft");
        assert!(!editor.interrupt());
        assert!(editor.is_empty() && editor.leaving());
        // A key in between starts over, even on an empty line.
        editor.key(Key::Backspace);
        assert!(!editor.leaving());
        assert!(!editor.interrupt());
        assert!(editor.interrupt());
    }

    #[test]
    fn box_wraps_the_line_and_puts_the_cursor_back() {
        let mut editor = Editor::default();
        typed(&mut editor, "abcdefgh");
        editor.key(Key::Left);
        let mut screen = Vec::new();
        // Width 5 with a 2-column prompt: "> abc", "defgh", then the end cell.
        editor.draw_box(&mut screen, "T", "> ", 2, 5, "B").unwrap();
        assert_eq!(
            String::from_utf8(screen).unwrap(),
            "\r\x1b[JT\n> abc\ndefgh\n\nB\x1b[2A\r\x1b[4C"
        );
        assert_eq!(editor.box_row(), 2);
        // The next draw starts by going back up to the top row.
        let mut screen = Vec::new();
        editor.draw_box(&mut screen, "T", "> ", 2, 80, "B").unwrap();
        assert!(screen.starts_with(b"\x1b[2A\r\x1b[JT\n> abcdefgh\nB\x1b[1A\r\x1b[9C"));
        assert_eq!(editor.box_row(), 1);
        // Shrunk from 80 to 4 columns: rows above were reflowed 20-fold, and
        // the cursor's own row (column 9) onto three.
        let mut screen = Vec::new();
        editor.draw_box(&mut screen, "T", "> ", 2, 4, "B").unwrap();
        assert!(screen.starts_with(b"\x1b[22A\r"));
    }

    #[test]
    fn box_styles_only_the_marked_start_of_the_line() {
        let mut editor = Editor::default();
        typed(&mut editor, "/ab cd");
        let mut screen = Vec::new();
        editor.mark = (3, "<", ">");
        editor.draw_box(&mut screen, "T", "> ", 2, 80, "B").unwrap();
        assert_eq!(
            String::from_utf8(screen).unwrap(),
            "\r\x1b[JT\n> </ab> cd\nB\x1b[1A\r\x1b[8C"
        );
    }

    #[test]
    fn ghost_text_shows_after_the_line_only_at_its_end_and_never_moves_the_cursor() {
        let mut editor = Editor::default();
        typed(&mut editor, "/mo");
        editor.ghost = ("del".into(), "<", ">");
        let mut screen = Vec::new();
        editor.draw_box(&mut screen, "T", "> ", 2, 80, "B").unwrap();
        assert_eq!(
            String::from_utf8(screen).unwrap(),
            "\r\x1b[JT\n> /mo<del>\nB\x1b[1A\r\x1b[5C"
        );
        // Cut to what fits the row.
        let mut screen = Vec::new();
        editor.draw_box(&mut screen, "T", "> ", 2, 6, "B").unwrap();
        assert!(String::from_utf8(screen).unwrap().contains("> /mo<d>\n"));
        editor.key(Key::Left);
        assert!(!editor.shows_ghost());
        let mut screen = Vec::new();
        editor.draw_box(&mut screen, "T", "> ", 2, 80, "B").unwrap();
        assert!(!String::from_utf8(screen).unwrap().contains("del"));
        editor.key(Key::End);
        let Edit::Submit(line) = editor.key(Key::Enter) else {
            panic!()
        };
        assert_eq!(line, "/mo");
    }

    #[test]
    fn newlines_break_rows_and_backslash_enter_or_modified_enter_make_them() {
        let mut editor = Editor::default();
        typed(&mut editor, "ab\\");
        assert!(matches!(editor.key(Key::Enter), Edit::Continue));
        typed(&mut editor, "c");
        editor.key(Key::Newline);
        let mut screen = Vec::new();
        editor.draw_box(&mut screen, "T", "> ", 2, 80, "B").unwrap();
        // Three text rows; the cursor sits at the start of the empty last one.
        assert_eq!(
            String::from_utf8(screen).unwrap(),
            "\r\x1b[JT\n> ab\nc\n\nB\x1b[1A\r"
        );
        assert_eq!(editor.box_row(), 3);
        let Edit::Submit(line) = editor.key(Key::Enter) else {
            panic!()
        };
        assert_eq!(line, "ab\nc\n");
        for sequence in [&b"\x1b[13;2u"[..], b"\x1b[27;2;13~", b"\x1b\r"] {
            assert_eq!(keys(sequence), [Key::Newline]);
        }
        assert_eq!(keys(b"\x1b[13;1u"), []);
        // #146: Ctrl+Enter (either encoding) and Ctrl-G steer.
        for sequence in [&b"\x1b[13;5u"[..], b"\x1b[27;5;13~", b"\x07"] {
            assert_eq!(keys(sequence), [Key::Steer]);
        }
    }
}
