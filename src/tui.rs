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
use std::collections::VecDeque;
use std::io::{self, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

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
        if let Mode::Updating(index) = app.mode.clone() {
            if app.update_receiver.is_none() {
                app.start_update(index);
            }
            app.poll_update(index);
        }
        app.poll_check();
        if event::poll(Duration::from_millis(50)).map_err(|error| error.to_string())? {
            if let Event::Key(key) = event::read().map_err(|error| error.to_string())? {
                app.handle_key(key);
            }
        }
    }
}

#[derive(Clone)]
enum Mode {
    Normal,
    Add,
    EditApp(usize),
    ConfirmUpdate(usize),
    ConfirmDelete(usize),
    ConfirmDisable(usize),
    RootPassword(usize),
    Updating(usize),
    LogView,
}

enum UpdateMessage {
    Progress(actions::UpdateProgress),
    Finished(Result<String, String>),
}

enum CheckMessage {
    Finished {
        index: usize,
        detected: Option<String>,
        result: Result<checker::CheckResult, String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditField {
    Application,
    Override,
}

struct TuiApp {
    catalog: Catalog,
    selected: usize,
    mode: Mode,
    input: String,
    override_input: String,
    edit_field: EditField,
    detail_scroll: u16,
    log_scroll: u16,
    status: Option<String>,
    should_quit: bool,
    update_receiver: Option<mpsc::Receiver<UpdateMessage>>,
    update_cancel: Arc<AtomicBool>,
    update_progress: Option<actions::UpdateProgress>,
    update_password: Option<String>,
    check_receiver: Option<mpsc::Receiver<CheckMessage>>,
}

impl TuiApp {
    fn new() -> Result<Self, String> {
        let mut app = Self {
            catalog: catalog::load()?,
            selected: 0,
            mode: Mode::Normal,
            input: String::new(),
            override_input: String::new(),
            edit_field: EditField::Application,
            detail_scroll: 0,
            log_scroll: 0,
            status: None,
            should_quit: false,
            update_receiver: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: None,
            check_receiver: None,
            update_password: None,
        };
        let indices: Vec<usize> = app
            .catalog
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| !app.disabled)
            .map(|(index, _)| index)
            .collect();
        app.start_check(indices);
        Ok(app)
    }

    fn handle_key(&mut self, key: KeyEvent) {
        match self.mode.clone() {
            Mode::Normal => self.handle_normal_key(key),
            Mode::Add | Mode::EditApp(_) => self.handle_input_key(key),
            Mode::ConfirmUpdate(index) => self.handle_update_confirmation_key(key, index),
            Mode::ConfirmDelete(index) => self.handle_delete_confirmation_key(key, index),
            Mode::ConfirmDisable(index) => self.handle_disable_confirmation_key(key, index),
            Mode::RootPassword(index) => self.handle_root_password_key(key, index),
            Mode::Updating(_) => self.cancel_update(),
            Mode::LogView => self.handle_log_key(key),
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(true),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(false),
            KeyCode::PageDown | KeyCode::Char(']') => self.scroll_details(true),
            KeyCode::PageUp | KeyCode::Char('[') => self.scroll_details(false),
            KeyCode::Char('a') => {
                self.mode = Mode::Add;
                self.input.clear();
                self.override_input.clear();
                self.edit_field = EditField::Application;
                self.status = None;
            }
            KeyCode::Char('e') => {
                if let Some(index) = self.selected_index() {
                    let app = &self.catalog.apps[index];
                    self.input = edit_input(app);
                    self.override_input = app.installed_version.clone().unwrap_or_default();
                    self.edit_field = EditField::Application;
                    self.mode = Mode::EditApp(index);
                }
            }
            KeyCode::Char('d') => {
                if let Some(index) = self.selected_index() {
                    self.mode = Mode::ConfirmDisable(index);
                }
            }
            KeyCode::Char('l') => {
                self.log_scroll = 0;
                self.mode = Mode::LogView;
            }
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
                self.override_input.clear();
                self.edit_field = EditField::Application;
                self.status = None;
            }
            KeyCode::Enter => {
                let mode = self.mode.clone();
                match mode {
                    Mode::Add => self.finish_add(),
                    Mode::EditApp(index) => self.finish_edit_app(index),
                    _ => self.mode = Mode::Normal,
                }
            }
            KeyCode::Tab => {
                if matches!(&self.mode, Mode::EditApp(_)) {
                    self.edit_field = match self.edit_field {
                        EditField::Application => EditField::Override,
                        EditField::Override => EditField::Application,
                    };
                }
            }
            KeyCode::Backspace => {
                self.active_input_mut().pop();
            }
            KeyCode::Char(character) => self.active_input_mut().push(character),
            _ => {}
        }
    }

