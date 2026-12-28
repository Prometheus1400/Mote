//! The built program in a pseudo terminal, with a screen that a test can read.
//!
//! The screen knows the sequences that Mote writes. Any other one fails the
//! test, so a new sequence is added here on purpose and never guessed.

use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthChar;

use crate::fixture_provider::{FixtureProvider, SELECT};

const LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, PartialEq)]
struct Cell {
    /// Empty for the second half of a wide letter.
    text: String,
    /// Drawn with a colour or another attribute.
    styled: bool,
}

const BLANK: Cell = Cell {
    text: String::new(),
    styled: false,
};

#[derive(Clone, Default)]
struct Row {
    cells: Vec<Cell>,
    /// The next row continues this one, because the terminal broke the line.
    broken: bool,
}

#[derive(Clone, Default)]
pub struct Screen {
    width: usize,
    rows: Vec<Row>,
    /// Rows that scrolled off the top, oldest first.
    scrolled: Vec<String>,
    row: usize,
    column: usize,
    /// The colours and attributes that are set, by the code that resets each.
    pen: BTreeSet<u16>,
    /// Private modes that are on, such as 2004 for bracketed paste.
    modes: Vec<u16>,
    /// Keyboard protocol levels that were pushed and not popped.
    keyboard: usize,
    pub unknown: Vec<String>,
    /// What came after the last complete sequence.
    rest: Vec<u8>,
    /// Answers the program waits for.
    answers: Vec<u8>,
}

impl Screen {
    pub fn new(width: usize, height: usize) -> Screen {
        Screen {
            width,
            rows: vec![Row::new(width); height],
            ..Screen::default()
        }
    }

    /// The rows on screen, without trailing spaces and empty rows at the end.
    pub fn text(&self) -> String {
        let rows: Vec<String> = self.rows.iter().map(Row::text).collect();
        rows.join("\n").trim_end().to_string()
    }

    /// Everything the user can scroll to, then the screen.
    pub fn all(&self) -> String {
        let mut rows = self.scrolled.clone();
        rows.push(self.text());
        rows.join("\n")
    }

    /// The terminal's own modes that a program must reset when it ends.
    pub fn left_on(&self) -> Vec<String> {
        let mut left: Vec<String> = self.modes.iter().map(|mode| format!("?{mode}")).collect();
        left.extend((self.keyboard > 0).then(|| "keyboard protocol".to_string()));
        left
    }

    /// What most terminals do: a line that no longer fits is broken, one that
    /// fits again is joined, and the cursor stays with its text. Mote counts
    /// on this when it clears its live rows after a resize.
    pub fn resize(&mut self, width: usize, height: usize) {
        let mut rows: Vec<Row> = Vec::new();
        let mut cursor = (0, 0);
        let mut line: Vec<Cell> = Vec::new();
        let mut at = None;
        for (index, row) in std::mem::take(&mut self.rows).into_iter().enumerate() {
            if index == self.row {
                at = Some(line.len() + self.column);
            }
            let end = if row.broken {
                row.cells.len()
            } else {
                row.used()
            };
            line.extend_from_slice(&row.cells[..end]);
            if row.broken {
                continue;
            }
            if let Some(at) = at.take() {
                let broken = (at / width).min(line.len().saturating_sub(1) / width);
                cursor = (rows.len() + broken, at - broken * width);
            }
            let parts = line.len().div_ceil(width).max(1);
            for part in 0..parts {
                let end = line.len().min((part + 1) * width);
                let mut cells = line[part * width..end].to_vec();
                cells.resize(width, BLANK);
                let broken = part + 1 < parts;
                rows.push(Row { cells, broken });
            }
            line.clear();
        }
        (self.row, self.column) = (cursor.0, cursor.1.min(width - 1));
        self.width = width;
        self.rows = rows;
        while self.rows.len() > height {
            if self.rows.len() - 1 > self.row {
                self.rows.pop();
            } else {
                self.scrolled.push(self.rows.remove(0).text());
                self.row -= 1;
            }
        }
        self.rows.resize(height, Row::new(width));
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.rest.extend_from_slice(bytes);
        let bytes = std::mem::take(&mut self.rest);
        let valid = match std::str::from_utf8(&bytes) {
            Ok(_) => bytes.len(),
            Err(error) => error.valid_up_to(),
        };
        let mut text: VecDeque<char> = std::str::from_utf8(&bytes[..valid])
            .unwrap()
            .chars()
            .collect();
        while let Some(length) = complete(&text) {
            let part: String = text.drain(..length).collect();
            self.apply(&part);
        }
        self.rest = text.into_iter().collect::<String>().into_bytes();
        self.rest.extend_from_slice(&bytes[valid..]);
    }

