//! Static extraction of `Host` aliases from OpenSSH configuration files.
//!
//! The parser never evaluates `Host`/`Match` conditions and never executes
//! anything from the configuration. `Include` directives are expanded in
//! place, and only concrete host names are kept.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const BOM: char = '\u{feff}';

/// A configuration file could not be read or contains an include cycle.
#[derive(Debug)]
pub struct ConfigError {
    message: String,
}

impl ConfigError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

/// Reads `path`, expands `Include` directives (relative to `ssh_dir`) and
/// returns the host aliases in order of first appearance.
pub fn load(path: &Path, ssh_dir: &Path) -> Result<Vec<String>, ConfigError> {
    let home = ssh_dir.parent().unwrap_or(ssh_dir);
    let mut loader = Loader {
        home: home.to_path_buf(),
        ssh_dir: ssh_dir.to_path_buf(),
        hosts: Vec::new(),
        seen: HashSet::new(),
        stack: Vec::new(),
    };
    loader.load_file(path)?;
    Ok(loader.hosts)
}

struct Loader {
    home: PathBuf,
    ssh_dir: PathBuf,
    hosts: Vec<String>,
    seen: HashSet<String>,
    stack: Vec<PathBuf>,
}

impl Loader {
    fn load_file(&mut self, path: &Path) -> Result<(), ConfigError> {
        let bytes = fs::read(path)
            .map_err(|e| ConfigError::new(format!("cannot read {}: {e}", path.display())))?;

        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if self.stack.contains(&canonical) {
            return Err(ConfigError::new(format!(
                "include cycle detected: {}",
                canonical.display()
            )));
        }

        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix(BOM).unwrap_or(&text);

        self.stack.push(canonical);
        let result = self.parse(text, path);
        self.stack.pop();
        result
    }