    fn handle_log_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => self.mode = Mode::Normal,
            KeyCode::PageDown | KeyCode::Char(']') | KeyCode::Char('j') => {
                self.log_scroll = self.log_scroll.saturating_add(1);
            }
            KeyCode::PageUp | KeyCode::Char('[') | KeyCode::Char('k') => {
                self.log_scroll = self.log_scroll.saturating_sub(1);
            }
            _ => {}
        }
    }

    fn handle_root_password_key(&mut self, key: KeyEvent, index: usize) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some("Update cancelled.".to_string());
            }
            KeyCode::Enter => {
                let password = std::mem::take(&mut self.input);
                self.update_password = Some(password);
                self.mode = Mode::Updating(index);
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
            KeyCode::Char('y') => {
                let name = self.app_name(index);
                let requires_root = self.catalog.apps.get(index).is_some_and(|app| {
                    app.asset_name.as_deref().is_some_and(|asset| {
                        let asset = asset.to_ascii_lowercase();
                        asset.ends_with(".pkg")
                            || asset.ends_with(".dmg")
                            || asset.ends_with(".deb")
                            || asset.ends_with(".rpm")
                            || asset.ends_with(".app.zip")
                    })
                });
                self.input.clear();
                self.mode = if requires_root {
                    Mode::RootPassword(index)
                } else {
                    Mode::Updating(index)
                };
                self.status = Some(format!("Updating {name}..."));
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some("Update cancelled.".to_string());
            }
            _ => {}
        }
    }

    fn handle_disable_confirmation_key(&mut self, key: KeyEvent, index: usize) {
        match key.code {
            KeyCode::Char('y') => {
                self.mode = Mode::Normal;
                self.toggle_disabled(index);
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some("Disable toggle cancelled.".to_string());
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
            Ok(app) => {
                let name = app.name.clone();
                self.catalog.apps.push(app);
                let index = self.catalog.apps.len() - 1;
                self.selected = index;
                self.mode = Mode::Normal;
                self.input.clear();
                self.start_check(vec![index]);
                let save_result = self.save_catalog();
                self.status = Some(match save_result {
                    Ok(()) => format!("Added {name}. Checking for updates..."),
                    Err(error) => format!("Added {name}, but {error}"),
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
                let override_version = self.override_input.trim().to_string();
                updated.installed_version =
                    (!override_version.is_empty()).then_some(override_version);
                updated.detected_version = None;
                updated.latest_version = None;
                updated.latest_release_date = None;
                updated.release_notes = None;
                updated.asset_url = None;
                updated.asset_name = None;
                updated.last_error = None;
                let name = updated.name.clone();
                self.catalog.apps[index] = updated;
                self.mode = Mode::Normal;
                self.input.clear();
                self.start_check(vec![index]);
                let save_result = self.save_catalog();
                self.status = Some(match save_result {
                    Ok(()) => format!("Updated {name}. Checking for updates..."),
                    Err(error) => format!("Updated {name}, but {error}"),
                });
            }
            Err(error) => {
                self.mode = Mode::Normal;
                self.input.clear();
                self.status = Some(error);
            }
        }
    }

    fn toggle_disabled(&mut self, index: usize) {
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

    fn start_check(&mut self, indices: Vec<usize>) {
        if indices.is_empty() || self.check_receiver.is_some() {
            return;
        }
        let worker_count = indices.len().clamp(1, 4);
        let apps = Arc::new(self.catalog.apps.clone());
        let queue = Arc::new(Mutex::new(VecDeque::from(indices)));
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut workers = Vec::with_capacity(worker_count);
            for _ in 0..worker_count {
                let apps = Arc::clone(&apps);
                let queue = Arc::clone(&queue);
                let sender = sender.clone();
                workers.push(thread::spawn(move || loop {
                    let index = {
                        let mut queue = queue.lock().unwrap();
                        queue.pop_front()
                    };
                    let Some(index) = index else {
                        break;
                    };
                    let Some(mut app) = apps.get(index).cloned() else {
                        continue;
                    };
                    let result = checker::check_app(&app);
                    if let Ok(check) = &result {
                        app.asset_url = check.asset_url.clone();
                        app.asset_name = check.asset_name.clone();
                    }
                    let detected = actions::detect_installed_version(&app).ok().flatten();
                    if sender
                        .send(CheckMessage::Finished {
                            index,
                            detected,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }));
            }
            for worker in workers {
                let _ = worker.join();
            }
        });
        self.check_receiver = Some(receiver);
        self.status = Some("Checking for updates...".to_string());
    }

    fn poll_check(&mut self) {
        let Some(receiver) = self.check_receiver.take() else {
            return;
        };
        let mut received = false;
        loop {
            match receiver.try_recv() {
                Ok(CheckMessage::Finished {
                    index,
                    detected,
                    result,
                }) => {
                    received = true;
                    if let Some(app) = self.catalog.apps.get_mut(index) {
                        app.detected_version = detected;
                        match result {
                            Ok(check) => {
                                app.latest_version = Some(check.latest_version);
                                app.latest_release_date = check.latest_release_date;
                                app.release_notes = check.release_notes;
                                app.asset_url = check.asset_url;
                                app.asset_name = check.asset_name;
                                app.last_error = None;
                            }
                            Err(error) => app.last_error = Some(error),
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.check_receiver = Some(receiver);
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.check_receiver = None;
                    let _ = self.save_catalog();
                    self.status = Some(
                        if received {
                            "Check complete."
                        } else {
                            "Check worker stopped."
                        }
                        .to_string(),
                    );
                    return;
                }
            }
        }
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
        self.start_check(vec![index]);
    }

    fn check_all(&mut self) {
        let indices: Vec<usize> = self
            .catalog
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| !app.disabled)
            .map(|(index, _)| index)
            .collect();
        if indices.is_empty() {
            self.status = Some("No enabled applications to check.".to_string());
            return;
        }
        self.start_check(indices);
    }

    fn start_update(&mut self, index: usize) {
        let Some(app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        if app.disabled {
            self.mode = Mode::Normal;
            self.status = Some("Enable the application before updating it.".to_string());
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker_sender = sender.clone();
        let password = self.update_password.take();
        thread::spawn(move || {
            let result = actions::perform_update_cancellable(
                &app,
                worker_cancel,
                password,
                move |progress| {
                    let _ = worker_sender.send(UpdateMessage::Progress(progress));
                },
            );
            let _ = sender.send(UpdateMessage::Finished(result));
        });
        self.update_cancel = cancel;
        self.update_receiver = Some(receiver);
        self.update_progress = Some(actions::UpdateProgress::Downloading {
            downloaded: 0,
            total: None,
        });
    }

    fn poll_update(&mut self, index: usize) {
        let Some(receiver) = self.update_receiver.take() else {
            return;
        };
        loop {
            match receiver.try_recv() {
                Ok(UpdateMessage::Progress(progress)) => {
                    self.update_progress = Some(progress);
                }
                Ok(UpdateMessage::Finished(result)) => {
                    self.finish_update(index, result);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.update_receiver = Some(receiver);
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.mode = Mode::Normal;
                    self.status = Some("Update worker stopped unexpectedly.".to_string());
                    return;
                }
            }
        }
    }

    fn cancel_update(&mut self) {
        self.update_cancel.store(true, Ordering::SeqCst);
        self.status = Some("Cancelling update...".to_string());
    }

    fn finish_update(&mut self, index: usize, result: Result<String, String>) {
        let Some(app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        let name = app.name.clone();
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
                if let Some(target) = self.catalog.apps.get_mut(index) {
                    target.last_error = Some(error.clone());
                }
                self.status = Some(format!("{name}: {error}"));
                let _ = self.save_catalog();
            }
        }
    }

    fn save_catalog(&self) -> Result<(), String> {
        catalog::save(&self.catalog).map_err(|error| format!("Could not save catalog: {error}"))
    }

    fn active_input_mut(&mut self) -> &mut String {
        if matches!(&self.mode, Mode::EditApp(_)) && self.edit_field == EditField::Override {
            &mut self.override_input
        } else {
            &mut self.input
        }
    }

    fn selected_index(&self) -> Option<usize> {
        if self.catalog.apps.is_empty() {
            None
        } else {
            Some(self.selected.min(self.catalog.apps.len() - 1))
        }
    }

    fn scroll_details(&mut self, down: bool) {
        if down {
            self.detail_scroll = self.detail_scroll.saturating_add(1);
        } else {
            self.detail_scroll = self.detail_scroll.saturating_sub(1);
        }
    }

    fn move_selection(&mut self, up: bool) {
        if self.catalog.apps.is_empty() {
            return;
        }
        self.detail_scroll = 0;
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
                    "Name: {}\nSource: {}\nStatus: {}\nCLI: {}\nInstalled: {}{}\nLatest: {}\nLatest release date: {}\n\nRelease notes:\n{}\n\n{}",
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
                    release_date_label(app.latest_release_date.as_deref()),
                    app.release_notes.as_deref().unwrap_or("No release notes available."),
                    app.last_error
                        .clone()
                        .unwrap_or_else(|| "No check error.".to_string())
                )
            }
            None => "Press 'a' to add an application.".to_string(),
        };
        let detail = Paragraph::new(detail)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("Details ([/] scroll)"),
            )
            .wrap(Wrap { trim: false })
            .scroll((self.detail_scroll, 0));
        frame.render_widget(detail, body[1]);

        let status = self.status.clone().unwrap_or_else(|| "Ready.".to_string());
        let footer = Paragraph::new(format!(
            "q quit  a add  e edit  d disable  x delete\nc check  r check all  u update  l log\n{status}"
        ))
        .block(Block::default().borders(Borders::ALL).title("Controls"))
        .wrap(Wrap { trim: false });
        frame.render_widget(footer, vertical[2]);

        if !matches!(&self.mode, Mode::Normal) {
            self.draw_dialog(frame);
        }
    }

    fn draw_dialog(&mut self, frame: &mut Frame) {
        if let Mode::RootPassword(index) = self.mode.clone() {
            self.draw_root_password_dialog(frame, index);
            return;
        }
        if let Mode::Updating(index) = self.mode.clone() {
            self.draw_update_dialog(frame, index);
            return;
        }
        if matches!(&self.mode, Mode::LogView) {
            self.draw_log_dialog(frame);
            return;
        }
        if let Mode::EditApp(index) = self.mode.clone() {
            self.draw_edit_dialog(frame, index);
            return;
        }
        let area = centered_rect(75, 60, frame.area());
        let (title, instructions, input, controls) = match self.mode.clone() {
            Mode::Add => (
                "Add application".to_string(),
                ADD_USAGE.to_string(),
                Some(self.input.clone()),
                "Enter save  Esc cancel".to_string(),
            ),
            Mode::EditApp(_)
            | Mode::RootPassword(_)
            | Mode::Updating(_)
            | Mode::LogView
            | Mode::Normal => return,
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
            Mode::ConfirmDisable(index) => {
                let disabled = self.catalog.apps.get(index).is_some_and(|app| app.disabled);
                let action = if disabled { "Enable" } else { "Disable" };
                (
                    format!("{action} application"),
                    format!("{action} {}?", self.app_name(index)),
                    None,
                    "y yes  n/Esc no".to_string(),
                )
            }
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

    fn draw_root_password_dialog(&mut self, frame: &mut Frame, index: usize) {
        let area = centered_rect(60, 35, frame.area());
        let block = Block::default()
            .borders(Borders::ALL)
            .title("Administrator password");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(1),
                Constraint::Length(3),
                Constraint::Length(1),
            ])
            .split(inner);
        let name = self.app_name(index);
        frame.render_widget(
            Paragraph::new(format!("Enter your root password for {name}.")),
            chunks[0],
        );
        let masked = "*".repeat(self.input.chars().count());
        let input = Paragraph::new(format!("> {masked}"))
            .block(Block::default().borders(Borders::ALL).title("Password"))
            .style(Style::default().fg(Color::Yellow));
        frame.render_widget(input, chunks[1]);
        frame.render_widget(Paragraph::new("Enter authenticate  Esc cancel"), chunks[2]);
    }

    fn draw_update_dialog(&mut self, frame: &mut Frame, index: usize) {
        let name = self.app_name(index);
        let progress = self
            .update_progress
            .unwrap_or(actions::UpdateProgress::Downloading {
                downloaded: 0,
                total: None,
            });
        draw_update_progress(frame, &name, progress);
    }

    fn draw_log_dialog(&mut self, frame: &mut Frame) {
        let area = centered_rect(80, 70, frame.area());
        let block = Block::default()
            .borders(Borders::ALL)
            .title("Update log ([/] scroll)");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let path = self
            .selected_index()
            .map(|index| catalog::log_path_for_app(&self.app_name(index)))
            .unwrap_or_else(catalog::log_path);
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| "No log entries for this application yet.".to_string());
        let text = format!("{}\n\n{content}", path.display());
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((self.log_scroll, 0)),
            inner,
        );
    }

    fn draw_edit_dialog(&mut self, frame: &mut Frame, index: usize) {
        let area = centered_rect(80, 70, frame.area());
        let block = Block::default()
            .borders(Borders::ALL)
            .title("Edit application");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(1),
            ])
            .split(inner);
        let name = self.app_name(index);
        frame.render_widget(
            Paragraph::new(format!("{name}\n{ADD_USAGE}")).wrap(Wrap { trim: false }),
            chunks[0],
        );

        let source_active = self.edit_field == EditField::Application;
        let source_title = if source_active {
            "Application / CLI (Tab)"
        } else {
            "Application / CLI"
        };
        let source_style = if source_active {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default()
        };
        let source = Paragraph::new(format!("> {}", self.input))
            .block(Block::default().borders(Borders::ALL).title(source_title))
            .style(source_style);
        frame.render_widget(source, chunks[1]);

        let override_active = self.edit_field == EditField::Override;
        let override_title = if override_active {
            "Installed-version override (Tab)"
        } else {
            "Installed-version override (optional)"
        };
        let override_style = if override_active {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default()
        };
        let override_input = Paragraph::new(format!("> {}", self.override_input))
            .block(Block::default().borders(Borders::ALL).title(override_title))
            .style(override_style);
        frame.render_widget(override_input, chunks[2]);
        frame.render_widget(
            Paragraph::new("Tab switch field  Enter save  Esc cancel"),
            chunks[3],
        );
    }

    fn app_name(&self, index: usize) -> String {
        self.catalog
            .apps
            .get(index)
            .map(|app| app.name.clone())
            .unwrap_or_else(|| "application".to_string())
    }
}

