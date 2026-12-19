//! Static parsing and profile resolution for OpenSSH configuration files.
//!
//! `Host` patterns are evaluated for display purposes. `Match` conditions are
//! deliberately never evaluated, and configuration commands are never run.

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

/// A concrete alias and its statically resolved values for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub alias: String,
    pub user: String,
    pub destination: String,
    /// Lines shown in the profile-detail view.
    pub details: Vec<String>,
}

/// Reads `path`, expands `Include` directives in place, and resolves all
/// concrete host aliases in first-appearance order.
pub fn load(path: &Path, ssh_dir: &Path) -> Result<Vec<Profile>, ConfigError> {
    let home = ssh_dir.parent().unwrap_or(ssh_dir);
    let mut loader = Loader {
        home: home.to_path_buf(),
        ssh_dir: ssh_dir.to_path_buf(),
        aliases: Vec::new(),
        seen: HashSet::new(),
        blocks: vec![Block::global()],
        directives: Vec::new(),
        current_block: 0,
        enclosing: None,
        stack: Vec::new(),
    };
    loader.load_file(path)?;

    let local_user = local_user();
    Ok(loader
        .aliases
        .iter()
        .map(|alias| resolve_profile(alias, &loader.blocks, &loader.directives, &local_user))
        .collect())
}

fn local_user() -> String {
    #[cfg(windows)]
    let vars = ["USERNAME", "USER"];
    #[cfg(not(windows))]
    let vars = ["USER", "USERNAME"];

    vars.iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "unknown".to_string())
}

#[derive(Clone, Debug)]
struct SourceLine {
    path: PathBuf,
    number: usize,
    text: String,
}

impl SourceLine {
    fn location(&self) -> String {
        format!("{}:{}", self.path.display(), self.number)
    }

    fn detail(&self) -> String {
        format!("{}  {}", self.location(), self.text.trim_end())
    }
}

#[derive(Clone, Debug)]
struct Directive {
    /// Block that must apply for this directive to take effect.
    block: usize,
    keyword: String,
    values: Vec<String>,
    source: SourceLine,
}

#[derive(Clone, Debug)]
enum BlockKind {
    Global,
    Host(Vec<String>),
    Match,
}

#[derive(Clone, Debug)]
struct Block {
    kind: BlockKind,
    /// Enclosing block when this block was opened from an included file.
    /// OpenSSH only applies such a block when the enclosing block also
    /// applies, so `Include` inside a `Host` or `Match` block is conditional.
    parent: Option<usize>,
    raw_lines: Vec<SourceLine>,
}

impl Block {
    fn global() -> Self {
        Self {
            kind: BlockKind::Global,
            parent: None,
            raw_lines: Vec::new(),
        }
    }

    fn new(kind: BlockKind, header: SourceLine, parent: Option<usize>) -> Self {
        Self {
            kind,
            parent,
            raw_lines: vec![header],
        }
    }
}

struct Loader {
    home: PathBuf,
    ssh_dir: PathBuf,
    aliases: Vec<String>,
    seen: HashSet<String>,
    blocks: Vec<Block>,
    /// All directives in source order, each with the block that conditions it.
    directives: Vec<Directive>,
    current_block: usize,
    /// Block that also has to apply for blocks opened in the file currently
    /// being parsed. Set while an `Include` is expanded.
    enclosing: Option<usize>,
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
            let raw = raw.strip_suffix('\r').unwrap_or(raw);
            let source = SourceLine {
                path: path.to_path_buf(),
                number: index + 1,
                text: raw.to_string(),
            };
            let line = raw.trim_start();
            if line.is_empty() || line.starts_with('#') {
                self.blocks[self.current_block].raw_lines.push(source);
                continue;
            }

