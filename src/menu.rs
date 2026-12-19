//! Interactive host menu: incremental search, wrapped selection, scrolling.

use std::io::{self, Write};

use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{Attribute, Print, SetAttribute};
use crossterm::terminal::{self, ClearType};
use crossterm::{execute, queue};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const TITLE: &str = concat!("ssh-menu ", env!("CARGO_PKG_VERSION"));
const SEARCH_PREFIX: &str = " Search: ";
const LIST_START: u16 = 4;
const FOOTER_HINT: &str = " Up/Down move  Enter connect  Esc clear/exit  Ctrl+U clear  Ctrl+C quit";

pub enum Outcome {
    Selected(String),
    Cancelled,
    Interrupted,
}

/// Runs the menu on the alternate screen and restores the terminal before
/// returning, so that ssh can use it normally.
pub fn select(hosts: &[String]) -> io::Result<Outcome> {
    let mut terminal = TerminalGuard::enter()?;
    let result = event_loop(hosts);
    terminal.restore();
    result
}

struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        if let Err(error) = execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide) {
            let _ = terminal::disable_raw_mode();
            return Err(error);
        }
        Ok(Self { active: true })
    }

    fn restore(&mut self) {
        if self.active {
            self.active = false;
            let _ = terminal::disable_raw_mode();
            let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn event_loop(hosts: &[String]) -> io::Result<Outcome> {
    let mut menu = Menu::new(hosts);
    let mut output = io::stdout();

    loop {
        let (width, height) = terminal::size()?;
        menu.set_view_height(list_height(height));
        draw(&mut output, &menu, width, height)?;
        output.flush()?;

        if let Event::Key(key) = event::read()? {
            // Windows reports release/repeat events as well; act on presses.
            if key.kind == KeyEventKind::Press {
                if let Some(outcome) = handle_key(&mut menu, key) {
                    return Ok(outcome);
                }
            }
        }
    }
}

fn handle_key(menu: &mut Menu, key: KeyEvent) -> Option<Outcome> {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);

    match key.code {
        KeyCode::Up => menu.move_up(),
        KeyCode::Down => menu.move_down(),
        KeyCode::Enter => {
            if let Some(host) = menu.selected_host() {
                return Some(Outcome::Selected(host.to_string()));
            }
        }
        KeyCode::Esc => {
            if menu.query().is_empty() {
                return Some(Outcome::Cancelled);
            }
            menu.clear_query();
        }
        KeyCode::Backspace => menu.backspace(),
        KeyCode::Char('c') | KeyCode::Char('C') if control => return Some(Outcome::Interrupted),
        KeyCode::Char('u') | KeyCode::Char('U') if control => menu.clear_query(),
        KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
            menu.push_char(c)
        }
        _ => {}
    }

    None
}

/// Host aliases in configuration order plus the incremental-search state.
pub struct Menu {
    hosts: Vec<String>,
    filtered: Vec<usize>,
    query: String,
    selected: usize,
    offset: usize,
    view_height: usize,
}

impl Menu {
    pub fn new(hosts: &[String]) -> Self {
        let mut menu = Self {
            hosts: hosts.to_vec(),
            filtered: Vec::new(),
            query: String::new(),
            selected: 0,
            offset: 0,
            view_height: 1,
        };
        menu.refilter();
        menu
    }

    fn refilter(&mut self) {
        self.filtered = self
            .hosts
            .iter()
            .enumerate()
            .filter(|(_, host)| matches_query(host, &self.query))
            .map(|(index, _)| index)
            .collect();
        self.selected = 0;
        self.offset = 0;
    }

    pub fn push_char(&mut self, c: char) {
        self.query.push(c);
        self.refilter();
    }

    pub fn backspace(&mut self) {
        if self.query.pop().is_some() {
            self.refilter();
        }
    }

    pub fn clear_query(&mut self) {
        if !self.query.is_empty() {
            self.query.clear();
            self.refilter();
        }
    }

