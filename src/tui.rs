use crate::actions;
use crate::catalog;
use crate::checker;
use crate::model::{
    default_obtineo_app, is_newer, parse_add_input, system_profile_name, AppProfile, Catalog,
    PackageManagerVersion, TrackedApp, ADD_USAGE, OBTINEO_REPOSITORY_URL,
};
use crate::theme;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers,
    MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, Clear as ClearScreen, ClearType, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use ratatui_markdown::{
    markdown::MarkdownRenderer,
    theme::{Generation, RichTextTheme},
};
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
    execute!(
        stdout,
        EnterAlternateScreen,
        ClearScreen(ClearType::All),
        EnableMouseCapture
    )
    .map_err(|error| format!("Could not enter the alternate screen: {error}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)
        .map_err(|error| format!("Could not initialize the terminal: {error}"))?;
    let result = run_loop(&mut terminal, &mut app);
    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = terminal.show_cursor();
    result.and_then(|()| {
        if app.restart_after_update {
            restart_updated_process(app.restart_executable.clone())?;
        }
        Ok(())
    })
}

fn restart_executable_path(
    updated: Option<std::path::PathBuf>,
    current: Option<std::path::PathBuf>,
    original: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    updated
        .or(current)
        .or_else(|| original.map(std::path::PathBuf::from))
}

fn restart_updated_process(updated_executable: Option<std::path::PathBuf>) -> Result<(), String> {
    let mut arguments = std::env::args_os();
    let original_executable = arguments.next();
    let arguments: Vec<_> = arguments.collect();
    let executable = restart_executable_path(
        updated_executable,
        std::env::current_exe().ok(),
        original_executable,
    )
    .ok_or_else(|| "Could not determine Obtineo's executable path.".to_string())?;

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = std::process::Command::new(executable)
            .args(arguments)
            .exec();
        Err(format!("Could not restart Obtineo: {error}"))
    }
    #[cfg(not(unix))]
    {
        std::process::Command::new(executable)
            .args(arguments)
            .spawn()
            .map_err(|error| format!("Could not restart Obtineo: {error}"))?;
        Ok(())
    }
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
        if let Mode::Working(index, operation) = app.mode.clone() {
            if app.operation_receiver.is_none() {
                match operation {
                    PendingOperation::Update => app.start_update(index),
                    PendingOperation::Uninstall => app.start_uninstall(index),
                }
            }
            app.poll_operation(index, operation);
        }
        app.poll_check();
        app.poll_token_validation();
        if event::poll(Duration::from_millis(50)).map_err(|error| error.to_string())? {
            match event::read().map_err(|error| error.to_string())? {
                Event::Key(key) => app.handle_key(key),
                Event::Mouse(mouse) => {
                    let size = terminal.size().map_err(|error| error.to_string())?;
                    app.handle_mouse(mouse, Rect::new(0, 0, size.width, size.height));
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Mode {
    Normal,
    Add,
    Settings(Option<SettingsField>),
    SettingsToken,
    CreateProfile,
    RenameProfile,
    ConfirmDeleteProfile(String),
    SelectProfile(usize),
    EditApp(usize),
    EditInstallationMethod(usize, String),
    SelectInstallationMethod(usize),
    ConfirmUpdate(usize),
    ConfirmUninstall(usize),
    ConfirmDelete(usize),
    ConfirmDisable(usize),
    RootPassword(usize, PendingOperation),
    Working(usize, PendingOperation),
    LogView,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingOperation {
    Update,
    Uninstall,
}

enum OperationMessage {
    Progress(actions::Progress),
    Finished(Result<actions::UpdateOutcome, String>),
    NeedsPrivilege { path: String, reason: String },
}

enum CheckMessage {
    Finished {
        index: usize,
        detected: Option<String>,
        package_latest_version: Option<String>,
        installation_method: Option<String>,
        installation_path: Option<String>,
        package_manager_versions: Vec<PackageManagerVersion>,
        result: Result<checker::CheckResult, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenStatus {
    Checking,
    Valid(String),
    Invalid(String),
    Unavailable(String),
}

enum TokenMessage {
    Finished(Result<checker::TokenValidation, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsField {
    Profile,
    Token,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditField {
    Url,
    Executable,
    VersionFlag,
    Override,
    InstallationMethod,
    PackageName,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailsTab {
    Overview,
    ReleaseNotes,
    Logs,
}

struct TuiApp {
    catalog: Catalog,
    selected: usize,
    mode: Mode,
    resizing_panels: bool,
    input: String,
    override_input: String,
    edit_executable_input: String,
    edit_version_flag_input: String,
    edit_installation_method_input: String,
    edit_package_name_input: String,
    edit_field: EditField,
    detail_scroll: u16,
    details_tab: DetailsTab,
    log_scroll: u16,
    status: Option<String>,
    should_quit: bool,
    restart_after_update: bool,
    restart_executable: Option<std::path::PathBuf>,
    operation_receiver: Option<mpsc::Receiver<OperationMessage>>,
    operation_cancel: Arc<AtomicBool>,
    operation_progress: Option<actions::Progress>,
    operation_password: Option<String>,
    check_receiver: Option<mpsc::Receiver<CheckMessage>>,
    token_receiver: Option<mpsc::Receiver<TokenMessage>>,
    token_status: TokenStatus,
    validated_token: Option<String>,
}

impl TuiApp {
    fn new() -> Result<Self, String> {
        let mut catalog = catalog::load()?;
        refresh_obtineo_version(&mut catalog);
        let mut app = Self {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(
                "No saved token; using environment or GitHub CLI authentication.".to_string(),
            ),
            validated_token: None,
            operation_password: None,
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
        if key.code == KeyCode::Char('d') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return;
        }
        match self.mode.clone() {
            Mode::Normal => self.handle_normal_key(key),
            Mode::Add | Mode::EditApp(_) => self.handle_input_key(key),
            Mode::Settings(focus) => self.handle_settings_key(key, focus),
            Mode::SettingsToken => self.handle_settings_token_key(key),
            Mode::CreateProfile => self.handle_create_profile_key(key),
            Mode::RenameProfile => self.handle_rename_profile_key(key),
            Mode::ConfirmDeleteProfile(name) => self.handle_confirm_delete_profile_key(key, name),
            Mode::SelectProfile(index) => self.handle_select_profile_key(key, index),
            Mode::EditInstallationMethod(index, selection) => {
                self.handle_edit_installation_method_key(key, index, selection)
            }
            Mode::SelectInstallationMethod(index) => self.handle_install_method_key(key, index),
            Mode::ConfirmUpdate(index) => self.handle_update_confirmation_key(key, index),
            Mode::ConfirmUninstall(index) => self.handle_uninstall_confirmation_key(key, index),
            Mode::ConfirmDelete(index) => self.handle_delete_confirmation_key(key, index),
            Mode::ConfirmDisable(index) => self.handle_disable_confirmation_key(key, index),
            Mode::RootPassword(index, operation) => {
                self.handle_root_password_key(key, index, operation)
            }
            Mode::Working(_, _) => self.cancel_operation(),
            Mode::LogView => self.handle_log_key(key),
            Mode::Help => self.handle_help_key(key),
        }
    }

    fn resize_panels_from_mouse(&mut self, terminal_area: Rect, column: u16) {
        let (_, list_area, details_area, _) =
            dashboard_layout(terminal_area, self.left_panel_percent());
        self.catalog.left_panel_percent =
            Some(panel_percent_from_mouse(list_area, details_area, column));
        if let Err(error) = self.save_catalog() {
            self.status = Some(error);
        }
    }

    fn handle_mouse(&mut self, mouse: MouseEvent, terminal_area: Rect) {
        let (_, list_area, details_area, _) =
            dashboard_layout(terminal_area, self.left_panel_percent());
        // Crossterm has already normalized mouse coordinates to zero-based values.
        let column = mouse.column;
        let row = mouse.row;
        if let Mode::SelectProfile(selected) = self.mode {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.mode = Mode::SelectProfile(selected.saturating_sub(1));
                    return;
                }
                MouseEventKind::ScrollDown => {
                    let next = (selected + 1).min(self.catalog.profiles.len().saturating_sub(1));
                    self.mode = Mode::SelectProfile(next);
                    return;
                }
                MouseEventKind::Up(_) => return,
                MouseEventKind::Down(MouseButton::Left) => {}
                _ => return,
            }
            {
                let area = profile_dialog_area(terminal_area, self.catalog.profiles.len());
                let inner = Block::default().borders(Borders::ALL).inner(area);
                if rect_contains(inner, column, row) {
                    let offset =
                        profile_scroll_offset(selected, self.catalog.profiles.len(), inner.height);
                    let profile_index = offset + row.saturating_sub(inner.y) as usize;
                    if profile_index < self.catalog.profiles.len() {
                        self.activate_profile(profile_index);
                        self.return_to_settings(SettingsField::Profile);
                    }
                }
            }
            return;
        }
        if matches!(&self.mode, Mode::Settings(_) | Mode::SettingsToken) {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                let (_, chunks) = self.settings_dialog_rects(terminal_area);
                if rect_contains(chunks[1], column, row) {
                    let row = row.saturating_sub(chunks[1].y) as usize;
                    let field = if row == 0 {
                        SettingsField::Profile
                    } else {
                        SettingsField::Token
                    };
                    self.focus_settings_item(field);
                    self.activate_settings_item(field);
                } else if rect_contains(chunks[3], column, row) {
                    self.mode = Mode::SettingsToken;
                }
            }
            return;
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            self.resizing_panels =
                matches!(&self.mode, Mode::Normal) && on_panel_divider(list_area, column, row);
        }
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left)
                if self.resizing_panels && matches!(&self.mode, Mode::Normal) =>
            {
                self.resize_panels_from_mouse(terminal_area, column);
            }
            MouseEventKind::Up(MouseButton::Left) => self.resizing_panels = false,
            MouseEventKind::Down(MouseButton::Left) if matches!(&self.mode, Mode::EditApp(_)) => {
                let edit_index = match self.mode.clone() {
                    Mode::EditApp(index) => index,
                    _ => return,
                };
                for (index, area) in self
                    .edit_dialog_field_rects(terminal_area, edit_index)
                    .iter()
                    .enumerate()
                {
                    if rect_contains(*area, column, row) {
                        self.edit_field = match index {
                            0 => EditField::Url,
                            1 => EditField::Executable,
                            2 => EditField::VersionFlag,
                            3 => EditField::Override,
                            4 => EditField::InstallationMethod,
                            5 => EditField::PackageName,
                            _ => continue,
                        };
                        break;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) if matches!(&self.mode, Mode::Normal) => {
                if rect_contains(list_area, column, row) {
                    let row = row.saturating_sub(list_area.y + 1) as usize;
                    if row < self.catalog.apps.len() {
                        self.selected = row;
                        self.detail_scroll = 0;
                    }
                    return;
                }
                let tabs = details_tab_rects(details_area);
                if rect_contains(tabs[0], column, row) {
                    self.set_details_tab(DetailsTab::Overview);
                } else if rect_contains(tabs[1], column, row) {
                    self.set_details_tab(DetailsTab::ReleaseNotes);
                } else if rect_contains(tabs[2], column, row) {
                    self.set_details_tab(DetailsTab::Logs);
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let down = matches!(mouse.kind, MouseEventKind::ScrollDown);
                if matches!(&self.mode, Mode::LogView) {
                    if down {
                        self.log_scroll = self.log_scroll.saturating_add(1);
                    } else {
                        self.log_scroll = self.log_scroll.saturating_sub(1);
                    }
                } else if rect_contains(list_area, column, row) {
                    self.move_selection(!down);
                } else if rect_contains(details_area, column, row) {
                    self.scroll_details(down);
                }
            }
            _ => {}
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(true),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(false),
            KeyCode::Char('K') => self.scroll_details(false),
            KeyCode::Char('J') => self.scroll_details(true),
            KeyCode::PageDown | KeyCode::Char(']') => self.scroll_details(true),
            KeyCode::PageUp | KeyCode::Char('[') => self.scroll_details(false),
            KeyCode::Tab => self.set_details_tab(match self.details_tab {
                DetailsTab::Overview => DetailsTab::ReleaseNotes,
                DetailsTab::ReleaseNotes => DetailsTab::Logs,
                DetailsTab::Logs => DetailsTab::Overview,
            }),
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('a') => {
                self.mode = Mode::Add;
                self.input.clear();
                self.override_input.clear();
                self.edit_executable_input.clear();
                self.edit_version_flag_input.clear();
                self.edit_installation_method_input.clear();
                self.edit_package_name_input.clear();
                self.edit_field = EditField::Url;
                self.status = None;
            }
            KeyCode::Char('s') => {
                self.input = self.catalog.github_token.clone().unwrap_or_default();
                self.focus_settings_item(SettingsField::Profile);
                if self.catalog.github_token != self.validated_token {
                    self.start_token_validation();
                }
                self.status = None;
            }
            KeyCode::Char('e') => {
                if let Some(index) = self.selected_index() {
                    let app = &self.catalog.apps[index];
                    self.input = app.url.clone();
                    self.edit_executable_input =
                        app.executable.clone().unwrap_or_else(|| app.name.clone());
                    self.edit_version_flag_input = app.version_flag.clone();
                    self.override_input = app.installed_version.clone().unwrap_or_default();
                    self.edit_installation_method_input = app
                        .preferred_installation_method
                        .clone()
                        .unwrap_or_else(|| "auto".to_string());
                    self.edit_package_name_input = app.package_name.clone().unwrap_or_default();
                    self.edit_field = EditField::Url;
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
            KeyCode::Char('C') => self.check_all(),
            KeyCode::Char('u') => {
                if let Some(index) = self.selected_index() {
                    self.request_update(index);
                }
            }
            KeyCode::Char('U') => {
                if let Some(index) = self.selected_index() {
                    self.mode = Mode::ConfirmUninstall(index);
                }
            }
            _ => {}
        }
    }

    fn close_settings(&mut self) {
        self.mode = Mode::Normal;
        self.input.clear();
        self.status = None;
    }

    fn handle_settings_key(&mut self, key: KeyEvent, focus: Option<SettingsField>) {
        match key.code {
            KeyCode::Esc => self.close_settings(),
            KeyCode::Up | KeyCode::Char('k') => {
                self.focus_settings_item(SettingsField::Profile);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.focus_settings_item(SettingsField::Token);
            }
            KeyCode::Enter => {
                if let Some(field) = focus {
                    self.activate_settings_item(field);
                }
            }
            KeyCode::Tab => {
                self.focus_settings_item(match focus {
                    Some(SettingsField::Profile) => SettingsField::Token,
                    Some(SettingsField::Token) | None => SettingsField::Profile,
                });
            }
            KeyCode::Char('n') if focus == Some(SettingsField::Profile) => {
                self.input = self.new_profile_name();
                self.mode = Mode::CreateProfile;
            }
            KeyCode::Char('r') if focus == Some(SettingsField::Profile) => {
                self.input = self.catalog.active_profile.clone();
                self.mode = Mode::RenameProfile;
            }
            KeyCode::Char('x') if focus == Some(SettingsField::Profile) => {
                if self.catalog.profiles.len() <= 1 {
                    self.status = Some("At least one profile must remain.".to_string());
                } else {
                    self.mode = Mode::ConfirmDeleteProfile(self.catalog.active_profile.clone());
                }
            }
            _ => {}
        }
    }

    fn activate_settings_item(&mut self, field: SettingsField) {
        match field {
            SettingsField::Profile => {
                let index = self
                    .catalog
                    .profiles
                    .iter()
                    .position(|profile| profile.name == self.catalog.active_profile)
                    .unwrap_or(0);
                self.mode = Mode::SelectProfile(index);
            }
            SettingsField::Token => self.mode = Mode::SettingsToken,
        }
    }

    fn new_profile_name(&self) -> String {
        let base_name = system_profile_name();
        if !self
            .catalog
            .profiles
            .iter()
            .any(|profile| profile.name.eq_ignore_ascii_case(&base_name))
        {
            return base_name;
        }
        let mut suffix = 2;
        loop {
            let candidate = format!("{base_name} {suffix}");
            if !self
                .catalog
                .profiles
                .iter()
                .any(|profile| profile.name.eq_ignore_ascii_case(&candidate))
            {
                return candidate;
            }
            suffix += 1;
        }
    }

    fn return_to_settings(&mut self, focus: SettingsField) {
        self.focus_settings_item(focus);
    }

    fn focus_settings_item(&mut self, focus: SettingsField) {
        self.mode = Mode::Settings(Some(focus));
    }

    fn handle_settings_token_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.close_settings(),
            KeyCode::Tab => {
                self.focus_settings_item(SettingsField::Token);
            }
            KeyCode::Enter => self.finish_settings(),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(character) => self.input.push(character),
            _ => {}
        }
    }

    fn handle_select_profile_key(&mut self, key: KeyEvent, index: usize) {
        let profile_count = self.catalog.profiles.len();
        if profile_count == 0 {
            self.return_to_settings(SettingsField::Profile);
            return;
        }
        match key.code {
            KeyCode::Esc => self.return_to_settings(SettingsField::Profile),
            KeyCode::Up | KeyCode::Char('k') => {
                self.mode = Mode::SelectProfile(index.saturating_sub(1));
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.mode = Mode::SelectProfile((index + 1).min(profile_count - 1));
            }
            KeyCode::Enter => {
                self.activate_profile(index);
                self.return_to_settings(SettingsField::Profile);
            }
            _ => {}
        }
    }

    fn activate_profile(&mut self, next: usize) {
        if next >= self.catalog.profiles.len() {
            return;
        }
        let current = self
            .catalog
            .profiles
            .iter()
            .position(|profile| profile.name == self.catalog.active_profile)
            .unwrap_or(0);
        if current == next {
            return;
        }
        self.check_receiver = None;
        if let Some(profile) = self.catalog.profiles.get_mut(current) {
            profile.apps = self.catalog.apps.clone();
        }
        let previous_profiles = self.catalog.profiles.clone();
        let previous_name = self.catalog.active_profile.clone();
        let previous_apps = self.catalog.apps.clone();
        self.catalog.active_profile = self.catalog.profiles[next].name.clone();
        self.catalog.apps = self.catalog.profiles[next].apps.clone();
        self.selected = 0;
        match self.save_catalog() {
            Ok(()) => {
                self.start_check((0..self.catalog.apps.len()).collect());
                self.status = Some(format!("Active profile: {}.", self.catalog.active_profile));
            }
            Err(error) => {
                self.catalog.profiles = previous_profiles;
                self.catalog.active_profile = previous_name;
                self.catalog.apps = previous_apps;
                self.status = Some(error);
            }
        }
    }

    fn handle_create_profile_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.input = self.catalog.github_token.clone().unwrap_or_default();
                self.focus_settings_item(SettingsField::Profile);
            }
            KeyCode::Enter => {
                let name = self.input.trim().to_string();
                if name.is_empty() {
                    self.status = Some("Profile name cannot be empty.".to_string());
                    return;
                }
                if self
                    .catalog
                    .profiles
                    .iter()
                    .any(|profile| profile.name.eq_ignore_ascii_case(&name))
                {
                    self.status = Some(format!("Profile '{name}' already exists."));
                    return;
                }
                let apps = vec![default_obtineo_app()];
                self.catalog.profiles.push(AppProfile {
                    name: name.clone(),
                    apps: apps.clone(),
                });
                self.catalog.active_profile = name.clone();
                self.catalog.apps = apps;
                self.check_receiver = None;
                self.selected = 0;
                self.input = self.catalog.github_token.clone().unwrap_or_default();
                self.return_to_settings(SettingsField::Profile);
                self.start_check((0..self.catalog.apps.len()).collect());
                self.status = match self.save_catalog() {
                    Ok(()) => Some(format!("Created and selected profile '{name}'.")),
                    Err(error) => Some(error),
                };
            }
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(character) => self.input.push(character),
            _ => {}
        }
    }

    fn handle_rename_profile_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.input = self.catalog.github_token.clone().unwrap_or_default();
                self.return_to_settings(SettingsField::Profile);
            }
            KeyCode::Enter => {
                let name = self.input.trim().to_string();
                let old_name = self.catalog.active_profile.clone();
                if name.is_empty() {
                    self.status = Some("Profile name cannot be empty.".to_string());
                    return;
                }
                if self.catalog.profiles.iter().any(|profile| {
                    profile.name != old_name && profile.name.eq_ignore_ascii_case(&name)
                }) {
                    self.status = Some(format!("Profile '{name}' already exists."));
                    return;
                }
                if let Some(profile) = self
                    .catalog
                    .profiles
                    .iter_mut()
                    .find(|profile| profile.name == old_name)
                {
                    profile.name = name.clone();
                }
                self.catalog.active_profile = name.clone();
                self.input = self.catalog.github_token.clone().unwrap_or_default();
                self.focus_settings_item(SettingsField::Profile);
                self.status = match self.save_catalog() {
                    Ok(()) => Some(format!("Renamed profile to '{name}'.")),
                    Err(error) => {
                        self.catalog.active_profile = old_name.clone();
                        if let Some(profile) = self
                            .catalog
                            .profiles
                            .iter_mut()
                            .find(|profile| profile.name == name)
                        {
                            profile.name = old_name;
                        }
                        Some(error)
                    }
                };
            }
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(character) => self.input.push(character),
            _ => {}
        }
    }

    fn handle_confirm_delete_profile_key(&mut self, key: KeyEvent, name: String) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('n') => {
                self.return_to_settings(SettingsField::Profile);
            }
            KeyCode::Char('y') => {
                let Some(index) = self
                    .catalog
                    .profiles
                    .iter()
                    .position(|profile| profile.name == name)
                else {
                    self.return_to_settings(SettingsField::Profile);
                    return;
                };
                let removed = self.catalog.profiles.remove(index);
                let previous_profile = self.catalog.active_profile.clone();
                let previous_apps = std::mem::take(&mut self.catalog.apps);
                self.check_receiver = None;
                self.catalog.active_profile = self.catalog.profiles[0].name.clone();
                self.catalog.apps = self.catalog.profiles[0].apps.clone();
                self.selected = 0;
                self.return_to_settings(SettingsField::Profile);
                self.status = match self.save_catalog() {
                    Ok(()) => {
                        self.start_check((0..self.catalog.apps.len()).collect());
                        Some(format!("Deleted profile '{name}'."))
                    }
                    Err(error) => {
                        self.catalog.profiles.insert(index, removed);
                        self.catalog.active_profile = previous_profile;
                        self.catalog.apps = previous_apps;
                        Some(error)
                    }
                };
            }
            _ => {}
        }
    }

    fn start_token_validation(&mut self) {
        if self.token_receiver.is_some() {
            return;
        }
        let token = self.catalog.github_token.clone();
        self.validated_token = token.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = checker::validate_github_token(token.as_deref());
            let _ = sender.send(TokenMessage::Finished(result));
        });
        self.token_receiver = Some(receiver);
        self.token_status = TokenStatus::Checking;
    }

    fn poll_token_validation(&mut self) {
        let Some(receiver) = self.token_receiver.take() else {
            return;
        };
        match receiver.try_recv() {
            Ok(TokenMessage::Finished(Ok(validation))) => {
                self.token_status = match validation {
                    checker::TokenValidation::Valid { login } => TokenStatus::Valid(login),
                    checker::TokenValidation::Invalid(error) => TokenStatus::Invalid(error),
                    checker::TokenValidation::Unavailable(message) => {
                        TokenStatus::Unavailable(message)
                    }
                };
            }
            Ok(TokenMessage::Finished(Err(error))) => {
                self.token_status = TokenStatus::Invalid(error);
            }
            Err(mpsc::TryRecvError::Empty) => self.token_receiver = Some(receiver),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.token_status = TokenStatus::Invalid(
                    "Token validation worker stopped without a response.".to_string(),
                );
            }
        }
    }

    fn finish_settings(&mut self) {
        let token = self.input.trim().to_string();
        let token = (!token.is_empty()).then_some(token);
        let previous_token = self.catalog.github_token.clone();
        self.catalog.github_token = token.clone();
        let save_result = self.save_catalog();
        if save_result.is_err() {
            self.catalog.github_token = previous_token;
        }
        self.focus_settings_item(SettingsField::Token);
        self.input = token.clone().unwrap_or_default();
        if save_result.is_ok() && token != self.validated_token {
            self.start_token_validation();
        } else if save_result.is_ok() && token.is_none() {
            self.validated_token = None;
            self.token_status = TokenStatus::Unavailable(
                "No saved token; using environment or GitHub CLI authentication.".to_string(),
            );
        }
        self.status = Some(match save_result {
            Ok(()) if token.is_some() => format!(
                "GitHub token saved. Active profile: {}.",
                self.catalog.active_profile
            ),
            Ok(()) => format!("Active profile: {}.", self.catalog.active_profile),
            Err(error) => format!("Could not save GitHub token: {error}"),
        });
    }

    fn handle_input_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.input.clear();
                self.override_input.clear();
                self.edit_executable_input.clear();
                self.edit_version_flag_input.clear();
                self.edit_installation_method_input.clear();
                self.edit_package_name_input.clear();
                self.edit_field = EditField::Url;
                self.status = None;
            }
            KeyCode::Enter => {
                let mode = self.mode.clone();
                match mode {
                    Mode::Add => self.finish_add(),
                    Mode::EditApp(index) if self.edit_field == EditField::InstallationMethod => {
                        let selection = if self.edit_installation_method_input.trim().is_empty() {
                            "auto".to_string()
                        } else {
                            self.edit_installation_method_input.clone()
                        };
                        self.mode = Mode::EditInstallationMethod(index, selection);
                    }
                    Mode::EditApp(index) => self.finish_edit_app(index),
                    _ => self.mode = Mode::Normal,
                }
            }
            KeyCode::Tab => {
                if matches!(&self.mode, Mode::EditApp(_)) {
                    self.edit_field = match self.edit_field {
                        EditField::Url => EditField::Executable,
                        EditField::Executable => EditField::VersionFlag,
                        EditField::VersionFlag => EditField::Override,
                        EditField::Override => EditField::InstallationMethod,
                        EditField::InstallationMethod => EditField::PackageName,
                        EditField::PackageName => EditField::Url,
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

    fn handle_edit_installation_method_key(
        &mut self,
        key: KeyEvent,
        index: usize,
        selection: String,
    ) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::EditApp(index);
            }
            KeyCode::Enter => {
                if actions::normalize_installation_method(&selection).is_ok() {
                    self.edit_installation_method_input = selection;
                    self.mode = Mode::EditApp(index);
                }
            }
            KeyCode::Up | KeyCode::BackTab => {
                self.cycle_edit_installation_method(index, selection, false)
            }
            KeyCode::Down | KeyCode::Tab => {
                self.cycle_edit_installation_method(index, selection, true)
            }
            _ => {}
        }
    }

    fn cycle_edit_installation_method(&mut self, index: usize, current: String, forward: bool) {
        let choices = actions::installation_method_choices();
        if choices.is_empty() {
            return;
        }
        let current = choices
            .iter()
            .position(|choice| choice.eq_ignore_ascii_case(current.trim()))
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % choices.len()
        } else {
            (current + choices.len() - 1) % choices.len()
        };
        self.mode = Mode::EditInstallationMethod(index, choices[next].clone());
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

    fn handle_help_key(&mut self, key: KeyEvent) {
        if matches!(
            key.code,
            KeyCode::Esc | KeyCode::Char('q' | '?') | KeyCode::Enter
        ) {
            self.mode = Mode::Normal;
        }
    }

    fn handle_root_password_key(
        &mut self,
        key: KeyEvent,
        index: usize,
        operation: PendingOperation,
    ) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some(match operation {
                    PendingOperation::Update => "Update cancelled.".to_string(),
                    PendingOperation::Uninstall => "Uninstall cancelled.".to_string(),
                });
            }
            KeyCode::Enter => {
                let password = std::mem::take(&mut self.input);
                self.operation_password = Some(password);
                self.mode = Mode::Working(index, operation);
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
                let Some(mut app) = self.catalog.apps.get(index).cloned() else {
                    self.mode = Mode::Normal;
                    return;
                };
                if app.disabled {
                    self.mode = Mode::Normal;
                    self.start_update(index);
                    return;
                }
                if let Err(message) = update_readiness(&app) {
                    if self.prompt_for_update_method(index, &app) {
                        return;
                    }
                    self.mode = Mode::Normal;
                    self.status = Some(message);
                    return;
                }

                let automatic = app
                    .preferred_installation_method
                    .as_deref()
                    .is_none_or(|method| method.eq_ignore_ascii_case("auto"));
                if automatic && app.effective_installed_version().is_none() {
                    if package_manager_install_choices(&app).is_empty() {
                        app.package_manager_versions = actions::package_manager_versions(&app);
                        if let Some(target) = self.catalog.apps.get_mut(index) {
                            target.package_manager_versions = app.package_manager_versions.clone();
                        }
                    }
                    if should_prompt_for_install_method(&app) {
                        self.input = package_manager_install_choices(&app)
                            .into_iter()
                            .next()
                            .unwrap_or_default();
                        self.mode = Mode::SelectInstallationMethod(index);
                        self.status = Some(format!("Choose how to install {name}."));
                        return;
                    }
                }
                self.begin_confirmed_update(index);
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some("Update cancelled.".to_string());
            }
            _ => {}
        }
    }

    fn handle_install_method_key(&mut self, key: KeyEvent, index: usize) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.input.clear();
                self.status = Some("Update cancelled.".to_string());
            }
            KeyCode::Enter => self.finish_install_method_selection(index),
            KeyCode::Tab | KeyCode::Down => self.cycle_install_method(index, true),
            KeyCode::BackTab | KeyCode::Up => self.cycle_install_method(index, false),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(character) => self.input.push(character),
            _ => {}
        }
    }

    fn cycle_install_method(&mut self, index: usize, forward: bool) {
        let Some(app) = self.catalog.apps.get(index) else {
            return;
        };
        let choices = install_method_choices(app);
        if choices.is_empty() {
            return;
        }
        let current = choices
            .iter()
            .position(|choice| choice.eq_ignore_ascii_case(self.input.trim()))
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % choices.len()
        } else {
            (current + choices.len() - 1) % choices.len()
        };
        self.input = choices[next].clone();
    }

    fn finish_install_method_selection(&mut self, index: usize) {
        let method = match actions::normalize_installation_method(&self.input) {
            Ok(method) => method,
            Err(error) => {
                self.status = Some(error);
                return;
            }
        };
        if method.is_none() {
            self.status = Some("Choose GitHub release asset or a package manager.".to_string());
            return;
        }
        let Some(mut app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        app.preferred_installation_method = method.clone();
        app.installation_method = method;
        self.catalog.apps[index] = app;
        if let Err(error) = self.save_catalog() {
            self.mode = Mode::Normal;
            self.status = Some(format!("Could not save installation method: {error}"));
            return;
        }
        self.begin_confirmed_update(index);
    }

    fn prompt_for_update_method(&mut self, index: usize, app: &TrackedApp) -> bool {
        let Some(method) = update_method_choices(app).into_iter().next() else {
            return false;
        };
        self.input = method;
        self.mode = Mode::SelectInstallationMethod(index);
        self.status = Some(format!(
            "The selected package manager is behind. Choose an update method for {}.",
            app.name
        ));
        true
    }

    fn begin_confirmed_update(&mut self, index: usize) {
        if self.catalog.apps.get(index).is_none() {
            self.mode = Mode::Normal;
            return;
        }
        let name = self.app_name(index);
        let requires_root = self
            .catalog
            .apps
            .get(index)
            .is_some_and(actions::update_requires_root);
        self.input.clear();
        self.operation_progress = Some(actions::Progress::Downloading {
            downloaded: 0,
            total: None,
        });
        self.status = Some(format!("Update confirmed for {name}. Preparing..."));
        actions::log_top_level(&format!("Install confirmed for {name}."));
        self.mode = if requires_root {
            Mode::RootPassword(index, PendingOperation::Update)
        } else {
            Mode::Working(index, PendingOperation::Update)
        };
    }

    fn handle_uninstall_confirmation_key(&mut self, key: KeyEvent, index: usize) {
        match key.code {
            KeyCode::Char('y') => {
                let name = self.app_name(index);
                let requires_root = self
                    .catalog
                    .apps
                    .get(index)
                    .is_some_and(actions::uninstall_requires_root);
                self.input.clear();
                self.operation_progress = Some(actions::Progress::Uninstalling);
                self.status = Some(format!("Uninstall confirmed for {name}. Preparing..."));
                actions::log_top_level(&format!("Uninstall confirmed for {name}."));
                self.mode = if requires_root {
                    Mode::RootPassword(index, PendingOperation::Uninstall)
                } else {
                    self.start_uninstall(index);
                    Mode::Working(index, PendingOperation::Uninstall)
                };
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = Some("Uninstall cancelled.".to_string());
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
                self.select_catalog_index(index);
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
            Ok(mut replacement) => {
                let preferred_installation_method = match actions::normalize_installation_method(
                    &self.edit_installation_method_input,
                ) {
                    Ok(method) => method,
                    Err(error) => {
                        self.status = Some(error);
                        return;
                    }
                };
                let package_name = self.edit_package_name_input.trim().to_string();
                let executable = self.edit_executable_input.trim().to_string();
                replacement.executable = (!executable.is_empty()).then_some(executable);
                let version_flag = self.edit_version_flag_input.trim().to_string();
                replacement.version_flag = if version_flag.is_empty() {
                    "--version".to_string()
                } else {
                    version_flag
                };
                let mut updated = existing;
                updated.name = replacement.name;
                updated.url = replacement.url;
                updated.executable = replacement.executable;
                updated.version_flag = replacement.version_flag;
                let override_version = self.override_input.trim().to_string();
                updated.installed_version =
                    (!override_version.is_empty()).then_some(override_version);
                updated.detected_version = None;
                updated.latest_version = None;
                updated.latest_release_date = None;
                updated.release_notes = None;
                updated.project_description = None;
                updated.package_latest_version = None;
                updated.installation_method = None;
                updated.preferred_installation_method = preferred_installation_method;
                updated.package_name = (!package_name.is_empty()).then_some(package_name);
                updated.package_manager_versions.clear();
                updated.asset_url = None;
                updated.asset_name = None;
                updated.last_error = None;
                let name = updated.name.clone();
                self.catalog.apps[index] = updated;
                self.select_catalog_index(index);
                self.mode = Mode::Normal;
                self.input.clear();
                self.override_input.clear();
                self.edit_executable_input.clear();
                self.edit_version_flag_input.clear();
                self.edit_installation_method_input.clear();
                self.edit_package_name_input.clear();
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
                self.override_input.clear();
                self.edit_executable_input.clear();
                self.edit_version_flag_input.clear();
                self.edit_installation_method_input.clear();
                self.edit_package_name_input.clear();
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
        self.select_catalog_index(index);
    }

    fn delete_app(&mut self, index: usize) {
        let Some(app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        self.catalog.apps.remove(index);
        self.selected = self.selected.min(self.catalog.apps.len().saturating_sub(1));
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
        let check_count = indices.len();
        let worker_count = check_count.clamp(1, 8);
        let apps = Arc::new(self.catalog.apps.clone());
        let github_token = self.catalog.github_token.clone();
        let queue = Arc::new(Mutex::new(VecDeque::from(indices)));
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut workers = Vec::with_capacity(worker_count);
            for _ in 0..worker_count {
                let apps = Arc::clone(&apps);
                let queue = Arc::clone(&queue);
                let sender = sender.clone();
                let github_token = github_token.clone();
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
                    let result = checker::check_app(&app, github_token.as_deref());
                    if let Ok(check) = &result {
                        app.latest_version = Some(check.latest_version.clone());
                        app.asset_url = check.asset_url.clone();
                        app.asset_name = check.asset_name.clone();
                    }
                    let detected = actions::detect_installed_version(&mut app).ok().flatten();
                    if sender
                        .send(CheckMessage::Finished {
                            index,
                            detected,
                            package_latest_version: app.package_latest_version.clone(),
                            installation_method: app.installation_method.clone(),
                            installation_path: app.installation_path.clone(),
                            package_manager_versions: app.package_manager_versions.clone(),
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
        actions::log_top_level(&format!(
            "Checking {check_count} application(s) for updates."
        ));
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
                    package_latest_version,
                    installation_method,
                    installation_path,
                    package_manager_versions,
                    result,
                }) => {
                    received = true;
                    if let Some(app) = self.catalog.apps.get_mut(index) {
                        app.detected_version = detected;
                        app.package_latest_version = package_latest_version;
                        app.installation_method = installation_method;
                        app.installation_path = installation_path;
                        app.package_manager_versions = package_manager_versions;
                        match result {
                            Ok(check) => {
                                app.latest_version = Some(check.latest_version);
                                app.latest_release_date = check.latest_release_date;
                                app.release_notes = check.release_notes;
                                app.project_description = check.project_description;
                                app.asset_url = check.asset_url;
                                app.asset_name = check.asset_name;
                            }
                            Err(error) => {
                                let name = self
                                    .catalog
                                    .apps
                                    .get(index)
                                    .map(|app| app.name.clone())
                                    .unwrap_or_else(|| format!("application {index}"));
                                actions::log_top_level(&format!(
                                    "{name}: GitHub check failed: {error}"
                                ));
                            }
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
                    let message = if received {
                        "Check complete."
                    } else {
                        "Check worker stopped."
                    };
                    actions::log_top_level(message);
                    self.status = Some(message.to_string());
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

    fn request_update(&mut self, index: usize) {
        let Some(app) = self.catalog.apps.get(index).cloned() else {
            return;
        };
        if app.disabled {
            self.start_update(index);
            return;
        }
        if let Err(message) = update_readiness(&app) {
            if self.prompt_for_update_method(index, &app) {
                return;
            }
            self.mode = Mode::Normal;
            self.status = Some(message);
            return;
        }
        self.mode = Mode::ConfirmUpdate(index);
    }

    fn start_update(&mut self, index: usize) {
        if self.catalog.apps.get(index).is_some_and(|app| app.disabled) {
            self.mode = Mode::Normal;
            self.status = Some("Enable the application before updating it.".to_string());
            return;
        }
        self.spawn_operation(index, PendingOperation::Update);
    }

    fn start_uninstall(&mut self, index: usize) {
        self.spawn_operation(index, PendingOperation::Uninstall);
    }

    fn spawn_operation(&mut self, index: usize, operation: PendingOperation) {
        let Some(app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker_sender = sender.clone();
        let password = self.operation_password.take();
        thread::spawn(move || {
            let on_progress = move |progress| {
                let _ = worker_sender.send(OperationMessage::Progress(progress));
            };
            let result = match operation {
                PendingOperation::Update => {
                    actions::perform_update_cancellable(&app, worker_cancel, password, on_progress)
                }
                PendingOperation::Uninstall => {
                    match actions::perform_uninstall_cancellable(
                        &app,
                        worker_cancel,
                        password,
                        on_progress,
                    ) {
                        Ok(message) => Ok(actions::UpdateOutcome {
                            message,
                            executable: None,
                        }),
                        Err(actions::UninstallError::PermissionDenied { path, reason }) => {
                            let _ = sender.send(OperationMessage::NeedsPrivilege {
                                path: path.display().to_string(),
                                reason,
                            });
                            return;
                        }
                        Err(actions::UninstallError::Failed(error)) => Err(error),
                    }
                }
            };
            let _ = sender.send(OperationMessage::Finished(result));
        });
        self.operation_cancel = cancel;
        self.operation_receiver = Some(receiver);
        self.operation_progress = Some(match operation {
            PendingOperation::Update => actions::Progress::Downloading {
                downloaded: 0,
                total: None,
            },
            PendingOperation::Uninstall => actions::Progress::Uninstalling,
        });
    }

    fn poll_operation(&mut self, index: usize, operation: PendingOperation) {
        let Some(receiver) = self.operation_receiver.take() else {
            return;
        };
        loop {
            match receiver.try_recv() {
                Ok(OperationMessage::Progress(progress)) => {
                    self.operation_progress = Some(progress);
                }
                Ok(OperationMessage::NeedsPrivilege { path, reason }) => {
                    self.input.clear();
                    self.status = Some(format!(
                        "Permission denied removing {path}: {reason}.\nEnter administrator password to retry."
                    ));
                    self.mode = Mode::RootPassword(index, PendingOperation::Uninstall);
                    return;
                }
                Ok(OperationMessage::Finished(result)) => {
                    self.finish_operation_with_outcome(index, operation, result);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.operation_receiver = Some(receiver);
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.mode = Mode::Normal;
                    self.status = Some(
                        match operation {
                            PendingOperation::Update => "Update worker stopped unexpectedly.",
                            PendingOperation::Uninstall => "Uninstall worker stopped unexpectedly.",
                        }
                        .to_string(),
                    );
                    return;
                }
            }
        }
    }

    fn cancel_operation(&mut self) {
        self.operation_cancel.store(true, Ordering::SeqCst);
        self.status = Some(match self.mode {
            Mode::Working(_, PendingOperation::Uninstall) => "Cancelling uninstall...".to_string(),
            _ => "Cancelling update...".to_string(),
        });
    }

    #[cfg(test)]
    fn finish_operation(
        &mut self,
        index: usize,
        operation: PendingOperation,
        result: Result<String, String>,
    ) {
        self.finish_operation_with_outcome(
            index,
            operation,
            result.map(|message| actions::UpdateOutcome {
                message,
                executable: None,
            }),
        );
    }

    fn finish_operation_with_outcome(
        &mut self,
        index: usize,
        operation: PendingOperation,
        result: Result<actions::UpdateOutcome, String>,
    ) {
        let Some(mut app) = self.catalog.apps.get(index).cloned() else {
            self.mode = Mode::Normal;
            return;
        };
        let name = app.name.clone();
        self.mode = Mode::Normal;
        match result {
            Ok(actions::UpdateOutcome {
                message,
                executable: updated_executable,
            }) => match operation {
                PendingOperation::Update => {
                    if let Some(path) = &updated_executable {
                        app.executable = Some(path.to_string_lossy().to_string());
                        app.preferred_installation_method =
                            Some("GitHub release asset".to_string());
                    }
                    let detected = actions::detect_installed_version(&mut app);
                    if let Some(target) = self.catalog.apps.get_mut(index) {
                        target.installed_version = None;
                        if let Ok(version) = detected {
                            target.detected_version = version;
                            target.package_latest_version = app.package_latest_version.clone();
                            target.installation_method = app.installation_method.clone();
                            target.installation_path = app.installation_path.clone();
                            target.package_manager_versions = app.package_manager_versions.clone();
                        }
                        if let Some(path) = &updated_executable {
                            target.installation_path = Some(path.to_string_lossy().to_string());
                        }
                    }
                    let save_result = self.save_catalog();
                    self.status = Some(match save_result {
                        Ok(()) => message,
                        Err(error) => format!("{message}; {error}"),
                    });
                    if actions::is_self_update(&app) {
                        self.restart_after_update = true;
                        self.restart_executable = updated_executable;
                        self.should_quit = true;
                    } else {
                        self.start_check(vec![index]);
                    }
                }
                PendingOperation::Uninstall => {
                    if let Some(target) = self.catalog.apps.get_mut(index) {
                        target.detected_version = None;
                        target.package_latest_version = None;
                        target.installation_method = None;
                        target.package_manager_versions.clear();
                    }
                    let save_result = self.save_catalog();
                    self.start_check(vec![index]);
                    self.status = Some(match save_result {
                        Ok(()) => message,
                        Err(error) => format!("{message}; {error}"),
                    });
                }
            },
            Err(error) => {
                if let Some(target) = self.catalog.apps.get_mut(index) {
                    actions::log_top_level(&format!(
                        "{}: GitHub check failed: {error}",
                        target.name
                    ));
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
        if !matches!(&self.mode, Mode::EditApp(_)) {
            return &mut self.input;
        }
        match self.edit_field {
            EditField::Url => &mut self.input,
            EditField::Executable => &mut self.edit_executable_input,
            EditField::VersionFlag => &mut self.edit_version_flag_input,
            EditField::Override => &mut self.override_input,
            EditField::InstallationMethod => &mut self.edit_installation_method_input,
            EditField::PackageName => &mut self.edit_package_name_input,
        }
    }

    fn left_panel_percent(&self) -> u16 {
        self.catalog.left_panel_percent.unwrap_or(40).clamp(20, 80)
    }

    fn sorted_app_indices(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..self.catalog.apps.len()).collect();
        indices.sort_by(|left, right| {
            let left_app = &self.catalog.apps[*left];
            let right_app = &self.catalog.apps[*right];
            left_app
                .disabled
                .cmp(&right_app.disabled)
                .then_with(|| {
                    right_app
                        .update_available()
                        .cmp(&left_app.update_available())
                })
                .then_with(|| {
                    left_app
                        .name
                        .to_lowercase()
                        .cmp(&right_app.name.to_lowercase())
                })
                .then_with(|| left_app.name.cmp(&right_app.name))
        });
        indices
    }

    fn selected_index(&self) -> Option<usize> {
        if self.catalog.apps.is_empty() {
            return None;
        }
        let indices = self.sorted_app_indices();
        Some(indices[self.selected.min(indices.len() - 1)])
    }

    fn select_catalog_index(&mut self, index: usize) {
        let indices = self.sorted_app_indices();
        self.selected = indices
            .iter()
            .position(|candidate| *candidate == index)
            .unwrap_or(0);
    }

    fn set_details_tab(&mut self, tab: DetailsTab) {
        if self.details_tab != tab {
            self.details_tab = tab;
            self.detail_scroll = 0;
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
        let (header_area, list_area, details_area, footer_area) =
            dashboard_layout(frame.area(), self.left_panel_percent());

        let update_count = self
            .catalog
            .apps
            .iter()
            .filter(|app| app.update_available())
            .count();
        let header = Paragraph::new(dashboard_header_text(
            env!("CARGO_PKG_VERSION"),
            &self.catalog.active_profile,
            self.catalog.apps.len(),
            update_count,
            header_area.width.saturating_sub(2),
        ))
        .style(Style::default().fg(theme::ACCENT))
        .block(theme::command_header("Obtineo"));
        frame.render_widget(header, header_area);

        let sorted_indices = self.sorted_app_indices();
        let row_width = list_area.width.saturating_sub(4) as usize;
        let (current_width, latest_width) = version_column_widths(&self.catalog.apps);
        let items: Vec<ListItem> = sorted_indices
            .iter()
            .map(|index| {
                ListItem::new(app_row(
                    &self.catalog.apps[*index],
                    row_width,
                    current_width,
                    latest_width,
                ))
            })
            .collect();
        let mut list_state = ListState::default();
        if !items.is_empty() {
            list_state.select(Some(self.selected.min(items.len() - 1)));
        }
        let list = List::new(items)
            .block(theme::panel("Applications"))
            .highlight_style(theme::selected())
            .highlight_symbol("▌ ");
        frame.render_stateful_widget(list, list_area, &mut list_state);
        if self.catalog.apps.is_empty() {
            let empty_area = Block::default().borders(Borders::ALL).inner(list_area);
            frame.render_widget(
                Paragraph::new("No applications yet.\n\nPress 'a' to add one.")
                    .style(theme::muted())
                    .wrap(Wrap { trim: false }),
                empty_area,
            );
        }
        let seam = Rect::new(
            list_area.x.saturating_add(list_area.width),
            list_area.y,
            1,
            list_area.height,
        );
        let seam = clip_rect(seam, frame.area());
        if seam.width > 0 && seam.height > 0 {
            frame.render_widget(
                Block::default().style(Style::default().bg(theme::PANEL)),
                seam,
            );
        }
        let selected_app = sorted_indices
            .get(self.selected)
            .and_then(|index| self.catalog.apps.get(*index))
            .cloned();
        let detail_block = theme::panel("Release details");
        frame.render_widget(Clear, details_area);
        frame.render_widget(detail_block, details_area);
        let tabs = details_tab_rects(details_area);
        for (tab, (details_tab, title)) in tabs.iter().zip([
            (DetailsTab::Overview, "overview"),
            (DetailsTab::ReleaseNotes, "release notes"),
            (DetailsTab::Logs, "logs"),
        ]) {
            draw_detail_tab(frame, *tab, title, self.details_tab == details_tab);
        }
        let content_area = details_content_area(details_area);
        match (&selected_app, self.details_tab) {
            (Some(app), DetailsTab::Overview) => {
                frame.render_widget(
                    Paragraph::new(overview_lines(app))
                        .style(Style::default().bg(theme::PANEL))
                        .wrap(Wrap { trim: false })
                        .scroll((self.detail_scroll, 0)),
                    content_area,
                );
            }
            (Some(app), DetailsTab::ReleaseNotes) => {
                let markdown = app
                    .release_notes
                    .as_deref()
                    .unwrap_or("No release notes available.");
                frame.render_widget(
                    Paragraph::new(markdown_lines(markdown, content_area.width))
                        .wrap(Wrap { trim: false })
                        .scroll((self.detail_scroll, 0)),
                    content_area,
                );
            }
            (Some(app), DetailsTab::Logs) => {
                let path = catalog::log_path_for_app(&app.name);
                catalog::migrate_log(&path);
                let content = std::fs::read_to_string(&path).unwrap_or_else(|_| {
                    "No installation or uninstall logs for this application yet.".to_string()
                });
                frame.render_widget(
                    Paragraph::new(format!("{}\n\n{content}", path.display()))
                        .wrap(Wrap { trim: false })
                        .scroll((self.detail_scroll, 0)),
                    content_area,
                );
            }
            _ => {
                frame.render_widget(
                    Paragraph::new("Press 'a' to add an application."),
                    content_area,
                );
            }
        }
        let footer = Paragraph::new(self.console_lines())
            .block(theme::panel("Console"))
            .wrap(Wrap { trim: false });
        frame.render_widget(footer, footer_area);

        if !matches!(&self.mode, Mode::Normal) {
            self.draw_dialog(frame);
        }
    }

    fn draw_dialog(&mut self, frame: &mut Frame) {
        if let Mode::RootPassword(index, operation) = self.mode.clone() {
            self.draw_root_password_dialog(frame, index, operation);
            return;
        }
        if let Mode::Working(index, operation) = self.mode.clone() {
            self.draw_operation_dialog(frame, index, operation);
            return;
        }
        if matches!(&self.mode, Mode::Settings(_) | Mode::SettingsToken) {
            self.draw_settings_dialog(frame);
            return;
        }
        if let Mode::SelectProfile(selected) = self.mode.clone() {
            let profile_count = self.catalog.profiles.len();
            let area = profile_dialog_area(frame.area(), profile_count);
            let title = format!(
                "Select profile ({}/{}) — j/k or wheel move, Enter select, Esc cancel",
                selected + 1,
                profile_count
            );
            let block = theme::dialog(title);
            let inner = block.inner(area);
            frame.render_widget(Clear, area);
            frame.render_widget(block, area);

            let offset = profile_scroll_offset(selected, profile_count, inner.height);
            let end = (offset + inner.height as usize).min(profile_count);
            let items: Vec<ListItem> = self.catalog.profiles[offset..end]
                .iter()
                .map(|profile| ListItem::new(profile.name.clone()))
                .collect();
            let selected_row = selected.saturating_sub(offset);
            let list = List::new(items)
                .highlight_symbol("▌ ")
                .highlight_style(theme::selected());
            frame.render_widget(Clear, inner);
            let mut state = ListState::default();
            state.select(Some(selected_row));
            frame.render_stateful_widget(list, inner, &mut state);

            if profile_count > inner.height as usize {
                let scrollbar_x = inner.x + inner.width.saturating_sub(1);
                let scrollbar = Rect::new(scrollbar_x, inner.y, 1, inner.height);
                frame.render_widget(
                    Paragraph::new("·".repeat(scrollbar.height as usize))
                        .style(Style::default().fg(theme::MUTED)),
                    scrollbar,
                );
                let thumb_size =
                    ((inner.height as usize * inner.height as usize) / profile_count).max(1) as u16;
                let max_offset = profile_count.saturating_sub(inner.height as usize);
                let thumb_y = (offset * (inner.height as usize - thumb_size as usize))
                    .checked_div(max_offset)
                    .unwrap_or(0) as u16;
                let thumb = Rect::new(scrollbar.x, scrollbar.y + thumb_y, 1, thumb_size);
                frame.render_widget(
                    Paragraph::new("█".repeat(thumb.height as usize))
                        .style(Style::default().fg(theme::ACCENT)),
                    thumb,
                );
            }
            return;
        }
        if matches!(&self.mode, Mode::CreateProfile | Mode::RenameProfile) {
            let (title, instructions) = if matches!(&self.mode, Mode::CreateProfile) {
                (
                    "Create profile",
                    "Give the new profile a name. It starts with an empty app list.",
                )
            } else {
                ("Rename profile", "Enter a new name for the active profile.")
            };
            let area = content_dialog_area(
                frame.area(),
                title,
                instructions,
                Some(self.input.as_str()),
                "Enter save  Esc cancel",
            );
            let block = theme::dialog(title);
            frame.render_widget(Clear, area);
            let inner = block.inner(area);
            frame.render_widget(block, area);
            frame.render_widget(
                Paragraph::new(format!("› {}", self.input))
                    .block(theme::input("Profile name", true))
                    .style(theme::accent()),
                inner,
            );
            return;
        }
        if let Mode::ConfirmDeleteProfile(name) = self.mode.clone() {
            let instructions = format!(
                "Delete profile '{name}' and its app list?\nThis cannot be undone. Another profile will become active."
            );
            let area = content_dialog_area(
                frame.area(),
                "Delete profile",
                &instructions,
                None,
                "y confirm  n / Esc cancel",
            );
            let block = theme::dialog_with_border("Delete profile", theme::DANGER);
            let inner = block.inner(area);
            frame.render_widget(Clear, area);
            frame.render_widget(block, area);
            frame.render_widget(
                Paragraph::new(instructions).wrap(Wrap { trim: false }),
                inner,
            );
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
        let (title, instructions, input, controls) = match self.mode.clone() {
            Mode::Add => (
                "Add application".to_string(),
                ADD_USAGE.to_string(),
                Some(self.input.clone()),
                "Enter save  Esc cancel".to_string(),
            ),
            Mode::CreateProfile
            | Mode::RenameProfile
            | Mode::EditApp(_)
            | Mode::Settings(_)
            | Mode::SettingsToken
            | Mode::ConfirmDeleteProfile(_)
            | Mode::SelectProfile(_)
            | Mode::RootPassword(_, _)
            | Mode::Working(_, _)
            | Mode::LogView
            | Mode::Normal => return,
            Mode::Help => (
                "Shortcuts".to_string(),
                SHORTCUT_HELP.to_string(),
                None,
                "Esc / ? / q close".to_string(),
            ),
            Mode::SelectInstallationMethod(index) => {
                let choices = self
                    .catalog
                    .apps
                    .get(index)
                    .map(install_method_choices)
                    .unwrap_or_else(|| vec!["GitHub release asset".to_string()]);
                (
                    "Install application".to_string(),
                    format!(
                        "Choose how to install {}.\nMethods: {}",
                        self.app_name(index),
                        choices.join(", ")
                    ),
                    Some(self.input.clone()),
                    "Tab choose  Enter install  Esc cancel".to_string(),
                )
            }
            Mode::EditInstallationMethod(index, selection) => {
                let choices = actions::installation_method_choices();
                let choices = choices
                    .iter()
                    .map(|choice| {
                        let marker = if choice.eq_ignore_ascii_case(selection.trim()) {
                            "›"
                        } else {
                            " "
                        };
                        format!("{marker} {choice}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (
                    "Installation method".to_string(),
                    format!(
                        "Choose the preferred method for {}:\n{choices}",
                        self.app_name(index)
                    ),
                    None,
                    "↑/↓ move  Enter select  Esc back".to_string(),
                )
            }
            Mode::ConfirmUpdate(index) => (
                "Confirm update".to_string(),
                format!("Update {}?", self.app_name(index)),
                None,
                "y yes  n/Esc no".to_string(),
            ),
            Mode::ConfirmUninstall(index) => (
                "Uninstall application".to_string(),
                format!(
                    "Uninstall {} from your system?\nUses its package manager or removes installed files.",
                    self.app_name(index)
                ),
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
        let area = content_dialog_area(
            frame.area(),
            &title,
            &instructions,
            input.as_deref(),
            &controls,
        );

        let block = theme::dialog(title);
        let inner = block.inner(area);
        let inner = if matches!(self.mode, Mode::Help) {
            Rect::new(
                inner.x.saturating_add(1),
                inner.y,
                inner.width.saturating_sub(2),
                inner.height,
            )
        } else {
            inner
        };
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        if let Some(input) = input {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(1),
                    Constraint::Length(3),
                    Constraint::Length(1),
                ])
                .split(inner);
            frame.render_widget(
                Paragraph::new(instructions).wrap(Wrap { trim: false }),
                chunks[0],
            );
            let input_widget = Paragraph::new(format!("› {input}"))
                .block(theme::input("Input", true))
                .style(theme::accent());
            frame.render_widget(input_widget, chunks[1]);
            frame.render_widget(Paragraph::new(controls), chunks[2]);
        } else {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(instructions).wrap(Wrap { trim: false }),
                chunks[0],
            );
            frame.render_widget(Paragraph::new(controls), chunks[1]);
        }
    }

    fn settings_instructions(&self) -> String {
        format!(
            "Profile: {}\n\n  n  create\n  r  rename\n  x  delete",
            self.catalog.active_profile
        )
    }

    fn settings_controls(&self, editing_token: bool, focus: Option<SettingsField>) -> &'static str {
        if editing_token {
            "Enter save  Tab menu  Esc close"
        } else if focus.is_some() {
            "j/k or arrows move  Enter select  Esc close"
        } else {
            "j/k focus  Enter select  Esc close"
        }
    }

    fn settings_dialog_rects(&self, terminal_area: Rect) -> (Rect, [Rect; 5]) {
        let instructions = self.settings_instructions();
        let width = terminal_area.width.clamp(1, 70);
        let inner_width = width.saturating_sub(2).max(1) as usize;
        let instruction_rows = wrapped_lines(&instructions, inner_width) as u16;
        let status_rows = wrapped_lines(&self.token_status_text(), inner_width) as u16;
        let height = (instruction_rows + 2 + 2 + status_rows + 1 + 3 + 1 + 2)
            .min(terminal_area.height)
            .max(1);
        let area = centered_size(terminal_area, width, height);
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(instruction_rows),
                Constraint::Length(1),
                Constraint::Length(2),
                Constraint::Length(1),
                Constraint::Length(status_rows),
                Constraint::Length(1),
                Constraint::Length(3),
                Constraint::Length(1),
            ])
            .split(inner);
        (
            area,
            [chunks[0], chunks[2], chunks[4], chunks[6], chunks[7]],
        )
    }

    fn token_status_text(&self) -> String {
        match &self.token_status {
            TokenStatus::Checking => "… Checking token".to_string(),
            TokenStatus::Valid(login) => format!("✓ Valid token ({login})"),
            TokenStatus::Invalid(error) => format!("✗ Invalid token: {error}"),
            TokenStatus::Unavailable(message) => format!("○ {message}"),
        }
    }

    fn draw_settings_dialog(&mut self, frame: &mut Frame) {
        let focus = match self.mode {
            Mode::Settings(focus) => focus,
            Mode::SettingsToken => Some(SettingsField::Token),
            _ => None,
        };
        let editing_token = matches!(self.mode, Mode::SettingsToken);
        let (area, chunks) = self.settings_dialog_rects(frame.area());
        let block = theme::dialog("Settings");
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(self.settings_instructions()).wrap(Wrap { trim: true }),
            chunks[0],
        );

        let items = vec![
            ListItem::new(format!("Profile: {}", self.catalog.active_profile)),
            ListItem::new("GitHub token"),
        ];
        let list = List::new(items)
            .highlight_symbol("▌ ")
            .highlight_style(theme::selected());
        let list_area = chunks[1];
        frame.render_widget(Clear, list_area);
        let mut state = ListState::default();
        match focus {
            Some(field) => state.select(Some(match field {
                SettingsField::Profile => 0,
                SettingsField::Token => 1,
            })),
            None => state.select(None),
        }
        frame.render_stateful_widget(list, list_area, &mut state);

        let masked = "*".repeat(self.input.chars().count());
        let token_title = if editing_token {
            "GitHub token (editing)"
        } else {
            "GitHub token"
        };
        let input = Paragraph::new(format!("› {masked}"))
            .block(theme::input(token_title, editing_token))
            .style(if editing_token {
                theme::accent()
            } else {
                theme::muted()
            });
        frame.render_widget(input, chunks[3]);

        let status_color = match self.token_status {
            TokenStatus::Checking => theme::WARNING,
            TokenStatus::Valid(_) => theme::SUCCESS,
            TokenStatus::Invalid(_) => theme::DANGER,
            TokenStatus::Unavailable(_) => theme::MUTED,
        };
        frame.render_widget(
            Paragraph::new(self.token_status_text())
                .wrap(Wrap { trim: true })
                .style(Style::default().fg(status_color)),
            chunks[2],
        );
        frame.render_widget(
            Paragraph::new(self.settings_controls(editing_token, focus)),
            chunks[4],
        );
    }

    fn draw_root_password_dialog(
        &mut self,
        frame: &mut Frame,
        index: usize,
        operation: PendingOperation,
    ) {
        let name = self.app_name(index);
        let action = match operation {
            PendingOperation::Update => "Update",
            PendingOperation::Uninstall => "Uninstall",
        };
        let instructions = self
            .status
            .as_ref()
            .filter(|status| status.starts_with("Permission denied removing "))
            .cloned()
            .unwrap_or_else(|| format!("{action} confirmed. Enter your root password for {name}."));
        let area = content_dialog_area(
            frame.area(),
            "Administrator password",
            &instructions,
            Some(self.input.as_str()),
            "Enter authenticate  Esc cancel",
        );
        let block = theme::dialog_with_border("Administrator password", theme::WARNING);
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
        frame.render_widget(
            Paragraph::new(instructions).wrap(Wrap { trim: false }),
            chunks[0],
        );
        let masked = "*".repeat(self.input.chars().count());
        let input = Paragraph::new(format!("› {masked}"))
            .block(theme::input("Password", true))
            .style(theme::accent());
        frame.render_widget(input, chunks[1]);
        frame.render_widget(Paragraph::new("Enter authenticate  Esc cancel"), chunks[2]);
    }

    fn draw_operation_dialog(
        &mut self,
        frame: &mut Frame,
        index: usize,
        operation: PendingOperation,
    ) {
        let name = self.app_name(index);
        let progress = self.operation_progress.unwrap_or(match operation {
            PendingOperation::Update => actions::Progress::Downloading {
                downloaded: 0,
                total: None,
            },
            PendingOperation::Uninstall => actions::Progress::Uninstalling,
        });
        draw_operation_progress(frame, &name, operation, progress);
    }

    fn draw_log_dialog(&mut self, frame: &mut Frame) {
        let path = catalog::log_path();
        catalog::migrate_log(&path);
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| "No activity log entries yet.".to_string());
        let text = format!("{}\n\n{content}", path.display());
        let area = log_dialog_area(frame.area(), &text);
        let block = theme::dialog("Activity log (j/k to scroll)");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((self.log_scroll, 0)),
            inner,
        );
    }

    fn draw_edit_dialog(&mut self, frame: &mut Frame, index: usize) {
        let area = self.edit_dialog_area(frame.area(), index);
        let block = theme::dialog("Edit application");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(1),
            ])
            .split(inner);
        let field_rects = self.edit_dialog_field_rects(frame.area(), index);
        let name = self.app_name(index);
        let methods = actions::installation_method_choices().join(", ");
        frame.render_widget(
            Paragraph::new(format!("{name}\nMethods: {methods}")),
            chunks[0],
        );
        frame.render_widget(
            edit_field_widget(
                "Repository URL",
                &self.input,
                self.edit_field == EditField::Url,
            ),
            field_rects[0],
        );
        frame.render_widget(
            edit_field_widget(
                "Executable",
                &self.edit_executable_input,
                self.edit_field == EditField::Executable,
            ),
            field_rects[1],
        );
        frame.render_widget(
            edit_field_widget(
                "Version flag",
                &self.edit_version_flag_input,
                self.edit_field == EditField::VersionFlag,
            ),
            field_rects[2],
        );
        frame.render_widget(
            edit_field_widget(
                "Installed-version override",
                &self.override_input,
                self.edit_field == EditField::Override,
            ),
            field_rects[3],
        );
        frame.render_widget(
            edit_field_widget(
                "Installation method ▾",
                &self.edit_installation_method_input,
                self.edit_field == EditField::InstallationMethod,
            ),
            field_rects[4],
        );
        frame.render_widget(
            edit_field_widget(
                "Package name override",
                &self.edit_package_name_input,
                self.edit_field == EditField::PackageName,
            ),
            field_rects[5],
        );
        frame.render_widget(
            Paragraph::new(if self.edit_field == EditField::InstallationMethod {
                "Tab/click move  Enter open choices  Esc cancel"
            } else {
                "Tab/click move  Enter save  Esc cancel"
            }),
            chunks[7],
        );
    }

    fn edit_dialog_area(&self, terminal_area: Rect, index: usize) -> Rect {
        let name = self.app_name(index);
        let text_width = |value: &str| value.chars().count();
        let content_width = [
            text_width(&name),
            text_width(&self.input),
            text_width(&self.edit_executable_input),
            text_width(&self.edit_version_flag_input),
            text_width(&self.override_input),
            text_width(&self.edit_installation_method_input),
            text_width(&self.edit_package_name_input),
            text_width("Repository URL") + 6,
            text_width("Executable") + 6,
            text_width("Version flag") + 6,
            text_width("Installed-version override") + 6,
            text_width("Installation method") + 6,
            text_width("Package name override") + 6,
            text_width("Edit application") + 4,
        ]
        .into_iter()
        .max()
        .unwrap_or(32);
        let width = (((content_width + 4)
            .max(36)
            .min(terminal_area.width as usize)) as u16)
            .max(1);
        let height = 23.min(terminal_area.height).max(1);
        centered_size(terminal_area, width, height)
    }

    fn edit_dialog_field_rects(&self, terminal_area: Rect, index: usize) -> [Rect; 6] {
        let area = self.edit_dialog_area(terminal_area, index);
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(3),
                Constraint::Length(1),
            ])
            .split(inner);
        [
            chunks[1], chunks[2], chunks[3], chunks[4], chunks[5], chunks[6],
        ]
    }

    fn app_name(&self, index: usize) -> String {
        self.catalog
            .apps
            .get(index)
            .map(|app| app.name.clone())
            .unwrap_or_else(|| "application".to_string())
    }

    fn console_lines(&self) -> Vec<Line<'static>> {
        let status = self.status.clone().unwrap_or_else(|| "Ready.".to_string());
        let mut lines = vec![Line::from(Span::styled(
            status,
            Style::default().fg(theme::ACCENT),
        ))];
        if let Some(progress) = self.operation_progress {
            lines.push(Line::from(Span::styled(
                progress.label(),
                Style::default().fg(theme::WARNING),
            )));
        }
        for entry in catalog::recent_log_lines(&catalog::log_path(), 3) {
            lines.push(Line::from(Span::styled(
                entry,
                Style::default().fg(theme::MUTED),
            )));
        }
        lines
    }
}

fn refresh_obtineo_version(catalog: &mut Catalog) {
    for app in &mut catalog.apps {
        if app.url == OBTINEO_REPOSITORY_URL && app.executable.as_deref() == Some("obtineo") {
            app.installed_version = Some(env!("CARGO_PKG_VERSION").to_string());
            app.detected_version = Some(env!("CARGO_PKG_VERSION").to_string());
        }
    }
}

const MAX_VISIBLE_PROFILES: usize = 5;

fn profile_dialog_area(terminal_area: Rect, profile_count: usize) -> Rect {
    // Show one row per profile, capped at five; borders add two rows.
    let profile_rows = profile_count.clamp(1, MAX_VISIBLE_PROFILES) as u16;
    let width = terminal_area.width.clamp(1, 60);
    let height = (profile_rows + 2).min(terminal_area.height).max(1);
    centered_size(terminal_area, width, height)
}

fn profile_scroll_offset(selected: usize, profile_count: usize, visible_rows: u16) -> usize {
    let visible_rows = (visible_rows as usize).max(1).min(profile_count.max(1));
    let max_offset = profile_count.saturating_sub(visible_rows);
    selected.saturating_sub(visible_rows - 1).min(max_offset)
}

fn dashboard_layout(area: Rect, left_percent: u16) -> (Rect, Rect, Rect, Rect) {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(7),
        ])
        .split(area);
    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(left_percent),
            Constraint::Length(1),
            Constraint::Percentage(100 - left_percent),
        ])
        .split(vertical[1]);
    (vertical[0], body[0], body[2], vertical[2])
}

