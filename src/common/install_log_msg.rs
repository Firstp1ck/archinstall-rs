/// Messages from the install thread into the TUI install log.
#[derive(Debug, Clone)]
pub enum InstallLogMsg {
    /// Append a new log line.
    Line(String),
    /// Replace the last log line (in-place progress updates, e.g. `[###---] 42%`).
    ReplaceLastLine(String),
    /// The install thread's result. Sent exactly once, as the thread's last message, also
    /// after a panic.
    Finished(InstallOutcome),
}

/// How an install run ended. Completion and the reboot prompt depend on this alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    Succeeded,
    /// A step failed or the thread panicked; the text names the step or the panic.
    Failed(String),
    /// The user stopped the install.
    Cancelled,
}
