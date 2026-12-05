//! Restart after a crash. The app normally runs as a child of itself: the
//! parent only waits, and starts the app again if it ends without the
//! operator quitting (a panic on the UI thread, or a crash). A quit ends with
//! exit code 0 and a bad command line or config path with 2; neither
//! restarts. On macOS, being killed on purpose (Ctrl+C, kill, Force Quit)
//! ends with a signal and doesn't restart either. Windows has no signals, so
//! there only the exits a crash leaves restart: a panic (101) or a Windows
//! crash code (0xC0000005 and the like). Ending the app in Task Manager
//! (exit code 1) stays ended: a program that comes back after being ended
//! looks like malware to virus scanners, and the operator meant it. After
//! three crashes within a minute the watcher gives up.
//!
//! Recording starts from scratch after a restart (the footage was in the
//! crashed process), but the jury screen is back within seconds instead of
//! leaving a desktop behind.
//!
//! Hangs restart too. The app beats once a second (a counter in a small
//! file the watcher names); it stops beating when one pass of the screen
//! code has been running for over a minute, i.e. the screen is frozen. The
//! watcher ends and restarts an app that hasn't beaten for 10 s. No frames
//! at all is not a hang: the screen isn't drawn while the window is
//! minimised or covered. Both sides count passes of their own loops, not
//! clock time, so a computer that slept doesn't look hung on waking. Not
//! covered: a graphics driver that blocks after the screen code returned.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Set in the child, so it runs the app instead of watching.
const CHILD: &str = "JURY_REPLAY_CHILD";
/// How many restarts so far, and why the last run ended (read by the child).
pub const RESTARTS: &str = "JURY_REPLAY_RESTARTS";
pub const LAST_EXIT: &str = "JURY_REPLAY_LAST_EXIT";
/// Exit code for a usage or configuration error (no restart).
pub const EXIT_USAGE: i32 = 2;
/// Exit code after an update was installed: start the new version, watcher
/// included (the old watcher would otherwise stay in charge).
const EXIT_UPDATED: i32 = 3;
/// Give up after this many crashes within `CRASH_WINDOW` (something is
/// broken for good, e.g. the graphics driver; don't loop forever).
const MAX_CRASHES: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(60);
const RESTART_DELAY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 1000 });
/// Set in the child: the file to beat in.
const HEARTBEAT: &str = "JURY_REPLAY_HEARTBEAT";
/// The app beats this often…
const BEAT_EVERY: Duration = Duration::from_secs(1);
/// …unless one pass of the screen code has run this many beats.
const HUNG_AFTER_BEATS: u32 = 60;
/// The watcher looks this often, and restarts after this many looks
/// without a beat (10 s).
const LOOK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 500 });
const SILENT_LOOKS: u32 = 20;

/// What `main` should do.
pub enum Role {
    /// Run the app in this process.
    App,
    /// The watched app has ended for good: exit with this code.
    Exit(i32),
}

/// Watch the app unless this process is the watched one, or watching is
/// switched off with `--no-watchdog`.
pub fn role() -> Role {
    if std::env::var_os(CHILD).is_some() || std::env::args().any(|a| a == "--no-watchdog") {
        return Role::App;
    }
    let Ok(exe) = std::env::current_exe() else { return Role::App };
    let args: Vec<String> = std::env::args().skip(1).collect();
    supervise(&exe, &args, &[])
}

