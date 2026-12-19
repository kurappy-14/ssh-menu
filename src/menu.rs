//! Interactive host menu with profile details, incremental search and scrolling.

use std::io::{self, Write};

use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{Attribute, Print, SetAttribute};
use crossterm::terminal::{self, ClearType};
use crossterm::{execute, queue};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::config::Profile;

const TITLE: &str = concat!("ssh-menu ", env!("CARGO_PKG_VERSION"));
const SEARCH_PREFIX: &str = " Search: ";
const LIST_START: u16 = 4;
const DETAIL_START: u16 = 5;
const LIST_FOOTER: &str = " Up/Down move  Enter connect  F2 profile  Esc clear/exit  Ctrl+U clear";
const DETAIL_FOOTER: &str = " Up/Down scroll  PgUp/PgDn page  Enter connect  F2/Esc back";
const MATCH_NOTE: &str = "Match rules are not evaluated; ssh may resolve other values.";

pub enum Outcome {
    Selected(String),
    Cancelled,
    Interrupted,
}

/// Runs the menu on the alternate screen and restores the terminal before
/// returning, so that ssh can use it normally.
pub fn select(profiles: &[Profile]) -> io::Result<Outcome> {
    let mut terminal = TerminalGuard::enter()?;
    let result = event_loop(profiles);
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

fn event_loop(profiles: &[Profile]) -> io::Result<Outcome> {
    let mut menu = Menu::new(profiles);
    let mut output = io::stdout();

    loop {
        let (width, height) = terminal::size()?;
        if menu.showing_details {
            menu.set_detail_size(detail_height(height), width as usize);
        } else {
            menu.set_view_height(list_height(height));
        }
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
        KeyCode::Char('c') | KeyCode::Char('C') if control => return Some(Outcome::Interrupted),
        KeyCode::Enter => {
            if let Some(profile) = menu.selected_profile() {
                return Some(Outcome::Selected(profile.alias.clone()));
            }
        }
        KeyCode::F(2) => menu.toggle_details(),
        KeyCode::Esc if menu.showing_details => menu.close_details(),
        KeyCode::Esc => {
            if menu.query().is_empty() {
                return Some(Outcome::Cancelled);
            }
            menu.clear_query();
        }
        KeyCode::Up if menu.showing_details => menu.scroll_detail_up(1),
        KeyCode::Down if menu.showing_details => menu.scroll_detail_down(1),
        KeyCode::PageUp if menu.showing_details => menu.scroll_detail_up(menu.detail_view_height),
        KeyCode::PageDown if menu.showing_details => {
            menu.scroll_detail_down(menu.detail_view_height)
        }
        KeyCode::Home if menu.showing_details => menu.detail_scroll = 0,
        KeyCode::End if menu.showing_details => menu.scroll_detail_to_end(),
        KeyCode::Up => menu.move_up(),
        KeyCode::Down => menu.move_down(),
        KeyCode::Backspace if !menu.showing_details => menu.backspace(),
        KeyCode::Char('u') | KeyCode::Char('U') if control && !menu.showing_details => {
            menu.clear_query()
        }
        KeyCode::Char(c)
            if !menu.showing_details && !control && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            menu.push_char(c)
        }
        _ => {}
    }

    None
}

/// Host profiles and the state of the incremental search and details view.
pub struct Menu {
    profiles: Vec<Profile>,
    filtered: Vec<usize>,
    query: String,
    selected: usize,
    offset: usize,
    view_height: usize,
    showing_details: bool,
    detail_scroll: usize,
    detail_view_height: usize,
    detail_width: usize,
}

impl Menu {
    pub fn new(profiles: &[Profile]) -> Self {
        let mut menu = Self {
            profiles: profiles.to_vec(),
            filtered: Vec::new(),
            query: String::new(),
            selected: 0,
            offset: 0,
            view_height: 1,
            showing_details: false,
            detail_scroll: 0,
            detail_view_height: 1,
            detail_width: 80,
        };
        menu.refilter();
        menu
    }