fn on_panel_divider(list_area: Rect, column: u16, row: u16) -> bool {
    let divider_x = list_area.x.saturating_add(list_area.width);
    column == divider_x && row >= list_area.y && row < list_area.y.saturating_add(list_area.height)
}

fn panel_percent_from_mouse(list_area: Rect, details_area: Rect, column: u16) -> u16 {
    let body_width = list_area
        .width
        .saturating_add(1)
        .saturating_add(details_area.width);
    if body_width == 0 {
        return 40;
    }
    let offset = column.saturating_sub(list_area.x) as u32;
    ((offset * 100 / body_width as u32).clamp(20, 80)) as u16
}

fn clip_rect(area: Rect, bounds: Rect) -> Rect {
    let right_bound = bounds.x.saturating_add(bounds.width);
    let bottom_bound = bounds.y.saturating_add(bounds.height);
    let x = area.x.max(bounds.x).min(right_bound);
    let y = area.y.max(bounds.y).min(bottom_bound);
    let right = area.x.saturating_add(area.width).min(right_bound);
    let bottom = area.y.saturating_add(area.height).min(bottom_bound);
    Rect::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y))
}

fn rect_contains(area: Rect, column: u16, row: u16) -> bool {
    column >= area.x
        && column < area.x.saturating_add(area.width)
        && row >= area.y
        && row < area.y.saturating_add(area.height)
}