    pub fn move_up(&mut self) {
        if self.filtered.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.filtered.len() - 1
        } else {
            self.selected - 1
        };
        self.adjust_offset();
    }

    pub fn move_down(&mut self) {
        if self.filtered.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.filtered.len();
        self.adjust_offset();
    }

    pub fn set_view_height(&mut self, height: usize) {
        self.view_height = height.max(1);
        self.adjust_offset();
    }

    fn adjust_offset(&mut self) {
        if self.filtered.is_empty() {
            self.offset = 0;
            return;
        }
        let height = self.view_height.max(1);
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + height {
            self.offset = self.selected + 1 - height;
        }
        let max_offset = self.filtered.len().saturating_sub(height);
        self.offset = self.offset.min(max_offset);
    }

    pub fn selected_host(&self) -> Option<&str> {
        self.filtered
            .get(self.selected)
            .map(|&index| self.hosts[index].as_str())
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn matched(&self) -> usize {
        self.filtered.len()
    }

    pub fn total(&self) -> usize {
        self.hosts.len()
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn view_height(&self) -> usize {
        self.view_height
    }
}

/// Case-insensitive matching where every whitespace-separated keyword must
/// appear somewhere in the host alias, in any order.
pub fn matches_query(host: &str, query: &str) -> bool {
    let host = host.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|keyword| host.contains(keyword))
}

fn list_height(height: u16) -> usize {
    let footer = if height >= 8 { 1 } else { 0 };
    height.saturating_sub(LIST_START + footer) as usize
}

fn draw<W: Write>(out: &mut W, menu: &Menu, width: u16, height: u16) -> io::Result<()> {
    if width == 0 || height == 0 {
        return Ok(());
    }

    queue!(out, terminal::Clear(ClearType::All))?;

    if height > 0 {
        queue!(
            out,
            cursor::MoveTo(0, 0),
            SetAttribute(Attribute::Dim),
            Print(fit(TITLE, width as usize)),
            SetAttribute(Attribute::Reset)
        )?;
    }

    if height > 1 {
        let query = sanitize(menu.query());
        let available = (width as usize).saturating_sub(SEARCH_PREFIX.len());
        queue!(
            out,
            cursor::MoveTo(0, 1),
            Print(SEARCH_PREFIX),
            Print(fit(&query, available))
        )?;
    }

    if height > 2 {
        let count = format!("{}/{} hosts", menu.matched(), menu.total());
        queue!(
            out,
            cursor::MoveTo(0, 2),
            SetAttribute(Attribute::Dim),
            Print(fit(&count, width as usize)),
            SetAttribute(Attribute::Reset)
        )?;
    }

    if menu.matched() == 0 {
        if height > LIST_START {
            queue!(
                out,
                cursor::MoveTo(1, LIST_START),
                SetAttribute(Attribute::Dim),
                Print(fit("No matching hosts", (width as usize).saturating_sub(1))),
                SetAttribute(Attribute::Reset)
            )?;
        }
    } else {
        for row in 0..menu.view_height() {
            let index = menu.offset() + row;
            if index >= menu.matched() {
                break;
            }
            let y = LIST_START + row as u16;
            if y >= height {
                break;
            }

            let host = &menu.hosts[menu.filtered[index]];
            let name = fit(&sanitize(host), (width as usize).saturating_sub(2));
            queue!(out, cursor::MoveTo(0, y))?;
            if index == menu.selected {
                queue!(
                    out,
                    SetAttribute(Attribute::Reverse),
                    Print(fit(&format!("> {name}"), width as usize)),
                    SetAttribute(Attribute::Reset)
                )?;
            } else {
                queue!(out, Print(fit(&format!("  {name}"), width as usize)))?;
            }
        }
    }

    if height >= 8 {
        queue!(
            out,
            cursor::MoveTo(0, height - 1),
            SetAttribute(Attribute::Dim),
            Print(fit(FOOTER_HINT, width as usize)),
            SetAttribute(Attribute::Reset)
        )?;
    }

    if height > 1 {
        let x = SEARCH_PREFIX.len() + UnicodeWidthStr::width(sanitize(menu.query()).as_str());
        let x = (x as u16).min(width.saturating_sub(1));
        queue!(out, cursor::MoveTo(x, 1), cursor::Show)?;
    }

    Ok(())
}

