//! End-to-end tests for the command-line interface.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ssh-menu-cli-test-{}-{unique}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, relative: &str, contents: &str) -> PathBuf {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run<I, S>(args: I, home: &Path) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new(env!("CARGO_BIN_EXE_ssh-menu"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn list_expands_includes_and_filters_patterns_in_order() {
    let dir = TempDir::new();
    let include = dir.write(
        "included dir/extra config",
        "Host * !blocked qa test? staging\n",
    );
    let config = dir.write(
        "config dir/main config",
        &format!(
            "Host dev staging\nInclude \"{}\"\nHost dev prod\n",
            include.display()
        ),
    );

    let output = run(
        [OsStr::new("-F"), config.as_os_str(), OsStr::new("--list")],
        dir.path(),
    );

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "dev\nstaging\nqa\nprod\n");
}

#[test]
fn help_and_version_do_not_require_a_configuration_file() {
    let dir = TempDir::new();

    let help = run(["--help"], dir.path());
    assert_eq!(help.status.code(), Some(0), "{}", stderr(&help));
    let help_text = stdout(&help);
    assert!(help_text.contains("Usage:"), "{help_text}");
    assert!(help_text.contains("Enter"), "{help_text}");
    assert!(help_text.contains("Esc"), "{help_text}");
    assert!(help_text.contains("F2"), "{help_text}");

    let version = run(["-v"], dir.path());
    assert_eq!(version.status.code(), Some(0), "{}", stderr(&version));
    assert_eq!(stdout(&version), "ssh-menu 0.2.1\n");
}

#[test]
fn list_still_outputs_aliases_only_when_profile_settings_are_present() {
    let dir = TempDir::new();
    let config = dir.write(
        "config",
        "Host dev\n    HostName dev.example.com\n    User alice\n    Port 2222\n",
    );
    let output = run(
        [OsStr::new("-F"), config.as_os_str(), OsStr::new("--list")],
        dir.path(),
    );

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "dev\n");
}

#[test]
fn missing_configuration_file_fails_with_status_1() {
    let dir = TempDir::new();
    let output = run(
        [
            OsStr::new("-F"),
            dir.path().join("missing").as_os_str(),
            OsStr::new("--list"),
        ],
        dir.path(),
    );

    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("cannot read"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn configuration_without_hosts_lists_nothing_but_fails_in_the_menu() {
    let dir = TempDir::new();
    let config = dir.write("config", "Host *\n# nothing concrete\n");

    let list = run(
        [OsStr::new("-F"), config.as_os_str(), OsStr::new("--list")],
        dir.path(),
    );
    assert_eq!(list.status.code(), Some(0), "{}", stderr(&list));
    assert_eq!(stdout(&list), "");

    let menu = run([OsStr::new("-F"), config.as_os_str()], dir.path());
    assert_eq!(menu.status.code(), Some(1));
    assert!(
        stderr(&menu).contains("no host aliases"),
        "{}",
        stderr(&menu)
    );
}

#[test]
fn menu_requires_an_interactive_terminal() {
    let dir = TempDir::new();
    let config = dir.write("config", "Host dev\n");

    let output = run([OsStr::new("-F"), config.as_os_str()], dir.path());
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("interactive terminal"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn unknown_options_exit_with_status_2() {
    let dir = TempDir::new();
    let output = run(["--bogus"], dir.path());

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("unknown option"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn include_cycle_is_reported() {
    let dir = TempDir::new();
    let a = dir.write("a.conf", "");
    let b = dir.write("b.conf", &format!("Include \"{}\"\n", a.display()));
    fs::write(&a, format!("Host a\nInclude \"{}\"\n", b.display())).unwrap();

    let output = run(
        [OsStr::new("-F"), a.as_os_str(), OsStr::new("--list")],
        dir.path(),
    );

    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("include cycle"),
        "{}",
        stderr(&output)
    );
}
