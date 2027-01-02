//! Bounded persistent tracing for the `mote` binary.
//!
//! Events are formatted by `tracing-subscriber` and handed to one background
//! worker through a bounded queue. Only the application's own `mote` targets
//! are ever written, regardless of `RUST_LOG`, and filtering accepts only
//! target and level directives. The worker coordinates through one lock file
//! and keeps at most five files of at most 5 MiB under `<data>/logs`.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::level_filters::LevelFilter;
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt;
use tracing_subscriber::fmt::format::{
    Format, FormatEvent, FormatFields, Full, Writer as FmtWriter,
};
use tracing_subscriber::fmt::time::{FormatTime, SystemTime};
use tracing_subscriber::fmt::{FmtContext, MakeWriter};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;

use crate::paths::AppPaths;

/// Number of log files kept, including the active one.
pub const LOG_FILES: usize = 5;
/// Largest size of one log file in bytes.
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Largest formatted event in bytes, including truncation marker and newline.
pub const MAX_EVENT_BYTES: usize = 16 * 1024;
/// Number of formatted events waiting for the writer.
pub const QUEUE_CAPACITY: usize = 128;

const LOG_DIR: &str = "logs";
const ACTIVE_FILE: &str = "mote.log";
const LOCK_FILE: &str = "mote.lock";
const TRUNCATED: &[u8] = b"...[truncated]\n";
const LOCK_WAIT: Duration = Duration::from_millis(100);
const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);
const WORKER_IDLE: Duration = Duration::from_millis(20);

/// Installed logger. Dropping it drains what is queued, waiting at most
/// briefly for the worker, then detaches a worker that is stuck on disk.
pub struct Logging {
    stop: Arc<AtomicBool>,
    done: Option<Receiver<()>>,
    worker: Option<JoinHandle<()>>,
}

impl Logging {
    fn inert() -> Logging {
        Logging {
            stop: Arc::new(AtomicBool::new(true)),
            done: None,
            worker: None,
        }
    }

    /// Best-effort flush and stop. Never waits longer than the shutdown bound.
    pub fn shutdown(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        self.stop.store(true, Ordering::Release);
        let Some(done) = self.done.take() else {
            self.worker.take();
            return;
        };
        let finished = done.recv_timeout(SHUTDOWN_WAIT).is_ok();
        let completed = finished
            || self
                .worker
                .as_ref()
                .is_some_and(|handle| handle.is_finished());
        if completed {
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        } else {
            // The worker may be blocked in a filesystem call. The process can
            // exit without waiting for it.
            self.worker.take();
        }
    }
}

impl Drop for Logging {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Initialize process tracing once. Failures to open the log directory or to
/// install a second subscriber leave the application running with logging
/// disabled; nothing is written to the terminal.
pub fn init(paths: &AppPaths) -> Logging {
    let spec = std::env::var("RUST_LOG").ok();
    let (subscriber, logging) = start_logger(paths.data.join(LOG_DIR), spec.as_deref());
    match tracing::subscriber::set_global_default(subscriber) {
        Ok(()) => logging,
        Err(_) => {
            logging.shutdown();
            Logging::inert()
        }
    }
}

fn start_logger(
    dir: PathBuf,
    spec: Option<&str>,
) -> (impl Subscriber + Send + Sync + 'static, Logging) {
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(QUEUE_CAPACITY);
    let stop = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(Sink {
        tx,
        stop: Arc::clone(&stop),
    });
    let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
    let worker_stop = Arc::clone(&stop);
    let worker = thread::Builder::new()
        .name("mote-log".into())
        .spawn(move || worker_loop(rx, worker_stop, done_tx, dir))
        .ok();
    let subscriber = build_subscriber(MakeSink(sink), parse_filter(spec));
    let logging = Logging {
        stop,
        done: Some(done_rx),
        worker,
    };
    (subscriber, logging)
}

fn build_subscriber<W>(writer: W, filter: LogFilter) -> impl Subscriber + Send + Sync + 'static
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let event_format = EventFormat {
        targets: filter.events.clone(),
        inner: Format::default().with_timer(ProcessTime).with_ansi(false),
    };
    let layer = fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .log_internal_errors(false)
        .with_span_events(fmt::format::FmtSpan::CLOSE)
        .event_format(event_format);
    tracing_subscriber::registry().with(layer).with(filter)
}

struct ProcessTime;

impl FormatTime for ProcessTime {
    fn format_time(&self, writer: &mut FmtWriter<'_>) -> std::fmt::Result {
        SystemTime.format_time(writer)?;
        write!(writer, " pid={}", std::process::id())
    }
}

struct EventFormat {
    targets: Targets,
    inner: Format<Full, ProcessTime>,
}