const DETAILS_TAB_HEIGHT: u16 = 1;
const DETAILS_TAB_TITLES: [&str; 3] = ["overview", "release notes", "logs"];

fn dashboard_header_text(
    version: &str,
    profile: &str,
    tracked: usize,
    updates: usize,
    width: u16,
) -> String {
    let width = width as usize;
    let prefix = format!("v{version} · profile: ");
    let suffix = format!(" · {tracked} tracked · {updates} updates · ? help");
    let full_fixed_width = prefix.chars().count() + suffix.chars().count();
    if width > full_fixed_width {
        let profile_width = width - full_fixed_width;
        return format!(
            "{prefix}{}{suffix}",
            clip_header_text(profile, profile_width)
        );
    }

    let compact = format!("v{version} · {updates} updates · ? help");
    clip_header_text(&compact, width)
}

fn clip_header_text(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    if width == 1 {
        return "…".to_string();
    }
    text.chars()
        .take(width - 1)
        .chain(std::iter::once('…'))
        .collect()
}

const SHORTCUT_HELP: &str = "\
[Ctrl+D] quit from anywhere
[q] quit
[a] add
[e] edit
[U] uninstall
[u] update
[x] delete
[s] settings
[l] log
[c] check
[C] check all
[d] disable
[?] help
Tab cycle detail tabs
Click detail tabs
[J/K] scroll
[j/k] navigate";