/// Runs `exe` with `args` (and `env` on top of this process's environment)
/// as the watched app, again after each crash or freeze, until it ends for
/// good.
fn supervise(exe: &Path, args: &[String], env: &[(&str, &str)]) -> Role {
    let mut crashes: Vec<Instant> = Vec::new();
    let mut restarts = 0u32;
    let mut last_exit = String::new();
    // One file per watcher (the tests run several in one process).
    static WATCHERS: AtomicU64 = AtomicU64::new(0);
    let n = WATCHERS.fetch_add(1, Ordering::Relaxed);
    let beat_file = std::env::temp_dir().join(format!("jury-replay-{}-{n}.beat", std::process::id()));
    loop {
        let _ = std::fs::remove_file(&beat_file);
        let mut cmd = Command::new(exe);
        cmd.args(args).envs(env.iter().copied()).env(CHILD, "1").env(HEARTBEAT, &beat_file);
        // The tests' stand-in apps crash on purpose: keep that out of the
        // test output.
        if cfg!(test) {
            cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        }
        if restarts > 0 {
            cmd.env(RESTARTS, restarts.to_string()).env(LAST_EXIT, &last_exit);
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            // Can't start a child (unusual): run the app here, unwatched.
            Err(e) => {
                eprintln!("watchdog: couldn't start the app ({e}); running without restart after a crash");
                return Role::App;
            }
        };
        let why = match watch(child, &beat_file) {
            Ok(status) => {
                if status.code() == Some(EXIT_UPDATED) {
                    let _ = std::fs::remove_file(&beat_file);
                    return Role::Exit(start_fresh(exe, args, env));
                }
                if !should_restart(&status) {
                    let _ = std::fs::remove_file(&beat_file);
                    return Role::Exit(status.code().unwrap_or(1));
                }
                describe(&status)
            }
            Err(hung) => hung,
        };
        let now = Instant::now();
        crashes.retain(|t| now - *t < CRASH_WINDOW);
        crashes.push(now);
        if crashes.len() >= MAX_CRASHES {
            eprintln!("watchdog: the app ended unexpectedly {MAX_CRASHES} times within a minute; giving up");
            let _ = std::fs::remove_file(&beat_file);
            return Role::Exit(1);
        }
        restarts += 1;
        last_exit = why;
        eprintln!("watchdog: the app ended unexpectedly ({last_exit}); starting it again");
        std::thread::sleep(RESTART_DELAY);
    }
}

/// Waits for the app to end, or ends it once it stopped beating: `Err`
/// then says so. Only an app that has beaten at least once can be judged
/// hung (a heartbeat that can't be written never ends the app).
fn watch(mut child: Child, beat_file: &Path) -> Result<ExitStatus, String> {
    let mut beats = Beats::default();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Ok(status);
        }
        if beats.look(std::fs::read(beat_file).ok()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("not responding, the screen froze for over {HUNG_AFTER_BEATS} s"));
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

/// What the watcher has seen of the heartbeat.
#[derive(Default)]
struct Beats {
    last: Option<Vec<u8>>,
    silent: u32,
}

impl Beats {
    /// One look at the heartbeat file's contents; true when the app counts
    /// as hung.
    fn look(&mut self, now: Option<Vec<u8>>) -> bool {
        match now {
            Some(c) if self.last.as_ref() != Some(&c) => {
                self.last = Some(c);
                self.silent = 0;
            }
            _ if self.last.is_some() => self.silent += 1,
            _ => {}
        }
        self.silent >= SILENT_LOOKS
    }
}

/// The screen code is between `frame()` and the end of the guard it returns.
static IN_FRAME: AtomicBool = AtomicBool::new(false);
/// Counts frames, so one long frame tells from many short ones.
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// Marks one pass of the screen code, until the guard is dropped (also when
/// it panics).
pub fn frame() -> FrameGuard {
    FRAMES.fetch_add(1, Ordering::Relaxed);
    IN_FRAME.store(true, Ordering::Relaxed);
    FrameGuard
}

pub struct FrameGuard;

impl Drop for FrameGuard {
    fn drop(&mut self) {
        IN_FRAME.store(false, Ordering::Relaxed);
    }
}

/// In the watched app: beats until the screen code hangs.
pub fn start_heartbeat() {
    let Some(path) = std::env::var_os(HEARTBEAT).map(PathBuf::from) else { return };
    let spawned = std::thread::Builder::new().name("heartbeat".into()).spawn(move || {
        let mut stuck = Stuck::default();
        let mut n = 0u64;
        loop {
            if !stuck.tick(IN_FRAME.load(Ordering::Relaxed), FRAMES.load(Ordering::Relaxed)) {
                n += 1;
                let _ = std::fs::write(&path, n.to_string());
            }
            std::thread::sleep(BEAT_EVERY);
        }
    });
    if let Err(e) = spawned {
        eprintln!("watchdog: no heartbeat ({e}); a frozen screen won't restart");
    }
}

