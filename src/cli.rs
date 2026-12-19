//! Command-line parsing. Help and version are resolved before any SSH
//! configuration is read.

use std::ffi::OsString;
use std::path::PathBuf;

pub const HELP: &str = concat!(
    "ssh-menu ",
    env!("CARGO_PKG_VERSION"),
    "\n",
    "Search OpenSSH Host aliases in a terminal menu and connect with ssh.\n",
    "\n",
    "Usage:\n",
    "  ssh-menu [-F <config>]\n",
    "  ssh-menu [-F <config>] --list\n",
    "  ssh-menu -h | --help\n",
    "  ssh-menu -v | --version\n",
    "\n",
    "Options:\n",
    "  -F <config>    Read an alternative SSH configuration file and pass it to ssh.\n",
    "      --list     Print all host aliases in menu order, then exit.\n",
    "  -h, --help     Show this help and exit.\n",
    "  -v, --version  Show the version and exit.\n",
    "\n",
    "Keys:\n",
    "  Up / Down      Move the selection\n",
    "  text           Incremental search (case-insensitive, space-separated keywords)\n",
    "  Backspace      Delete the last character\n",
    "  Ctrl+U         Clear the search\n",
    "  Enter          Connect to the selected host\n",
    "  F2             Show selected profile details\n",
    "  Esc            Clear the search, or exit when it is empty\n",
    "  Ctrl+C         Exit with status 130\n",
    "\n",
    "The default configuration file is ~/.ssh/config. Include directives are\n",
    "expanded in place; wildcard and negated Host patterns are not listed.\n"
);

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    List { config: Option<PathBuf> },
    Menu { config: Option<PathBuf> },
}

/// Parses arguments (without the program name).
pub fn parse(args: &[OsString]) -> Result<Command, String> {
    // Help and version must work even when the SSH configuration is missing,
    // so they win over every other argument.
    if args
        .iter()
        .any(|arg| arg.to_str() == Some("-h") || arg.to_str() == Some("--help"))
    {
        return Ok(Command::Help);
    }
    if args
        .iter()
        .any(|arg| arg.to_str() == Some("-v") || arg.to_str() == Some("--version"))
    {
        return Ok(Command::Version);
    }

    let mut config = None;
    let mut list = false;
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        match arg.to_str() {
            Some("--list") => list = true,
            Some("-F") => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "-F requires a path argument".to_string())?;
                config = Some(PathBuf::from(value));
            }
            Some(flag) if flag.starts_with('-') && flag != "-" => {
                return Err(format!("unknown option: {flag}"));
            }
            Some(value) => return Err(format!("unexpected argument: {value}")),
            None => return Err("arguments must be valid UTF-8".to_string()),
        }
        index += 1;
    }

    Ok(if list {
        Command::List { config }
    } else {
        Command::Menu { config }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn no_arguments_opens_the_menu() {
        assert_eq!(parse(&[]).unwrap(), Command::Menu { config: None });
    }

    #[test]
    fn list_can_use_a_custom_config() {
        assert_eq!(
            parse(&args(&["-F", "some file", "--list"])).unwrap(),
            Command::List {
                config: Some(PathBuf::from("some file"))
            }
        );
    }

    #[test]
    fn help_and_version_ignore_other_arguments() {
        assert_eq!(parse(&args(&["--bogus", "-h"])).unwrap(), Command::Help);
        assert_eq!(parse(&args(&["-F", "-v"])).unwrap(), Command::Version);
    }

    #[test]
    fn rejects_unknown_options_and_missing_values() {
        assert!(parse(&args(&["--bogus"]))
            .unwrap_err()
            .contains("unknown option"));
        assert!(parse(&args(&["-F"]))
            .unwrap_err()
            .contains("requires a path"));
        assert!(parse(&args(&["extra"]))
            .unwrap_err()
            .contains("unexpected argument"));
    }
}