            let (keyword, rest) = split_directive(line);
            match keyword.to_ascii_lowercase().as_str() {
                "host" => {
                    let patterns = tokenize(rest);
                    self.add_aliases(&patterns);
                    self.blocks.push(Block::new(
                        BlockKind::Host(patterns),
                        source,
                        self.enclosing,
                    ));
                    self.current_block = self.blocks.len() - 1;
                }
                "match" => {
                    self.blocks
                        .push(Block::new(BlockKind::Match, source, self.enclosing));
                    self.current_block = self.blocks.len() - 1;
                }
                "include" => {
                    self.blocks[self.current_block]
                        .raw_lines
                        .push(source.clone());
                    // OpenSSH expands the included files at this point but
                    // keeps the surrounding block: blocks opened by an included
                    // file are conditional on the block that included them, and
                    // the following lines of this file stay in the current
                    // block.
                    let current_block = self.current_block;
                    let enclosing = self.enclosing;
                    for pattern in tokenize(rest) {
                        for file in self.expand_include(&pattern, path, index + 1)? {
                            self.current_block = current_block;
                            self.enclosing = self.conditional_parent(current_block);
                            self.load_file(&file)?;
                        }
                    }
                    self.current_block = current_block;
                    self.enclosing = enclosing;
                }
                _ => {
                    let values = tokenize(rest);
                    self.blocks[self.current_block]
                        .raw_lines
                        .push(source.clone());
                    self.directives.push(Directive {
                        block: self.current_block,
                        keyword: keyword.to_ascii_lowercase(),
                        values,
                        source,
                    });
                }
            }
        }
        Ok(())
    }

    /// Block that conditions the blocks opened in the file currently being
    /// parsed. The global section never conditions anything.
    fn conditional_parent(&self, block: usize) -> Option<usize> {
        match self.blocks[block].kind {
            BlockKind::Global => None,
            _ => Some(block),
        }
    }

    fn add_aliases(&mut self, patterns: &[String]) {
        for name in patterns {
            if name.is_empty() || name.starts_with('!') || name.contains('*') || name.contains('?')
            {
                continue;
            }
            if self.seen.insert(name.clone()) {
                self.aliases.push(name.clone());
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

fn resolve_profile(
    alias: &str,
    blocks: &[Block],
    directives: &[Directive],
    local_user: &str,
) -> Profile {
    let mut user: Option<(String, SourceLine)> = None;
    let mut hostname: Option<(String, String, SourceLine)> = None;
    let mut port: Option<(String, SourceLine)> = None;
    let mut identity_files: Vec<(String, SourceLine)> = Vec::new();

    // Directives are visited in source order, so the first value that applies
    // wins exactly as it does for OpenSSH.
    for directive in directives {
        if !block_applies(directive.block, blocks, alias) {
            continue;
        }
        let Some(value) = directive.values.first() else {
            continue;
        };
        match directive.keyword.as_str() {
            "user" if user.is_none() => {
                user = Some((value.clone(), directive.source.clone()));
            }
            "hostname" if hostname.is_none() => {
                hostname = Some((
                    value.clone(),
                    value.replace("%h", alias),
                    directive.source.clone(),
                ));
            }
            "port" if port.is_none() => {
                port = Some((value.clone(), directive.source.clone()));
            }
            "identityfile" => {
                identity_files.push((value.clone(), directive.source.clone()));
            }
            _ => {}
        }
    }

    let matching_host_blocks: Vec<&Block> = blocks
        .iter()
        .enumerate()
        .filter(|(index, block)| {
            matches!(block.kind, BlockKind::Host(_)) && block_applies(*index, blocks, alias)
        })
        .map(|(_, block)| block)
        .collect();

    let effective_user = user
        .as_ref()
        .map(|(value, _)| value.clone())
        .unwrap_or_else(|| local_user.to_string());
    let effective_hostname = hostname
        .as_ref()
        .map(|(_, resolved, _)| resolved.clone())
        .unwrap_or_else(|| alias.to_string());
    let parsed_port = port.as_ref().map(|(value, _)| parse_port(value));
    let effective_port = match parsed_port {
        Some(Some(value)) => value,
        Some(None) | None => 22,
    };
    let destination = match (&port, parsed_port) {
        (Some((value, _)), Some(None)) => {
            format!("{effective_hostname} [INVALID PORT: {value}]")
        }
        _ => format_destination(&effective_hostname, effective_port),
    };

    let mut details = vec!["Effective settings".to_string()];
    details.push(setting_line(
        "User",
        &effective_user,
        user.as_ref().map(|(_, source)| source),
        user.is_none().then_some("local account default"),
    ));
    let configured_hostname = hostname
        .as_ref()
        .map(|(configured, _, _)| configured.as_str())
        .unwrap_or(alias);
    details.push(setting_line(
        "HostName (config)",
        configured_hostname,
        hostname.as_ref().map(|(_, _, source)| source),
        hostname.is_none().then_some("Host alias default"),
    ));
    details.push(format!(
        "HostName (ssh): {}",
        effective_hostname.to_ascii_lowercase()
    ));
    match (&port, parsed_port) {
        (Some((value, source)), Some(None)) => details.push(format!(
            "Port: ERROR: invalid value '{value}' ({})",
            source.location()
        )),
        (Some((_, source)), Some(Some(value))) => {
            details.push(format!("Port: {value} ({})", source.location()))
        }
        (None, None) => details.push("Port: 22 (OpenSSH default)".to_string()),
        _ => unreachable!("port state must match the configured port"),
    }
    if identity_files.is_empty() {
        details.push("IdentityFile: (OpenSSH default)".to_string());
    } else {
        for (value, source) in identity_files {
            details.push(format!("IdentityFile: {value} ({})", source.location()));
        }
    }
    details.push(String::new());
    details.push("Matching Host blocks (source)".to_string());

    if matching_host_blocks.is_empty() {
        details.push("(No matching Host block; using defaults.)".to_string());
    } else {
        for (index, block) in matching_host_blocks.iter().enumerate() {
            if index > 0 {
                details.push(String::new());
            }
            details.extend(block.raw_lines.iter().map(SourceLine::detail));
        }
    }

    Profile {
        alias: alias.to_string(),
        user: effective_user,
        destination,
        details,
    }
}

/// Returns whether `blocks[index]` applies to `alias`. A block opened from an
/// included file only applies when the block that included it also applies,
/// and `Match` conditions are never evaluated.
fn block_applies(index: usize, blocks: &[Block], alias: &str) -> bool {
    let mut current = Some(index);
    while let Some(index) = current {
        let block = &blocks[index];
        let matches = match &block.kind {
            BlockKind::Global => true,
            BlockKind::Host(patterns) => host_patterns_match(patterns, alias),
            // Intentionally do not evaluate Match predicates or exec commands.
            BlockKind::Match => return false,
        };
        if !matches {
            return false;
        }
        current = block.parent;
    }
    true
}

fn setting_line(
    key: &str,
    value: &str,
    source: Option<&SourceLine>,
    default: Option<&str>,
) -> String {
    if let Some(source) = source {
        format!("{key}: {value} ({})", source.location())
    } else {
        format!("{key}: {value} ({})", default.unwrap_or("default"))
    }
}

fn format_destination(hostname: &str, port: u16) -> String {
    if port == 22 {
        hostname.to_string()
    } else if hostname.contains(':') && !(hostname.starts_with('[') && hostname.ends_with(']')) {
        format!("[{hostname}]:{port}")
    } else {
        format!("{hostname}:{port}")
    }
}

/// OpenSSH ports are decimal values from 1 through 65535. Keep malformed
/// values visible to the profile view instead of silently treating them as 22.
fn parse_port(value: &str) -> Option<u16> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u16>().ok().filter(|port| *port != 0)
}

/// OpenSSH matches Host patterns against the alias exactly (it is
/// case-sensitive), supports `*` and `?`, and excludes a whole block when any
/// negated pattern matches.
fn host_patterns_match(patterns: &[String], alias: &str) -> bool {
    let mut has_positive = false;
    let mut positive_match = false;

    for pattern in patterns {
        if let Some(negative) = pattern.strip_prefix('!') {
            if wildcard_match(negative, alias) {
                return false;
            }
        } else {
            has_positive = true;
            positive_match |= wildcard_match(pattern, alias);
        }
    }
    has_positive && positive_match
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t, mut star, mut retry) = (0, 0, None, 0);

    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            retry = t;
        } else if let Some(star_index) = star {
            retry += 1;
            t = retry;
            p = star_index + 1;
        } else {
            return false;
        }
    }

    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// Splits `Host foo` / `Host=foo` into the keyword and remaining arguments.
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

