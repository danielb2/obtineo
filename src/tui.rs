use crate::actions;
use crate::catalog;
use crate::checker;
use crate::model::{parse_add_input, AppSource, Catalog, ADD_USAGE};
use crossterm::event::{self, Event, KeyCode, KeyEvent};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use std::io::{self, Stdout};

pub fn run() -> Result<(), String> {
    let mut app = TuiApp::new()?;
    enable_raw_mode().map_err(|error| format!("Could not enable raw mode: {error}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)
        .map_err(|error| format!("Could not enter the alternate screen: {error}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)
        .map_err(|error| format!("Could not initialize the terminal: {error}"))?;
    let result = run_loop(&mut terminal, &mut app);
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut TuiApp,
) -> Result<(), String> {
    loop {
        terminal
            .draw(|frame| app.draw(frame))
            .map_err(|error| error.to_string())?;
        if app.should_quit {
            return Ok(());
        }
        if let Event::Key(key) = event::read().map_err(|error| error.to_string())? {
            app.handle_key(key);
        }
    }
}

#[derive(Clone)]
enum Mode {
    Normal,
    Add,
    EditApp(usize),
    InstalledVersion(usize),
    ConfirmUpdate(usize),
    ConfirmDelete(usize),
}

struct TuiApp {
    catalog: Catalog,
    selected: usize,
    mode: Mode,
    input: String,
    status: Option<String>,
    should_quit: bool,
}

impl TuiApp {
    fn new() -> Result<Self, String> {
        let mut app = Self {
            catalog: catalog::load()?,
            selected: 0,
            mode: Mode::Normal,
            input: String::new(),
            status: None,
            should_quit: false,
        };
        app.detect_installed_versions();
        app.check_missing_releases_on_startup();
        Ok(app)
    }

    fn handle_key(&mut self, key: KeyEvent) {
        match self.mode.clone() {
            Mode::Normal => self.handle_normal_key(key),
            Mode::Add | Mode::EditApp(_) | Mode::InstalledVersion(_) => self.handle_input_key(key),
            Mode::ConfirmUpdate(index) => self.handle_update_confirmation_key(key, index),
            Mode::ConfirmDelete(index) => self.handle_delete_confirmation_key(key, index),
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(true),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(false),
            KeyCode::Char('a') => {
                self.mode = Mode::Add;
                self.input.clear();
                self.status = None;
            }
            KeyCode::Char('e') => {
                if let Some(index) = self.selected_index() {
                    self.input = edit_input(&self.catalog.apps[index]);
                    self.mode = Mode::EditApp(index);
                }
            }
            KeyCode::Char('v') => {
                if let Some(index) = self.selected_index() {
                    self.input = self.catalog.apps[index]
                        .effective_installed_version()
                        .unwrap_or_default()
                        .to_string();
                    self.mode = Mode::InstalledVersion(index);
                }
            }
            KeyCode::Char('d') => self.toggle_disabled(),
            KeyCode::Char('x') | KeyCode::Delete => {
                if let Some(index) = self.selected_index() {
                    self.mode = Mode::ConfirmDelete(index);
                }
            }
            KeyCode::Char('c') => self.check_selected(),
            KeyCode::Char('r') => self.check_all(),
            KeyCode::Char('u') => {
                if let Some(index) = self.selected_index() {
                    self.mode = Mode::ConfirmUpdate(index);
                }
            }
            _ => {}
        }
    }

    fn handle_input_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.input.clear();
                self.status = None;
            }
            KeyCode::Enter => {
                let mode = self.mode.clone();
                match mode {
                    Mode::Add => self.finish_add(),
                    Mode::EditApp(index) => self.finish_edit_app(index),
                    Mode::InstalledVersion(index) => self.finish_installed_version(index),
                    _ => self.mode = Mode::Normal,
                }
            }
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(character) => self.input.push(character),
            _ => {}
        }
    }

    fn handle_update_confirmation_key(&mut self, key: KeyEvent, index: usize) {
        match key.code {
            KeyCode::Char('y') => self.perform_update(index),
            KeyCode::Char('n') | KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some("Update cancelled.".to_string());
            }
            _ => {}
        }
    }

    fn handle_delete_confirmation_key(&mut self, key: KeyEvent, index: usize) {
        match key.code {
            KeyCode::Char('y') => self.delete_app(index),
            KeyCode::Char('n') | KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some("Delete cancelled.".to_string());
            }
            _ => {}
        }
    }

    fn finish_add(&mut self) {
        match parse_add_input(self.input.trim()) {
            Ok(mut app) => {
                if let Ok(version) = actions::detect_installed_version(&app) {
                    app.detected_version = version;
                }
                let name = app.name.clone();
                self.catalog.apps.push(app);
                let index = self.catalog.apps.len() - 1;
                self.selected = index;
                self.mode = Mode::Normal;
                self.input.clear();

                // Adding an app immediately fetches its release metadata. The
                // user should not have to press `c` to see the latest version.
                let check_result = self.check_at(index);
                let save_result = self.save_catalog();
                self.status = Some(match (check_result, save_result) {
                    (Ok(message), Ok(())) => format!("Added {name}. {message}"),
                    (Ok(message), Err(error)) => {
                        format!("Added {name}. {message}; {error}")
                    }
                    (Err(error), Ok(())) => format!("Added {name}, but {error}"),
                    (Err(error), Err(save_error)) => {
                        format!("Added {name}, but {error}; {save_error}")
                    }
                });
            }
            Err(error) => {
                self.mode = Mode::Normal;
                self.input.clear();
                self.status = Some(error);
            }
        }
    }

    fn finish_edit_app(&mut self, index: usize) {
        let Some(existing) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        match parse_add_input(self.input.trim()) {
            Ok(replacement) => {
                let mut updated = existing;
                updated.name = replacement.name;
                updated.source = replacement.source;
                updated.executable = replacement.executable;
                updated.version_flag = replacement.version_flag;
                updated.detected_version = None;
                updated.latest_version = None;
                updated.asset_url = None;
                updated.asset_name = None;
                updated.last_error = None;
                if updated.executable.is_some() || updated.source.is_homebrew() {
                    if let Ok(version) = actions::detect_installed_version(&updated) {
                        updated.detected_version = version;
                    }
                }
                let name = updated.name.clone();
                self.catalog.apps[index] = updated;
                self.mode = Mode::Normal;
                self.input.clear();
                let check_result = self.check_at(index);
                let save_result = self.save_catalog();
                self.status = Some(match (check_result, save_result) {
                    (Ok(message), Ok(())) => format!("Updated {name}. {message}"),
                    (Ok(message), Err(error)) => {
                        format!("Updated {name}. {message}; {error}")
                    }
                    (Err(error), Ok(())) => format!("Updated {name}, but {error}"),
                    (Err(error), Err(save_error)) => {
                        format!("Updated {name}, but {error}; {save_error}")
                    }
                });
            }
            Err(error) => {
                self.mode = Mode::Normal;
                self.input.clear();
                self.status = Some(error);
            }
        }
    }

    fn finish_installed_version(&mut self, index: usize) {
        let Some(app) = self.catalog.apps.get_mut(index) else {
            self.mode = Mode::Normal;
            return;
        };
        let version = self.input.trim().to_string();
        app.installed_version = (!version.is_empty()).then_some(version);
        self.mode = Mode::Normal;
        self.input.clear();
        let save_result = self.save_catalog();
        self.status = Some(match save_result {
            Ok(()) => "Installed-version override saved.".to_string(),
            Err(error) => format!("Override changed, but {error}"),
        });
    }

    fn toggle_disabled(&mut self) {
        let Some(index) = self.selected_index() else {
            self.status = Some("Add an application first.".to_string());
            return;
        };
        let app = &mut self.catalog.apps[index];
        app.disabled = !app.disabled;
        let name = app.name.clone();
        let disabled = app.disabled;
        let save_result = self.save_catalog();
        self.status = Some(match save_result {
            Ok(()) if disabled => format!("{name} disabled."),
            Ok(()) => format!("{name} enabled."),
            Err(error) => format!("Could not save {name}: {error}"),
        });
    }

    fn delete_app(&mut self, index: usize) {
        let Some(app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        self.catalog.apps.remove(index);
        self.selected = if self.catalog.apps.is_empty() {
            0
        } else {
            index.min(self.catalog.apps.len() - 1)
        };
        self.mode = Mode::Normal;
        let save_result = self.save_catalog();
        self.status = Some(match save_result {
            Ok(()) => format!("Deleted {}.", app.name),
            Err(error) => format!("Deleted {}, but {error}", app.name),
        });
    }

    fn check_missing_releases_on_startup(&mut self) {
        let indices: Vec<usize> = self
            .catalog
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| !app.disabled && app.latest_version.is_none())
            .map(|(index, _)| index)
            .collect();
        if indices.is_empty() {
            return;
        }
        for index in indices {
            let _ = self.check_at(index);
        }
        let _ = self.save_catalog();
    }

    fn check_selected(&mut self) {
        let Some(index) = self.selected_index() else {
            self.status = Some("Add an application first.".to_string());
            return;
        };
        if self.catalog.apps[index].disabled {
            self.status = Some("Enable the application before checking it.".to_string());
            return;
        }
        match self.check_at(index) {
            Ok(message) => {
                let save_result = self.save_catalog();
                self.status = Some(match save_result {
                    Ok(()) => message,
                    Err(error) => format!("{message}; {error}"),
                });
            }
            Err(error) => {
                let _ = self.save_catalog();
                self.status = Some(error);
            }
        }
    }

    fn check_all(&mut self) {
        let enabled = self.catalog.apps.iter().filter(|app| !app.disabled).count();
        if enabled == 0 {
            self.status = Some("No enabled applications to check.".to_string());
            return;
        }
        let mut failures = 0;
        let mut checked = 0;
        for index in 0..self.catalog.apps.len() {
            if self.catalog.apps[index].disabled {
                continue;
            }
            checked += 1;
            if self.check_at(index).is_err() {
                failures += 1;
            }
        }
        let save_result = self.save_catalog();
        let save_message = match save_result {
            Ok(()) => String::new(),
            Err(error) => format!("; {error}"),
        };
        self.status = Some(format!(
            "Checked {checked} application(s); {failures} failure(s){save_message}."
        ));
    }

    fn check_at(&mut self, index: usize) -> Result<String, String> {
        let mut app = self
            .catalog
            .apps
            .get(index)
            .cloned()
            .ok_or_else(|| "Application not found.".to_string())?;
        if app.disabled {
            return Err("Application is disabled.".to_string());
        }
        if app.executable.is_some() || app.source.is_homebrew() {
            if let Ok(version) = actions::detect_installed_version(&app) {
                app.detected_version = version;
            }
        }
        match checker::check_app(&app) {
            Ok(result) => {
                let target = &mut self.catalog.apps[index];
                target.detected_version = app.detected_version;
                target.latest_version = Some(result.latest_version.clone());
                target.asset_url = result.asset_url;
                target.asset_name = result.asset_name;
                target.last_error = None;
                Ok(format!(
                    "{} checked. Latest version: {}.",
                    app.name, result.latest_version
                ))
            }
            Err(error) => {
                self.catalog.apps[index].last_error = Some(error.clone());
                Err(format!("{}: {error}", app.name))
            }
        }
    }

    fn detect_installed_versions(&mut self) {
        let mut changed = false;
        for index in 0..self.catalog.apps.len() {
            if self.catalog.apps[index].disabled {
                continue;
            }
            let app = self.catalog.apps[index].clone();
            if app.executable.is_none() && !app.source.is_homebrew() {
                continue;
            }
            if let Ok(version) = actions::detect_installed_version(&app) {
                if self.catalog.apps[index].detected_version != version {
                    self.catalog.apps[index].detected_version = version;
                    changed = true;
                }
            }
        }
        if changed {
            let _ = self.save_catalog();
        }
    }

    fn perform_update(&mut self, index: usize) {
        let Some(app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        if app.disabled {
            self.mode = Mode::Normal;
            self.status = Some("Enable the application before updating it.".to_string());
            return;
        }
        let name = app.name.clone();
        let result = actions::perform_update(&app);
        self.mode = Mode::Normal;
        match result {
            Ok(message) => {
                if app.executable.is_some() || app.source.is_homebrew() {
                    if let Ok(version) = actions::detect_installed_version(&app) {
                        if let Some(target) = self.catalog.apps.get_mut(index) {
                            target.detected_version = version;
                        }
                    }
                }
                let save_result = self.save_catalog();
                self.status = Some(match save_result {
                    Ok(()) => message,
                    Err(error) => format!("{message}; {error}"),
                });
            }
            Err(error) => {
                self.status = Some(format!("{name}: {error}"));
                let _ = self.save_catalog();
            }
        }
    }

    fn save_catalog(&self) -> Result<(), String> {
        catalog::save(&self.catalog).map_err(|error| format!("Could not save catalog: {error}"))
    }

    fn selected_index(&self) -> Option<usize> {
        if self.catalog.apps.is_empty() {
            None
        } else {
            Some(self.selected.min(self.catalog.apps.len() - 1))
        }
    }

    fn move_selection(&mut self, up: bool) {
        if self.catalog.apps.is_empty() {
            return;
        }
        if up {
            self.selected = self.selected.saturating_sub(1);
        } else {
            self.selected = (self.selected + 1).min(self.catalog.apps.len() - 1);
        }
    }

    fn draw(&mut self, frame: &mut Frame) {
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(3),
                Constraint::Length(5),
            ])
            .split(frame.area());
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
            .split(vertical[1]);

        let update_count = self
            .catalog
            .apps
            .iter()
            .filter(|app| app.update_available())
            .count();
        let header = Paragraph::new(format!(
            "Obtineo  |  {} tracked  |  {update_count} updates available",
            self.catalog.apps.len()
        ))
        .style(Style::default().fg(Color::Cyan))
        .block(Block::default().borders(Borders::ALL).title("Dashboard"));
        frame.render_widget(header, vertical[0]);

        let items: Vec<ListItem> = self
            .catalog
            .apps
            .iter()
            .map(|app| {
                let installed = app.effective_installed_version().unwrap_or("?");
                let latest = app.latest_version.as_deref().unwrap_or("?");
                let mut marker = String::new();
                if app.update_available() {
                    marker.push_str("  [update]");
                }
                if app.disabled {
                    marker.push_str("  [disabled]");
                }
                ListItem::new(format!("{}  {installed} -> {latest}{marker}", app.name))
            })
            .collect();
        let mut list_state = ListState::default();
        if !items.is_empty() {
            list_state.select(Some(self.selected.min(items.len() - 1)));
        }
        let list = List::new(items)
            .block(Block::default().borders(Borders::ALL).title("Applications"))
            .highlight_style(
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("> ");
        frame.render_stateful_widget(list, body[0], &mut list_state);

        let detail = match self.catalog.apps.get(self.selected) {
            Some(app) => {
                let installed = app.effective_installed_version().unwrap_or("not detected");
                let override_note = if app.installed_version.is_some() {
                    " (manual override)"
                } else {
                    ""
                };
                format!(
                    "Name: {}\nSource: {}\nStatus: {}\nCLI: {}\nInstalled: {}{}\nLatest: {}\n\n{}",
                    app.name,
                    app.source.label(),
                    if app.disabled { "disabled" } else { "enabled" },
                    app.executable
                        .as_deref()
                        .map(|executable| format!("{executable} {}", app.version_flag))
                        .unwrap_or_else(|| "not set".to_string()),
                    installed,
                    override_note,
                    app.latest_version.as_deref().unwrap_or("not checked"),
                    app.last_error
                        .clone()
                        .unwrap_or_else(|| "No check error.".to_string())
                )
            }
            None => "Press 'a' to add an application.".to_string(),
        };
        let detail = Paragraph::new(detail)
            .block(Block::default().borders(Borders::ALL).title("Details"))
            .wrap(Wrap { trim: false });
        frame.render_widget(detail, body[1]);

        let status = self.status.clone().unwrap_or_else(|| "Ready.".to_string());
        let footer = Paragraph::new(format!(
            "q quit  a add  e edit  d disable  x delete  c check  r check all  u update  v override\n{status}"
        ))
        .block(Block::default().borders(Borders::ALL).title("Controls"))
        .wrap(Wrap { trim: false });
        frame.render_widget(footer, vertical[2]);

        if !matches!(&self.mode, Mode::Normal) {
            self.draw_dialog(frame);
        }
    }

    fn draw_dialog(&mut self, frame: &mut Frame) {
        let area = centered_rect(75, 60, frame.area());
        let (title, instructions, input, controls) = match self.mode.clone() {
            Mode::Add => (
                "Add application".to_string(),
                ADD_USAGE.to_string(),
                Some(self.input.clone()),
                "Enter save  Esc cancel".to_string(),
            ),
            Mode::EditApp(index) => {
                let name = self.app_name(index);
                (
                    "Edit application".to_string(),
                    format!("{name}\n{ADD_USAGE}"),
                    Some(self.input.clone()),
                    "Enter save  Esc cancel".to_string(),
                )
            }
            Mode::InstalledVersion(index) => (
                "Installed-version override".to_string(),
                format!(
                    "{}\nLeave empty to use the detected version.",
                    self.app_name(index)
                ),
                Some(self.input.clone()),
                "Enter save  Esc cancel".to_string(),
            ),
            Mode::ConfirmUpdate(index) => (
                "Confirm update".to_string(),
                format!("Update {}?", self.app_name(index)),
                None,
                "y yes  n/Esc no".to_string(),
            ),
            Mode::ConfirmDelete(index) => (
                "Delete application".to_string(),
                format!("Delete {} from Obtineo?", self.app_name(index)),
                None,
                "y yes  n/Esc no".to_string(),
            ),
            Mode::Normal => return,
        };

        let block = Block::default().borders(Borders::ALL).title(title);
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        if let Some(input) = input {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(3),
                    Constraint::Length(3),
                    Constraint::Length(1),
                ])
                .split(inner);
            frame.render_widget(
                Paragraph::new(instructions).wrap(Wrap { trim: false }),
                chunks[0],
            );
            let input_widget = Paragraph::new(format!("> {input}"))
                .block(Block::default().borders(Borders::ALL).title("Input"))
                .style(Style::default().fg(Color::Yellow));
            frame.render_widget(input_widget, chunks[1]);
            frame.render_widget(Paragraph::new(controls), chunks[2]);
        } else {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(3), Constraint::Length(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(instructions).wrap(Wrap { trim: false }),
                chunks[0],
            );
            frame.render_widget(Paragraph::new(controls), chunks[1]);
        }
    }

    fn app_name(&self, index: usize) -> String {
        self.catalog
            .apps
            .get(index)
            .map(|app| app.name.clone())
            .unwrap_or_else(|| "application".to_string())
    }
}

