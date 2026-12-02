//! Install-time commands: mostly opaque shell strings, plus secret-carrying steps (LUKS
//! passphrases, account passwords) whose secrets travel only on the child's stdin and
//! never inside a logged `bash -lc` script.

use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Write};
use std::process::{Command, Stdio};

/// One step of the installation plan.
#[derive(Clone)]
pub enum InstallCmd {
    /// Shell fragment run by `script(1)`, which uses the live user's `$SHELL` (zsh on the ISO).
    Shell(String),
    /// A shell fragment run like [`InstallCmd::Shell`] whose install log line is `label`, for
    /// steps that carry a whole file (the effective pacman.conf) that would flood the log
    /// pane. The debug log and the dry-run log file keep the full text.
    Labeled { label: String, script: String },
    /// `cryptsetup luksFormat` with passphrase supplied via stdin (not in the shell string).
    CryptsetupLuksFormat { device: String, passphrase: String },
    /// `cryptsetup open` with passphrase supplied via stdin.
    CryptsetupOpen {
        device: String,
        mapper: String,
        passphrase: String,
    },
    /// `arch-chroot <target_root> chpasswd`, spawned without a shell, reading one
    /// `user:password\n` line per entry from stdin.
    Chpasswd {
        target_root: String,
        /// `(username, password)` pairs, validated by [`crate::core::credentials`].
        entries: Vec<(String, String)>,
    },
}

/// Debug output goes through [`InstallCmd::for_log`] so `{:?}` can never print a secret.
impl fmt::Debug for InstallCmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InstallCmd({})", self.for_log())
    }
}

impl InstallCmd {
    pub fn shell(cmd: impl Into<String>) -> Self {
        Self::Shell(cmd.into())
    }

    pub fn labeled(label: impl Into<String>, script: impl Into<String>) -> Self {
        Self::Labeled {
            label: label.into(),
            script: script.into(),
        }
    }

    /// The shell text of a [`InstallCmd::Shell`] or [`InstallCmd::Labeled`] step; `None` for
    /// structured steps.
    pub fn as_shell(&self) -> Option<&str> {
        match self {
            InstallCmd::Shell(s) | InstallCmd::Labeled { script: s, .. } => Some(s),
            _ => None,
        }
    }

    /// Like [`Self::for_log`], but with the full (redacted) script of a labeled step, for the
    /// debug log and the dry-run log file.
    pub fn for_full_log(&self) -> String {
        match self {
            InstallCmd::Labeled { script, .. } => {
                crate::common::utils::redact_command_for_logging(script)
            }
            other => other.for_log(),
        }
    }

    /// Safe text for dry-run logs, live install logs, and debug (no raw passphrase).
    pub fn for_log(&self) -> String {
        match self {
            InstallCmd::Shell(s) => crate::common::utils::redact_command_for_logging(s),
            InstallCmd::Labeled { label, .. } => label.clone(),
            InstallCmd::CryptsetupLuksFormat { device, .. } => format!(
                "cryptsetup luksFormat --type luks2 -q --key-file=- {}",
                shell_single_quote(device)
            ),
            InstallCmd::CryptsetupOpen { device, mapper, .. } => format!(
                "cryptsetup open --type luks --key-file=- {} {}",
                shell_single_quote(device),
                shell_single_quote(mapper)
            ),
            InstallCmd::Chpasswd {
                target_root,
                entries,
            } => {
                let users = entries
                    .iter()
                    .map(|(user, _)| format!("{user}:<REDACTED>"))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!(
                    "arch-chroot {} chpasswd (stdin: {users})",
                    shell_single_quote(target_root)
                )
            }
        }
    }

    pub fn is_thin_pacstrap(&self) -> bool {
        match self {
            InstallCmd::Shell(s) => s.contains("pacstrap"),
            _ => false,
        }
    }

