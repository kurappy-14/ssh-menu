mod cli;
mod config;
mod menu;
mod ssh;

use std::env;
use std::ffi::OsString;
use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process;

use cli::Command;
use config::ConfigError;
use menu::Outcome;

fn main() {
    process::exit(run());
}

fn run() -> i32 {
    let args: Vec<OsString> = env::args_os().skip(1).collect();

    let command = match cli::parse(&args) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("ssh-menu: {message}");
            eprintln!("Try 'ssh-menu --help' for more information.");
            return 2;
        }
    };

    match command {
        Command::Help => {
            print!("{}", cli::HELP);
            0
        }
        Command::Version => {
            println!("ssh-menu {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Command::List { config } => run_list(config.as_deref()),
        Command::Menu { config } => run_menu(config.as_deref()),
    }
}

fn home_dir() -> Option<PathBuf> {
    let non_empty = |value: OsString| {
        if value.is_empty() {
            None
        } else {
            Some(PathBuf::from(value))
        }
    };

    #[cfg(windows)]
    {
        if let Some(home) = env::var_os("USERPROFILE").and_then(non_empty) {
            return Some(home);
        }
        if let (Some(drive), Some(path)) = (env::var_os("HOMEDRIVE"), env::var_os("HOMEPATH")) {
            let mut home = PathBuf::from(drive);
            home.push(path);
            return Some(home);
        }
    }

    env::var_os("HOME").and_then(non_empty)
}

/// Returns the configuration path to read and the directory that relative
/// Include paths are resolved against.
fn resolve_paths(config: Option<&Path>) -> Result<(PathBuf, PathBuf), ConfigError> {
    let home = home_dir()
        .ok_or_else(|| ConfigError::new("cannot determine the home directory (HOME is not set)"))?;
    let ssh_dir = home.join(".ssh");
    let path = match config {
        Some(path) => path.to_path_buf(),
        None => ssh_dir.join("config"),
    };
    Ok((path, ssh_dir))
}

fn report(error: ConfigError) -> i32 {
    eprintln!("ssh-menu: {error}");
    1
}

fn run_list(config: Option<&Path>) -> i32 {
    let (path, ssh_dir) = match resolve_paths(config) {
        Ok(paths) => paths,
        Err(error) => return report(error),
    };
    let hosts = match config::load(&path, &ssh_dir) {
        Ok(hosts) => hosts,
        Err(error) => return report(error),
    };

    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());
    for profile in &hosts {
        if let Err(error) = writeln!(output, "{}", profile.alias) {
            return write_error(error);
        }
    }
    if let Err(error) = output.flush() {
        return write_error(error);
    }
    0
}

fn write_error(error: io::Error) -> i32 {
    if error.kind() == io::ErrorKind::BrokenPipe {
        // e.g. `ssh-menu --list | head`: not an error for the user.
        return 0;
    }
    eprintln!("ssh-menu: cannot write to standard output: {error}");
    1
}

fn run_menu(config: Option<&Path>) -> i32 {
    let (path, ssh_dir) = match resolve_paths(config) {
        Ok(paths) => paths,
        Err(error) => return report(error),
    };
    let hosts = match config::load(&path, &ssh_dir) {
        Ok(hosts) => hosts,
        Err(error) => return report(error),
    };

    if hosts.is_empty() {
        eprintln!("ssh-menu: no host aliases found in {}", path.display());
        return 1;
    }

    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("ssh-menu: the menu needs an interactive terminal");
        return 1;
    }

    match menu::select(&hosts) {
        Ok(Outcome::Selected(host)) => ssh::connect(config, &host),
        Ok(Outcome::Cancelled) => 0,
        Ok(Outcome::Interrupted) => 130,
        Err(error) => {
            eprintln!("ssh-menu: cannot run the menu: {error}");
            1
        }
    }
}