impl<S, N> FormatEvent<S, N> for EventFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: FmtWriter<'_>,
        event: &Event<'_>,
    ) -> std::fmt::Result {
        let metadata = event.metadata();
        // This also gates synthesized span-close events, which tracing-subscriber
        // emits directly from the span's metadata without another filter pass.
        if !is_mote_target(metadata.target())
            || !self
                .targets
                .would_enable(metadata.target(), metadata.level())
        {
            return Ok(());
        }
        write!(writer, "event={:?} ", metadata.name())?;
        self.inner.format_event(ctx, writer, event)
    }
}

#[derive(Clone)]
struct LogFilter {
    events: Targets,
    spans: Targets,
}

impl LogFilter {
    fn wants(&self, metadata: &Metadata<'_>) -> bool {
        if !is_mote_target(metadata.target()) {
            return false;
        }
        let targets = if metadata.is_span() {
            &self.spans
        } else {
            &self.events
        };
        targets.would_enable(metadata.target(), metadata.level())
    }
}

impl<S: Subscriber> Layer<S> for LogFilter {
    fn enabled(&self, metadata: &Metadata<'_>, _: Context<'_, S>) -> bool {
        self.wants(metadata)
    }

    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        if self.wants(metadata) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::TRACE)
    }
}

fn is_mote_target(target: &str) -> bool {
    target == "mote" || target.starts_with("mote::")
}

fn default_filter() -> LogFilter {
    LogFilter {
        events: Targets::new().with_target("mote", LevelFilter::WARN),
        // Context spans stay enabled so warning events keep their attribution
        // when debug events themselves are filtered out.
        spans: Targets::new().with_target("mote", LevelFilter::TRACE),
    }
}

/// Parse only target/level directives. Span field selectors, regexes and
/// invalid syntax fall back to the default filter without printing.
fn parse_filter(spec: Option<&str>) -> LogFilter {
    let Some(spec) = spec.map(str::trim).filter(|value| !value.is_empty()) else {
        return default_filter();
    };
    let mut directives = Vec::new();
    for raw in spec.split(',') {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if part
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '[' | ']' | '{' | '}'))
        {
            return default_filter();
        }
        let mut pieces = part.split('=');
        let first = pieces.next().unwrap_or_default();
        let second = pieces.next();
        if pieces.next().is_some() {
            return default_filter();
        }
        let directive = match second {
            Some(level) => {
                if first.is_empty() || !valid_target(first) || level.is_empty() {
                    return default_filter();
                }
                let Ok(level) = LevelFilter::from_str(level) else {
                    return default_filter();
                };
                (Some(first.to_string()), level)
            }
            None => {
                if first.is_empty() {
                    return default_filter();
                }
                match LevelFilter::from_str(first) {
                    Ok(level) => (None, level),
                    Err(_) if valid_target(first) => (Some(first.to_string()), LevelFilter::TRACE),
                    Err(_) => return default_filter(),
                }
            }
        };
        directives.push(directive);
    }
    if directives.is_empty() {
        return default_filter();
    }
    let mut events = Targets::new();
    let mut any_mote_events = false;
    for (target, level) in directives {
        if level != LevelFilter::OFF && target.as_deref().is_none_or(affects_mote) {
            any_mote_events = true;
        }
        match target {
            Some(target) => events = events.with_target(target, level),
            None => events = events.with_default(level),
        }
    }
    let spans = if any_mote_events {
        // Context spans from every Mote module stay enabled while any Mote
        // event target can be enabled, so target-specific event filters keep
        // parent IDs in warnings and debug records.
        Targets::new().with_target("mote", LevelFilter::TRACE)
    } else {
        Targets::new()
    };
    LogFilter { events, spans }
}

fn valid_target(target: &str) -> bool {
    target
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-' | '.'))
}

fn affects_mote(target: &str) -> bool {
    "mote".starts_with(target) || "mote::".starts_with(target) || target.starts_with("mote::")
}

struct Sink {
    tx: SyncSender<Vec<u8>>,
    stop: Arc<AtomicBool>,
}

impl Sink {
    fn enqueue(&self, bytes: Vec<u8>) {
        if bytes.is_empty() || self.stop.load(Ordering::Acquire) {
            return;
        }
        // Overload drops diagnostic records instead of blocking the caller.
        let _ = self.tx.try_send(bytes);
    }
}

#[derive(Clone)]
struct MakeSink(Arc<Sink>);

impl<'a> MakeWriter<'a> for MakeSink {
    type Writer = EventWriter;

    fn make_writer(&'a self) -> EventWriter {
        EventWriter::new(Arc::clone(&self.0))
    }
}