/// Counts beats spent in one and the same frame.
#[derive(Default)]
struct Stuck {
    frame: u64,
    beats: u32,
}

impl Stuck {
    /// One beat; true while the screen code counts as hung.
    fn tick(&mut self, in_frame: bool, frame: u64) -> bool {
        if in_frame && frame == self.frame {
            self.beats += 1;
        } else {
            self.beats = 0;
        }
        self.frame = frame;
        self.beats >= HUNG_AFTER_BEATS
    }
}

fn should_restart(status: &ExitStatus) -> bool {
    // Killed on purpose (Ctrl+C, kill, Force Quit, logout): stay down.
    // Crashes (segfault, abort after a panic in native code, …) restart.
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return !matches!(sig, libc_sig::SIGINT | libc_sig::SIGKILL | libc_sig::SIGTERM | libc_sig::SIGHUP);
        }
    }
    // No signals on Windows: ending a process (Task Manager, taskkill) is
    // exit code 1, like many ordinary errors. Only crashes restart there.
    #[cfg(windows)]
    {
        status.code().is_some_and(is_crash_code)
    }
    #[cfg(not(windows))]
    {
        !status.success() && status.code() != Some(EXIT_USAGE)
    }
}

/// Exit codes only a crash leaves: Rust's code after a panic that wasn't
/// caught, or a Windows crash code (NTSTATUS errors such as 0xC0000005, an
/// access violation, or 0xC0000409, an abort).
fn is_crash_code(code: i32) -> bool {
    code == 101 || code as u32 >= 0xC000_0000
}

/// The few signal numbers needed (the same on macOS and Linux).
#[cfg(unix)]
mod libc_sig {
    pub const SIGHUP: i32 = 1;
    pub const SIGINT: i32 = 2;
    pub const SIGKILL: i32 = 9;
    pub const SIGTERM: i32 = 15;
}

fn describe(status: &ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("signal {sig}");
        }
    }
    match status.code() {
        // Rust's exit code after a panic that wasn't caught.
        Some(101) => "internal error (panic), exit code 101".into(),
        Some(c) if is_crash_code(c) => format!("crash, exit code {:#010X}", c as u32),
        Some(c) => format!("exit code {c}"),
        None => "unknown".into(),
    }
}

/// In the restarted app: how many restarts so far and why the last run ended.
pub fn restarted() -> Option<(u32, String)> {
    let n = std::env::var(RESTARTS).ok()?.parse().ok()?;
    Some((n, std::env::var(LAST_EXIT).unwrap_or_default()))
}

/// After an update: end this process so the new version takes over. Under
/// the watcher it starts the new version (watcher and app); without one
/// (`--no-watchdog`) the app starts it itself.
pub fn restart() -> ! {
    if std::env::var_os(CHILD).is_some() {
        std::process::exit(EXIT_UPDATED);
    }
    let code = match std::env::current_exe() {
        Ok(exe) => start_fresh(&exe, &std::env::args().skip(1).collect::<Vec<_>>(), &[]),
        Err(e) => {
            eprintln!("update: couldn't find the app to start it again ({e})");
            1
        }
    };
    std::process::exit(code)
}