fn details_tab_rects(area: Rect) -> [Rect; 3] {
    let inner = Block::default().borders(Borders::ALL).inner(area);
    let mut offset = 0u16;
    let mut rects = [Rect::new(inner.x, inner.y, 0, DETAILS_TAB_HEIGHT); 3];
    for (index, title) in DETAILS_TAB_TITLES.iter().enumerate() {
        let width = (title.chars().count() + 2) as u16;
        rects[index] = clip_rect(
            Rect::new(
                inner.x.saturating_add(offset),
                inner.y,
                width,
                DETAILS_TAB_HEIGHT,
            ),
            inner,
        );
        offset = offset.saturating_add(width).saturating_add(2);
    }
    rects
}

fn details_content_area(area: Rect) -> Rect {
    let inner = Block::default().borders(Borders::ALL).inner(area);
    Rect::new(
        inner.x,
        inner.y.saturating_add(DETAILS_TAB_HEIGHT),
        inner.width,
        inner.height.saturating_sub(DETAILS_TAB_HEIGHT),
    )
}

fn draw_detail_tab(frame: &mut Frame, area: Rect, title: &str, selected: bool) {
    let area = clip_rect(area, frame.area());
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (label, style) = if selected {
        (
            format!("[{title}]"),
            Style::default()
                .fg(theme::ACCENT)
                .bg(theme::PANEL)
                .add_modifier(ratatui::style::Modifier::BOLD),
        )
    } else {
        (
            format!(" {title} "),
            Style::default().fg(theme::MUTED).bg(theme::PANEL),
        )
    };
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(label).style(style), area);
}

