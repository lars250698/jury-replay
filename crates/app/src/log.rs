//! The log file: what happened during a meet, for looking into problems
//! afterwards. One file per run in `<config dir>/jury-replay/logs/`, named
//! by start time; the newest [`KEEP`] files are kept. Every line is also
//! written to stderr.
//!
//! Low volume by design (start, settings, signal lost/back, format changes,
//! drops, errors, and a status line every few minutes), so every line is
//! flushed at once and nothing is lost in a crash.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;

/// Log files kept (one per run).
const KEEP: usize = 20;

struct Sink {
    file: Option<File>,
}

static SINK: OnceLock<Mutex<Sink>> = OnceLock::new();
static PATH: OnceLock<PathBuf> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// Open a new log file in `dir` and remove old ones. Logging works (to
/// stderr only) even if this fails or is never called.
pub fn init(dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = format!("jury-replay-{}.log", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S"));
    let path = dir.join(name);
    let file = File::options().create(true).append(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    SINK.get_or_init(|| Mutex::new(Sink { file: None })).lock().file = Some(file);
    let _ = PATH.set(path.clone());
    prune(dir, KEEP);
    Ok(path)
}

/// Path of this run's log file, if one is open.
pub fn path() -> Option<&'static Path> {
    PATH.get().map(|p| p.as_path())
}

pub fn write(level: Level, msg: &str) {
    let tag = match level {
        Level::Info => "INFO ",
        Level::Warn => "WARN ",
        Level::Error => "ERROR",
    };
    let line = format!("{}  {tag}  {msg}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"));
    eprint!("{line}");
    if let Some(sink) = SINK.get() {
        let mut s = sink.lock();
        if let Some(f) = &mut s.file {
            // A full disk mustn't take the app down: give up on the file.
            if f.write_all(line.as_bytes()).and_then(|_| f.flush()).is_err() {
                s.file = None;
            }
        }
    }
}

pub fn info(msg: impl AsRef<str>) {
    write(Level::Info, msg.as_ref());
}

pub fn warn(msg: impl AsRef<str>) {
    write(Level::Warn, msg.as_ref());
}

pub fn error(msg: impl AsRef<str>) {
    write(Level::Error, msg.as_ref());
}

/// Log panics (from any thread) before the default handler runs. Recording
/// and decode threads restart themselves after one; a panic on the UI
/// thread ends the app, and this line is the record of why.
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        let at = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        error(format!("panic in thread {thread}: {msg}{at}"));
        default(info);
    }));
}

/// Keep the newest `keep` log files in `dir`.
fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut logs: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("jury-replay-") && n.ends_with(".log")))
        .collect();
    // Names sort by start time.
    logs.sort();
    let excess = logs.len().saturating_sub(keep);
    for p in &logs[..excess] {
        let _ = fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_the_newest_logs() {
        let dir = std::env::temp_dir().join(format!("jr-log-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for d in 1..=5 {
            fs::write(dir.join(format!("jury-replay-2026-01-0{d}_10-00-00.log")), "x").unwrap();
        }
        fs::write(dir.join("other.txt"), "keep me").unwrap();
        prune(&dir, 2);
        let mut left: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["jury-replay-2026-01-04_10-00-00.log", "jury-replay-2026-01-05_10-00-00.log", "other.txt"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The only test that opens a log file: the file is global, so the
    /// rest of this test run logs into it too (in the temporary folder).
    #[test]
    fn the_log_file_records_messages_and_panics() {
        let dir = std::env::temp_dir().join(format!("jr-log-file-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = init(&dir).expect("a log file");
        assert_eq!(path(), Some(file.as_path()));
        assert!(file.starts_with(&dir));
        info("first line from the test");
        warn("a warning from the test");
        // After a crash at a meet, this line is the record of why.
        install_panic_hook();
        let crashed = std::thread::Builder::new().name("doomed".into()).spawn(|| panic!("on purpose")).unwrap().join();
        assert!(crashed.is_err());
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("INFO   first line from the test"), "{text}");
        assert!(text.contains("WARN   a warning from the test"), "{text}");
        // The place: its folders are separated by / or \ depending on the system.
        assert!(text.contains("ERROR  panic in thread doomed: on purpose at crates"), "{text}");
        assert!(text.contains("log.rs:"), "{text}");
    }
}