struct EventWriter {
    sink: Arc<Sink>,
    bytes: Vec<u8>,
    truncated: bool,
}

impl EventWriter {
    fn new(sink: Arc<Sink>) -> EventWriter {
        EventWriter {
            sink,
            bytes: Vec::new(),
            truncated: false,
        }
    }

    fn append(&mut self, data: &[u8]) {
        if data.is_empty() || self.truncated {
            return;
        }
        let max_prefix = MAX_EVENT_BYTES - TRUNCATED.len();
        if self.bytes.len() + data.len() <= MAX_EVENT_BYTES {
            self.bytes.extend_from_slice(data);
            return;
        }
        if self.bytes.len() < max_prefix {
            let room = max_prefix - self.bytes.len();
            let take = room.min(data.len());
            self.bytes.extend_from_slice(&data[..take]);
        }
        self.truncated = true;
    }
}

impl Write for EventWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.append(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EventWriter {
    fn drop(&mut self) {
        if self.bytes.is_empty() && !self.truncated {
            return;
        }
        let bytes = std::mem::take(&mut self.bytes);
        self.sink.enqueue(finish_record(bytes, self.truncated));
    }
}

fn finish_record(mut bytes: Vec<u8>, truncated: bool) -> Vec<u8> {
    let max_prefix = MAX_EVENT_BYTES - TRUNCATED.len();
    if truncated {
        if bytes.len() > max_prefix {
            bytes.truncate(max_prefix);
        }
        if let Err(error) = std::str::from_utf8(&bytes) {
            bytes.truncate(error.valid_up_to());
        }
        bytes.extend_from_slice(TRUNCATED);
        return bytes;
    }
    if bytes.len() > MAX_EVENT_BYTES {
        bytes.truncate(MAX_EVENT_BYTES);
    }
    if !bytes.ends_with(b"\n") {
        if bytes.len() < MAX_EVENT_BYTES {
            bytes.push(b'\n');
        } else {
            bytes.pop();
            while std::str::from_utf8(&bytes).is_err() {
                bytes.pop();
            }
            bytes.push(b'\n');
        }
    }
    bytes
}

fn worker_loop(rx: Receiver<Vec<u8>>, stop: Arc<AtomicBool>, done: SyncSender<()>, dir: PathBuf) {
    const BATCH: usize = QUEUE_CAPACITY;
    loop {
        let first = match rx.recv_timeout(WORKER_IDLE) {
            Ok(record) => record,
            Err(RecvTimeoutError::Timeout) => {
                if stop.load(Ordering::Acquire) {
                    flush_queued(&rx, &dir, BATCH);
                    break;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                flush_queued(&rx, &dir, BATCH);
                break;
            }
        };
        let mut batch = Vec::with_capacity(BATCH);
        batch.push(first);
        while batch.len() < BATCH {
            match rx.try_recv() {
                Ok(record) => batch.push(record),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        let _ = write_batch(&dir, &batch);
        if stop.load(Ordering::Acquire) {
            flush_queued(&rx, &dir, BATCH);
            break;
        }
    }
    let _ = done.send(());
}

fn flush_queued(rx: &Receiver<Vec<u8>>, dir: &Path, max_batch: usize) {
    loop {
        let mut batch = Vec::new();
        while batch.len() < max_batch {
            match rx.try_recv() {
                Ok(record) => batch.push(record),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if batch.is_empty() {
            break;
        }
        let _ = write_batch(dir, &batch);
    }
}

fn write_batch(dir: &Path, records: &[Vec<u8>]) -> io::Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    ensure_log_dir(dir)?;
    let lock = open_lock(dir)?;
    acquire_lock(&lock)?;
    let mut file = open_active(dir)?;
    for record in records {
        let len = file.metadata()?.len();
        if len.saturating_add(record.len() as u64) > MAX_FILE_BYTES {
            if len > 0 && record.len() as u64 <= MAX_FILE_BYTES {
                drop(file);
                rotate(dir)?;
                file = open_active(dir)?;
            } else {
                continue;
            }
        }
        file.write_all(record)?;
    }
    Ok(())
}

fn invalid_log_file() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "log path is not a regular file",
    )
}

fn ensure_log_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(invalid_log_file());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o777 != 0o700 {
                    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn check_regular_file(path: &Path) -> io::Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(invalid_log_file());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o777 != 0o600 {
                    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
                }
            }
            Ok(Some(metadata.len()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn open_private(path: &Path, append: bool) -> io::Result<File> {
    let _ = check_regular_file(path)?;
    let mut options = OpenOptions::new();
    if append {
        options.create(true).append(true);
    } else {
        options.read(true).write(true).create(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid_log_file());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (file.metadata()?.permissions().mode() & 0o777) != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

fn open_lock(dir: &Path) -> io::Result<File> {
    open_private(&dir.join(LOCK_FILE), false)
}

fn open_active(dir: &Path) -> io::Result<File> {
    open_private(&dir.join(ACTIVE_FILE), true)
}

fn acquire_lock(lock: &File) -> io::Result<()> {
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "log lock busy"));
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

fn rotated_path(dir: &Path, index: usize) -> PathBuf {
    dir.join(format!("mote.{index}.log"))
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn rotate_into(from: &Path, to: &Path) -> io::Result<()> {
    match check_regular_file(from)? {
        Some(len) if len > MAX_FILE_BYTES => remove_file_if_present(from),
        Some(_) => match fs::rename(from, to) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
        None => Ok(()),
    }
}

fn rotate(dir: &Path) -> io::Result<()> {
    let oldest = rotated_path(dir, LOG_FILES - 1);
    let _ = check_regular_file(&oldest)?;
    remove_file_if_present(&oldest)?;
    for index in (1..LOG_FILES - 1).rev() {
        rotate_into(&rotated_path(dir, index), &rotated_path(dir, index + 1))?;
    }
    rotate_into(&dir.join(ACTIVE_FILE), &rotated_path(dir, 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const TEST_TARGET: &str = "mote::logging::tests";

    #[derive(Clone)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Capture {
        type Writer = CaptureWriter;

        fn make_writer(&'a self) -> CaptureWriter {
            CaptureWriter(Arc::clone(&self.0))
        }
    }

    fn captured(spec: Option<&str>, emit: impl FnOnce()) -> String {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let subscriber = build_subscriber(Capture(Arc::clone(&buffer)), parse_filter(spec));
        tracing::subscriber::with_default(subscriber, emit);
        let bytes = buffer
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        String::from_utf8(bytes).expect("captured output is UTF-8")
    }

    fn log_files(dir: &Path) -> Vec<(PathBuf, u64)> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.file_name().and_then(|name| name.to_str()) == Some(LOCK_FILE) {
                continue;
            }
            let metadata = fs::metadata(&path).unwrap();
            if metadata.is_file() {
                files.push((path, metadata.len()));
            }
        }
        files.sort();
        files
    }

    #[test]
    fn default_filter_keeps_warning_span_context_and_blocks_dependencies() {
        let output = captured(None, || {
            let outer = tracing::debug_span!(
                target: TEST_TARGET,
                "session",
                session_id = "s-1",
                provider = "openai"
            );
            let _outer = outer.enter();
            let inner = tracing::debug_span!(target: TEST_TARGET, "turn", turn_id = "t-2");
            let _inner = inner.enter();
            tracing::warn!(target: TEST_TARGET, outcome = "failed", "mote warning");
            tracing::info!(target: TEST_TARGET, "mote info hidden");
            tracing::debug!(target: TEST_TARGET, "mote debug hidden");
            tracing::warn!(target: "rmcp::client", "dependency warning hidden");
            tracing::warn!(target: "genai::provider", "dependency body hidden");
        });
        assert!(output.contains("pid="), "{output}");
        assert!(output.contains("WARN"), "{output}");
        assert!(
            output.contains("session{session_id=\"s-1\" provider=\"openai\"}"),
            "{output}"
        );
        assert!(output.contains("turn{turn_id=\"t-2\"}"), "{output}");
        assert!(output.contains("mote warning"), "{output}");
        assert!(output.contains("outcome=\"failed\""), "{output}");
        assert!(!output.contains("mote info hidden"), "{output}");
        assert!(!output.contains("mote debug hidden"), "{output}");
        assert!(!output.contains("dependency warning hidden"), "{output}");
        assert!(!output.contains("dependency body hidden"), "{output}");
        assert!(!output.contains("time.busy"), "{output}");
    }

    #[test]
    fn debug_filter_adds_events_span_close_timings_and_still_blocks_dependencies() {
        let output = captured(Some("mote=debug,rmcp=trace"), || {
            let span = tracing::debug_span!(target: TEST_TARGET, "call", call_id = "c-1");
            let _entered = span.enter();
            tracing::debug!(target: TEST_TARGET, attempt = 1, "debug event");
            tracing::warn!(target: "rmcp::client", "dependency warning hidden");
        });
        assert!(output.contains("debug event"), "{output}");
        assert!(output.contains("attempt=1"), "{output}");
        assert!(output.contains("call{call_id=\"c-1\"}"), "{output}");
        assert!(output.contains("time.busy="), "{output}");
        assert!(output.contains("time.idle="), "{output}");
        assert!(output.contains("close time.busy="), "{output}");
        assert!(!output.contains("dependency warning hidden"), "{output}");
    }

    #[test]
    fn named_lifecycle_events_remain_distinct_in_files() {
        let output = captured(Some("mote=debug"), || {
            tracing::debug!(name: "save.confirmed", target: TEST_TARGET, pos = 7);
            tracing::debug!(name: "turn.completed", target: TEST_TARGET, pos = 7);
        });
        let lines: Vec<_> = output.lines().collect();
        assert_eq!(lines.len(), 2, "{output}");
        assert!(lines[0].contains("event=\"save.confirmed\""), "{output}");
        assert!(lines[1].contains("event=\"turn.completed\""), "{output}");
        assert!(lines.iter().all(|line| line.contains("pos=7")), "{output}");
    }

    #[test]
    fn target_specific_filter_keeps_all_mote_context_spans() {
        let output = captured(Some("mote::providers=debug"), || {
            let session = tracing::debug_span!(
                target: "mote::session",
                "session",
                session_id = "s-1"
            );
            let _session = session.enter();
            let turn = tracing::debug_span!(target: "mote::session", "turn", turn_id = "t-2");
            let _turn = turn.enter();
            let step = tracing::debug_span!(target: "mote::agent_loop", "step", step = 3);
            let _step = step.enter();
            tracing::warn!(
                target: "mote::providers",
                provider = "openai",
                connection = "api",
                model = "m-1",
                http_status = 500,
                outcome = "failed",
                "provider warning"
            );
            tracing::debug!(
                target: "mote::providers",
                attempt = 1,
                "provider debug"
            );
            tracing::debug!(target: "mote::session", "session debug hidden");
            tracing::info!(target: "mote::agent_loop", "step info hidden");
            tracing::warn!(target: "rmcp::client", "dependency hidden");
        });
        assert!(
            output.contains(
                "session{session_id=\"s-1\"}:turn{turn_id=\"t-2\"}:step{step=3}: mote::providers:"
            ),
            "{output}"
        );
        assert!(output.contains("provider warning"), "{output}");
        assert!(output.contains("provider debug"), "{output}");
        assert!(output.contains("http_status=500"), "{output}");
        assert!(output.contains("outcome=\"failed\""), "{output}");
        assert!(!output.contains("session debug hidden"), "{output}");
        assert!(!output.contains("step info hidden"), "{output}");
        assert!(!output.contains("dependency hidden"), "{output}");
        assert!(!output.contains("close time.busy="), "{output}");
    }

    #[test]
    fn off_filters_disable_mote_events_and_spans() {
        for spec in ["off", "mote=off", "rmcp=trace"] {
            let output = captured(Some(spec), || {
                let span =
                    tracing::debug_span!(target: "mote::session", "session", session_id = "s");
                let _entered = span.enter();
                tracing::warn!(target: "mote::providers", "mote warning hidden");
            });
            assert!(output.is_empty(), "{spec}: {output}");
        }
    }

    #[test]
    fn trace_filter_only_allows_mote_targets() {
        let output = captured(Some("trace"), || {
            tracing::trace!(target: TEST_TARGET, "mote trace");
            tracing::trace!(target: "mote_extra::dependency", "similar target hidden");
            tracing::trace!(target: "hyper::proto", "dependency trace hidden");
            tracing::warn!(target: "reqwest", "dependency warn hidden");
        });
        assert!(output.contains("mote trace"), "{output}");
        assert!(!output.contains("similar target hidden"), "{output}");
        assert!(!output.contains("dependency trace hidden"), "{output}");
        assert!(!output.contains("dependency warn hidden"), "{output}");
    }

    #[test]
    fn field_selectors_and_invalid_filters_fall_back_to_default_without_payload_matching() {
        for spec in [
            Some("mote{secret=value}=debug"),
            Some("mote[field=value]=debug"),
            Some("mote=notalevel"),
            Some("mote=trace=extra"),
            Some("mote=debug,broken[{]"),
        ] {
            let output = captured(spec, || {
                tracing::debug!(target: TEST_TARGET, "hidden debug");
                tracing::warn!(target: TEST_TARGET, "visible warning");
            });
            assert!(!output.contains("hidden debug"), "{spec:?}: {output}");
            assert!(output.contains("visible warning"), "{spec:?}: {output}");
        }
    }

    #[test]
    fn oversized_events_are_capped_valid_utf8_and_marked() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        // Production writer path, with the real worker, for capped records.
        let (subscriber, logging) = start_logger(log_dir.clone(), Some("mote=warn"));
        let huge = "é".repeat(MAX_EVENT_BYTES);
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: TEST_TARGET, data = %huge, "huge");
            let _span =
                tracing::debug_span!(target: TEST_TARGET, "kept", session_id = "s-9").entered();
            tracing::warn!(target: TEST_TARGET, "small");
        });
        logging.shutdown();
        let files = log_files(&log_dir);
        assert_eq!(files.len(), 1, "{files:?}");
        let bytes = fs::read(&files[0].0).unwrap();
        assert!(
            bytes.len() <= MAX_EVENT_BYTES + 1024,
            "bytes {}",
            bytes.len()
        );
        let text = String::from_utf8(bytes.clone()).expect("valid UTF-8 log");
        assert!(text.contains("...[truncated]\n"), "{text:?}");
        assert!(text.ends_with('\n'));
        assert!(text.contains("small"), "{text}");
        for line in text.lines() {
            assert!(line.len() <= MAX_EVENT_BYTES, "line length {}", line.len());
        }
    }

    #[test]
    fn repeated_rotations_keep_five_bounded_files_and_retain_recent_records() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        let record_len = 12 * 1024;
        let per_file = (MAX_FILE_BYTES as usize / (record_len + 16)) + 1;
        let mut sequence = 0usize;
        for _ in 0..7 {
            let batch: Vec<Vec<u8>> = (0..per_file)
                .map(|_| {
                    let line = format!("{sequence:08}:");
                    sequence += 1;
                    let mut record = line.into_bytes();
                    record.resize(record_len, b'x');
                    record.push(b'\n');
                    record
                })
                .collect();
            write_batch(&log_dir, &batch).unwrap();
        }
        let files = log_files(&log_dir);
        assert_eq!(files.len(), LOG_FILES, "{files:?}");
        for (path, len) in &files {
            assert!(*len <= MAX_FILE_BYTES, "{}: {len}", path.display());
        }
        let lock = log_dir.join(LOCK_FILE);
        assert!(lock.is_file());
        let names: Vec<String> = files
            .iter()
            .map(|(path, _)| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        for expected in [
            "mote.log",
            "mote.1.log",
            "mote.2.log",
            "mote.3.log",
            "mote.4.log",
        ] {
            assert!(names.iter().any(|name| name == expected), "{names:?}");
        }
        let all: String = files
            .iter()
            .map(|(path, _)| fs::read_to_string(path).unwrap())
            .collect();
        let last = format!("{:08}:", sequence - 1);
        assert!(all.contains(&last), "last record retained");
        assert!(!all.contains("00000000:"), "oldest records rotate out");
    }

    #[test]
    fn restart_reopens_and_appends_without_losing_earlier_records() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        let (subscriber, logging) = start_logger(log_dir.clone(), Some("mote=warn"));
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: TEST_TARGET, "first launch marker");
        });
        logging.shutdown();
        let (subscriber, logging) = start_logger(log_dir.clone(), Some("mote=warn"));
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: TEST_TARGET, "second launch marker");
        });
        logging.shutdown();
        let files = log_files(&log_dir);
        assert_eq!(files.len(), 1);
        let text = fs::read_to_string(&files[0].0).unwrap();
        assert!(text.contains("first launch marker"), "{text}");
        assert!(text.contains("second launch marker"), "{text}");
        let first = text.find("first launch marker").unwrap();
        let second = text.find("second launch marker").unwrap();
        assert!(first < second);
    }

    #[test]
    fn owner_only_modes_are_applied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        write_batch(&log_dir, &[b"line\n".to_vec()]).unwrap();
        assert_eq!(
            fs::metadata(&log_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for name in [ACTIVE_FILE, LOCK_FILE] {
            assert_eq!(
                fs::metadata(log_dir.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn filesystem_failures_drop_silently_and_recover_when_fixed() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        fs::write(&log_dir, b"not a directory").unwrap();
        assert!(write_batch(&log_dir, &[b"dropped\n".to_vec()]).is_err());
        fs::remove_file(&log_dir).unwrap();
        write_batch(&log_dir, &[b"kept\n".to_vec()]).unwrap();
        assert_eq!(
            fs::read_to_string(log_dir.join(ACTIVE_FILE)).unwrap(),
            "kept\n"
        );
        fs::remove_file(log_dir.join(ACTIVE_FILE)).unwrap();
        fs::create_dir(log_dir.join(ACTIVE_FILE)).unwrap();
        assert!(write_batch(&log_dir, &[b"still dropped\n".to_vec()]).is_err());
        fs::remove_dir(log_dir.join(ACTIVE_FILE)).unwrap();
        write_batch(&log_dir, &[b"after fix\n".to_vec()]).unwrap();
        assert_eq!(
            fs::read_to_string(log_dir.join(ACTIVE_FILE)).unwrap(),
            "after fix\n"
        );
    }

    #[test]
    fn queue_overload_does_not_block_and_shutdown_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        ensure_log_dir(&log_dir).unwrap();
        let lock = open_lock(&log_dir).unwrap();
        lock.try_lock().unwrap();
        let (subscriber, logging) = start_logger(log_dir.clone(), Some("mote=warn"));
        let start = Instant::now();
        tracing::subscriber::with_default(subscriber, || {
            for index in 0..(QUEUE_CAPACITY * 8) {
                tracing::warn!(target: TEST_TARGET, index, "overload");
            }
        });
        let emit_elapsed = start.elapsed();
        assert!(
            emit_elapsed < Duration::from_secs(2),
            "emit blocked: {emit_elapsed:?}"
        );
        let shutdown_start = Instant::now();
        logging.shutdown();
        let shutdown_elapsed = shutdown_start.elapsed();
        assert!(
            shutdown_elapsed < SHUTDOWN_WAIT + Duration::from_millis(500),
            "shutdown hung: {shutdown_elapsed:?}"
        );
        drop(lock);
    }

    #[test]
    fn cross_process_writers_rotate_within_fixed_budget() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        let exe = std::env::current_exe().unwrap();
        let mut children = Vec::new();
        for index in 0..3 {
            let child = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "logging::tests::child_writer",
                    "--ignored",
                    "--nocapture",
                ])
                .env("MOTE_LOG_CHILD_DIR", &log_dir)
                .env("MOTE_LOG_CHILD_ID", format!("proc-{index}"))
                .env("MOTE_LOG_CHILD_COUNT", "700")
                .env("MOTE_LOG_CHILD_PAD", "4096")
                .env("RUST_LOG", "mote=warn")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn child writer");
            children.push(child);
        }
        for (index, child) in children.into_iter().enumerate() {
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "child {index} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let files = log_files(&log_dir);
        assert!(!files.is_empty());
        assert!(files.len() <= LOG_FILES, "{files:?}");
        let mut all = String::new();
        for (path, len) in &files {
            assert!(*len <= MAX_FILE_BYTES, "{}: {len}", path.display());
            all.push_str(&fs::read_to_string(path).unwrap());
        }
        for index in 0..3 {
            assert!(
                all.contains(&format!("proc-{index}")),
                "missing proc-{index}"
            );
        }
    }

    #[test]
    fn restarted_process_keeps_earlier_log_records() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        let exe = std::env::current_exe().unwrap();
        for id in ["first", "second"] {
            let output = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "logging::tests::child_writer",
                    "--ignored",
                    "--nocapture",
                ])
                .env("MOTE_LOG_CHILD_DIR", &log_dir)
                .env("MOTE_LOG_CHILD_ID", id)
                .env("MOTE_LOG_CHILD_COUNT", "1")
                .env("MOTE_LOG_CHILD_PAD", "16")
                .env("RUST_LOG", "mote=warn")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{id}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let text = fs::read_to_string(log_dir.join(ACTIVE_FILE)).unwrap();
        assert!(text.contains("first"), "{text}");
        assert!(text.contains("second"), "{text}");
        assert!(text.find("first") < text.find("second"));
    }

    #[test]
    fn logger_failures_do_not_write_to_stdout_or_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let stdout = dir.path().join("stdout");
        let stderr = dir.path().join("stderr");
        let data = dir.path().join("data");
        fs::create_dir_all(data.join("logs")).unwrap();
        fs::write(data.join("logs/mote.log"), b"occupied").unwrap();
        fs::remove_file(data.join("logs/mote.log")).unwrap();
        fs::create_dir(data.join("logs/mote.log")).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "logging::tests::silent_child",
                "--ignored",
                "--nocapture",
            ])
            .env("MOTE_LOG_SILENT_OUT", &stdout)
            .env("MOTE_LOG_SILENT_ERR", &stderr)
            .env("MOTE_LOG_SILENT_DATA", &data)
            .env("RUST_LOG", "mote[field=value]=debug,broken[{")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(output.success());
        assert_eq!(fs::read(&stdout).unwrap(), b"");
        assert_eq!(fs::read(&stderr).unwrap(), b"");
    }

    #[test]
    #[ignore = "helper process for cross-process tests"]
    fn child_writer() {
        let Ok(dir) = std::env::var("MOTE_LOG_CHILD_DIR") else {
            return;
        };
        let id = std::env::var("MOTE_LOG_CHILD_ID").unwrap();
        let count: usize = std::env::var("MOTE_LOG_CHILD_COUNT")
            .unwrap()
            .parse()
            .unwrap();
        let pad: usize = std::env::var("MOTE_LOG_CHILD_PAD")
            .unwrap()
            .parse()
            .unwrap();
        let padding = "x".repeat(pad);
        let spec = std::env::var("RUST_LOG").ok();
        let (subscriber, logging) = start_logger(PathBuf::from(dir), spec.as_deref());
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!(target: TEST_TARGET, "child", child_id = id.as_str());
            let _entered = span.enter();
            for index in 0..count {
                tracing::warn!(
                    target: TEST_TARGET,
                    marker = id.as_str(),
                    index,
                    payload = %padding,
                    "child event"
                );
            }
        });
        logging.shutdown();
    }

    #[test]
    #[ignore = "helper process for stdout/stderr capture"]
    fn silent_child() {
        let Ok(out) = std::env::var("MOTE_LOG_SILENT_OUT") else {
            return;
        };
        let err = std::env::var("MOTE_LOG_SILENT_ERR").unwrap();
        let data = std::env::var("MOTE_LOG_SILENT_DATA").unwrap();
        use std::os::fd::AsRawFd;
        let stdout = OpenOptions::new()
            .write(true)
            .truncate(true)
            .create(true)
            .open(out)
            .unwrap();
        let stderr = OpenOptions::new()
            .write(true)
            .truncate(true)
            .create(true)
            .open(err)
            .unwrap();
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
        // SAFETY: both files stay open across the calls, and `dup2` takes no
        // pointers.
        unsafe {
            libc::dup2(stdout.as_raw_fd(), 1);
            libc::dup2(stderr.as_raw_fd(), 2);
        }
        let paths = AppPaths {
            config: PathBuf::from(&data).join("config"),
            data: PathBuf::from(&data),
            cache: PathBuf::from(&data).join("cache"),
        };
        let logging = init(&paths);
        tracing::warn!(target: TEST_TARGET, "must not reach terminal");
        tracing::warn!(target: "rmcp::client", "dependency hidden");
        logging.shutdown();
        init(&paths).shutdown();
        std::process::exit(0);
    }

    #[test]
    fn existing_files_and_directory_are_repaired_and_links_rejected() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        fs::create_dir(&log_dir).unwrap();
        fs::set_permissions(&log_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(log_dir.join(LOCK_FILE), b"").unwrap();
        fs::set_permissions(log_dir.join(LOCK_FILE), fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(log_dir.join(ACTIVE_FILE), b"existing\n").unwrap();
        fs::set_permissions(log_dir.join(ACTIVE_FILE), fs::Permissions::from_mode(0o666)).unwrap();
        write_batch(&log_dir, &[b"new\n".to_vec()]).unwrap();
        assert_eq!(
            fs::metadata(&log_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for name in [ACTIVE_FILE, LOCK_FILE] {
            assert_eq!(
                fs::metadata(log_dir.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600,
                "{name}"
            );
        }
        assert_eq!(
            fs::read_to_string(log_dir.join(ACTIVE_FILE)).unwrap(),
            "existing\nnew\n"
        );

        for target_name in [ACTIVE_FILE, LOCK_FILE] {
            let case = tempfile::tempdir().unwrap();
            let logs = case.path().join("logs");
            fs::create_dir(&logs).unwrap();
            let outside = case.path().join("outside");
            fs::write(&outside, b"untouched").unwrap();
            symlink(&outside, logs.join(target_name)).unwrap();
            assert!(
                write_batch(&logs, &[b"must not follow\n".to_vec()]).is_err(),
                "{target_name} symlink must be rejected"
            );
            assert_eq!(fs::read(&outside).unwrap(), b"untouched");
        }

        let case = tempfile::tempdir().unwrap();
        let outside_dir = case.path().join("outside-dir");
        fs::create_dir(&outside_dir).unwrap();
        let logs_link = case.path().join("logs");
        symlink(&outside_dir, &logs_link).unwrap();
        assert!(write_batch(&logs_link, &[b"no\n".to_vec()]).is_err());
        assert!(fs::read_dir(&outside_dir).unwrap().next().is_none());
    }

    #[test]
    fn dependency_writer_never_writes_even_with_trace() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        let (subscriber, logging) = start_logger(log_dir.clone(), Some("trace"));
        tracing::subscriber::with_default(subscriber, || {
            tracing::trace!(target: "hyper::proto", "raw dependency payload");
            tracing::warn!(target: TEST_TARGET, "mote only");
        });
        logging.shutdown();
        let text = fs::read_to_string(log_dir.join(ACTIVE_FILE)).unwrap();
        assert!(text.contains("mote only"), "{text}");
        assert!(!text.contains("raw dependency payload"), "{text}");
        let all: String = log_files(&log_dir)
            .iter()
            .map(|(path, _)| fs::read_to_string(path).unwrap())
            .collect();
        assert!(!all.contains("raw dependency payload"), "{all}");
    }
}
