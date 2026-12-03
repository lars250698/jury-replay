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

use std::process::{Command, ExitStatus};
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
const RESTART_DELAY: Duration = Duration::from_secs(1);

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
    let mut crashes: Vec<Instant> = Vec::new();
    let mut restarts = 0u32;
    let mut last_exit = String::new();
    loop {
        let mut cmd = Command::new(&exe);
        cmd.args(&args).env(CHILD, "1");
        if restarts > 0 {
            cmd.env(RESTARTS, restarts.to_string()).env(LAST_EXIT, &last_exit);
        }
        let status = match cmd.status() {
            Ok(s) => s,
            // Can't start a child (unusual): run the app here, unwatched.
            Err(e) => {
                eprintln!("watchdog: couldn't start the app ({e}); running without restart after a crash");
                return Role::App;
            }
        };
        if status.code() == Some(EXIT_UPDATED) {
            return Role::Exit(start_fresh(&exe, &args));
        }
        if !should_restart(&status) {
            return Role::Exit(status.code().unwrap_or(1));
        }
        let now = Instant::now();
        crashes.retain(|t| now - *t < CRASH_WINDOW);
        crashes.push(now);
        if crashes.len() >= MAX_CRASHES {
            eprintln!("watchdog: the app ended unexpectedly {MAX_CRASHES} times within a minute; giving up");
            return Role::Exit(status.code().unwrap_or(1));
        }
        restarts += 1;
        last_exit = describe(&status);
        eprintln!("watchdog: the app ended unexpectedly ({last_exit}); starting it again");
        std::thread::sleep(RESTART_DELAY);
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
        Ok(exe) => start_fresh(&exe, &std::env::args().skip(1).collect::<Vec<_>>()),
        Err(e) => {
            eprintln!("update: couldn't find the app to start it again ({e})");
            1
        }
    };
    std::process::exit(code)
}

/// Starts the (updated) program as a new, independent process; returns the
/// exit code for this one.
fn start_fresh(exe: &std::path::Path, args: &[String]) -> i32 {
    match Command::new(exe).args(args).env_remove(CHILD).env_remove(RESTARTS).env_remove(LAST_EXIT).spawn() {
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