    /// Spawns the step with stdout and stderr on one pipe and returns the child with the read
    /// end, so error messages (a busy LUKS device, a rejected password) reach the install log
    /// instead of the terminal under the TUI.
    ///
    /// Shell steps run as `env --ignore-signal=HUP script -qfec "inner" /dev/null` so output
    /// is captured without `/dev/tty`. Secret-carrying steps spawn their program directly with a piped stdin:
    /// wrapping them in `script` would give the program a PTY as stdin, so `--key-file=-` /
    /// chpasswd would not receive the secret (e.g. "Error reading passphrase from terminal"),
    /// and a shell would re-parse the secret.
    ///
    /// For secret-carrying variants, [`Self::write_secret_to_stdin`] must be called after spawn.
    pub fn spawn_logged(&self) -> io::Result<(std::process::Child, io::PipeReader)> {
        self.spawn_with_search_path(None)
    }

    /// `search_path` replaces the child's `PATH` (used for program lookup too) so tests can
    /// run the real spawn path against stub programs without root or a global env change.
    fn spawn_with_search_path(
        &self,
        search_path: Option<&OsStr>,
    ) -> io::Result<(std::process::Child, io::PipeReader)> {
        let mut cmd = match self {
            InstallCmd::CryptsetupLuksFormat { device, .. } => {
                let mut cmd = Command::new("cryptsetup");
                cmd.args([
                    "luksFormat",
                    "--type",
                    "luks2",
                    "-q",
                    "--key-file=-",
                    device.as_str(),
                ])
                .stdin(Stdio::piped());
                cmd
            }
            InstallCmd::CryptsetupOpen { device, mapper, .. } => {
                let mut cmd = Command::new("cryptsetup");
                cmd.args([
                    "open",
                    "--type",
                    "luks",
                    "--key-file=-",
                    device.as_str(),
                    mapper.as_str(),
                ])
                .stdin(Stdio::piped());
                cmd
            }
            InstallCmd::Chpasswd {
                target_root,
                entries,
            } => {
                // Refuse before spawning so a malformed entry never runs chpasswd at all.
                chpasswd_payload(entries)?;
                let mut cmd = Command::new("arch-chroot");
                cmd.args([target_root.as_str(), "chpasswd"])
                    .stdin(Stdio::piped());
                cmd
            }
            InstallCmd::Shell(c) | InstallCmd::Labeled { script: c, .. } => {
                // A stop kills the step's shell, which leads its session, so the kernel hangs
                // up the rest of the step. Ignoring SIGHUP lets cleanup traps that run after
                // their own SIGTERM finish (pacstrap unmounts /mnt/proc and friends in one);
                // `InstallControl::wait_for_stopped_steps` still kills what outlives the grace.
                let mut cmd = Command::new("env");
                cmd.args([
                    "--ignore-signal=HUP",
                    "script",
                    "-qfe",
                    "-c",
                    c.as_str(),
                    "/dev/null",
                ])
                .stdin(Stdio::null());
                cmd
            }
        };
        let (output, output_writer) = io::pipe()?;
        cmd.stdout(output_writer.try_clone()?).stderr(output_writer);
        configure_install_command(&mut cmd);
        if let Some(path) = search_path {
            cmd.env("PATH", path);
        }
        let child = cmd.spawn()?;
        // `cmd` holds this process's copies of the write end; the reader sees EOF only after
        // they are closed and the child exits.
        drop(cmd);
        Ok((child, output))
    }

    /// Writes the step's secret to the child's stdin and closes it (EOF). No-op for shell steps.
    pub fn write_secret_to_stdin(&self, child: &mut std::process::Child) -> io::Result<()> {
        let payload = match self {
            InstallCmd::Shell(_) | InstallCmd::Labeled { .. } => return Ok(()),
            // `--key-file=-` reads to EOF, so a trailing newline would become key material.
            InstallCmd::CryptsetupLuksFormat { passphrase, .. }
            | InstallCmd::CryptsetupOpen { passphrase, .. } => passphrase.as_bytes().to_vec(),
            InstallCmd::Chpasswd { entries, .. } => chpasswd_payload(entries)?,
        };
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("child missing stdin pipe"))?;
        stdin.write_all(&payload)?;
        Ok(())
    }
}