    fn apply(&mut self, part: &str) {
        match part {
            "\r" => self.column = 0,
            "\n" => self.line_feed(),
            "\x08" => self.column = self.column.saturating_sub(1),
            "\x07" => {}
            _ if part.starts_with("\x1b[") => self.control(&part[2..]),
            // Titles, notifications and colour changes draw nothing.
            _ if part.starts_with("\x1b]") => {}
            _ if part.starts_with('\x1b') => self.unknown.push(format!("{part:?}")),
            _ => self.print(part.chars().next().unwrap()),
        }
    }

    fn line_feed(&mut self) {
        if self.row + 1 < self.rows.len() {
            self.row += 1;
        } else {
            self.scrolled.push(self.rows.remove(0).text());
            self.rows.push(Row::new(self.width));
        }
    }

    fn print(&mut self, letter: char) {
        let width = letter.width().unwrap_or(0);
        if width == 0 {
            // Part of the letter before it.
            let before = self.column.saturating_sub(1);
            self.rows[self.row].cells[before].text.push(letter);
            return;
        }
        if self.column + width > self.width {
            self.rows[self.row].broken = true;
            self.column = 0;
            self.line_feed();
        }
        let styled = !self.pen.is_empty();
        let cells = &mut self.rows[self.row].cells;
        for part in 0..width {
            let text = if part == 0 {
                letter.into()
            } else {
                String::new()
            };
            // Not blank, though it has no text of its own.
            let styled = styled || part > 0;
            cells[self.column + part] = Cell { text, styled };
        }
        self.column += width;
    }

    /// Follow which attributes are set. What they look like is for the tests
    /// of the writer.
    fn style(&mut self, given: &str) {
        let mut codes = given
            .split([';', ':'])
            .map(|code| code.parse().unwrap_or(0));
        while let Some(code) = codes.next() {
            let reset = match code {
                0 => {
                    self.pen.clear();
                    continue;
                }
                1 | 2 => 22,
                3..=9 => 20 + code,
                30..=38 | 90..=97 => 39,
                40..=48 | 100..=107 => 49,
                22..=29 | 39 | 49 => {
                    self.pen.remove(&code);
                    continue;
                }
                _ => {
                    self.unknown.push(format!("ESC [ {given} m"));
                    return;
                }
            };
            self.pen.insert(reset);
            // An indexed colour has one more number, a direct one three.
            if matches!(code, 38 | 48) {
                let more = if codes.next() == Some(5) { 1 } else { 3 };
                codes.by_ref().take(more).for_each(drop);
            }
        }
    }

    fn control(&mut self, part: &str) {
        let last = part.chars().last().unwrap();
        let given = &part[..part.len() - 1];
        let number = |index: usize, default: usize| {
            let part = given.split(';').nth(index);
            part.and_then(|part| part.parse().ok()).unwrap_or(default)
        };
        let (row, column) = (self.row, self.column.min(self.width - 1));
        match last {
            'm' if !given.starts_with('>') => self.style(given),
            'A' => self.row = row.saturating_sub(number(0, 1)),
            'B' => self.row = (row + number(0, 1)).min(self.rows.len() - 1),
            'C' => self.column = (column + number(0, 1)).min(self.width - 1),
            'D' => self.column = column.saturating_sub(number(0, 1)),
            'G' => self.column = (number(0, 1) - 1).min(self.width - 1),
            'H' => {
                self.row = (number(0, 1) - 1).min(self.rows.len() - 1);
                self.column = (number(1, 1) - 1).min(self.width - 1);
            }
            'J' if given == "3" => self.scrolled.clear(),
            'J' => {
                let blank = match number(0, 0) {
                    0 => {
                        self.rows[row].clear(column);
                        row + 1..self.rows.len()
                    }
                    _ => 0..self.rows.len(),
                };
                self.rows[blank].fill(Row::new(self.width));
            }
            'K' => match number(0, 0) {
                0 => self.rows[row].clear(column),
                _ => self.rows[row].clear(0),
            },
            // All rows scroll. Mote sets no smaller region.
            'r' if given.is_empty() => {}
            'n' if given == "6" => {
                let answer = format!("\x1b[{};{}R", row + 1, column + 1);
                self.answers.extend(answer.bytes());
            }
            // What the terminal is. Without an answer Mote assumes nothing.
            'c' | 'q' => {}
            // How Shift+Enter arrives, and the shape of the cursor.
            'm' => {}
            'u' if given.starts_with('>') => self.keyboard += 1,
            'u' if given.starts_with('<') => self.keyboard = self.keyboard.saturating_sub(1),
            'u' if given.starts_with('?') => {}
            'h' | 'l' if given.starts_with('?') => {
                for mode in given[1..].split(';').filter_map(|mode| mode.parse().ok()) {
                    self.modes.retain(|known| *known != mode);
                    // The cursor (25) is on at first. The others are off.
                    if (last == 'h') != (mode == 25) {
                        self.modes.push(mode);
                    }
                }
            }
            _ => self.unknown.push(format!("ESC [ {part}")),
        }
    }
}

