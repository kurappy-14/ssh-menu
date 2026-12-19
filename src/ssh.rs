//! Hands the selected alias to the system OpenSSH client.

use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

/// Runs `ssh [-F config] -- host` with inherited standard streams and returns
/// the exit code to propagate. `--` keeps an alias that starts with `-` from
/// being parsed as an ssh option.
pub fn connect(config: Option<&Path>, host: &str) -> i32 {
    let mut command = Command::new("ssh");
    if let Some(path) = config {
        command.arg("-F").arg(path);
    }
    command.arg("--").arg(host);
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    match command.status() {
        Ok(status) => exit_code(status),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("ssh-menu: ssh command not found in PATH");
            127
        }
        Err(error) => {
            eprintln!("ssh-menu: failed to run ssh: {error}");
            1
        }
    }
}

#[cfg(unix)]
fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;

    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}

#[cfg(not(unix))]
fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}
