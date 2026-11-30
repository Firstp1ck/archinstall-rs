//! Stopping a running install step.
//!
//! Shell steps run under `script(1)`, which starts the step's shell as the leader of a new
//! session. Every process the step starts belongs to that session unless it creates its own,
//! so a stop signals the whole session instead of relying on each shell to pass SIGTERM on
//! (fish, for one, does not).

use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Shared between the TUI and the install thread so the TUI can stop the running step.
///
/// The thread registers each child's PID after spawning it and removes it before reaping
/// it, so a registered PID always belongs to a child that has not been reaped and cannot
/// have been reused.
#[derive(Debug, Default)]
pub struct InstallControl {
    cancel: AtomicBool,
    running_pid: Mutex<Option<u32>>,
    /// Sessions of stopped steps, checked by `wait_for_stopped_steps`.
    stopped_sessions: Mutex<Vec<u32>>,
}

impl InstallControl {
    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Marks the run as cancelled and sends SIGTERM to the running step, if any.
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let pid = *lock(&self.running_pid);
        if let Some(pid) = pid {
            self.terminate(pid);
        }
    }

    /// Registers a freshly spawned step. When a cancel arrived just before, the step is
    /// stopped at once, so no step outlives a cancel request.
    pub fn track(&self, pid: u32) {
        let mut slot = lock(&self.running_pid);
        *slot = Some(pid);
        if self.cancel_requested() {
            self.terminate(pid);
        }
    }

    /// Unregisters the step; call before reaping it with `wait`.
    pub fn untrack(&self) {
        *lock(&self.running_pid) = None;
    }

    /// After a stopped step was reaped, waits until the processes it started have exited,
    /// and kills those still running after `grace`. Returns false when some had to be killed.
    pub fn wait_for_stopped_steps(&self, grace: Duration) -> bool {
        let sessions = std::mem::take(&mut *lock(&self.stopped_sessions));
        let deadline = Instant::now() + grace;
        let mut clean = true;
        for sid in sessions {
            while session_alive(sid) {
                if Instant::now() >= deadline {
                    signal_session("KILL", sid);
                    clean = false;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        clean
    }

    fn terminate(&self, pid: u32) {
        // The step's shell is a child of `script` and leads the step's session.
        let sessions = children(pid);
        for &sid in &sessions {
            signal_session("TERM", sid);
        }
        lock(&self.stopped_sessions).extend(sessions);
        let _ = Command::new("kill")
            .args(["-TERM", "--", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn children(pid: u32) -> Vec<u32> {
    Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .filter_map(|p| p.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn session_alive(sid: u32) -> bool {
    Command::new("pgrep")
        .args(["-s", &sid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn signal_session(signal: &str, sid: u32) {
    let _ = Command::new("pkill")
        .args([&format!("-{signal}"), "-s", &sid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_stops_the_tracked_step() {
        let control = InstallControl::default();
        let mut child = Command::new("sleep")
            .arg("30")
            .stdout(Stdio::null())
            .spawn()
            .expect("sleep");
        control.track(child.id());
        control.request_cancel();
        control.untrack();
        assert!(!child.wait().expect("wait").success());
        assert!(control.cancel_requested());
    }

    #[test]
    fn a_step_spawned_after_the_cancel_is_stopped_when_tracked() {
        let control = InstallControl::default();
        control.request_cancel();
        let mut child = Command::new("sleep")
            .arg("30")
            .stdout(Stdio::null())
            .spawn()
            .expect("sleep");
        control.track(child.id());
        control.untrack();
        assert!(!child.wait().expect("wait").success());
    }
}