fn markdown_lines(markdown: &str, width: u16) -> Vec<Line<'static>> {
    let renderer = MarkdownRenderer::new(width.max(1) as usize);
    let blocks = renderer.parse(markdown);
    renderer.render(&blocks, &ObtineoTheme)
}

struct ObtineoTheme;

impl RichTextTheme for ObtineoTheme {
    fn generation(&self) -> Generation {
        Generation(1)
    }
    fn get_text_color(&self) -> Color {
        theme::TEXT
    }
    fn get_muted_text_color(&self) -> Color {
        theme::MUTED
    }
    fn get_primary_color(&self) -> Color {
        theme::ACCENT
    }
    fn get_secondary_color(&self) -> Color {
        theme::INFO
    }
    fn get_info_color(&self) -> Color {
        theme::INFO
    }
    fn get_background_color(&self) -> Color {
        theme::BASE
    }
    fn get_border_color(&self) -> Color {
        theme::BORDER
    }
    fn get_focused_border_color(&self) -> Color {
        theme::ACCENT
    }
    fn get_popup_selected_background(&self) -> Color {
        theme::SELECTED
    }
    fn get_popup_selected_text_color(&self) -> Color {
        theme::TEXT
    }
    fn get_json_key_color(&self) -> Color {
        theme::ACCENT
    }
    fn get_json_string_color(&self) -> Color {
        theme::SUCCESS
    }
    fn get_json_number_color(&self) -> Color {
        theme::WARNING
    }
    fn get_json_bool_color(&self) -> Color {
        theme::INFO
    }
    fn get_json_null_color(&self) -> Color {
        theme::MUTED
    }
    fn get_accent_yellow(&self) -> Color {
        theme::WARNING
    }
}

fn draw_operation_progress(
    frame: &mut Frame,
    name: &str,
    operation: PendingOperation,
    progress: actions::Progress,
) {
    let title = match operation {
        PendingOperation::Update => "Update in progress",
        PendingOperation::Uninstall => "Uninstall in progress",
    };
    let controls = match operation {
        PendingOperation::Update => "The result will be shown when installation finishes.",
        PendingOperation::Uninstall => "The result will be shown when uninstallation finishes.",
    };
    let instructions = format!("{name}\nPlease wait.");
    let area = content_dialog_area(frame.area(), title, &instructions, Some(""), controls);
    let block = theme::dialog_with_border(title, theme::ACCENT);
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
    frame.render_widget(Paragraph::new(instructions), chunks[0]);
    let ratio = progress.ratio().clamp(0.0, 1.0);
    let filled = ((ratio * 10.0).round() as usize).min(10);
    let bar = format!("[{}{}]", "━".repeat(filled), "─".repeat(10 - filled));
    let label = format!("{} {}%", progress.label(), (ratio * 100.0).round() as u8);
    frame.render_widget(
        Paragraph::new(format!("{bar} {label}")).style(theme::accent()),
        chunks[1],
    );
    frame.render_widget(Paragraph::new(controls), chunks[2]);
}

fn app_row(
    app: &TrackedApp,
    width: usize,
    current_width: usize,
    latest_width: usize,
) -> Line<'static> {
    let installed = app.effective_installed_version().unwrap_or("?");
    let current = ljust(installed, current_width);
    let arrow = ljust("->", 3);
    let latest = ljust(&latest_label(app), latest_width);
    let version_block_width = current_width + 1 + 3 + latest_width;
    let display_name = if app.disabled {
        format!("⊘ {}", app.name)
    } else if app.update_available() {
        format!("* {}", app.name)
    } else {
        app.name.clone()
    };
    let name = ljust(&display_name, width.saturating_sub(version_block_width));
    let status_style = version_style(app);
    let name_style = if app.disabled {
        Style::default().fg(theme::MUTED)
    } else {
        status_style
    };
    Line::from(vec![
        Span::styled(name, name_style),
        Span::styled(current, status_style),
        Span::raw(" "),
        Span::styled(arrow, Style::default().fg(theme::MUTED)),
        Span::styled(latest, status_style),
    ])
}

fn latest_label(app: &TrackedApp) -> String {
    app.latest_version.as_deref().unwrap_or("?").to_string()
}

fn version_column_widths(apps: &[TrackedApp]) -> (usize, usize) {
    let current_width = apps
        .iter()
        .map(|app| {
            app.effective_installed_version()
                .unwrap_or("?")
                .chars()
                .count()
        })
        .max()
        .unwrap_or(1)
        .max(1);
    let latest_width = apps
        .iter()
        .map(|app| latest_label(app).chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    (current_width, latest_width)
}

fn versions_match(installed: &str, latest: &str) -> bool {
    if installed == latest {
        return true;
    }
    if !installed
        .chars()
        .any(|character| character.is_ascii_digit())
        || !latest.chars().any(|character| character.is_ascii_digit())
    {
        return false;
    }
    !is_newer(installed, latest) && !is_newer(latest, installed)
}

fn package_manager_install_choices(app: &TrackedApp) -> Vec<String> {
    app.package_manager_versions
        .iter()
        .filter(|entry| entry.version.is_some())
        .map(|entry| entry.manager.clone())
        .collect()
}

fn should_prompt_for_install_method(app: &TrackedApp) -> bool {
    let automatic = app
        .preferred_installation_method
        .as_deref()
        .is_none_or(|method| method.eq_ignore_ascii_case("auto"));
    automatic
        && app.effective_installed_version().is_none()
        && !package_manager_install_choices(app).is_empty()
}

fn install_method_choices(app: &TrackedApp) -> Vec<String> {
    let mut choices = vec!["GitHub release asset".to_string()];
    choices.extend(package_manager_install_choices(app));
    choices
}

fn update_method_choices(app: &TrackedApp) -> Vec<String> {
    let Some(latest) = app.latest_version.as_deref() else {
        return Vec::new();
    };
    let selected_method = app
        .preferred_installation_method
        .as_deref()
        .filter(|method| !method.eq_ignore_ascii_case("auto"))
        .or(app.installation_method.as_deref());
    app.package_manager_versions
        .iter()
        .filter(|entry| {
            selected_method.is_none_or(|method| !entry.manager.eq_ignore_ascii_case(method))
        })
        .filter(|entry| {
            entry
                .version
                .as_deref()
                .is_some_and(|version| versions_match(version, latest))
        })
        .map(|entry| entry.manager.clone())
        .collect()
}

fn update_readiness(app: &TrackedApp) -> Result<(), String> {
    let Some(latest) = app.latest_version.as_deref() else {
        return Ok(());
    };
    let selected_method = app
        .preferred_installation_method
        .as_deref()
        .filter(|method| !method.eq_ignore_ascii_case("auto"))
        .or(app.installation_method.as_deref());
    let package_manager = selected_method
        .is_some_and(|method| method != "GitHub release asset" && method != "unknown");
    let installed = app.effective_installed_version();
    let (Some(installed), Some(latest)) = (installed, Some(latest)) else {
        return Ok(());
    };
    if installed == latest
        || (!installed
            .chars()
            .any(|character| character.is_ascii_digit())
            && !latest.chars().any(|character| character.is_ascii_digit()))
    {
        if installed == latest {
            return Err(format!(
                "{} is already up to date (installed {}, latest {}).",
                app.name, installed, latest
            ));
        }
        return Ok(());
    }
    if !installed
        .chars()
        .any(|character| character.is_ascii_digit())
        || !latest.chars().any(|character| character.is_ascii_digit())
    {
        return Ok(());
    }
    if versions_match(installed, latest) {
        return Err(format!(
            "{} is already up to date (installed {}, latest {}).",
            app.name, installed, latest
        ));
    }
    if is_newer(installed, latest) {
        return Err(format!(
            "{} is newer than the latest GitHub release ({} > {}).",
            app.name, installed, latest
        ));
    }
    if package_manager {
        let package_latest = app
            .package_manager_versions
            .iter()
            .find(|entry| {
                selected_method
                    .is_some_and(|method| entry.manager.eq_ignore_ascii_case(method.trim()))
            })
            .and_then(|entry| entry.version.as_deref())
            .or(app.package_latest_version.as_deref());
        if let Some(package_latest) = package_latest {
            if versions_match(package_latest, latest) {
                return Ok(());
            }
            if is_newer(latest, package_latest) {
                return Err(format!(
                    "{} has {}, but GitHub latest is {}. The package manager may not have caught up yet.",
                    selected_method.unwrap_or("package manager"),
                    package_latest,
                    latest
                ));
            }
        }
    }
    Ok(())
}

fn version_style(app: &TrackedApp) -> Style {
    if app.disabled {
        return Style::default().fg(theme::MUTED);
    }
    if app.update_available() {
        return Style::default().fg(theme::WARNING);
    }
    match (
        app.effective_installed_version(),
        app.latest_version.as_deref(),
    ) {
        (Some(installed), Some(latest)) if !versions_match(installed, latest) => {
            Style::default().fg(theme::DANGER)
        }
        (Some(_), Some(_)) => Style::default().fg(theme::SUCCESS),
        _ => Style::default().fg(theme::MUTED),
    }
}

fn ljust(value: &str, width: usize) -> String {
    let mut result: String = value.chars().take(width).collect();
    let padding = width.saturating_sub(result.chars().count());
    result.push_str(&" ".repeat(padding));
    result
}

#[cfg(test)]
fn overview_text(app: &TrackedApp) -> String {
    let name = app.name.clone();
    let description = app
        .project_description
        .as_deref()
        .unwrap_or("No project description available.");
    let status = if app.disabled {
        "🔴 disabled"
    } else {
        "🟢 enabled"
    };
    let installed = app.effective_installed_version().unwrap_or("not detected");
    let override_note = if app.installed_version.is_some() {
        " (manual override)"
    } else {
        ""
    };
    let selected_method = app
        .preferred_installation_method
        .as_deref()
        .filter(|method| !method.eq_ignore_ascii_case("auto"))
        .or(app.installation_method.as_deref())
        .unwrap_or("unknown");
    let mut text = format!(
        "{name}\n\n{description}\n\nurl: {}\nstatus: {status}\ninstallation: {selected_method}\ninstallation path: {}\ncli: {}\ninstalled: {installed}{override_note}\nlatest: {}\nlatest release date: {}",
        app.url,
        app.installation_path.as_deref().unwrap_or("not detected"),
        app.executable
            .as_deref()
            .map(|executable| format!("{executable} {}", app.version_flag))
            .unwrap_or_else(|| "not set".to_string()),
        app.latest_version.as_deref().unwrap_or("not checked"),
        release_date_label(app.latest_release_date.as_deref()),
    );
    if let Some(package_name) = app.package_name.as_deref().filter(|name| !name.is_empty()) {
        text.push_str(&format!("\npackage name: {package_name}"));
    }
    text.push_str("\n\npackage manager latest:\n");
    if app.package_manager_versions.is_empty() {
        text.push_str("  not checked\n");
    } else {
        for entry in &app.package_manager_versions {
            text.push_str(&format!(
                "  {}: {}\n",
                entry.manager,
                entry.version.as_deref().unwrap_or("not found")
            ));
        }
    }
    text
}

fn overview_lines(app: &TrackedApp) -> Vec<Line<'static>> {
    let description = app
        .project_description
        .clone()
        .unwrap_or_else(|| "No project description available.".to_string());
    let status = if app.disabled { "disabled" } else { "enabled" };
    let status_style = if app.disabled {
        theme::muted()
    } else {
        theme::success()
    };
    let installed = app
        .effective_installed_version()
        .unwrap_or("not detected")
        .to_string();
    let override_note = if app.installed_version.is_some() {
        "  (manual override)"
    } else {
        ""
    };
    let method = app
        .preferred_installation_method
        .as_deref()
        .filter(|method| !method.eq_ignore_ascii_case("auto"))
        .or(app.installation_method.as_deref())
        .unwrap_or("unknown")
        .to_string();
    let latest = app
        .latest_version
        .clone()
        .unwrap_or_else(|| "not checked".to_string());
    let path = app
        .installation_path
        .clone()
        .unwrap_or_else(|| "not detected".to_string());
    let command = app
        .executable
        .as_deref()
        .map(|executable| format!("{executable} {}", app.version_flag))
        .unwrap_or_else(|| "not set".to_string());
    let mut lines = vec![
        Line::from(Span::styled(app.name.clone(), theme::accent())),
        Line::from(Span::styled(description, theme::muted())),
        Line::raw(""),
        Line::from(vec![
            Span::styled("status:  ", theme::muted()),
            Span::styled(status, status_style),
        ]),
        Line::from(vec![
            Span::styled("installed:  ", theme::muted()),
            Span::styled(installed, theme::text()),
            Span::styled(override_note, theme::warning()),
        ]),
        Line::from(vec![
            Span::styled("latest:     ", theme::muted()),
            Span::styled(latest, theme::text()),
        ]),
        Line::from(vec![
            Span::styled("released:   ", theme::muted()),
            Span::styled(
                release_date_label(app.latest_release_date.as_deref()),
                theme::text(),
            ),
        ]),
        Line::raw(""),
        Line::from(vec![
            Span::styled("url:  ", theme::muted()),
            Span::styled(app.url.clone(), theme::text()),
        ]),
        Line::from(vec![
            Span::styled("installation:  ", theme::muted()),
            Span::styled(method, theme::text()),
        ]),
        Line::from(vec![
            Span::styled("installation path:  ", theme::muted()),
            Span::styled(path, theme::text()),
        ]),
        Line::from(vec![
            Span::styled("cli:  ", theme::muted()),
            Span::styled(command, theme::text()),
        ]),
    ];
    if let Some(package_name) = app.package_name.clone().filter(|name| !name.is_empty()) {
        lines.push(Line::from(vec![
            Span::styled("package name:  ", theme::muted()),
            Span::styled(package_name, theme::text()),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        "Package manager latest",
        theme::accent(),
    )));
    if app.package_manager_versions.is_empty() {
        lines.push(Line::from(Span::styled("  not checked", theme::muted())));
    } else {
        for entry in &app.package_manager_versions {
            lines.push(Line::from(vec![
                Span::styled(format!("  {:<12}", entry.manager), theme::muted()),
                Span::styled(
                    entry
                        .version
                        .clone()
                        .unwrap_or_else(|| "not found".to_string()),
                    theme::text(),
                ),
            ]));
        }
    }
    lines
}

fn release_date_label(value: Option<&str>) -> String {
    value
        .and_then(|value| value.split('T').next())
        .filter(|date| !date.is_empty())
        .unwrap_or("unavailable")
        .to_string()
}

fn edit_field_widget(title: &str, value: &str, active: bool) -> Paragraph<'static> {
    let title = if active {
        format!("{title} (Tab)")
    } else {
        title.to_string()
    };
    Paragraph::new(format!("› {value}"))
        .block(theme::input(title, active))
        .style(if active {
            theme::accent()
        } else {
            theme::text()
        })
}