fn edit_input(app: &crate::model::TrackedApp) -> String {
    match &app.source {
        AppSource::Repository { url } => {
            let executable = app.executable.as_deref().unwrap_or(&app.name);
            format!("github {url} {executable} {}", app.version_flag)
        }
        AppSource::HomebrewFormula { name } => format!("formula {name}"),
        AppSource::HomebrewCask { name } => format!("cask {name}"),
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1]);
    horizontal[1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn add_key_renders_a_visible_dialog() {
        let mut app = TuiApp {
            catalog: Catalog::default(),
            selected: 0,
            mode: Mode::Normal,
            input: String::new(),
            status: None,
            should_quit: false,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Add));
        app.input = "https://github.com/fish-shell/fish-shell".to_string();

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let content = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(content.contains("Add application"));
        assert!(content.contains("https://github.com/fish-shell/fish-shell"));
    }

    #[test]
    fn dashboard_shows_one_installed_version() {
        let mut catalog = Catalog::default();
        let mut tracked = parse_add_input("https://github.com/fish-shell/fish-shell").unwrap();
        tracked.detected_version = Some("3.6.0".to_string());
        tracked.latest_version = Some("4.10.0".to_string());
        catalog.apps.push(tracked);
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            input: String::new(),
            status: None,
            should_quit: false,
        };

        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let content = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(content.contains("Installed: 3.6.0"));
        assert!(!content.contains("Detected:"));
        assert!(!content.contains("Override:"));
    }
}