/// Starts the (updated) program as a new, independent process; returns the
/// exit code for this one.
fn start_fresh(exe: &std::path::Path, args: &[String], env: &[(&str, &str)]) -> i32 {
    let mut cmd = Command::new(exe);
    cmd.args(args).envs(env.iter().copied()).env_remove(CHILD).env_remove(RESTARTS).env_remove(LAST_EXIT);
    if cfg!(test) {
        cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    }
    match cmd.spawn() {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("update: couldn't start the new version ({e})");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The exit statuses are built from raw Unix wait statuses.
    #[cfg(unix)]
    #[test]
    fn restarts_only_after_unexpected_ends() {
        use std::os::unix::process::ExitStatusExt;
        // Raw wait statuses: exit code in the high byte, signal in the low bits.
        let code = |c: i32| ExitStatus::from_raw(c << 8);
        assert!(!should_restart(&code(0)), "quit");
        assert!(!should_restart(&code(EXIT_USAGE)), "bad command line");
        assert!(should_restart(&code(101)), "panic");
        assert!(should_restart(&ExitStatus::from_raw(11)), "segfault");
        assert!(should_restart(&ExitStatus::from_raw(6)), "abort");
        assert!(!should_restart(&ExitStatus::from_raw(15)), "killed on purpose");
        assert!(!should_restart(&ExitStatus::from_raw(2)), "Ctrl+C");
        assert_eq!(describe(&code(101)), "internal error (panic), exit code 101");
        assert_eq!(describe(&ExitStatus::from_raw(11)), "signal 11");
    }

    #[test]
    fn a_frame_running_over_a_minute_stops_the_heartbeat() {
        let mut s = Stuck::default();
        // Many short frames, or none (window minimised): never hung.
        for f in 0..200 {
            assert!(!s.tick(f % 2 == 0, f));
        }
        for _ in 0..200 {
            assert!(!s.tick(false, 7), "no frames at all is not a hang");
        }
        // One frame that doesn't end.
        let hung: Vec<bool> = (0..62).map(|_| s.tick(true, 8)).collect();
        assert_eq!(hung.iter().position(|h| *h), Some(HUNG_AFTER_BEATS as usize));
        // It ends after all: beating again.
        assert!(!s.tick(false, 8));
    }

    /// A real process that beats three times and then freezes is ended; one
    /// that exits by itself is waited for.
    #[cfg(unix)]
    #[test]
    fn the_watcher_ends_a_frozen_app() {
        let dir = std::env::temp_dir().join(format!("jr-watch-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let beat = dir.join("beat");
        let freezing = Command::new("sh")
            .args(["-c", r#"for i in 1 2 3; do echo $i > "$JURY_REPLAY_HEARTBEAT"; sleep 0.2; done; sleep 60"#])
            .env(HEARTBEAT, &beat)
            .spawn()
            .unwrap();
        let t0 = Instant::now();
        let r = watch(freezing, &beat);
        assert!(r.as_ref().is_err_and(|why| why.starts_with("not responding")), "{r:?}");
        assert!(t0.elapsed() < Duration::from_secs(10), "took {:?}", t0.elapsed());
        let quitting = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        assert!(watch(quitting, &dir.join("none")).unwrap().success());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_watcher_restarts_only_after_beats_stop() {
        let mut b = Beats::default();
        // Before the first beat (starting, or no heartbeat file): never.
        for _ in 0..100 {
            assert!(!b.look(None));
        }
        let mut hung = false;
        for n in 0..100u32 {
            hung |= b.look(Some(n.to_string().into_bytes()));
        }
        assert!(!hung, "beating");
        // Silent: the 20th look without a change ends it.
        let looks: Vec<bool> = (0..SILENT_LOOKS).map(|_| b.look(Some(b"99".to_vec()))).collect();
        assert_eq!(looks.iter().position(|h| *h), Some(SILENT_LOOKS as usize - 1));
        // A missing file after beats counts as silence too.
        let mut b = Beats::default();
        b.look(Some(b"1".to_vec()));
        assert!((0..SILENT_LOOKS).any(|_| b.look(None)));
    }

    // The watcher with a real app: this test program started again, running
    // only `scripted_app`, which does what the test's script says.
    const SCRIPT: &str = "JR_WATCHDOG_TEST_SCRIPT";
    const RECORD: &str = "JR_WATCHDOG_TEST_RECORD";

    /// Watches `script` played by a real process; returns how it ended and
    /// one line per run of the app (`restarts=N last=WHY`, or `fresh` for a
    /// start outside the watcher).
    fn supervise_script(script: &str) -> (Role, Vec<String>) {
        let record = std::env::temp_dir().join(format!("jr-watchdog-{script}-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&record);
        let exe = std::env::current_exe().unwrap();
        let args = ["watchdog::tests::scripted_app", "--exact", "--test-threads=1"].map(String::from);
        let role = supervise(&exe, &args, &[(SCRIPT, script), (RECORD, record.to_str().unwrap())]);
        // A fresh start runs on its own: give it a moment to report.
        let t = Instant::now();
        let lines = loop {
            let lines: Vec<String> = std::fs::read_to_string(&record).unwrap_or_default().lines().map(String::from).collect();
            if !script.starts_with("update") || lines.iter().any(|l| l == "fresh") || t.elapsed() > Duration::from_secs(10) {
                break lines;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let _ = std::fs::remove_file(&record);
        (role, lines)
    }

    /// The app in the tests below; does nothing in a normal test run.
    #[test]
    fn scripted_app() {
        let Some(script) = std::env::var_os(SCRIPT) else { return };
        let record = std::env::var_os(RECORD).map(PathBuf::from).unwrap();
        let note = |line: String| {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&record).unwrap();
            writeln!(f, "{line}").unwrap();
        };
        if std::env::var_os(CHILD).is_none() {
            note("fresh".into());
            return;
        }
        let (restarts, last) = restarted().unwrap_or((0, String::new()));
        note(format!("restarts={restarts} last={last}"));
        match (script.to_str().unwrap(), restarts) {
            ("crash-twice", 0 | 1) => panic!("crash on purpose"),
            ("always-crash", _) => panic!("crash on purpose"),
            ("freeze-once", 0) => {
                // Beat once, then never again.
                std::fs::write(std::env::var_os(HEARTBEAT).unwrap(), "1").unwrap();
                std::thread::sleep(Duration::from_secs(60));
            }
            ("bad-command-line", _) => std::process::exit(EXIT_USAGE),
            ("update", _) => std::process::exit(EXIT_UPDATED),
            _ => {} // quits normally
        }
    }

    fn exit_code(r: Role) -> Option<i32> {
        match r {
            Role::Exit(c) => Some(c),
            Role::App => None,
        }
    }

    #[test]
    fn a_crashing_app_is_started_again_and_told_why() {
        let (role, runs) = supervise_script("crash-twice");
        assert_eq!(exit_code(role), Some(0), "{runs:?}");
        assert_eq!(runs.len(), 3, "{runs:?}");
        assert_eq!(runs[0], "restarts=0 last=");
        assert_eq!(runs[2], "restarts=2 last=internal error (panic), exit code 101");
    }

    #[test]
    fn the_watcher_gives_up_after_three_crashes_in_a_minute() {
        let (role, runs) = supervise_script("always-crash");
        assert_eq!(exit_code(role), Some(1));
        assert_eq!(runs.len(), MAX_CRASHES, "{runs:?}");
    }

    #[test]
    fn a_frozen_app_is_ended_and_started_again() {
        let (role, runs) = supervise_script("freeze-once");
        assert_eq!(exit_code(role), Some(0));
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert!(runs[1].starts_with("restarts=1 last=not responding"), "{runs:?}");
    }

    #[test]
    fn a_bad_command_line_isnt_retried() {
        let (role, runs) = supervise_script("bad-command-line");
        assert_eq!(exit_code(role), Some(EXIT_USAGE));
        assert_eq!(runs.len(), 1, "{runs:?}");
    }

    #[test]
    fn after_an_update_the_new_version_starts_on_its_own() {
        let (role, runs) = supervise_script("update");
        assert_eq!(exit_code(role), Some(0));
        assert_eq!(runs, ["restarts=0 last=", "fresh"]);
    }

    // On Windows these decide alone whether the app restarts.
    #[test]
    fn only_crashes_count_as_crash_codes() {
        assert!(is_crash_code(101), "panic");
        assert!(is_crash_code(0xC000_0005_u32 as i32), "access violation");
        assert!(is_crash_code(0xC000_0409_u32 as i32), "abort (fast fail)");
        assert!(!is_crash_code(0), "quit");
        assert!(!is_crash_code(1), "ended in Task Manager, or an ordinary error");
        assert!(!is_crash_code(EXIT_USAGE), "bad command line");
        assert!(!is_crash_code(EXIT_UPDATED), "updated");
    }
}