/// Replaces control characters so a hostile config cannot move the cursor.
fn sanitize(input: &str) -> String {
    input
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// Truncates to `max` display columns, appending an ellipsis when needed.
fn fit(input: &str, max: usize) -> String {
    if UnicodeWidthStr::width(input) <= max {
        return input.to_string();
    }
    if max == 0 {
        return String::new();
    }

    let mut output = String::new();
    let mut used = 0;
    for c in input.chars() {
        let c_width = UnicodeWidthChar::width(c).unwrap_or(0);
        if used + c_width > max - 1 {
            break;
        }
        output.push(c);
        used += c_width;
    }
    output.push('…');
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn filters_case_insensitively_with_all_keywords() {
        assert!(matches_query("Staging-Web", "st web"));
        assert!(matches_query("Staging-Web", "web st"));
        assert!(!matches_query("Staging-Web", "web prod"));
        assert!(matches_query("any", ""));
    }

    #[test]
    fn typing_and_deleting_updates_the_list_immediately() {
        let mut menu = Menu::new(&hosts(&["dev", "staging"]));
        assert_eq!(menu.matched(), 2);

        menu.push_char('d');
        assert_eq!(menu.matched(), 1);
        assert_eq!(menu.selected_host(), Some("dev"));

        menu.backspace();
        assert_eq!(menu.matched(), 2);
        assert_eq!(menu.selected_host(), Some("dev"));

        menu.push_char('s');
        menu.push_char('t');
        assert_eq!(menu.matched(), 1);
        menu.clear_query();
        assert_eq!(menu.matched(), 2);
    }

    #[test]
    fn selection_resets_to_the_first_match_and_wraps() {
        let mut menu = Menu::new(&hosts(&["a", "b", "c"]));
        menu.move_down();
        menu.move_down();
        assert_eq!(menu.selected_host(), Some("c"));
        menu.move_down();
        assert_eq!(menu.selected_host(), Some("a"));
        menu.move_up();
        assert_eq!(menu.selected_host(), Some("c"));

        menu.push_char('b');
        assert_eq!(menu.selected_host(), Some("b"));
    }

    #[test]
    fn escape_clears_the_search_before_exiting() {
        let mut menu = Menu::new(&hosts(&["dev", "staging"]));
        menu.push_char('d');
        let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        assert!(handle_key(&mut menu, escape).is_none());
        assert_eq!(menu.query(), "");
        assert_eq!(menu.matched(), 2);

        assert!(matches!(
            handle_key(&mut menu, escape),
            Some(Outcome::Cancelled)
        ));
    }

    #[test]
    fn empty_result_ignores_enter_and_movement() {
        let mut menu = Menu::new(&hosts(&["dev"]));
        menu.push_char('z');
        assert_eq!(menu.matched(), 0);
        assert_eq!(menu.selected_host(), None);
        menu.move_down();
        assert_eq!(menu.selected_host(), None);
    }

    #[test]
    fn scrolling_keeps_the_selection_visible() {
        let mut menu = Menu::new(&hosts(&["a", "b", "c", "d", "e"]));
        menu.set_view_height(2);
        assert_eq!(menu.offset(), 0);

        menu.move_down();
        assert_eq!(menu.offset(), 0);
        menu.move_down();
        assert_eq!(menu.offset(), 1);
        menu.move_down();
        assert_eq!(menu.offset(), 2);

        menu.set_view_height(4);
        assert_eq!(menu.offset(), 1);

        menu.move_up();
        assert_eq!(menu.selected_host(), Some("c"));
        menu.move_up();
        menu.move_up();
        assert_eq!(menu.selected_host(), Some("a"));
        assert_eq!(menu.offset(), 0);
        menu.move_up();
        assert_eq!(menu.selected_host(), Some("e"));
        assert_eq!(menu.offset(), 1);
    }

    #[test]
    fn drawing_shows_search_count_and_empty_state() {
        let mut menu = Menu::new(&hosts(&["dev", "staging"]));
        menu.push_char('z');
        menu.set_view_height(3);

        let mut buffer = Vec::new();
        draw(&mut buffer, &menu, 40, 10).unwrap();
        let screen = String::from_utf8_lossy(&buffer);

        assert!(screen.contains("Search: z"), "{screen}");
        assert!(screen.contains("0/2 hosts"), "{screen}");
        assert!(screen.contains("No matching hosts"), "{screen}");
        assert!(screen.contains("Enter connect"), "{screen}");
    }

    #[test]
    fn truncation_respects_display_width() {
        assert_eq!(fit("dev", 5), "dev");
        assert_eq!(fit("staging", 5), "stag…");
        assert_eq!(fit("日本語ホスト", 3), "日…");
        assert_eq!(fit("abc", 0), "");
        assert!(UnicodeWidthStr::width(fit("very-long-name", 4).as_str()) <= 4);
    }

    #[test]
    fn control_characters_are_neutralised() {
        assert_eq!(sanitize("a\u{1b}[2Jb\n"), "a?[2Jb?");
    }
}
