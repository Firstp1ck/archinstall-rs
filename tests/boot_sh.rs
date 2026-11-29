//! Hermetic tests for installer flag forwarding in `boot.sh`.
//!
//! `boot.sh` runs inside a temp dir whose path contains a space, with `PATH`
//! restricted to a stub directory. A stub terminal emulator runs the exact
//! `bash -lc <command>` string that `boot.sh` builds (as `bash -c`, so the host
//! `/etc/profile` cannot change the result), and a stub `run-tui.sh` records the
//! argv it receives. Nothing is installed, downloaded or displayed.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TOOLS: &[&str] = &["dirname", "date", "mkdir", "touch", "tee", "chmod", "cat"];

fn find_tool(name: &str) -> Option<PathBuf> {
    ["/usr/bin", "/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|p| p.is_file())
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Sandbox {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    script_dir: PathBuf,
    stub_bin: PathBuf,
    bash: PathBuf,
}

impl Sandbox {
    /// Returns `None` when the host lacks bash or a needed coreutils binary.
    fn new(terminal: &str) -> Option<Self> {
        let bash = find_tool("bash")?;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let script_dir = root.join("dir with space");
        let stub_bin = root.join("stub-bin");
        fs::create_dir_all(&script_dir).unwrap();
        fs::create_dir_all(&stub_bin).unwrap();

        for tool in TOOLS {
            std::os::unix::fs::symlink(find_tool(tool)?, stub_bin.join(tool)).unwrap();
        }

        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("boot.sh");
        fs::copy(&src, script_dir.join("boot.sh")).unwrap();
        write_exec(
            &script_dir.join("archinstall-rs"),
            &format!("#!{}\nexit 0\n", bash.display()),
        );
        write_exec(
            &script_dir.join("run-tui.sh"),
            &format!(
                "#!{}\n: > \"$ARGS_OUT\"\nfor a in \"$@\"; do printf '%s\\0' \"$a\" >> \"$ARGS_OUT\"; done\n",
                bash.display()
            ),
        );
        write_exec(
            &stub_bin.join(terminal),
            &format!(
                "#!{bash}\nprintf '%s' {terminal} > \"$TERM_OUT\"\n\
                 while (( $# > 0 )); do\n  if [[ \"$1\" == -lc ]]; then exec {bash} -c \"$2\"; fi\n  shift\ndone\nexit 97\n",
                bash = bash.display(),
            ),
        );

        Some(Self {
            _tmp: tmp,
            root,
            script_dir,
            stub_bin,
            bash,
        })
    }

    fn args_out(&self) -> PathBuf {
        self.root.join("args.out")
    }

    fn term_out(&self) -> PathBuf {
        self.root.join("term.out")
    }

    fn run(&self, installer_flags: Option<&str>, args: &[&str]) -> Output {
        let mut cmd = Command::new(&self.bash);
        cmd.arg(self.script_dir.join("boot.sh"))
            .args(args)
            .env_clear()
            .env("PATH", &self.stub_bin)
            .env("HOME", &self.root)
            .env("DISPLAY", ":99")
            .env("LOG_FILE", self.root.join("boot.log"))
            .env("ARGS_OUT", self.args_out())
            .env("TERM_OUT", self.term_out())
            .current_dir(&self.root);
        if let Some(flags) = installer_flags {
            cmd.env("INSTALLER_FLAGS", flags);
        }
        cmd.output().unwrap()
    }

    /// The argv `run-tui.sh` received, or `None` if it never ran.
    fn wrapper_args(&self) -> Option<Vec<String>> {
        let raw = fs::read(self.args_out()).ok()?;
        Some(
            raw.split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8(s.to_vec()).unwrap())
                .collect(),
        )
    }
}

fn sandbox(terminal: &str) -> Option<Sandbox> {
    let sb = Sandbox::new(terminal);
    if sb.is_none() {
        eprintln!("skipping boot.sh test: bash or coreutils not found in /usr/bin or /bin");
    }
    sb
}

fn assert_forwarded(sb: &Sandbox, out: &Output, expected: &[&str]) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let log = fs::read_to_string(sb.root.join("boot.log")).unwrap_or_default();
    assert!(
        out.status.success(),
        "boot.sh failed: {:?}\nstderr:\n{stderr}\nlog:\n{log}",
        out.status
    );
    let got = sb
        .wrapper_args()
        .unwrap_or_else(|| panic!("run-tui.sh was not invoked\nstderr:\n{stderr}\nlog:\n{log}"));
    assert_eq!(got, expected, "stderr:\n{stderr}\nlog:\n{log}");
}

#[test]
fn boot_sh_forwards_env_installer_flags() {
    let Some(sb) = sandbox("foot") else { return };
    let out = sb.run(Some("--dry-run --debug"), &[]);
    assert_forwarded(&sb, &out, &["--dry-run", "--debug"]);
}

#[test]
fn boot_sh_forwards_positional_flags() {
    let Some(sb) = sandbox("foot") else { return };
    let out = sb.run(None, &["--dry-run", "--debug"]);
    assert_forwarded(&sb, &out, &["--dry-run", "--debug"]);
}

#[test]
fn boot_sh_appends_positional_after_env_flags() {
    let Some(sb) = sandbox("foot") else { return };
    let out = sb.run(Some("--dry-run"), &["--debug"]);
    assert_forwarded(&sb, &out, &["--dry-run", "--debug"]);
}

#[test]
fn boot_sh_forwards_no_flags_by_default() {
    let Some(sb) = sandbox("foot") else { return };
    let out = sb.run(None, &[]);
    assert_forwarded(&sb, &out, &[]);
}

#[test]
fn boot_sh_keeps_positional_args_with_spaces_intact() {
    let Some(sb) = sandbox("foot") else { return };
    let out = sb.run(None, &["--config", "my config.toml", "it's"]);
    assert_forwarded(&sb, &out, &["--config", "my config.toml", "it's"]);
}

#[test]
fn boot_sh_forwards_flags_through_each_graphical_launcher() {
    for terminal in ["foot", "kitty", "xterm"] {
        let Some(sb) = sandbox(terminal) else { return };
        let out = sb.run(Some("--dry-run"), &["--debug"]);
        assert_forwarded(&sb, &out, &["--dry-run", "--debug"]);
        assert_eq!(
            fs::read_to_string(sb.term_out()).unwrap(),
            terminal,
            "expected the {terminal} branch to launch the installer"
        );
    }
}

#[test]
fn boot_sh_rejects_installer_flags_as_positional_argument() {
    let Some(sb) = sandbox("foot") else { return };
    let out = sb.run(None, &["INSTALLER_FLAGS=--dry-run --debug"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr:\n{stderr}");
    assert!(
        stderr.contains("INSTALLER_FLAGS=\"--dry-run --debug\" ./boot.sh"),
        "missing env-form hint:\n{stderr}"
    );
    assert!(
        stderr.contains("./boot.sh --dry-run --debug"),
        "missing positional-form hint:\n{stderr}"
    );
    assert!(
        sb.wrapper_args().is_none(),
        "installer must not start in live mode after the mistake"
    );
}