impl Row {
    fn new(width: usize) -> Row {
        Row {
            cells: vec![BLANK; width],
            broken: false,
        }
    }

    /// How many cells were drawn. Plain blanks at the end were not.
    fn used(&self) -> usize {
        let drawn = |cell: &Cell| cell.styled || !cell.text.trim().is_empty();
        self.cells.iter().rposition(drawn).map_or(0, |at| at + 1)
    }

    fn clear(&mut self, from: usize) {
        self.cells[from..].fill(BLANK);
        self.broken = false;
    }

    fn text(&self) -> String {
        let text = |cell: &Cell| {
            if *cell == BLANK {
                " ".into()
            } else {
                cell.text.clone()
            }
        };
        let text: String = self.cells.iter().map(text).collect();
        text.trim_end().to_string()
    }
}

/// How many characters the first letter or whole sequence has.
fn complete(text: &VecDeque<char>) -> Option<usize> {
    if *text.front()? != '\x1b' {
        return Some(1);
    }
    let end = |from: usize, last: fn(char) -> bool| {
        let mut rest = text.iter().skip(from);
        rest.position(|letter| last(*letter))
            .map(|at| from + at + 1)
    };
    match text.get(1)? {
        '[' => end(2, |letter| ('@'..='~').contains(&letter)),
        // Up to a bell or `ESC \`.
        ']' | 'P' | '_' => end(2, |letter| letter == '\x07' || letter == '\\'),
        _ => Some(2),
    }
}

/// A row that says whether a turn runs, which decides what Ctrl+C and Enter do.
/// An answer is on screen a little before its turn is over.
const TURNS: &str = r#"{ name = "test.turns", setup = function()
    mote.ui.register_view({ id = "turns", data = { "turn" }, render = function(ctx)
        return { text = ctx.data.turn.active and "[a turn runs]" or "[idle]" }
    end })
end }"#;

/// Mote with the model of `provider`, these `plugins` of this repository and
/// nothing of the user: no credentials or sessions. All it writes is in `root`.
pub fn program(root: &Path, provider: &FixtureProvider, plugins: &str, args: &[&str]) -> Command {
    let home = root.join("home");
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    provider.connect(&home.join("cfg"));
    let folder = env!("CARGO_MANIFEST_DIR");
    let init = format!("return {{ {TURNS}, {{ dir = {folder:?}, plugins = {{ {plugins} }} }} }}");
    std::fs::write(home.join("cfg/mote/init.lua"), init).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mote"));
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "xterm-256color")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .arg("--dir")
        .arg(work)
        .arg("--store")
        .arg(root.join("store"))
        .args(args)
        .args(SELECT);
    command
}

/// The program, its terminal and what it drew.
pub struct Pty {
    child: Child,
    terminal: File,
    screen: Arc<Mutex<Screen>>,
    /// Keys and sizes so far, for the message of a failure.
    input: Mutex<Vec<String>>,
}

impl Pty {
    /// Start `command` as the only program of a new terminal.
    pub fn spawn(mut command: Command, width: u16, height: u16) -> Pty {
        let (terminal, side) = open(width, height);
        let side = || Stdio::from(side.try_clone().unwrap());
        command.stdin(side()).stdout(side()).stderr(side());
        // SAFETY: both calls may be made between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        // Otherwise the terminal never closes on this side.
        drop(command);
        let screen = Arc::new(Mutex::new(Screen::new(width.into(), height.into())));
        let (shared, mut reader) = (Arc::clone(&screen), terminal.try_clone().unwrap());
        std::thread::spawn(move || {
            let mut bytes = [0; 8192];
            // Linux reports an error when the program ends, macOS an empty read.
            while let Ok(read @ 1..) = reader.read(&mut bytes) {
                let mut screen = shared.lock().unwrap();
                screen.feed(&bytes[..read]);
                let answers = std::mem::take(&mut screen.answers);
                let _ = reader.write_all(&answers);
            }
        });
        Pty {
            child,
            terminal,
            screen,
            input: Mutex::new(vec![format!("{width}×{height}")]),
        }
    }

    fn fail(&self, what: &str) -> ! {
        let input = self.input.lock().unwrap().join(" ");
        let screen = self.screen.lock().unwrap().all();
        panic!("{what}\nInput: {input}\nThe terminal:\n{screen}");
    }