    fn parse(&mut self, text: &str, path: &Path) -> Result<(), ConfigError> {
        for (index, raw) in text.split('\n').enumerate() {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let line = line.trim_start();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            let (keyword, rest) = split_directive(line);
            match keyword.to_ascii_lowercase().as_str() {
                "host" => self.add_hosts(&tokenize(rest)),
                "include" => {
                    for pattern in tokenize(rest) {
                        for file in self.expand_include(&pattern, path, index + 1)? {
                            self.load_file(&file)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn add_hosts(&mut self, names: &[String]) {
        for name in names {
            if name.is_empty() || name.starts_with('!') || name.contains('*') || name.contains('?')
            {
                continue;
            }
            if self.seen.insert(name.clone()) {
                self.hosts.push(name.clone());
            }
        }
    }

    fn expand_include(
        &self,
        pattern: &str,
        source: &Path,
        line: usize,
    ) -> Result<Vec<PathBuf>, ConfigError> {
        if pattern.is_empty() {
            return Ok(Vec::new());
        }

        let expanded = if pattern == "~" {
            self.home.clone()
        } else if let Some(rest) = pattern.strip_prefix("~/") {
            self.home.join(rest)
        } else {
            PathBuf::from(pattern)
        };

        let full = if expanded.is_absolute() {
            expanded
        } else {
            // OpenSSH resolves relative Include paths against ~/.ssh, even
            // when an alternative configuration file is used with -F.
            self.ssh_dir.join(expanded)
        };

        let mut glob_pattern = full.to_string_lossy().into_owned();
        if cfg!(windows) {
            glob_pattern = glob_pattern.replace('\\', "/");
        }

        let entries = glob::glob(&glob_pattern).map_err(|e| {
            ConfigError::new(format!(
                "{}:{line}: invalid Include pattern '{pattern}': {e}",
                source.display()
            ))
        })?;

        let mut files = Vec::new();
        for entry in entries {
            match entry {
                Ok(candidate) if candidate.is_file() => files.push(candidate),
                Ok(_) => {}
                Err(e) => {
                    return Err(ConfigError::new(format!(
                        "cannot read {}: {}",
                        e.path().display(),
                        e.error()
                    )))
                }
            }
        }
        // Dictionary order is what OpenSSH uses for a single wildcard.
        files.sort();
        Ok(files)
    }
}

/// Splits `Host foo` / `Host=foo` into the lower-cased keyword candidate and
/// the remaining argument text.
fn split_directive(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let keyword = &line[..end];
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    (keyword, rest)
}

/// Splits a directive's arguments on whitespace, honouring double quotes as
/// OpenSSH does for Include paths. Backslashes are literal so that Windows
/// paths survive unchanged.
fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quoted = false;

    for c in input.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }

    if started {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ssh-menu-config-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.0.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ssh_dir(dir: &TempDir) -> PathBuf {
        let path = dir.0.join(".ssh");
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn splits_directives_with_whitespace_or_equals() {
        assert_eq!(
            split_directive("Host  dev staging"),
            ("Host", "dev staging")
        );
        assert_eq!(split_directive("Host=dev"), ("Host", "dev"));
        assert_eq!(
            split_directive("  include=~/.ssh/other"),
            ("include", "~/.ssh/other")
        );
    }

    #[test]
    fn tokenizes_quoted_arguments() {
        assert_eq!(
            tokenize(r#"a "b c" d\e"#),
            vec!["a".to_string(), "b c".to_string(), r"d\e".to_string()]
        );
        // Windows paths keep their separators, quoted or not.
        assert_eq!(
            tokenize(r#""C:\Users\me\.ssh\conf.d\*" C:\Windows\*"#),
            vec![
                r"C:\Users\me\.ssh\conf.d\*".to_string(),
                r"C:\Windows\*".to_string()
            ]
        );
    }

    #[test]
    fn expands_include_in_place_and_deduplicates() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let included = dir.write("extra.conf", "Host * !blocked qa test? staging\n");
        let config = dir.write(
            "config",
            &format!(
                "Host dev staging\nInclude \"{}\"\nHost dev prod\n",
                included.display()
            ),
        );

        let hosts = load(&config, &ssh).unwrap();
        assert_eq!(hosts, vec!["dev", "staging", "qa", "prod"]);
    }

    #[test]
    fn include_supports_nested_wildcards_and_sorted_files() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        dir.write(
            ".ssh/config.d/20-b.conf",
            "Host beta\nInclude config.d/nested/*.conf\n",
        );
        dir.write(".ssh/config.d/10-a.conf", "Host alpha\n");
        dir.write(".ssh/config.d/nested/00.conf", "Host nested\n");
        dir.write(".ssh/config.d/nested/01.conf", "Host alpha\n");
        let config = dir.write("config", "Include config.d/*.conf\nHost top\n");

        let hosts = load(&config, &ssh).unwrap();
        assert_eq!(hosts, vec!["alpha", "beta", "nested", "top"]);
    }

    #[test]
    fn relative_include_paths_are_resolved_against_ssh_dir() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        dir.write(".ssh/conf.d/x.conf", "Host from-ssh-dir\n");
        let config = dir.write("custom-config", "Include conf.d/*.conf\n");

        let hosts = load(&config, &ssh).unwrap();
        assert_eq!(hosts, vec!["from-ssh-dir"]);
    }

    #[test]
    fn unmatched_include_is_ignored() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write("config", "Host a\nInclude missing/*.conf\nHost b\n");

        let hosts = load(&config, &ssh).unwrap();
        assert_eq!(hosts, vec!["a", "b"]);
    }

    #[test]
    fn include_cycle_is_an_error() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let a = dir.write(
            "a.conf",
            &format!("Host a\nInclude {}\n", dir.0.join("b.conf").display()),
        );
        dir.write("b.conf", &format!("Host b\nInclude \"{}\"\n", a.display()));

        let error = load(&a, &ssh).unwrap_err();
        assert!(error.to_string().contains("include cycle"), "{error}");
    }

    #[test]
    fn accepts_bom_crlf_comments_and_case_insensitive_keywords() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write(
            "config",
            "\u{feff}# comment\r\nhOsT first second\r\n\r\nHOST\tthird\r\n",
        );

        let hosts = load(&config, &ssh).unwrap();
        assert_eq!(hosts, vec!["first", "second", "third"]);
    }

    #[test]
    fn deduplicates_exact_names_only() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write("config", "Host dev dev DEV\nHost dev\n");

        let hosts = load(&config, &ssh).unwrap();
        assert_eq!(hosts, vec!["dev", "DEV"]);
    }

    #[test]
    fn missing_file_is_an_error() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let error = load(&dir.0.join("nope"), &ssh).unwrap_err();
        assert!(error.to_string().contains("cannot read"), "{error}");
    }
}