    fn refilter(&mut self) {
        self.filtered = self
            .profiles
            .iter()
            .enumerate()
            .filter(|(_, profile)| matches_query(&profile.alias, &self.query))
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

    fn set_detail_size(&mut self, height: usize, width: usize) {
        self.detail_view_height = height.max(1);
        self.detail_width = width.max(1);
        self.clamp_detail_scroll();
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

    fn toggle_details(&mut self) {
        if self.selected_profile().is_some() {
            self.showing_details = !self.showing_details;
            if self.showing_details {
                self.detail_scroll = 0;
            }
        }
    }

    fn close_details(&mut self) {
        self.showing_details = false;
    }

    fn scroll_detail_up(&mut self, amount: usize) {
        self.detail_scroll = self.detail_scroll.saturating_sub(amount.max(1));
    }

    fn scroll_detail_down(&mut self, amount: usize) {
        self.detail_scroll = self.detail_scroll.saturating_add(amount.max(1));
        self.clamp_detail_scroll();
    }

    fn scroll_detail_to_end(&mut self) {
        self.detail_scroll = self
            .detail_lines(self.detail_width)
            .len()
            .saturating_sub(self.detail_view_height);
    }

    fn clamp_detail_scroll(&mut self) {
        let max_scroll = self
            .detail_lines(self.detail_width)
            .len()
            .saturating_sub(self.detail_view_height);
        self.detail_scroll = self.detail_scroll.min(max_scroll);
    }

    fn detail_lines(&self, width: usize) -> Vec<String> {
        let Some(profile) = self.selected_profile() else {
            return Vec::new();
        };
        // The host, user and destination are already shown above the scrolling
        // area by `draw_details`, so only the resolved settings are scrolled.
        wrap_lines(&profile.details, width)
    }

    pub fn selected_profile(&self) -> Option<&Profile> {
        self.filtered
            .get(self.selected)
            .map(|&index| &self.profiles[index])
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn matched(&self) -> usize {
        self.filtered.len()
    }

    pub fn total(&self) -> usize {
        self.profiles.len()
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

fn footer_rows(height: u16) -> usize {
    usize::from(height >= 8)
}

fn list_height(height: u16) -> usize {
    height.saturating_sub(LIST_START + footer_rows(height) as u16) as usize
}

fn detail_height(height: u16) -> usize {
    height.saturating_sub(DETAIL_START + footer_rows(height) as u16) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowLayout {
    Columns {
        host: usize,
        user: usize,
        destination: usize,
    },
    Compact {
        width: usize,
    },
}

fn row_layout(width: u16, profiles: &[Profile]) -> RowLayout {
    let host_width = profiles
        .iter()
        .map(|profile| UnicodeWidthStr::width(profile.alias.as_str()))
        .max()
        .unwrap_or(4)
        .clamp(4, 24);
    let user_width = profiles
        .iter()
        .map(|profile| UnicodeWidthStr::width(profile.user.as_str()))
        .max()
        .unwrap_or(4)
        .clamp(4, 16);
    let min_destination = 8;
    let required = 2 + host_width + 2 + user_width + 2 + min_destination;

    if width as usize >= required {
        RowLayout::Columns {
            host: host_width,
            user: user_width,
            destination: width as usize - (2 + host_width + 2 + user_width + 2),
        }
    } else {
        RowLayout::Compact {
            width: width as usize,
        }
    }
}

fn draw<W: Write>(out: &mut W, menu: &Menu, width: u16, height: u16) -> io::Result<()> {
    if width == 0 || height == 0 {
        return Ok(());
    }
    queue!(out, terminal::Clear(ClearType::All))?;
    if menu.showing_details {
        draw_details(out, menu, width, height)
    } else {
        draw_list(out, menu, width, height)
    }
}

fn draw_list<W: Write>(out: &mut W, menu: &Menu, width: u16, height: u16) -> io::Result<()> {
    queue!(
        out,
        cursor::MoveTo(0, 0),
        SetAttribute(Attribute::Dim),
        Print(fit(TITLE, width as usize)),
        SetAttribute(Attribute::Reset)
    )?;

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

    let layout = row_layout(width, &menu.profiles);
    if height > 3 {
        queue!(
            out,
            cursor::MoveTo(0, 3),
            SetAttribute(Attribute::Dim),
            Print(fit(&header(layout), width as usize)),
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

            let profile = &menu.profiles[menu.filtered[index]];
            let content = format_profile_row(profile, layout);
            queue!(out, cursor::MoveTo(0, y))?;
            if index == menu.selected {
                queue!(
                    out,
                    SetAttribute(Attribute::Reverse),
                    Print(fit(&format!("> {content}"), width as usize)),
                    SetAttribute(Attribute::Reset)
                )?;
            } else {
                queue!(out, Print(fit(&format!("  {content}"), width as usize)))?;
            }
        }
    }

    if height >= 8 {
        queue!(
            out,
            cursor::MoveTo(0, height - 1),
            SetAttribute(Attribute::Dim),
            Print(fit(LIST_FOOTER, width as usize)),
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

fn header(layout: RowLayout) -> String {
    match layout {
        RowLayout::Columns { host, user, .. } => format!(
            "  {}  {}  DESTINATION",
            pad_display("HOST", host),
            pad_display("USER", user)
        ),
        RowLayout::Compact { width } => fit("  HOST  USER@DESTINATION", width),
    }
}

fn format_profile_row(profile: &Profile, layout: RowLayout) -> String {
    match layout {
        RowLayout::Columns {
            host,
            user,
            destination,
        } => format!(
            "{}  {}  {}",
            pad_display(&sanitize(&profile.alias), host),
            pad_display(&sanitize(&profile.user), user),
            fit(&sanitize(&profile.destination), destination)
        ),
        RowLayout::Compact { width } => {
            let user_destination = format!("{}@{}", profile.user, profile.destination);
            let content_width = width.saturating_sub(2);
            let host_width = UnicodeWidthStr::width(profile.alias.as_str())
                .min(24)
                .min(content_width.saturating_sub(4).max(1));
            let destination_width = content_width.saturating_sub(host_width + 2);
            format!(
                "{}  {}",
                fit(&sanitize(&profile.alias), host_width),
                fit(&sanitize(&user_destination), destination_width)
            )
        }
    }
}

fn draw_details<W: Write>(out: &mut W, menu: &Menu, width: u16, height: u16) -> io::Result<()> {
    let Some(profile) = menu.selected_profile() else {
        return Ok(());
    };
    queue!(
        out,
        cursor::MoveTo(0, 0),
        SetAttribute(Attribute::Dim),
        Print(fit(&format!("{TITLE} — Profile details"), width as usize)),
        SetAttribute(Attribute::Reset)
    )?;

    let fixed = [
        format!("Host: {}", sanitize(&profile.alias)),
        format!("User: {}", sanitize(&profile.user)),
        format!("Destination: {}", sanitize(&profile.destination)),
    ];
    for (i, line) in fixed.iter().enumerate() {
        let y = 1 + i as u16;
        if y < height {
            queue!(out, cursor::MoveTo(0, y), Print(fit(line, width as usize)))?;
        }
    }

    if height > 4 {
        queue!(
            out,
            cursor::MoveTo(0, 4),
            SetAttribute(Attribute::Dim),
            Print(fit(MATCH_NOTE, width as usize)),
            SetAttribute(Attribute::Reset)
        )?;
    }

    let lines = menu.detail_lines(width as usize);
    let footer = footer_rows(height);
    let visible = height.saturating_sub(DETAIL_START + footer as u16).max(1) as usize;
    for row in 0..visible {
        let index = menu.detail_scroll + row;
        if index >= lines.len() {
            break;
        }
        let y = DETAIL_START + row as u16;
        if y >= height.saturating_sub(footer as u16) {
            break;
        }
        queue!(
            out,
            cursor::MoveTo(0, y),
            Print(fit(&lines[index], width as usize))
        )?;
    }

    if height >= 8 {
        queue!(
            out,
            cursor::MoveTo(0, height - 1),
            SetAttribute(Attribute::Dim),
            Print(fit(DETAIL_FOOTER, width as usize)),
            SetAttribute(Attribute::Reset)
        )?;
    }
    queue!(out, cursor::Hide)?;
    Ok(())
}

fn pad_display(input: &str, width: usize) -> String {
    let fitted = fit(input, width);
    let used = UnicodeWidthStr::width(fitted.as_str());
    format!("{fitted}{}", " ".repeat(width.saturating_sub(used)))
}

fn wrap_lines(lines: &[String], width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut wrapped = Vec::new();
    for line in lines {
        let line = sanitize(line);
        if line.is_empty() {
            wrapped.push(String::new());
            continue;
        }
        let mut chunk = String::new();
        let mut used = 0;
        for c in line.chars() {
            let char_width = UnicodeWidthChar::width(c).unwrap_or(0);
            if used + char_width > width && !chunk.is_empty() {
                wrapped.push(std::mem::take(&mut chunk));
                used = 0;
            }
            chunk.push(c);
            used += char_width;
        }
        if !chunk.is_empty() {
            wrapped.push(chunk);
        }
    }
    wrapped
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

    fn profiles(entries: &[(&str, &str, &str)]) -> Vec<Profile> {
        entries
            .iter()
            .map(|(alias, user, destination)| Profile {
                alias: alias.to_string(),
                user: user.to_string(),
                destination: destination.to_string(),
                details: vec![
                    "Effective settings".to_string(),
                    "  User: test-user".to_string(),
                    "Matching Host blocks (source)".to_string(),
                    "/tmp/ssh config:1  Host sample".to_string(),
                ],
            })
            .collect()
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
        let mut menu = Menu::new(&profiles(&[
            ("dev", "alice", "dev.example"),
            ("staging", "bob", "stage"),
        ]));
        assert_eq!(menu.matched(), 2);
        menu.push_char('d');
        assert_eq!(menu.matched(), 1);
        assert_eq!(menu.selected_profile().unwrap().alias, "dev");
        menu.backspace();
        assert_eq!(menu.matched(), 2);
        menu.push_char('s');
        menu.push_char('t');
        assert_eq!(menu.matched(), 1);
        menu.clear_query();
        assert_eq!(menu.matched(), 2);
    }

    #[test]
    fn selection_resets_to_first_match_and_wraps() {
        let mut menu = Menu::new(&profiles(&[
            ("a", "u", "a"),
            ("b", "u", "b"),
            ("c", "u", "c"),
        ]));
        menu.move_down();
        menu.move_down();
        assert_eq!(menu.selected_profile().unwrap().alias, "c");
        menu.move_down();
        assert_eq!(menu.selected_profile().unwrap().alias, "a");
        menu.move_up();
        assert_eq!(menu.selected_profile().unwrap().alias, "c");
        menu.push_char('b');
        assert_eq!(menu.selected_profile().unwrap().alias, "b");
    }

    #[test]
    fn escape_clears_search_before_exiting() {
        let mut menu = Menu::new(&profiles(&[("dev", "u", "d"), ("staging", "u", "s")]));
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
    fn f2_opens_details_and_escape_returns_without_losing_selection_or_query() {
        let mut menu = Menu::new(&profiles(&[
            ("dev", "alice", "dev.example"),
            ("stage", "bob", "stage.example"),
        ]));
        menu.push_char('s');
        let f2 = KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE);
        assert!(handle_key(&mut menu, f2).is_none());
        assert!(menu.showing_details);
        assert_eq!(menu.selected_profile().unwrap().alias, "stage");
        assert!(handle_key(&mut menu, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).is_none());
        assert!(!menu.showing_details);
        assert_eq!(menu.query(), "s");
        assert_eq!(menu.selected_profile().unwrap().alias, "stage");
    }

    #[test]
    fn enter_connects_from_the_detail_view() {
        let mut menu = Menu::new(&profiles(&[("dev", "alice", "dev.example")]));
        menu.toggle_details();
        assert!(matches!(
            handle_key(&mut menu, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(Outcome::Selected(alias)) if alias == "dev"
        ));
    }

    #[test]
    fn empty_result_has_no_selected_profile() {
        let mut menu = Menu::new(&profiles(&[("dev", "u", "d")]));
        menu.push_char('z');
        assert_eq!(menu.matched(), 0);
        assert!(menu.selected_profile().is_none());
        menu.move_down();
        assert!(menu.selected_profile().is_none());
        menu.toggle_details();
        assert!(!menu.showing_details);
    }

    #[test]
    fn list_scroll_keeps_selection_visible() {
        let mut menu = Menu::new(&profiles(&[
            ("a", "u", "a"),
            ("b", "u", "b"),
            ("c", "u", "c"),
            ("d", "u", "d"),
        ]));
        menu.set_view_height(2);
        menu.move_down();
        assert_eq!(menu.offset(), 0);
        menu.move_down();
        assert_eq!(menu.offset(), 1);
    }

    #[test]
    fn detail_scrolling_is_bounded_and_supports_pages() {
        let mut many = profiles(&[("dev", "u", "d")]);
        many[0].details = (0..20).map(|index| format!("line {index}")).collect();
        let mut menu = Menu::new(&many);
        menu.toggle_details();
        menu.set_detail_size(5, 80);
        menu.scroll_detail_down(3);
        assert_eq!(menu.detail_scroll, 3);
        menu.scroll_detail_up(2);
        assert_eq!(menu.detail_scroll, 1);
        // 20 detail lines and 5 visible rows leave 15 rows to scroll.
        menu.scroll_detail_to_end();
        assert_eq!(menu.detail_scroll, 15);
        menu.scroll_detail_down(5);
        assert_eq!(menu.detail_scroll, 15);
        menu.set_detail_size(50, 80);
        assert_eq!(menu.detail_scroll, 0);
    }

    #[test]
    fn layout_uses_columns_when_wide_and_compact_when_narrow() {
        let entries = profiles(&[("staging", "alice", "192.0.2.10:2222")]);
        let wide = row_layout(80, &entries);
        assert!(matches!(wide, RowLayout::Columns { .. }));
        let mut buffer = Vec::new();
        draw_list(&mut buffer, &Menu::new(&entries), 80, 12).unwrap();
        let screen = String::from_utf8_lossy(&buffer);
        assert!(screen.contains("HOST"));
        assert!(screen.contains("USER"));
        assert!(screen.contains("DESTINATION"));
        assert!(screen.contains("192.0.2.10:2222"));

        assert_eq!(row_layout(24, &entries), RowLayout::Compact { width: 24 });
        let mut buffer = Vec::new();
        draw_list(&mut buffer, &Menu::new(&entries), 24, 12).unwrap();
        let screen = String::from_utf8_lossy(&buffer);
        assert!(screen.contains("USER@DESTINATION"));
        assert!(screen.contains("alice@192.0"));
    }

    #[test]
    fn details_wrap_and_render_source_and_note() {
        let entries = profiles(&[("dev", "alice", "dev.example")]);
        let menu = Menu::new(&entries);
        let lines = menu.detail_lines(12);
        assert!(lines.join("").contains("Effective settings"));
        assert!(lines.join("").contains("Host sample"));
        assert!(lines
            .iter()
            .all(|line| UnicodeWidthStr::width(line.as_str()) <= 12));

        let mut buffer = Vec::new();
        let mut details = menu;
        details.toggle_details();
        draw_details(&mut buffer, &details, 60, 20).unwrap();
        let screen = String::from_utf8_lossy(&buffer);
        assert!(screen.contains(MATCH_NOTE));
        assert!(screen.contains("Destination: dev.example"));
        assert!(screen.contains("Host sample"));
        // The fixed header already shows these values; they must not repeat in
        // the scrolling area.
        assert_eq!(screen.matches("Destination: dev.example").count(), 1);
    }

    #[test]
    fn control_characters_are_neutralised_and_truncation_respects_width() {
        assert_eq!(sanitize("a\u{1b}[2Jb\n"), "a?[2Jb?");
        assert_eq!(fit("dev", 5), "dev");
        assert_eq!(fit("staging", 5), "stag…");
        assert_eq!(fit("日本語ホスト", 3), "日…");
        assert_eq!(fit("abc", 0), "");
        assert!(UnicodeWidthStr::width(fit("very-long-name", 4).as_str()) <= 4);
    }
}