    /// Send keys as the bytes a terminal sends for them.
    pub fn write(&self, keys: &str) {
        self.input.lock().unwrap().push(format!("{keys:?}"));
        (&self.terminal).write_all(keys.as_bytes()).unwrap();
    }

    /// Paste text and send it.
    pub fn send(&self, text: &str) {
        self.write(&format!("\x1b[200~{text}\x1b[201~"));
        self.shows(text);
        self.write("\r");
    }

    pub fn resize(&self, width: u16, height: u16) {
        let size = format!("{width}×{height}");
        self.input.lock().unwrap().push(size);
        // The program hears of it after the screen has its new size.
        self.screen
            .lock()
            .unwrap()
            .resize(width.into(), height.into());
        let size = window(width, height);
        // SAFETY: the descriptor is open and `size` outlives the call.
        let done = unsafe { libc::ioctl(self.terminal.as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
        assert_eq!(done, 0);
    }

    pub fn screen(&self) -> Screen {
        let screen = self.screen.lock().unwrap().clone();
        if !screen.unknown.is_empty() {
            self.fail(&format!("the screen does not know {:?}", screen.unknown));
        }
        screen
    }

    /// Wait until no turn runs.
    pub fn idle(&self) -> Screen {
        self.shows("[idle]")
    }

    /// Wait until the screen satisfies `found`.
    pub fn until(&self, what: &str, found: impl Fn(&Screen) -> bool) -> Screen {
        let start = Instant::now();
        loop {
            let screen = self.screen();
            // A terminal shows nothing of an update that is not complete.
            if !screen.modes.contains(&2026) && found(&screen) {
                return screen;
            }
            if start.elapsed() > LIMIT {
                self.fail(&format!("never {what}"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn shows(&self, text: &str) -> Screen {
        self.until(&format!("showed {text:?}"), |screen| {
            screen.text().contains(text)
        })
    }

    pub fn hides(&self, text: &str) -> Screen {
        self.until(&format!("hid {text:?}"), |screen| {
            !screen.text().contains(text)
        })
    }

    /// Ctrl+C ends an idle Mote, with success and the terminal as it was.
    /// Returns all rows it leaves.
    pub fn quit(mut self) -> String {
        self.idle();
        self.write("\x03");
        let (status, screen) = self.ended();
        assert!(status.success(), "{status}: {}", screen.all());
        screen.all()
    }

    /// Wait for the program to end by itself, and for all it wrote.
    pub fn ended(&mut self) -> (ExitStatus, Screen) {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                let screen = self.until("reset the terminal", |screen| screen.left_on().is_empty());
                return (status, screen);
            }
            if start.elapsed() > LIMIT {
                self.fail("the program still runs");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A test that fails leaves no process behind. Mote runs commands in groups of
/// their own, so they have to be found before their parent is gone.
impl Drop for Pty {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let own = self.child.id() as i32;
            let mut tree = vec![own];
            let processes = processes();
            let mut next = 0;
            while let Some(parent) = tree.get(next).copied() {
                let children = processes.iter().filter(|(_, of)| *of == parent);
                tree.extend(children.map(|(pid, _)| *pid));
                next += 1;
            }
            // First Mote, or it goes on when it sees its command end.
            let _ = self.child.kill();
            let _ = self.child.wait();
            for pid in &tree[1..] {
                // SAFETY: a process that was listed a moment ago.
                unsafe { libc::kill(*pid, libc::SIGKILL) };
            }
        }
    }
}

/// Every process with its parent.
fn processes() -> Vec<(i32, i32)> {
    let listed = Command::new("ps").args(["-Ao", "pid=,ppid="]).output();
    let listed = listed.map_or(Vec::new(), |output| output.stdout);
    let numbers = |line: &str| {
        let mut numbers = line.split_whitespace().map(str::parse);
        Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
    };
    let listed = String::from_utf8_lossy(&listed);
    listed.lines().filter_map(numbers).collect()
}

fn window(width: u16, height: u16) -> libc::winsize {
    libc::winsize {
        ws_row: height,
        ws_col: width,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Both sides of a new terminal. No other program inherits them.
fn open(width: u16, height: u16) -> (File, OwnedFd) {
    let (mut terminal, mut side) = (0, 0);
    let mut size = window(width, height);
    // SAFETY: the pointers are valid for the call, and both descriptors are
    // new and owned here once it succeeds.
    unsafe {
        let none = std::ptr::null_mut();
        let done = libc::openpty(&mut terminal, &mut side, none, none as _, &mut size);
        assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
        for fd in [terminal, side] {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        (File::from_raw_fd(terminal), OwnedFd::from_raw_fd(side))
    }
}
