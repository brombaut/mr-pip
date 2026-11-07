//! Line editing for an interactive terminal (#39). The terminal goes into raw
//! mode (no line buffering or echo), a thread decodes keystrokes, and the chat
//! loop edits and draws the line itself, so it always knows what is typed and
//! can react to Esc mid-turn (#40). Signals stay on: Ctrl-C is still SIGINT.
use rustix::termios::{self, LocalModes, OptionalActions, SpecialCodeIndex, Termios};
use std::io::{self, BufRead, Write};
use std::os::fd::AsFd;
use tokio::sync::mpsc::{self, Receiver};

/// What the input thread delivers: whole lines (pipes, tests) or keystrokes (a terminal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Line(String),
    Key(Key),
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
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    /// Ctrl-U: clear the line.
    Clear,
    /// Ctrl-D: end of input when the line is empty.
    Eof,
    Esc,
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
        Ok(Self(original))
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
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
                    Ok(Some(Some(key))) => Ok(Input::Key(key)),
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
) -> io::Result<Option<Option<Key>>> {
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
        0x1b if !pending() => Key::Esc,
        0x1b => {
            let Some(kind) = byte()? else { return Ok(None) };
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
                _ => return Ok(Some(None)),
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
    Ok(Some(Some(key)))
}

pub enum Edit {
    Continue,
    Submit(String),
    Eof,
    Esc,
}

/// One editable line plus history. Draws relative to where the line starts on
/// screen, so it works after any prompt.
/// ponytail: one char = one column and no wrapping; wide characters or a line
/// longer than the terminal redraw wrongly until submitted.
#[derive(Default)]
pub struct Editor {
    line: Vec<char>,
    cursor: usize,
    /// Cursor column on screen, relative to the line start; `None` if not drawn.
    shown: Option<usize>,
    history: Vec<String>,
    recall: Option<usize>,
    draft: Vec<char>,
}

impl Editor {
    pub fn key(&mut self, key: Key) -> Edit {
        match key {
            Key::Char(c) => {
                self.line.insert(self.cursor, c);
                self.cursor += 1;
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
            Key::Enter => {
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
    }

    pub fn is_empty(&self) -> bool {
        self.line.is_empty()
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

    fn keys(bytes: &[u8]) -> Vec<Key> {
        let bytes = RefCell::new(bytes.iter().copied());
        let byte = || Ok(bytes.borrow_mut().next());
        let mut keys = Vec::new();
        // In a test every byte is already "pending", except after the last one.
        let pending = || bytes.borrow().len() > 0;
        while let Some(key) = decode(&byte, &pending).unwrap() {
            keys.extend(key);
        }
        keys
    }

    #[test]
    fn decodes_keys_sequences_utf8_and_a_lone_esc() {
        assert_eq!(
            keys("aé\x1b[A\x1b[3~\x1bOH\x7f\r\x04\x15\x01\x1b".as_bytes()),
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
                Key::Esc,
            ]
        );
        // Other control bytes, Alt+key and unknown sequences are dropped.
        assert_eq!(keys(b"\x07\x1bx\x1b[99Zb"), [Key::Char('b')]);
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
}