fn wrapped_lines(text: &str, width: usize) -> usize {
    let width = width.max(1);
    text.lines()
        .map(|line| line.chars().count().div_ceil(width).max(1))
        .sum::<usize>()
        .max(1)
}

fn content_dialog_area(
    terminal_area: Rect,
    title: &str,
    body: &str,
    input: Option<&str>,
    controls: &str,
) -> Rect {
    let body_width = body
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let input_width = input.map(|value| value.chars().count() + 2).unwrap_or(0);
    let content_width = title
        .chars()
        .count()
        .max(body_width)
        .max(input_width)
        .max(controls.chars().count())
        + 4;
    let width = ((content_width.max(30).min(terminal_area.width as usize)) as u16).max(1);
    let inner_width = width.saturating_sub(2).max(1) as usize;
    let body_lines = wrapped_lines(body, inner_width) as u16;
    let height = body_lines + if input.is_some() { 6 } else { 3 };
    let height = height.min(terminal_area.height).max(1);
    centered_size(terminal_area, width, height)
}

fn log_dialog_area(terminal_area: Rect, text: &str) -> Rect {
    let maximum = centered_rect(80, 70, terminal_area);
    let content_width = text
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
        + 4;
    let width = content_width.max(30).min(maximum.width as usize).max(1) as u16;
    let inner_width = width.saturating_sub(2).max(1) as usize;
    let height = (wrapped_lines(text, inner_width) as u16 + 3)
        .min(maximum.height)
        .max(1);
    centered_size(terminal_area, width, height)
}