fn draw_update_progress(frame: &mut Frame, name: &str, progress: actions::UpdateProgress) {
    let area = centered_rect(60, 35, frame.area());
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Update in progress");
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(inner);
    frame.render_widget(Paragraph::new(format!("{name}\nPlease wait.")), chunks[0]);
    let ratio = progress.ratio().clamp(0.0, 1.0);
    let filled = ((ratio * 10.0).round() as usize).min(10);
    let bar = format!("[{}{}]", "=".repeat(filled), " ".repeat(10 - filled));
    let label = format!("{} {}%", progress.label(), (ratio * 100.0).round() as u8);
    frame.render_widget(Paragraph::new(format!("{bar} {label}")), chunks[1]);
    frame.render_widget(
        Paragraph::new("The result will be shown when installation finishes."),
        chunks[2],
    );
}

fn release_date_label(value: Option<&str>) -> String {
    value
        .and_then(|value| value.split('T').next())
        .filter(|date| !date.is_empty())
        .unwrap_or("unavailable")
        .to_string()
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
            override_input: String::new(),
            edit_field: EditField::Application,
            detail_scroll: 0,
            log_scroll: 0,
            status: None,
            should_quit: false,
            update_receiver: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: None,
            check_receiver: None,
            update_password: None,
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
        tracked.latest_release_date = Some("2026-11-16T00:00:00Z".to_string());
        tracked.release_notes = Some("Fixed bugs and improved performance.".to_string());
        catalog.apps.push(tracked);
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            input: String::new(),
            override_input: String::new(),
            edit_field: EditField::Application,
            detail_scroll: 0,
            log_scroll: 0,
            status: None,
            should_quit: false,
            update_receiver: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: None,
            check_receiver: None,
            update_password: None,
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
        assert!(content.contains("Latest release date: 2026-11-16"));
        assert!(!content.contains("Detected:"));
        assert!(!content.contains("Override:"));
        assert!(content.contains("Release notes:"));
        assert!(content.contains("Fixed bugs"));
    }

    #[test]
    fn update_confirmation_enters_progress_mode() {
        let mut catalog = Catalog::default();
        catalog
            .apps
            .push(parse_add_input("https://github.com/owner/repo").unwrap());
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::ConfirmUpdate(0),
            input: String::new(),
            override_input: String::new(),
            edit_field: EditField::Application,
            detail_scroll: 0,
            log_scroll: 0,
            status: None,
            should_quit: false,
            update_receiver: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: None,
            check_receiver: None,
            update_password: None,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Updating(0)));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.update_cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn log_viewer_scrolls_and_closes() {
        let mut app = TuiApp {
            catalog: Catalog::default(),
            selected: 0,
            mode: Mode::LogView,
            input: String::new(),
            override_input: String::new(),
            edit_field: EditField::Application,
            detail_scroll: 0,
            log_scroll: 0,
            status: None,
            should_quit: false,
            update_receiver: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: None,
            check_receiver: None,
            update_password: None,
        };
        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert_eq!(app.log_scroll, 1);
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        assert_eq!(app.log_scroll, 0);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn root_password_modal_is_centered_and_masked() {
        let mut catalog = Catalog::default();
        let mut tracked = parse_add_input("https://github.com/fish-shell/fish-shell").unwrap();
        tracked.asset_name = Some("fish-4.10.0.pkg".to_string());
        catalog.apps.push(tracked);
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::RootPassword(0),
            input: "secret".to_string(),
            override_input: String::new(),
            edit_field: EditField::Application,
            detail_scroll: 0,
            log_scroll: 0,
            status: None,
            should_quit: false,
            update_receiver: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: None,
            check_receiver: None,
            update_password: None,
        };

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
        assert!(content.contains("Administrator password"));
        assert!(content.contains("******"));
        assert!(!content.contains("secret"));
    }

    #[test]
    fn vim_and_arrow_keys_navigate_apps() {
        let mut catalog = Catalog::default();
        catalog
            .apps
            .push(parse_add_input("https://github.com/owner/one").unwrap());
        catalog
            .apps
            .push(parse_add_input("https://github.com/owner/two").unwrap());
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            input: String::new(),
            override_input: String::new(),
            edit_field: EditField::Application,
            detail_scroll: 0,
            log_scroll: 0,
            status: None,
            should_quit: false,
            update_receiver: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: None,
            check_receiver: None,
            update_password: None,
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        assert_eq!(app.selected, 0);
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.selected, 0);
    }
}