/// Builds chpasswd's stdin: one `user:password\n` line per entry, bytes taken verbatim.
/// Rejects entries that would change the line structure (see [`crate::core::credentials`]).
fn chpasswd_payload(entries: &[(String, String)]) -> io::Result<Vec<u8>> {
    if entries.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "chpasswd step has no entries",
        ));
    }
    let mut out = Vec::new();
    for (user, password) in entries {
        if let Some(e) = crate::core::credentials::username_error(user) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid username {user:?}: {e}"),
            ));
        }
        if let Some(e) = crate::core::credentials::password_error(password) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid password for {user:?}: {e}"),
            ));
        }
        out.extend_from_slice(user.as_bytes());
        out.push(b':');
        out.extend_from_slice(password.as_bytes());
        out.push(b'\n');
    }
    Ok(out)
}

pub fn configure_install_command(cmd: &mut Command) -> &mut Command {
    cmd.env("TERM", "dumb")
        .env("NO_COLOR", "1")
        .env("PACMAN_COLOR", "never")
        .env("SYSTEMD_PAGER", "cat")
        .env("SYSTEMD_COLORS", "0")
        .env("PAGER", "cat")
        .env("LESS", "FRX")
        .env(
            "PACMAN",
            "pacman --noconfirm --noprogressbar --color never --quiet",
        )
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Root and user passwords exercising every character a shell would interpret.
    const SPECIAL: &str = "a$HOME b`id`c$(touch /tmp/pwned)d\\e\"f'g:h i";

    fn chpasswd(entries: &[(&str, &str)]) -> InstallCmd {
        InstallCmd::Chpasswd {
            target_root: "/mnt".into(),
            entries: entries
                .iter()
                .map(|(u, p)| (u.to_string(), p.to_string()))
                .collect(),
        }
    }

    #[test]
    fn chpasswd_payload_is_byte_exact() {
        let payload =
            chpasswd_payload(&[("root".into(), SPECIAL.into()), ("eve".into(), ":".into())])
                .unwrap();
        let expected = format!("root:{SPECIAL}\neve::\n");
        assert_eq!(payload, expected.as_bytes());
    }

    #[test]
    fn chpasswd_log_and_debug_never_contain_the_password() {
        let cmd = chpasswd(&[("root", SPECIAL), ("eve", "hunter2")]);
        let log = cmd.for_log();
        assert_eq!(
            log,
            "arch-chroot '/mnt' chpasswd (stdin: root:<REDACTED> eve:<REDACTED>)"
        );
        let debug = format!("{cmd:?}");
        for secret in [SPECIAL, "hunter2", "pwned", "$HOME"] {
            assert!(!log.contains(secret), "{log}");
            assert!(!debug.contains(secret), "{debug}");
        }
    }

    #[test]
    fn luks_debug_never_contains_the_passphrase() {
        let cmd = InstallCmd::CryptsetupOpen {
            device: "/dev/sda2".into(),
            mapper: "cryptroot".into(),
            passphrase: "topsecret".into(),
        };
        assert!(!format!("{cmd:?}").contains("topsecret"));
    }

    #[test]
    fn chpasswd_payload_rejects_entries_that_would_add_records() {
        for (user, pw) in [
            ("root", "x\neve:owned"),
            ("root", "x\r"),
            ("ro:ot", "x"),
            ("Root", "x"),
        ] {
            assert!(
                chpasswd_payload(&[(user.into(), pw.into())]).is_err(),
                "{user:?}/{pw:?}"
            );
        }
        assert!(chpasswd_payload(&[]).is_err());
    }

    /// Writes an executable stub `name` into `dir` that records its arguments (one per line)
    /// and its stdin, then runs `extra` (shell). Returns the two record files.
    #[cfg(unix)]
    fn write_stub(
        dir: &std::path::Path,
        name: &str,
        extra: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let args_file = dir.join(format!("{name}.args"));
        let stdin_file = dir.join(format!("{name}.stdin"));
        let stub = dir.join(name);
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\n{extra}\n",
            args_file.display(),
            stdin_file.display()
        );
        // A child process writes the stub: a write descriptor held by this process could leak
        // into a sibling test's fork and make the exec below fail with ETXTBSY.
        let mut writer = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(&stub)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        assert!(writer.wait().unwrap().success());
        (args_file, stdin_file)
    }

    #[cfg(unix)]
    fn write_recording_stub(
        dir: &std::path::Path,
        name: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        write_stub(dir, name, "")
    }

    /// Runs `cmd` against the stubs in `dir` and returns its exit code and combined output.
    #[cfg(unix)]
    fn run_with_stubs(cmd: &InstallCmd, dir: &std::path::Path) -> (Option<i32>, String) {
        use std::io::Read;
        // The stubs' own `cat` and `printf` resolve through this PATH as well.
        let search_path = format!("{}:/usr/bin:/bin", dir.display());
        let (mut child, mut output) = cmd
            .spawn_with_search_path(Some(OsStr::new(&search_path)))
            .unwrap();
        cmd.write_secret_to_stdin(&mut child).unwrap();
        let mut text = String::new();
        output.read_to_string(&mut text).unwrap();
        (child.wait().unwrap().code(), text)
    }

    /// Acceptance check 2: the real spawn + stdin path, against a stub `arch-chroot`.
    #[cfg(unix)]
    #[test]
    fn chpasswd_spawn_path_sends_exact_bytes_to_stub_arch_chroot() {
        let dir = tempfile::tempdir().unwrap();
        let (args_file, stdin_file) = write_recording_stub(dir.path(), "arch-chroot");

        let cmd = chpasswd(&[("root", SPECIAL), ("eve", "p:w")]);
        assert_eq!(run_with_stubs(&cmd, dir.path()).0, Some(0));

        assert_eq!(
            std::fs::read_to_string(&args_file).unwrap(),
            "/mnt\nchpasswd\n"
        );
        assert_eq!(
            std::fs::read(&stdin_file).unwrap(),
            format!("root:{SPECIAL}\neve:p:w\n").into_bytes()
        );
    }

    /// `--key-file=-` reads to EOF, so the stdin bytes are the key: no newline may be added.
    #[cfg(unix)]
    #[test]
    fn luks_steps_send_exactly_the_passphrase_to_stub_cryptsetup() {
        let dir = tempfile::tempdir().unwrap();
        let (args_file, stdin_file) = write_recording_stub(dir.path(), "cryptsetup");

        let format = InstallCmd::CryptsetupLuksFormat {
            device: "/dev/vdz2".into(),
            passphrase: SPECIAL.into(),
        };
        assert_eq!(run_with_stubs(&format, dir.path()).0, Some(0));
        assert_eq!(
            std::fs::read_to_string(&args_file).unwrap(),
            "luksFormat\n--type\nluks2\n-q\n--key-file=-\n/dev/vdz2\n"
        );
        assert_eq!(std::fs::read(&stdin_file).unwrap(), SPECIAL.as_bytes());

        let open = InstallCmd::CryptsetupOpen {
            device: "/dev/vdz2".into(),
            mapper: "cryptroot".into(),
            passphrase: "p w\\".into(),
        };
        assert_eq!(run_with_stubs(&open, dir.path()).0, Some(0));
        assert_eq!(
            std::fs::read_to_string(&args_file).unwrap(),
            "open\n--type\nluks\n--key-file=-\n/dev/vdz2\ncryptroot\n"
        );
        assert_eq!(std::fs::read(&stdin_file).unwrap(), b"p w\\");
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_step_error_message_reaches_the_install_output() {
        let dir = tempfile::tempdir().unwrap();
        write_stub(
            dir.path(),
            "cryptsetup",
            "echo 'Device /dev/vdz2 is in use.' >&2; exit 5",
        );
        let cmd = InstallCmd::CryptsetupOpen {
            device: "/dev/vdz2".into(),
            mapper: "cryptroot".into(),
            passphrase: "secret".into(),
        };
        let (code, output) = run_with_stubs(&cmd, dir.path());
        assert_eq!(code, Some(5));
        assert_eq!(output, "Device /dev/vdz2 is in use.\n");
    }

    #[test]
    fn chpasswd_with_invalid_entry_is_not_spawned() {
        let cmd = chpasswd(&[("root", "x\nevil:y")]);
        let err = cmd
            .spawn_with_search_path(Some(OsStr::new("/nonexistent")))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
