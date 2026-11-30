use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes an executable file through a child process.
///
/// If the test process held the write descriptor itself, a sibling test thread could fork while
/// it is open, and executing the file would then fail with ETXTBSY until that fork execs.
pub fn write_exec(path: &Path, body: &str) {
    let mut child = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn sh to write stub");
    child
        .stdin
        .take()
        .expect("stub stdin")
        .write_all(body.as_bytes())
        .expect("write stub body");
    let status = child.wait().expect("wait for stub writer");
    assert!(
        status.success(),
        "writing {} failed: {status}",
        path.display()
    );
}