/// Splits directive arguments on whitespace, honouring quotes while keeping
/// backslashes literal so Windows paths remain intact. A `#` starts a comment
/// only at the beginning of an argument, so a value such as `web#1` keeps its
/// `#`.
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
            '#' if !quoted && !started => break,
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

    fn aliases(profiles: &[Profile]) -> Vec<&str> {
        profiles
            .iter()
            .map(|profile| profile.alias.as_str())
            .collect()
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
    fn tokenizes_quoted_arguments_and_keeps_windows_separators() {
        assert_eq!(tokenize(r#"a "b c" d\e"#), vec!["a", "b c", r"d\e"]);
        assert_eq!(
            tokenize(r#""C:\Users\me\.ssh\conf.d\*" C:\Windows\*"#),
            vec![r"C:\Users\me\.ssh\conf.d\*", r"C:\Windows\*"]
        );
        assert_eq!(tokenize("dev staging # comment"), vec!["dev", "staging"]);
        assert_eq!(
            tokenize(r#""name#fragment" # comment"#),
            vec!["name#fragment"]
        );
        // `#` inside an argument is literal, as in OpenSSH.
        assert_eq!(tokenize("web#1 other"), vec!["web#1", "other"]);
        assert_eq!(tokenize("# comment only"), Vec::<String>::new());
    }

    #[test]
    fn expands_include_in_place_and_deduplicates_aliases() {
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

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["dev", "staging", "qa", "prod"]);
    }

    #[test]
    fn includes_support_nested_wildcards_and_sorted_files() {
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

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["alpha", "beta", "nested", "top"]);
    }

    #[test]
    fn relative_include_paths_are_resolved_against_ssh_dir() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        dir.write(".ssh/conf.d/x.conf", "Host from-ssh-dir\n");
        let config = dir.write("custom-config", "Include conf.d/*.conf\n");

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["from-ssh-dir"]);
    }

    #[test]
    fn unmatched_include_is_ignored() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write("config", "Host a\nInclude missing/*.conf\nHost b\n");

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["a", "b"]);
    }

    #[test]
    fn include_does_not_change_the_block_of_the_including_file() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        // The included file ends inside a Host block; the directive after the
        // Include must still belong to the including file's position (here:
        // the global section), as OpenSSH does.
        let included = dir.write("extra.conf", "Host beta\nUser beta-user\n");
        let config = dir.write(
            "config",
            &format!(
                "Include \"{}\"\nUser global-user\nHost alpha\nHostName alpha.example\n",
                included.display()
            ),
        );

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["beta", "alpha"]);
        let alpha = profiles
            .iter()
            .find(|profile| profile.alias == "alpha")
            .unwrap();
        assert_eq!(alpha.user, "global-user");
        assert_eq!(alpha.destination, "alpha.example");
        let beta = profiles
            .iter()
            .find(|profile| profile.alias == "beta")
            .unwrap();
        assert_eq!(beta.user, "beta-user");
    }

    #[test]
    fn include_inside_a_host_block_is_conditional_on_that_block() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let included = dir.write(
            "extra.conf",
            "User included-user\nHost inner\nUser inner-user\n",
        );
        let config = dir.write(
            "config",
            &format!("Host dev\nInclude \"{}\"\n", included.display()),
        );

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["dev", "inner"]);
        let dev = profiles
            .iter()
            .find(|profile| profile.alias == "dev")
            .unwrap();
        assert_eq!(dev.user, "included-user");
        // `inner` is inside an include that only applies to `dev`, so its
        // directives do not apply to `inner` itself.
        let inner = profiles
            .iter()
            .find(|profile| profile.alias == "inner")
            .unwrap();
        assert_eq!(inner.user, local_user());
        assert!(!inner.details.iter().any(|line| line.contains("inner-user")));
    }

    #[test]
    fn resolves_first_values_and_accumulates_identity_files() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let included = dir.write("extra.conf", "IdentityFile second-key\n");
        let config = dir.write(
            "config",
            &format!(
                "User global-user\nHost *\nPort 2200\nHost dev\nHostName first.example\nUser alice\nPort 2222\nIdentityFile first-key\nInclude \"{}\"\nHost dev\nHostName later.example\nUser bob\n",
                included.display()
            ),
        );

        let profiles = load(&config, &ssh).unwrap();
        let dev = profiles
            .iter()
            .find(|profile| profile.alias == "dev")
            .unwrap();
        assert_eq!(dev.user, "global-user");
        assert_eq!(dev.destination, "first.example:2200");
        assert!(dev
            .details
            .iter()
            .any(|line| line.contains("IdentityFile: first-key")));
        assert!(dev
            .details
            .iter()
            .any(|line| line.contains("IdentityFile: second-key")));
        assert!(!dev
            .details
            .iter()
            .any(|line| line.contains("HostName: later.example")));
        assert!(dev
            .details
            .iter()
            .any(|line| line.contains("first.example")));
    }

    #[test]
    fn resolves_wildcard_host_blocks_and_negations() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write(
            "config",
            "Host dev\nHostName dev.example\nHost d* !blocked\nUser wildcard\nHost blocked\nHostName blocked.example\nHost !dev *\nUser broad\n",
        );

        let profiles = load(&config, &ssh).unwrap();
        let dev = profiles
            .iter()
            .find(|profile| profile.alias == "dev")
            .unwrap();
        assert_eq!(dev.destination, "dev.example");
        assert_eq!(dev.user, "wildcard");
        let blocked = profiles
            .iter()
            .find(|profile| profile.alias == "blocked")
            .unwrap();
        assert_eq!(blocked.user, "broad");
    }

    #[test]
    fn host_patterns_are_matched_case_sensitively_like_openssh() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write(
            "config",
            "Host PROD\nUser deploy\nHost Dev\nUser mixed\nHost dev\nHostName dev.example\nHost d*\nPort 2222\n",
        );

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["PROD", "Dev", "dev"]);
        let find = |alias: &str| {
            profiles
                .iter()
                .find(|profile| profile.alias == alias)
                .unwrap()
                .clone()
        };
        assert_eq!(find("PROD").user, "deploy");
        assert_eq!(find("Dev").user, "mixed");
        // `dev` only matches the lowercase blocks: no User from PROD/Dev, but
        // `Host d*` still supplies the port.
        let dev = find("dev");
        assert_eq!(dev.user, local_user());
        assert_eq!(dev.destination, "dev.example:2222");

        assert!(!host_patterns_match(&["PROD".to_string()], "prod"));
        assert!(host_patterns_match(&["PROD".to_string()], "PROD"));
        assert!(!wildcard_match("D*", "dev"));
        assert!(wildcard_match("d*", "dev"));
    }

    #[test]
    fn match_blocks_are_not_evaluated() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write(
            "config",
            "Host dev\nUser alice\nMatch exec true\nUser attacker\nHostName unsafe.example\n",
        );

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(profiles[0].user, "alice");
        assert_eq!(profiles[0].destination, "dev");
        assert!(!profiles[0]
            .details
            .iter()
            .any(|line| line.contains("attacker")));
    }

    #[test]
    fn defaults_and_ipv6_destinations_are_formatted() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write("config", "Host dev\nHostName 2001:db8::1\n");

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(profiles[0].destination, "2001:db8::1");
        assert!(!profiles[0].user.is_empty());
        assert!(profiles[0]
            .details
            .iter()
            .any(|line| line.contains("Port: 22")));
        assert_eq!(
            format_destination("2001:db8::1", 2200),
            "[2001:db8::1]:2200"
        );
    }

    #[test]
    fn hostname_details_distinguish_configured_and_ssh_case() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write(
            "config",
            "Host Dev\nHostName Db.Example.COM\nHost alias-default\n",
        );

        let profiles = load(&config, &ssh).unwrap();
        let configured = profiles
            .iter()
            .find(|profile| profile.alias == "Dev")
            .unwrap();
        assert_eq!(configured.destination, "Db.Example.COM");
        assert!(configured
            .details
            .iter()
            .any(|line| line.starts_with("HostName (config): Db.Example.COM (")));
        assert!(configured
            .details
            .iter()
            .any(|line| line == "HostName (ssh): db.example.com"));

        let defaulted = profiles
            .iter()
            .find(|profile| profile.alias == "alias-default")
            .unwrap();
        assert!(defaulted
            .details
            .iter()
            .any(|line| line == "HostName (config): alias-default (Host alias default)"));
        assert!(defaulted
            .details
            .iter()
            .any(|line| line == "HostName (ssh): alias-default"));
    }

    #[test]
    fn invalid_ports_are_reported_instead_of_defaulting_to_22() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);

        for (index, invalid) in ["abc", "0", "65536", "-1", "22x"].iter().enumerate() {
            let config = dir.write(
                &format!("config-{index}"),
                &format!("Host dev\nHostName db.example\nPort {invalid}\n"),
            );
            let profile = load(&config, &ssh).unwrap().remove(0);
            assert_eq!(
                profile.destination,
                format!("db.example [INVALID PORT: {invalid}]")
            );
            assert!(profile.details.iter().any(|line| {
                line == &format!(
                    "Port: ERROR: invalid value '{invalid}' ({}:3)",
                    config.display()
                )
            }));
            assert!(!profile
                .details
                .iter()
                .any(|line| line.starts_with("Port: 22")));
        }

        let valid = dir.write("valid-port", "Host dev\nPort 2200\n");
        let profile = load(&valid, &ssh).unwrap().remove(0);
        assert_eq!(profile.destination, "dev:2200");
        assert!(profile
            .details
            .iter()
            .any(|line| line == &format!("Port: 2200 ({}:2)", valid.display())));
    }

    #[test]
    fn unmatched_include_is_ignored_and_cycles_are_errors() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let a = dir.write("a.conf", "Host a\nInclude missing/*.conf\n");
        assert_eq!(aliases(&load(&a, &ssh).unwrap()), vec!["a"]);

        let b = dir.write("b.conf", &format!("Include \"{}\"\n", a.display()));
        fs::write(&a, format!("Host a\nInclude \"{}\"\n", b.display())).unwrap();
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

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["first", "second", "third"]);
    }

    #[test]
    fn deduplicates_aliases_exactly() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let config = dir.write("config", "Host dev dev DEV\nHost dev\n");

        let profiles = load(&config, &ssh).unwrap();
        assert_eq!(aliases(&profiles), vec!["dev", "DEV"]);
    }

    #[test]
    fn missing_file_is_an_error() {
        let dir = TempDir::new();
        let ssh = ssh_dir(&dir);
        let error = load(&dir.0.join("nope"), &ssh).unwrap_err();
        assert!(error.to_string().contains("cannot read"), "{error}");
    }
}