fn centered_size(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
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

    struct IsolatedStorage {
        directory: std::path::PathBuf,
        previous_config: Option<std::ffi::OsString>,
        previous_data: Option<std::ffi::OsString>,
    }

    impl IsolatedStorage {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let directory =
                std::env::temp_dir().join(format!("obtineo-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&directory).unwrap();
            let previous_config = std::env::var_os(catalog::CONFIG_DIR_VARIABLE);
            let previous_data = std::env::var_os(catalog::DATA_DIR_VARIABLE);
            std::env::set_var(catalog::CONFIG_DIR_VARIABLE, &directory);
            std::env::set_var(catalog::DATA_DIR_VARIABLE, &directory);
            Self {
                directory,
                previous_config,
                previous_data,
            }
        }
    }

    impl Drop for IsolatedStorage {
        fn drop(&mut self) {
            match self.previous_config.take() {
                Some(value) => std::env::set_var(catalog::CONFIG_DIR_VARIABLE, value),
                None => std::env::remove_var(catalog::CONFIG_DIR_VARIABLE),
            }
            match self.previous_data.take() {
                Some(value) => std::env::set_var(catalog::DATA_DIR_VARIABLE, value),
                None => std::env::remove_var(catalog::DATA_DIR_VARIABLE),
            }
            std::fs::remove_dir_all(&self.directory).ok();
        }
    }

    #[test]
    fn add_key_renders_a_visible_dialog() {
        let mut app = TuiApp {
            catalog: Catalog::default(),
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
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
        assert!(content.contains("No applications yet."));
        assert!(content.contains("Press 'a' to add one."));

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Add));
        app.input = "https://github.com/fish-shell/fish-shell".to_string();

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
        catalog.active_profile = "macOS".to_string();
        let mut tracked = parse_add_input("https://github.com/fish-shell/fish-shell").unwrap();
        tracked.detected_version = Some("3.6.0".to_string());
        tracked.latest_version = Some("4.10.0".to_string());
        tracked.latest_release_date = Some("2026-11-16T00:00:00Z".to_string());
        tracked.release_notes = Some("Fixed bugs and improved performance.".to_string());
        tracked.project_description = Some("A friendly command line shell.".to_string());
        tracked.installation_method = Some("Homebrew".to_string());
        catalog.apps.push(tracked);
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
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
        let cells = terminal.backend().buffer().content();
        assert_eq!(cells[0].symbol(), "┌");
        assert_eq!(cells[119].symbol(), "┐");
        assert_eq!(cells[240].symbol(), "└");
        assert_eq!(cells[359].symbol(), "┘");
        assert!(content.contains("Obtineo"));
        assert!(content.contains(&format!("v{}", env!("CARGO_PKG_VERSION"))));
        assert!(content.contains("profile: macOS"));
        assert!(content.contains("fish-shell"));
        assert!(content.contains("A friendly command line shell."));
        assert!(content.contains("url:"));
        assert!(content.contains("https://github.com/fish-shell/fish-shell"));
        assert!(content.contains("status: "));
        assert!(content.contains("enabled"));
        assert!(content.contains("installation:"));
        assert!(content.contains("Homebrew"));
        assert!(content.contains("installed:"));
        assert!(content.contains("3.6.0"));
        assert!(content.contains("released:"));
        assert!(content.contains("2026-11-16"));
        assert!(!content.contains("Detected:"));
        assert!(!content.contains("Override:"));
        assert!(content.contains("overview"));
        assert!(content.contains("release notes"));
        assert!(content.contains("logs"));
        assert!(!content.contains("update]"));
        assert!(content.contains("Release details"));
        assert!(!content.contains("[/]"));
        assert!(content.contains("·"));
        assert!(content.contains("? help"));
        assert!(content.contains("Console"));
        assert!(!content.contains("q quit  a add"));
        assert!(!content.contains("Fixed bugs"));
        assert!(!content.contains("\nerror:"));

        app.set_details_tab(DetailsTab::ReleaseNotes);
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let content = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(content.contains("Fixed bugs"));
    }

    #[test]
    fn edit_dialog_separates_url_executable_flag_and_override() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let storage = IsolatedStorage::new("edit-fields");
        let directory = storage.directory.clone();

        let mut catalog = Catalog::default();
        let mut tracked = parse_add_input("https://github.com/fish-shell/fish-shell").unwrap();
        tracked.installed_version = Some("4.9.0".to_string());
        catalog.apps.push(tracked);
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: Some(std::sync::mpsc::channel().1),
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::EditApp(0)));
        assert_eq!(app.input, "https://github.com/fish-shell/fish-shell");
        assert_eq!(app.edit_executable_input, "fish");
        assert_eq!(app.edit_version_flag_input, "--version");
        assert_eq!(app.edit_installation_method_input, "auto");
        assert!(app.edit_package_name_input.is_empty());

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(matches!(app.edit_field, EditField::Executable));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(matches!(app.edit_field, EditField::VersionFlag));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(matches!(app.edit_field, EditField::Override));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(matches!(app.edit_field, EditField::InstallationMethod));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::EditInstallationMethod(0, _)));
        let mut picker_terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        picker_terminal.draw(|frame| app.draw(frame)).unwrap();
        let picker_content = picker_terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(picker_content.contains("Installation method"));
        assert!(picker_content.contains("› auto"));
        assert!(picker_content.contains("GitHub release asset"));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert!(matches!(
            app.mode,
            Mode::EditInstallationMethod(0, ref selection)
                if selection == "GitHub release asset"
        ));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::EditApp(0)));
        assert_eq!(app.edit_installation_method_input, "GitHub release asset");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(matches!(app.edit_field, EditField::PackageName));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(matches!(app.edit_field, EditField::Url));

        let terminal_area = Rect::new(0, 0, 120, 40);
        let modal_area = app.edit_dialog_area(terminal_area, 0);
        assert!(modal_area.height <= 23);
        assert!(modal_area.width < terminal_area.width);
        let fields = app.edit_dialog_field_rects(terminal_area, 0);
        for (index, expected) in [
            EditField::Url,
            EditField::Executable,
            EditField::VersionFlag,
            EditField::Override,
            EditField::InstallationMethod,
            EditField::PackageName,
        ]
        .into_iter()
        .enumerate()
        {
            let field = fields[index];
            app.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: field.x,
                    row: field.y,
                    modifiers: KeyModifiers::NONE,
                },
                terminal_area,
            );
            assert_eq!(app.edit_field, expected);
        }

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
        assert!(content.contains("Repository URL"));
        assert!(content.contains("Executable"));
        assert!(content.contains("Version flag"));
        assert!(content.contains("Installed-version override"));
        assert!(content.contains("Installation method"));
        assert!(content.contains("Package name override"));
        assert!(content.contains("GitHub release asset"));
        assert!(!content.contains("github https://github.com/fish-shell/fish-shell"));

        app.edit_executable_input = "fish-custom".to_string();
        app.edit_version_flag_input = "-V".to_string();
        app.override_input = "4.8.0".to_string();
        app.edit_installation_method_input = "Homebrew".to_string();
        app.edit_package_name_input = "fish".to_string();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let loaded = catalog::load_from_paths(
            &directory.join("config.toml"),
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(
            loaded.apps[0].url,
            "https://github.com/fish-shell/fish-shell"
        );
        assert_eq!(loaded.apps[0].executable.as_deref(), Some("fish-custom"));
        assert_eq!(loaded.apps[0].version_flag, "-V");
        assert_eq!(loaded.apps[0].installed_version.as_deref(), Some("4.8.0"));
        assert_eq!(
            loaded.apps[0].preferred_installation_method.as_deref(),
            Some("Homebrew")
        );
        assert_eq!(loaded.apps[0].package_name.as_deref(), Some("fish"));

        drop(storage);
    }

    #[test]
    fn ctrl_d_quits_from_every_mode() {
        let modes = [
            Mode::Normal,
            Mode::Add,
            Mode::Settings(Some(SettingsField::Profile)),
            Mode::SettingsToken,
            Mode::CreateProfile,
            Mode::RenameProfile,
            Mode::ConfirmDeleteProfile("Work".to_string()),
            Mode::SelectProfile(0),
            Mode::EditApp(0),
            Mode::EditInstallationMethod(0, "auto".to_string()),
            Mode::SelectInstallationMethod(0),
            Mode::ConfirmUpdate(0),
            Mode::ConfirmUninstall(0),
            Mode::ConfirmDelete(0),
            Mode::ConfirmDisable(0),
            Mode::RootPassword(0, PendingOperation::Update),
            Mode::Working(0, PendingOperation::Update),
            Mode::LogView,
            Mode::Help,
        ];
        for mode in modes {
            let mut app = test_app(Catalog::default());
            app.mode = mode.clone();
            app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
            assert!(app.should_quit, "Ctrl+D did not quit in {mode:?}");
        }
    }

    #[test]
    fn profile_dialog_shows_up_to_five_rows_and_scrolls() {
        let mut catalog = Catalog::default();
        catalog.profiles = (0..7)
            .map(|index| AppProfile {
                name: format!("Profile {}", index + 1),
                apps: Vec::new(),
            })
            .collect();
        catalog.active_profile = "Profile 1".to_string();
        let mut app = test_app(catalog);
        app.mode = Mode::SelectProfile(0);

        let terminal_area = Rect::new(0, 0, 100, 30);
        let area = profile_dialog_area(terminal_area, 7);
        assert_eq!(area.height, 7);
        let content = rendered_rect_content(&mut app, 100, 30, area);
        for name in [
            "Profile 1",
            "Profile 2",
            "Profile 3",
            "Profile 4",
            "Profile 5",
        ] {
            assert!(content.contains(name), "missing {name}: {content}");
        }
        assert!(!content.contains("Profile 6"), "{content}");
        assert!(content.contains("Select profile (1/7)"), "{content}");
        assert!(content.contains('█'), "{content}");

        for _ in 0..5 {
            app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        }
        assert!(matches!(app.mode, Mode::SelectProfile(5)));
        let content = rendered_rect_content(&mut app, 100, 30, area);
        assert!(content.contains("Profile 2"), "{content}");
        assert!(content.contains("Profile 6"), "{content}");
        assert!(!content.contains("Profile 1"), "{content}");
        assert!(!content.contains("Profile 7"), "{content}");
        assert!(content.contains("Select profile (6/7)"), "{content}");
    }

    #[test]
    fn profile_dialog_height_matches_profile_count_up_to_five() {
        let terminal = Rect::new(0, 0, 100, 30);
        for count in 1..=5 {
            let area = profile_dialog_area(terminal, count);
            assert_eq!(area.height, count as u16 + 2);
        }
        for count in [6, 20] {
            assert_eq!(profile_dialog_area(terminal, count).height, 7);
        }
    }

    #[test]
    fn profile_dialog_supports_mouse_selection() {
        let mut catalog = Catalog::default();
        catalog.profiles = (0..3)
            .map(|index| AppProfile {
                name: format!("Profile {}", index + 1),
                apps: Vec::new(),
            })
            .collect();
        catalog.active_profile = "Profile 1".to_string();
        let mut app = test_app(catalog);
        app.mode = Mode::SelectProfile(0);
        let terminal_area = Rect::new(0, 0, 100, 30);
        let area = profile_dialog_area(terminal_area, 3);
        let inner = Block::default().borders(Borders::ALL).inner(area);

        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inner.x + 2,
                row: inner.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.catalog.active_profile, "Profile 2");
        assert!(matches!(
            app.mode,
            Mode::Settings(Some(SettingsField::Profile))
        ));
    }

    #[test]
    fn reopening_settings_does_not_revalidate_unchanged_token() {
        let mut app = test_app(Catalog::default());
        app.catalog.github_token = Some("unchanged-token".to_string());
        app.validated_token = Some("unchanged-token".to_string());
        app.token_status = TokenStatus::Valid("danielb2".to_string());
        app.mode = Mode::Normal;

        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));

        assert!(matches!(app.mode, Mode::Settings(_)));
        assert!(app.token_receiver.is_none());
        assert_eq!(app.token_status, TokenStatus::Valid("danielb2".to_string()));
    }

    #[test]
    fn settings_displays_valid_and_invalid_token_status() {
        let mut app = test_app(Catalog::default());
        app.mode = Mode::Settings(Some(SettingsField::Token));
        app.token_status = TokenStatus::Valid("danielb2".to_string());
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let content = buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(content.contains("✓ Valid token (danielb2)"), "{content}");
        assert!(buffer
            .content()
            .iter()
            .any(|cell| { cell.fg == theme::SUCCESS && cell.symbol() == "✓" }));

        app.token_status = TokenStatus::Invalid("Invalid token (401 Unauthorized).".to_string());
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let content = buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(
            content.contains("✗ Invalid token: Invalid token (401 Unauthorized)."),
            "{content}"
        );
        assert!(buffer
            .content()
            .iter()
            .any(|cell| { cell.fg == theme::DANGER && cell.symbol() == "✗" }));
    }

    #[test]
    fn profile_dialog_mouse_wheel_selects_profiles_and_stops_at_boundaries() {
        let mut catalog = Catalog::default();
        catalog.profiles = (0..7)
            .map(|index| AppProfile {
                name: format!("Profile {}", index + 1),
                apps: Vec::new(),
            })
            .collect();
        catalog.active_profile = "Profile 1".to_string();
        let mut app = test_app(catalog);
        app.mode = Mode::SelectProfile(0);
        let terminal_area = Rect::new(0, 0, 100, 30);

        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 50,
                row: 15,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert!(matches!(app.mode, Mode::SelectProfile(0)));

        for expected in 1..=6 {
            app.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::ScrollDown,
                    column: 50,
                    row: 15,
                    modifiers: KeyModifiers::NONE,
                },
                terminal_area,
            );
            assert!(matches!(app.mode, Mode::SelectProfile(index) if index == expected));
        }
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 50,
                row: 15,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert!(matches!(app.mode, Mode::SelectProfile(6)));

        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 50,
                row: 15,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert!(matches!(app.mode, Mode::SelectProfile(5)));
    }

    #[test]
    fn settings_dialog_is_compact_and_wraps_on_small_terminals() {
        let mut app = test_app(Catalog::default());
        app.mode = Mode::Settings(Some(SettingsField::Profile));
        for width in [50, 70, 120, 200] {
            let terminal_area = Rect::new(0, 0, width, 40);
            let (area, _) = app.settings_dialog_rects(terminal_area);
            assert!(area.width <= 70, "width {width} produced {area:?}");
            assert!(area.width <= terminal_area.width);
        }
        let content = rendered_content(&mut app, 50, 40);
        assert!(content.contains("Settings"), "{content}");
        assert!(content.contains("GitHub token"), "{content}");
    }

    #[test]
    fn settings_focus_is_visible_and_escape_closes() {
        let mut app = test_app(Catalog::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));

        let content = rendered_content(&mut app, 110, 40);
        assert!(content.contains("▌ Profile:"), "{content}");
        assert!(content.contains("j/k or arrows move"), "{content}");

        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let content = rendered_content(&mut app, 110, 40);
        assert!(content.contains("▌ GitHub token"), "{content}");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::SettingsToken));

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Normal));

        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Settings(_)));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn settings_menu_and_token_field_are_mouse_selectable() {
        let mut app = test_app(Catalog::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        let terminal_area = Rect::new(0, 0, 120, 40);
        let (_, chunks) = app.settings_dialog_rects(terminal_area);

        let menu_row = chunks[1].y + 1;
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: chunks[1].x + 2,
                row: menu_row,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert!(matches!(app.mode, Mode::SettingsToken));

        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: chunks[3].x + 2,
                row: chunks[3].y + 1,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert!(matches!(app.mode, Mode::SettingsToken));
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.input, "x");
    }

    #[test]
    fn settings_masks_and_persists_github_token() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let storage = IsolatedStorage::new("settings");
        let directory = storage.directory.clone();
        let mut mac_app = TrackedApp::new(
            "mac-only".to_string(),
            "https://github.com/owner/mac-only".to_string(),
            None,
        );
        let mut alpine_app = TrackedApp::new(
            "alpine-only".to_string(),
            "https://github.com/owner/alpine-only".to_string(),
            None,
        );
        mac_app.preferred_installation_method = Some("Homebrew".to_string());
        alpine_app.preferred_installation_method = Some("apk".to_string());
        let catalog = Catalog {
            apps: vec![mac_app.clone()],
            active_profile: "macOS".to_string(),
            profiles: vec![
                AppProfile {
                    name: "macOS".to_string(),
                    apps: vec![mac_app],
                },
                AppProfile {
                    name: "Alpine".to_string(),
                    apps: vec![alpine_app],
                },
            ],
            ..Catalog::default()
        };

        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        assert!(matches!(
            app.mode,
            Mode::Settings(Some(SettingsField::Profile))
        ));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::SelectProfile(0)));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::SelectProfile(1)));
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::SelectProfile(1)));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Settings(_)));
        assert_eq!(app.catalog.active_profile, "Alpine");
        assert_eq!(app.catalog.apps[0].name, "alpine-only");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(matches!(
            app.mode,
            Mode::Settings(Some(SettingsField::Token))
        ));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::SettingsToken));
        for character in "secret-token-r".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
        }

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
        assert!(content.contains("Settings"), "{content}");
        assert!(content.contains("**************"));
        assert!(!content.contains("secret-token-r"));

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(
            app.mode,
            Mode::Settings(Some(SettingsField::Token))
        ));
        assert_eq!(app.catalog.github_token.as_deref(), Some("secret-token-r"));
        let path = directory.join("config.toml");
        let loaded = catalog::load_from_paths(
            &path,
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(loaded.github_token.as_deref(), Some("secret-token-r"));
        assert_eq!(loaded.active_profile, "Alpine");
        assert_eq!(loaded.apps[0].name, "alpine-only");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::SettingsToken));
        app.input.clear();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let loaded = catalog::load_from_paths(
            &path,
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(loaded.github_token, None);

        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::CreateProfile));
        assert_eq!(app.input, system_profile_name());
        app.input = "Workstation".to_string();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Settings(_)));
        assert_eq!(app.catalog.active_profile, "Workstation");
        assert_eq!(app.catalog.apps.len(), 1);
        assert_eq!(app.catalog.apps[0].url, OBTINEO_REPOSITORY_URL);
        let loaded = catalog::load_from_paths(
            &path,
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(loaded.active_profile, "Workstation");
        assert_eq!(loaded.profiles.len(), 3);
        let workstation = loaded
            .profiles
            .iter()
            .find(|profile| profile.name == "Workstation")
            .unwrap();
        assert_eq!(workstation.apps.len(), 1);
        assert_eq!(workstation.apps[0].url, OBTINEO_REPOSITORY_URL);
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::RenameProfile));
        app.input = "Laptop".to_string();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.catalog.active_profile, "Laptop");
        let loaded = catalog::load_from_paths(
            &path,
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(loaded.active_profile, "Laptop");
        assert!(loaded
            .profiles
            .iter()
            .any(|profile| profile.name == "Laptop"));
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::ConfirmDeleteProfile(_)));
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Settings(_)));
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert_eq!(app.catalog.profiles.len(), 2);
        assert_eq!(app.catalog.active_profile, "macOS");
        let loaded = catalog::load_from_paths(
            &path,
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(loaded.profiles.len(), 2);
        assert_eq!(loaded.active_profile, "macOS");

        drop(storage);
    }

    #[test]
    fn overview_omits_check_errors_which_belong_in_console() {
        let mut app = TrackedApp::new(
            "fish".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            Some("4.8.0".to_string()),
        );
        app.last_error = Some("GitHub rejected the token (401 Unauthorized).".to_string());
        let text = overview_text(&app);
        assert!(!text.contains("401 Unauthorized"), "{text}");
        assert!(!text.contains("\nerror:"), "{text}");
    }

    #[test]
    fn overview_formats_name_description_url_and_status() {
        let mut app = TrackedApp::new(
            "BatteryWatts".to_string(),
            "https://github.com/umair-akhtar/BatteryWatts".to_string(),
            None,
        );
        app.project_description = Some(
            "Native macOS menu-bar app showing live charging watts, charger wattage, time-to-full, and battery % next to the battery icon."
                .to_string(),
        );
        app.installation_method = Some("Homebrew".to_string());
        let text = overview_text(&app);
        assert!(text.starts_with("BatteryWatts\n\nNative macOS menu-bar app"));
        assert!(text.contains("url: https://github.com/umair-akhtar/BatteryWatts"));
        assert!(text.contains("status: 🟢 enabled"));
        app.disabled = true;
        assert!(overview_text(&app).contains("status: 🔴 disabled"));
    }

    #[test]
    fn overview_lists_available_manager_versions_and_selected_override() {
        let mut app = TrackedApp::new(
            "fish-shell".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            None,
        );
        app.preferred_installation_method = Some("Homebrew".to_string());
        app.package_name = Some("fish".to_string());
        app.package_manager_versions = vec![
            PackageManagerVersion {
                manager: "Homebrew".to_string(),
                version: Some("4.10.0".to_string()),
            },
            PackageManagerVersion {
                manager: "mise".to_string(),
                version: None,
            },
        ];

        let text = overview_text(&app);
        assert!(text.contains("installation: Homebrew"));
        assert!(text.contains("package name: fish"));
        assert!(text.contains("package manager latest:"));
        assert!(text.contains("Homebrew: 4.10.0"));
        assert!(text.contains("mise: not found"));
    }

    #[test]
    fn overview_shows_detected_installation_path() {
        let mut app = TrackedApp::new(
            "fish".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            None,
        );
        app.installation_path = Some("/opt/homebrew/bin/fish".to_string());

        assert!(overview_text(&app).contains("installation path: /opt/homebrew/bin/fish"));
    }

    #[test]
    fn startup_refreshes_obtineo_installed_version_from_running_build() {
        let mut own_app = TrackedApp::new(
            "obtineo".to_string(),
            "https://github.com/danielb2/obtineo".to_string(),
            Some("0.1.0".to_string()),
        );
        own_app.executable = Some("obtineo".to_string());
        let mut unrelated = TrackedApp::new(
            "other".to_string(),
            "https://github.com/owner/other".to_string(),
            Some("0.1.0".to_string()),
        );
        unrelated.executable = Some("obtineo".to_string());
        let mut catalog = Catalog {
            apps: vec![own_app, unrelated],
            ..Catalog::default()
        };

        refresh_obtineo_version(&mut catalog);

        assert_eq!(
            catalog.apps[0].installed_version.as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            catalog.apps[0].detected_version.as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(catalog.apps[1].installed_version.as_deref(), Some("0.1.0"));
    }

    #[test]
    fn alpine_restart_prefers_the_updated_musl_binary_path() {
        let updated = std::path::PathBuf::from("/home/user/.local/bin/obtineo");
        let current = std::path::PathBuf::from("/usr/bin/obtineo");
        let original = Some(std::ffi::OsString::from("obtineo"));

        assert_eq!(
            restart_executable_path(Some(updated.clone()), Some(current), original),
            Some(updated)
        );
    }

    #[test]
    fn markdown_release_notes_are_rendered() {
        let lines = markdown_lines("# Hello\n\n**bold** and `code`", 80);
        let text = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Hello"));
        assert!(text.contains("bold"));
        assert!(text.contains("code"));
        assert!(!text.contains("**bold**"));
    }

    #[test]
    fn ljust_pads_and_truncates_to_the_requested_width() {
        assert_eq!(ljust("app", 6), "app   ");
        assert_eq!(ljust("abcdef", 3), "abc");
        assert_eq!(ljust("app", 0), "");
    }

    #[test]
    fn app_rows_align_current_arrow_and_latest_columns() {
        let mut first = TrackedApp::new(
            "a".to_string(),
            "https://github.com/owner/first".to_string(),
            Some("1.0".to_string()),
        );
        first.latest_version = Some("2.0".to_string());
        let mut second = TrackedApp::new(
            "long-name".to_string(),
            "https://github.com/owner/second".to_string(),
            Some("10.0".to_string()),
        );
        second.latest_version = Some("v10.0".to_string());

        let first_row = app_row(&first, 60, 5, 12);
        let second_row = app_row(&second, 60, 5, 12);
        let first_text: String = first_row
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(first_text.chars().count(), 60);
        assert!(first_row.spans[0].content.starts_with("* "));
        assert!(!first_row.spans[4].content.contains("[update]"));
        assert!(!second_row.spans[0].content.starts_with("* "));
        assert_eq!(first_row.spans.len(), 5);
        assert_eq!(first_row.spans[1].content.chars().count(), 5);
        assert_eq!(first_row.spans[3].content.as_ref(), "-> ");
        assert_eq!(first_row.spans[4].content.chars().count(), 12);
        assert_eq!(
            first_row.spans[0].content.chars().count(),
            second_row.spans[0].content.chars().count()
        );
        assert_eq!(
            first_row.spans[1].content.chars().count(),
            second_row.spans[1].content.chars().count()
        );
        assert_eq!(
            first_row.spans[4].content.chars().count(),
            second_row.spans[4].content.chars().count()
        );
    }

    #[test]
    fn apps_sort_updates_first_then_name_and_disabled_last() {
        let mut catalog = Catalog::default();
        for (name, installed, latest, disabled) in [
            ("zeta", "1.0", "1.0", false),
            ("alpha", "1.0", "2.0", false),
            ("beta", "1.0", "2.0", true),
            ("aardvark", "1.0", "1.0", false),
            ("zulu", "1.0", "2.0", false),
        ] {
            let mut app = TrackedApp::new(
                name.to_string(),
                format!("https://github.com/owner/{name}"),
                Some(installed.to_string()),
            );
            app.latest_version = Some(latest.to_string());
            app.disabled = disabled;
            catalog.apps.push(app);
        }
        let app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
        };
        let names: Vec<String> = app
            .sorted_app_indices()
            .iter()
            .map(|index| app.catalog.apps[*index].name.clone())
            .collect();
        assert_eq!(names, ["alpha", "zulu", "aardvark", "zeta", "beta"]);
    }

    #[test]
    fn update_readiness_explains_current_and_lagging_versions() {
        let mut app = TrackedApp::new(
            "repo".to_string(),
            "https://github.com/owner/repo".to_string(),
            Some("1.0".to_string()),
        );
        app.latest_version = Some("2.0".to_string());
        app.installation_method = Some("Homebrew".to_string());
        app.detected_version = Some("1.0".to_string());
        app.package_latest_version = Some("1.0".to_string());
        let error = update_readiness(&app).unwrap_err();
        assert!(error.contains("Homebrew has 1.0"));
        assert!(error.contains("may not have caught up"));

        app.installed_version = None;
        app.detected_version = Some("v2.0".to_string());
        let error = update_readiness(&app).unwrap_err();
        assert!(error.contains("already up to date"));

        app.installation_method = Some("GitHub release asset".to_string());
        app.detected_version = Some("1.0".to_string());
        assert!(update_readiness(&app).is_ok());

        app.installed_version = Some("3.0".to_string());
        app.detected_version = Some("3.0".to_string());
        let error = update_readiness(&app).unwrap_err();
        assert!(error.contains("newer than the latest GitHub release"));
    }

    #[test]
    fn update_readiness_honors_manual_version_override_over_detected_version() {
        let mut app = TrackedApp::new(
            "fish-shell".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            Some("4.10.0".to_string()),
        );
        app.latest_version = Some("4.10.0".to_string());
        app.installation_method = Some("Homebrew".to_string());
        app.detected_version = Some("9380".to_string());

        let error = update_readiness(&app).unwrap_err();

        assert!(error.contains("already up to date"));
        assert!(!error.contains("9380 > 4.10.0"));
    }

    #[test]
    fn update_offers_mise_when_selected_apk_package_is_behind() {
        let mut app = TrackedApp::new(
            "fish-shell".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            Some("4.9.0".to_string()),
        );
        app.latest_version = Some("4.10.0".to_string());
        app.installation_method = Some("apk".to_string());
        app.package_manager_versions = vec![
            PackageManagerVersion {
                manager: "apk".to_string(),
                version: Some("4.8.1-r1".to_string()),
            },
            PackageManagerVersion {
                manager: "mise".to_string(),
                version: Some("4.10.0".to_string()),
            },
        ];
        let mut tui = test_app(Catalog {
            apps: vec![app],
            ..Catalog::default()
        });

        tui.request_update(0);

        assert!(matches!(tui.mode, Mode::SelectInstallationMethod(0)));
        assert_eq!(tui.input, "mise");
        assert!(tui
            .status
            .as_deref()
            .unwrap()
            .contains("selected package manager is behind"));
    }

    #[test]
    fn package_manager_latest_allows_github_release() {
        let mut app = TrackedApp::new(
            "lazydocker".to_string(),
            "https://github.com/jesseduffield/lazydocker".to_string(),
            Some("0.25.0".to_string()),
        );
        app.latest_version = Some("v0.25.2".to_string());
        app.installation_method = Some("mise".to_string());
        app.detected_version = Some("0.25.0".to_string());
        app.package_latest_version = Some("0.25.2".to_string());
        assert!(update_readiness(&app).is_ok());

        app.package_latest_version = Some("0.25.1".to_string());
        let error = update_readiness(&app).unwrap_err();
        assert!(error.contains("mise has 0.25.1"));
        assert!(error.contains("may not have caught up"));
    }

    #[test]
    fn version_colors_distinguish_updates_mismatches_and_disabled_apps() {
        let mut app = TrackedApp::new(
            "repo".to_string(),
            "https://github.com/owner/repo".to_string(),
            Some("1.0".to_string()),
        );
        app.latest_version = Some("2.0".to_string());
        assert_eq!(version_style(&app).fg, Some(theme::WARNING));
        app.latest_version = Some("1.0".to_string());
        assert_eq!(version_style(&app).fg, Some(theme::SUCCESS));
        app.latest_version = Some("v1.0".to_string());
        assert_eq!(version_style(&app).fg, Some(theme::SUCCESS));
        app.latest_version = Some("1.0.0".to_string());
        assert_eq!(version_style(&app).fg, Some(theme::SUCCESS));
        app.latest_version = Some("0.9".to_string());
        assert_eq!(version_style(&app).fg, Some(theme::DANGER));
        app.disabled = true;
        assert_eq!(version_style(&app).fg, Some(theme::MUTED));
    }

    #[test]
    fn unknown_versions_are_light_gray_and_disabled_stays_dark_gray() {
        let mut app = TrackedApp::new(
            "repo".to_string(),
            "https://github.com/owner/repo".to_string(),
            None,
        );
        app.latest_version = Some("1.0".to_string());
        assert_eq!(version_style(&app).fg, Some(theme::MUTED));

        app.installed_version = Some("1.0".to_string());
        app.latest_version = None;
        assert_eq!(version_style(&app).fg, Some(theme::MUTED));
        assert_eq!(latest_label(&app), "?");

        app.latest_version = Some("1.0".to_string());
        app.disabled = true;
        assert_eq!(version_style(&app).fg, Some(theme::MUTED));
        assert_eq!(latest_label(&app), "1.0");

        let row = app_row(&app, 60, 5, 12);
        assert!(row.spans[0].content.starts_with("⊘ "));
    }

    #[test]
    fn detail_tabs_clip_to_narrow_buffers() {
        let backend = TestBackend::new(110, 64);
        let mut terminal = Terminal::new(backend).unwrap();
        let terminal_area = Rect::new(0, 0, 110, 64);
        let (_, _, details_area, _) = dashboard_layout(terminal_area, 50);
        terminal
            .draw(|frame| {
                for (tab, title) in details_tab_rects(details_area)
                    .into_iter()
                    .zip(DETAILS_TAB_TITLES)
                {
                    draw_detail_tab(frame, tab, title, title == "overview");
                }
                draw_detail_tab(frame, Rect::new(110, 4, 15, 1), "release notes", true);
            })
            .unwrap();
        let content = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(content.contains("[overview]"));
        assert!(content.contains("release notes"));
        assert!(content.contains("logs"));
        for tab in details_tab_rects(Rect::new(0, 0, 20, 10)) {
            assert!(tab.x.saturating_add(tab.width) <= 20);
        }
    }

    #[test]
    fn dashboard_header_stays_within_terminal_width() {
        for width in [1, 8, 24, 48, 120] {
            let header = dashboard_header_text("0.10.0", "a very long profile name", 12, 3, width);
            assert!(
                header.chars().count() <= width as usize,
                "header exceeded width {width}: {header}"
            );
        }
        assert!(dashboard_header_text("0.10.0", "macOS", 12, 3, 120).contains("? help"));
    }

    #[test]
    fn simple_dialogs_are_content_sized() {
        let terminal = Rect::new(0, 0, 100, 30);
        for (title, body, input, controls) in [
            ("Confirm update", "Update repo?", None, "y yes  n/Esc no"),
            (
                "Delete application",
                "Delete repo from Obtineo?",
                None,
                "y yes  n/Esc no",
            ),
            (
                "Disable application",
                "Disable repo?",
                None,
                "y yes  n/Esc no",
            ),
            (
                "Add application",
                ADD_USAGE,
                Some(""),
                "Enter save  Esc cancel",
            ),
            (
                "Settings",
                "GitHub token settings",
                Some("secret"),
                "Enter save  Esc cancel",
            ),
            (
                "Administrator password",
                "Update confirmed. Enter password.",
                Some(""),
                "Enter authenticate  Esc cancel",
            ),
            (
                "Update in progress",
                "repo\nPlease wait.",
                Some(""),
                "The result will be shown when installation finishes.",
            ),
            (
                "Uninstall application",
                "Uninstall repo from your system?",
                None,
                "y yes  n/Esc no",
            ),
            (
                "Uninstall in progress",
                "repo\nPlease wait.",
                Some(""),
                "The result will be shown when uninstallation finishes.",
            ),
        ] {
            let area = content_dialog_area(terminal, title, body, input, controls);
            assert!(area.height <= 8, "{title} was too tall: {area:?}");
            assert!(
                area.width < terminal.width,
                "{title} was too wide: {area:?}"
            );
        }
        let log = log_dialog_area(terminal, "short log");
        assert!(log.height <= 6);
        assert!(log.width < terminal.width);
    }

    #[test]
    fn update_confirmation_enters_progress_mode() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _storage = IsolatedStorage::new("update-confirmation");
        let mut catalog = Catalog::default();
        catalog
            .apps
            .push(parse_add_input("https://github.com/owner/repo").unwrap());
        catalog.apps[0].preferred_installation_method = Some("GitHub release asset".to_string());
        let mut app = TuiApp {
            catalog,
            selected: 0,
            mode: Mode::ConfirmUpdate(0),
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(matches!(
            app.mode,
            Mode::Working(0, PendingOperation::Update)
        ));
        assert!(app
            .status
            .as_deref()
            .is_some_and(|status| status.contains("Update confirmed")));
        assert!(app.operation_progress.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.operation_cancel.load(Ordering::SeqCst));

        app.catalog.apps[0].latest_version = Some("1.0".to_string());
        app.catalog.apps[0].detected_version = Some("1.0".to_string());
        app.catalog.apps[0].installation_method = Some("GitHub release asset".to_string());
        app.request_update(0);
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app
            .status
            .as_deref()
            .is_some_and(|status| status.contains("already up to date")));
    }

    #[test]
    fn successful_install_starts_a_version_check_without_cli_executable() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _storage = IsolatedStorage::new("post-install-version-check");
        let mut tracked =
            TrackedApp::new("Fovelle".to_string(), "not-a-github-url".to_string(), None);
        tracked.preferred_installation_method = Some("GitHub release asset".to_string());
        let mut catalog = Catalog::default();
        catalog.apps.push(tracked);
        let mut app = test_app(catalog);

        app.finish_operation(
            0,
            PendingOperation::Update,
            Ok("Installed application at /Applications/Fovelle.app.".to_string()),
        );

        assert!(app.check_receiver.is_some());
        assert_eq!(app.status.as_deref(), Some("Checking for updates..."));
    }

    #[test]
    fn successful_update_deletes_manual_version_override() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let storage = IsolatedStorage::new("clear-manual-version-after-update");
        let directory = storage.directory.clone();
        let mut tracked = TrackedApp::new(
            "Fovelle".to_string(),
            "not-a-github-url".to_string(),
            Some("1.0.0".to_string()),
        );
        tracked.preferred_installation_method = Some("GitHub release asset".to_string());
        let mut catalog = Catalog::default();
        catalog.apps.push(tracked);
        let mut app = test_app(catalog);

        app.finish_operation(
            0,
            PendingOperation::Update,
            Err("update failed".to_string()),
        );
        assert_eq!(
            app.catalog.apps[0].installed_version.as_deref(),
            Some("1.0.0")
        );

        app.finish_operation(
            0,
            PendingOperation::Update,
            Ok("Installed Fovelle.".to_string()),
        );

        assert_eq!(app.catalog.apps[0].installed_version, None);
        let loaded = catalog::load_from_paths(
            &directory.join("config.toml"),
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(loaded.apps[0].installed_version, None);
        let metadata = std::fs::read_to_string(directory.join("metadata.toml")).unwrap();
        assert!(!metadata.contains("installedVersion"));
    }

    #[cfg(unix)]
    #[test]
    fn successful_asset_update_uses_replacement_binary_version() {
        use std::os::unix::fs::PermissionsExt;

        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let storage = IsolatedStorage::new("replacement-binary-version");
        let replacement = storage.directory.join("obtineo");
        std::fs::write(&replacement, "#!/bin/sh\necho 'obtineo 2.0.0'\n").unwrap();
        let mut permissions = std::fs::metadata(&replacement).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&replacement, permissions).unwrap();

        let mut tracked = TrackedApp::new(
            "obtineo".to_string(),
            OBTINEO_REPOSITORY_URL.to_string(),
            Some("1.0.0".to_string()),
        );
        tracked.executable = Some("obtineo".to_string());
        tracked.preferred_installation_method = Some("GitHub release asset".to_string());
        let mut catalog = Catalog::default();
        catalog.apps.push(tracked);
        let mut app = test_app(catalog);
        app.check_receiver = Some(mpsc::channel().1);

        app.finish_operation_with_outcome(
            0,
            PendingOperation::Update,
            Ok(actions::UpdateOutcome {
                message: "Installed obtineo.".to_string(),
                executable: Some(replacement),
            }),
        );

        assert_eq!(app.catalog.apps[0].installed_version, None);
        assert_eq!(
            app.catalog.apps[0].effective_installed_version(),
            Some("2.0.0")
        );
    }

    #[test]
    fn uninstalled_obscura_prompts_for_homebrew_install_method() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let storage = IsolatedStorage::new("obscura-install-method");
        let directory = storage.directory.clone();
        let mut catalog = Catalog::default();
        let mut tracked = parse_add_input("https://github.com/h4ckf0r0day/obscura").unwrap();
        tracked.installation_method = Some("GitHub release asset".to_string());
        tracked.package_manager_versions = vec![PackageManagerVersion {
            manager: "Homebrew".to_string(),
            version: Some("0.2.9".to_string()),
        }];
        catalog.apps.push(tracked);
        let mut app = test_app(catalog);
        app.mode = Mode::ConfirmUpdate(0);

        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));

        assert!(matches!(app.mode, Mode::SelectInstallationMethod(0)));
        assert_eq!(app.input, "Homebrew");
        let content = rendered_content(&mut app, 120, 40);
        assert!(content.contains("Install application"));
        assert!(content.contains("Homebrew"));
        assert!(content.contains("GitHub release asset"));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.input, "GitHub release asset");
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.input, "Homebrew");

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(
            app.mode,
            Mode::Working(0, PendingOperation::Update)
        ));
        assert_eq!(
            app.catalog.apps[0].preferred_installation_method.as_deref(),
            Some("Homebrew")
        );
        let loaded = catalog::load_from_paths(
            &directory.join("config.toml"),
            &directory.join("metadata.toml"),
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(
            loaded.apps[0].preferred_installation_method.as_deref(),
            Some("Homebrew")
        );
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        drop(storage);
    }

    #[test]
    fn log_viewer_scrolls_and_closes() {
        let mut app = TuiApp {
            catalog: Catalog::default(),
            selected: 0,
            mode: Mode::LogView,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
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
            mode: Mode::RootPassword(0, PendingOperation::Uninstall),
            resizing_panels: false,
            input: "secret".to_string(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: Some(
                "Permission denied removing /Applications/Fovelle.app: read-only.\nEnter administrator password to retry."
                    .to_string(),
            ),
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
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
        assert!(content.contains("Permission denied"));
        assert!(
            content.contains("administrator password to retry"),
            "{content:?}"
        );
        assert!(content.contains("******"));
        assert!(!content.contains("secret"));
    }

    #[test]
    fn panels_default_to_smaller_left_and_compute_drag_ratio() {
        let app = TuiApp {
            catalog: Catalog::default(),
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
        };
        assert_eq!(app.left_panel_percent(), 40);
        let (_, list_area, details_area, _) =
            dashboard_layout(Rect::new(0, 0, 100, 30), app.left_panel_percent());
        assert!((39..=40).contains(&list_area.width));
        assert!(details_area.width > list_area.width);
        assert_eq!(list_area.x + list_area.width + 1, details_area.x);
        assert_eq!(list_area.width + 1 + details_area.width, 100);
        assert_eq!(panel_percent_from_mouse(list_area, details_area, 60), 60);
        assert_eq!(panel_percent_from_mouse(list_area, details_area, 0), 20);
        assert_eq!(panel_percent_from_mouse(list_area, details_area, 99), 80);
    }

    #[test]
    fn vim_and_arrow_keys_navigate_apps() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _storage = IsolatedStorage::new("panel-resize");
        let mut catalog = Catalog::default();
        catalog.left_panel_percent = Some(55);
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
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        assert_eq!(app.selected, 0);
        app.set_details_tab(DetailsTab::ReleaseNotes);
        app.handle_key(KeyEvent::new(KeyCode::Char('J'), KeyModifiers::NONE));
        assert_eq!(app.detail_scroll, 1);
        assert_eq!(app.selected, 0);
        app.handle_key(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::NONE));
        assert_eq!(app.detail_scroll, 0);
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.selected, 0);

        let terminal_area = Rect::new(0, 0, 100, 30);
        assert_eq!(
            details_tab_rects(terminal_area)[1].height,
            DETAILS_TAB_HEIGHT
        );
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 3,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.selected, 1);
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: 80,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.catalog.left_panel_percent, Some(55));
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: 3,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.catalog.left_panel_percent, Some(55));
        let (_, list_area, _, _) = dashboard_layout(terminal_area, app.left_panel_percent());
        let divider_column = list_area.x + list_area.width;
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: divider_column,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.catalog.left_panel_percent, Some(55));
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: 65,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.catalog.left_panel_percent, Some(65));
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: 65,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        let (_, _, details_area, _) = dashboard_layout(terminal_area, app.left_panel_percent());
        let release_notes_tab = details_tab_rects(details_area)[1];
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: release_notes_tab.x + release_notes_tab.width / 2,
                row: release_notes_tab.y,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.details_tab, DetailsTab::ReleaseNotes);
        let (_, _, details_area, _) = dashboard_layout(terminal_area, app.left_panel_percent());
        let details_column = details_area.x + 2;
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: details_column,
                row: 10,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.detail_scroll, 1);
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: details_column,
                row: 10,
                modifiers: KeyModifiers::NONE,
            },
            terminal_area,
        );
        assert_eq!(app.detail_scroll, 0);
    }

    fn test_app(catalog: Catalog) -> TuiApp {
        TuiApp {
            catalog,
            selected: 0,
            mode: Mode::Normal,
            resizing_panels: false,
            input: String::new(),
            override_input: String::new(),
            edit_executable_input: String::new(),
            edit_version_flag_input: String::new(),
            edit_installation_method_input: String::new(),
            edit_package_name_input: String::new(),
            edit_field: EditField::Url,
            detail_scroll: 0,
            details_tab: DetailsTab::Overview,
            log_scroll: 0,
            status: None,
            should_quit: false,
            restart_after_update: false,
            restart_executable: None,
            operation_receiver: None,
            operation_cancel: Arc::new(AtomicBool::new(false)),
            operation_progress: None,
            check_receiver: None,
            token_receiver: None,
            token_status: TokenStatus::Unavailable(String::new()),
            validated_token: None,
            operation_password: None,
        }
    }

    fn rendered_content(app: &mut TuiApp, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    }

    fn rendered_rect_content(app: &mut TuiApp, width: u16, height: u16, area: Rect) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for row in area.y..area.y.saturating_add(area.height).min(height) {
            for column in area.x..area.x.saturating_add(area.width).min(width) {
                text.push_str(buffer[(column, row)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn help_dialog_lists_shortcuts() {
        let mut app = test_app(Catalog::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Help));
        let content = rendered_content(&mut app, 110, 40);
        assert!(content.contains("Shortcuts"));
        for shortcut in [
            "[q] quit",
            "[a] add",
            "[e] edit",
            "[U] uninstall",
            "[u] update",
            "[x] delete",
            "[s] settings",
            "[l] log",
            "[c] check",
            "[C] check all",
            "[d] disable",
            "[?] help",
            "Tab cycle detail tabs",
            "Click detail tabs",
        ] {
            assert!(content.contains(shortcut), "missing shortcut {shortcut}");
        }
        assert!(content.contains("? help"));
        let terminal_area = Rect::new(0, 0, 110, 40);
        let modal_area = content_dialog_area(
            terminal_area,
            "Shortcuts",
            SHORTCUT_HELP,
            None,
            "Esc / ? / q close",
        );
        let modal = rendered_rect_content(&mut app, 110, 40, modal_area);
        assert!(
            modal.contains("│ [q] quit"),
            "shortcut text should have a one-cell margin from the modal border"
        );
        assert!(SHORTCUT_HELP.lines().count() > 10);
        assert!(SHORTCUT_HELP.lines().any(|line| line == "[C] check all"));
        assert!(SHORTCUT_HELP.lines().any(|line| line == "[d] disable"));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn uppercase_c_checks_all_enabled_apps() {
        let mut app = test_app(Catalog::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('C'), KeyModifiers::NONE));
        assert!(app
            .status
            .as_deref()
            .is_some_and(|status| status.contains("No enabled applications")));
    }

    #[test]
    fn lowercase_r_does_not_check_all_apps() {
        let mut app = test_app(Catalog::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert!(app.status.is_none());
    }

    #[test]
    fn uninstall_key_confirms_and_starts_uninstall_progress() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _storage = IsolatedStorage::new("uninstall-key");
        let mut catalog = Catalog::default();
        catalog
            .apps
            .push(parse_add_input("https://github.com/fish-shell/fish-shell").unwrap());
        let mut app = test_app(catalog);

        app.handle_key(KeyEvent::new(KeyCode::Char('U'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::ConfirmUninstall(0)));
        let content = rendered_content(&mut app, 100, 30);
        assert!(content.contains("Uninstall application"));
        assert!(content.contains("Uninstall fish-shell from your system?"));

        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app
            .status
            .as_deref()
            .is_some_and(|status| status.contains("Uninstall cancelled")));

        app.handle_key(KeyEvent::new(KeyCode::Char('U'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(matches!(
            app.mode,
            Mode::Working(0, PendingOperation::Uninstall)
        ));
        assert_eq!(
            app.operation_progress,
            Some(actions::Progress::Uninstalling)
        );
        assert!(app
            .status
            .as_deref()
            .is_some_and(|status| status.contains("Uninstall confirmed")));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.operation_cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn logs_tab_shows_only_selected_app_log() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let storage = IsolatedStorage::new("logs-tab");
        let mut catalog = Catalog::default();
        catalog
            .apps
            .push(parse_add_input("https://github.com/fish-shell/fish-shell").unwrap());
        catalog
            .apps
            .push(parse_add_input("https://github.com/Joplin/Joplin").unwrap());
        std::fs::create_dir_all(catalog::log_path().parent().unwrap()).unwrap();
        std::fs::write(catalog::log_path(), "top-level check event\n").unwrap();
        let fish_log = catalog::log_path_for_app("fish-shell");
        std::fs::create_dir_all(fish_log.parent().unwrap()).unwrap();
        std::fs::write(&fish_log, "fish install detail\nfish uninstall detail\n").unwrap();
        let joplin_log = catalog::log_path_for_app("Joplin");
        std::fs::create_dir_all(joplin_log.parent().unwrap()).unwrap();
        std::fs::write(&joplin_log, "joplin install detail\n").unwrap();

        let mut app = test_app(catalog);
        assert_eq!(app.details_tab, DetailsTab::Overview);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.details_tab, DetailsTab::ReleaseNotes);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.details_tab, DetailsTab::Logs);
        let terminal_area = Rect::new(0, 0, 120, 40);
        let (_, _, details_area, _) = dashboard_layout(terminal_area, app.left_panel_percent());
        let content = rendered_rect_content(&mut app, 120, 40, details_content_area(details_area));
        assert!(content.contains("fish install detail"));
        assert!(content.contains("fish uninstall detail"));
        assert!(!content.contains("joplin install detail"));
        assert!(!content.contains("top-level check event"));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.details_tab, DetailsTab::Overview);
        drop(storage);
    }

    #[test]
    fn console_shows_status_progress_and_recent_top_level_activity() {
        let _env_guard = catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let storage = IsolatedStorage::new("dash");
        let mut catalog = Catalog::default();
        catalog
            .apps
            .push(parse_add_input("https://github.com/fish-shell/fish-shell").unwrap());
        std::fs::create_dir_all(catalog::log_path().parent().unwrap()).unwrap();
        std::fs::write(
            catalog::log_path(),
            "oldest check line\nInstall started for fish.\nUninstall started for Joplin.\nRunning unzip -q archive.zip\n",
        )
        .unwrap();
        let fish_log = catalog::log_path_for_app("fish-shell");
        std::fs::create_dir_all(fish_log.parent().unwrap()).unwrap();
        std::fs::write(&fish_log, "per-app unzip detail\n").unwrap();

        let mut app = test_app(catalog);
        app.status = Some("Checking for updates...".to_string());
        app.operation_progress = Some(actions::Progress::Uninstalling);
        let content = rendered_content(&mut app, 120, 40);
        assert!(content.contains("Checking for updates..."));
        assert!(content.contains("Uninstalling application"));
        assert!(content.contains("Install started for fish."));
        assert!(content.contains("Uninstall started for Joplin."));
        assert!(content.contains("Running unzip -q archive.zip"));
        assert!(!content.contains("oldest check line"));
        assert!(!content.contains("per-app unzip detail"));
        assert!(!content.contains("q quit  a add"));

        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::LogView));
        let content = rendered_content(&mut app, 120, 40);
        assert!(content.contains("oldest check line"));
        assert!(content.contains("Activity log"));
        drop(storage);
    }
}
