mod access;
mod icons;
mod ipc;
mod keys;
mod layout;
mod service;
mod settings;
mod theme;
mod view;

rust_i18n::i18n!("locales", fallback = "en");

use std::sync::Arc;
use std::time::Duration;

use iced::keyboard::{Key, Modifiers};
use iced::{Element, Subscription, Task};
use trinity_app::error::AccessProblem;
use trinity_app::ipc::{ButtonMappingDto, ProfileDto, Request, Response, Status};
use trinity_app::ports::ServiceControl;
use trinity_app::use_cases::service::{ServiceAction, ServiceOutcome};
use trinity_core::combo::KeyCombination;
use trinity_core::key::KeyCode;
use trinity_core::modifier::Modifier;
use trinity_infra::systemd::SystemdServiceControl;

use rust_i18n::t;

use crate::ipc::{DAEMON_UNREACHABLE, DaemonClient};
use crate::layout::KeyboardLayout;

const POLL_INTERVAL: Duration = Duration::from_millis(700);
const TOAST_LIFETIME: Duration = Duration::from_secs(4);

/// Client-side decorations under Wayland only: on X11 without a
/// compositor, corner transparency renders black and edge resizing
/// disappears — keep system decorations there.
pub fn wayland_session() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|session| session.eq_ignore_ascii_case("wayland"))
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

pub const DEFAULT_WINDOW_WIDTH: f32 = 880.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 620.0;
pub const MIN_WINDOW_WIDTH: f32 = 700.0;
pub const MIN_WINDOW_HEIGHT: f32 = 540.0;
pub const NARROW_BREAKPOINT: f32 = 860.0;

/// Layout chosen from the window width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowLayout {
    /// Grid and panel side by side.
    Wide,
    /// Panel stacked under the grid.
    Narrow,
}

pub fn layout_for(width: f32) -> WindowLayout {
    if width >= NARROW_BREAKPOINT {
        WindowLayout::Wide
    } else {
        WindowLayout::Narrow
    }
}

#[derive(Debug, Clone)]
pub struct Notice {
    pub text: String,
    pub since: std::time::Instant,
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    WindowResized(f32),
    MaximizedChanged(bool),
    MainWindowReady(Option<iced::window::Id>),
    DragWindow,
    ToggleMaximize,
    MinimizeWindow,
    CloseWindow,
    IpcResult(Box<Response>),
    ToggleEnabled(bool),
    SelectProfile(String),
    EditButton(u8),
    ClearButton(u8),
    KeyPressed(Key, Modifiers),
    StartCalibration,
    CancelCalibration,
    Refresh,
    ToggleSettings,
    SelectLocale(String),
    OpenProjectUrl,
    CopyShortcut(String),
    RequestDeleteProfile(String),
    ShowManageProfiles,
    HideManageProfiles,
    Noop,
    StartRename(String),
    RenameInput(String),
    ConfirmRename,
    CancelRenameAction,
    ManageProfileInput(String),
    ManageAddProfile,
    ConfirmDeleteProfile,
    CancelDeleteProfile,
    ServiceRequested(ServiceAction),
    ServiceFinished(Result<ServiceOutcome, String>),
    FixAccess(AccessProblem),
    AccessFixDone(Result<(), String>),
    AccessFixNeedsUsername,
    ToggleAccessPersist,
    ToggleAccessCommands,
    DismissAccessFixed,
}

/// Page displayed in the main scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Route {
    #[default]
    Main,
    Settings,
}

struct App {
    socket: std::path::PathBuf,
    connected: Option<bool>,
    status: Option<Status>,
    profiles: Vec<String>,
    loaded_profile: Option<ProfileDto>,
    editing: Option<u8>,
    notice: Option<Notice>,
    finishing_calibration: bool,
    layout: KeyboardLayout,
    pulse: bool,
    window_width: f32,
    main_window: Option<iced::window::Id>,
    csd: bool,
    maximized: bool,
    route: Route,
    settings: settings::GuiSettings,
    confirm_delete: Option<String>,
    manage_open: bool,
    manage_input: String,
    rename_from: Option<String>,
    rename_input: String,
    /// Session service manager control (wired to systemd over D-Bus).
    service: Arc<dyn ServiceControl>,
    /// Help shown when the daemon unit is not installed.
    service_help: bool,
    /// Current username, resolved once (`id -un`) for the group fix.
    username: Option<String>,
    /// Set while the access banner shows its success state.
    access_fixed: Option<AccessProblem>,
    /// Whether the module fix also persists at every boot.
    access_persist: bool,
    /// Whether the access banner shows the terminal commands.
    access_show_commands: bool,
}

impl App {
    fn new() -> Self {
        let client = DaemonClient::default_socket();
        let app = Self {
            socket: client.socket().to_path_buf(),
            connected: None,
            status: None,
            profiles: Vec::new(),
            loaded_profile: None,
            editing: None,
            notice: None,
            finishing_calibration: false,
            layout: KeyboardLayout::load().unwrap_or_default(),
            pulse: false,
            window_width: DEFAULT_WINDOW_WIDTH,
            main_window: None,
            csd: wayland_session(),
            maximized: false,
            route: Route::Main,
            settings: settings::GuiSettings::load(),
            confirm_delete: None,
            manage_open: false,
            manage_input: String::new(),
            rename_from: None,
            rename_input: String::new(),
            service: Arc::new(SystemdServiceControl::new()),
            service_help: false,
            username: access::current_username(),
            access_fixed: None,
            access_persist: true,
            access_show_commands: false,
        };
        rust_i18n::set_locale(app.settings.effective_locale().as_str());
        app
    }

    fn toast_error(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice {
            text: text.into(),
            since: std::time::Instant::now(),
        });
    }

    fn window_task(&self, action: impl FnOnce(iced::window::Id) -> Task<Message>) -> Task<Message> {
        self.main_window.map(action).unwrap_or_else(Task::none)
    }

    fn send(&self, request: Request) -> Task<Message> {
        Task::perform(
            ipc::request_async(self.socket.clone(), request),
            |response| Message::IpcResult(Box::new(response)),
        )
    }

    fn refresh_all(&self) -> Task<Message> {
        Task::batch([
            self.send(Request::GetStatus),
            self.send(Request::ListProfiles),
        ])
    }

    /// Asks the session service manager to start or restart the daemon
    /// (never spawns a process). Runs the use case off the UI thread.
    fn request_service(&self, action: ServiceAction) -> Task<Message> {
        let control = Arc::clone(&self.service);
        Task::perform(
            service::request_async(control, action),
            Message::ServiceFinished,
        )
    }

    fn handle_service_result(&mut self, result: Result<ServiceOutcome, String>) -> Task<Message> {
        match result {
            Ok(ServiceOutcome::Accepted) => {
                self.service_help = false;
                self.refresh_all()
            }
            Ok(ServiceOutcome::InstallHelpNeeded) => {
                self.service_help = true;
                Task::none()
            }
            Err(message) => {
                self.toast_error(message);
                Task::none()
            }
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::WindowResized(width) => {
                self.window_width = width;
                // Re-sync maximized state (KWin snap, Alt+F11, etc.)
                self.window_task(|id| iced::window::is_maximized(id).map(Message::MaximizedChanged))
            }
            Message::MaximizedChanged(maximized) => {
                self.maximized = maximized;
                Task::none()
            }
            Message::MainWindowReady(id) => {
                self.main_window = id;
                Task::none()
            }
            Message::DragWindow => self.window_task(iced::window::drag),
            Message::ToggleMaximize => self.window_task(|id| {
                let toggle: Task<Message> = iced::window::toggle_maximize(id);
                toggle.then(move |_| iced::window::is_maximized(id).map(Message::MaximizedChanged))
            }),
            Message::MinimizeWindow => self.window_task(|id| iced::window::minimize(id, true)),
            Message::CloseWindow => iced::exit(),
            Message::Tick => {
                self.pulse = !self.pulse;
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|notice| notice.since.elapsed() > TOAST_LIFETIME)
                {
                    self.notice = None;
                }
                if self.editing.is_none() {
                    self.send(Request::GetStatus)
                } else {
                    Task::none()
                }
            }
            Message::IpcResult(response) => self.handle_response(*response),
            Message::ToggleEnabled(enabled) => self.send(Request::SetEnabled { enabled }),
            Message::SelectProfile(name) => Task::batch([
                self.send(Request::SetProfile { name }),
                self.send(Request::GetStatus),
            ]),
            Message::EditButton(button) => {
                if self.loaded_profile.is_some() {
                    self.editing = Some(button);
                    self.notice = None;
                }
                Task::none()
            }
            Message::ClearButton(button) => {
                let Some(profile) = self.loaded_profile.as_mut() else {
                    return Task::none();
                };
                let before = profile.buttons.len();
                profile.buttons.retain(|mapping| mapping.button != button);
                if profile.buttons.len() == before {
                    return Task::none();
                }
                let request = Request::SaveProfile {
                    profile: profile.clone(),
                };
                self.send(request)
            }
            Message::KeyPressed(key, modifiers) => {
                if matches!(key, Key::Named(iced::keyboard::key::Named::Escape)) {
                    if self.rename_from.is_some() {
                        self.rename_from = None;
                        return Task::none();
                    }
                    if self.manage_open {
                        self.manage_open = false;
                        return Task::none();
                    }
                    if self.confirm_delete.is_some() {
                        self.confirm_delete = None;
                        return Task::none();
                    }
                    if self.editing.is_some() {
                        self.editing = None;
                        return Task::none();
                    }
                    if self
                        .status
                        .as_ref()
                        .is_some_and(|status| status.calibrating)
                    {
                        return self.update(Message::CancelCalibration);
                    }
                }
                self.capture_key(key, modifiers)
            }
            Message::StartCalibration => {
                self.notice = None;
                self.send(Request::BeginCalibration)
            }
            Message::CancelCalibration => {
                self.finishing_calibration = false;
                self.send(Request::CancelCalibration)
            }
            Message::Refresh => self.refresh_all(),
            Message::ToggleSettings => {
                self.route = match self.route {
                    Route::Main => Route::Settings,
                    Route::Settings => Route::Main,
                };
                Task::none()
            }
            Message::OpenProjectUrl => {
                let _ = std::process::Command::new("xdg-open")
                    .arg(crate::settings::PROJECT_URL)
                    .spawn();
                Task::none()
            }
            Message::CopyShortcut(command) => iced::clipboard::write(command),
            Message::RequestDeleteProfile(name) => {
                self.confirm_delete = Some(name);
                Task::none()
            }
            Message::ConfirmDeleteProfile => {
                let Some(name) = self.confirm_delete.take() else {
                    return Task::none();
                };
                Task::batch([
                    self.send(Request::DeleteProfile { name }),
                    self.send(Request::ListProfiles),
                    self.send(Request::GetStatus),
                ])
            }
            Message::CancelDeleteProfile => {
                self.confirm_delete = None;
                Task::none()
            }
            Message::ShowManageProfiles => {
                self.manage_open = true;
                self.manage_input.clear();
                self.rename_from = None;
                self.rename_input.clear();
                Task::none()
            }
            Message::HideManageProfiles => {
                self.manage_open = false;
                self.confirm_delete = None;
                Task::none()
            }
            Message::Noop => Task::none(),
            Message::StartRename(name) => {
                self.rename_input = name.clone();
                self.rename_from = Some(name);
                Task::none()
            }
            Message::RenameInput(value) => {
                self.rename_input = value;
                Task::none()
            }
            Message::CancelRenameAction => {
                self.rename_from = None;
                self.rename_input.clear();
                Task::none()
            }
            Message::ConfirmRename => {
                let Some(from) = self.rename_from.take() else {
                    return Task::none();
                };
                let to = self.rename_input.trim().to_owned();
                self.rename_input.clear();
                if to.is_empty() || to == from {
                    return Task::none();
                }
                // RenameProfile already switches the active profile
                // daemon-side — no need for a separate SetProfile.
                Task::batch([
                    self.send(Request::RenameProfile { from, to }),
                    self.send(Request::ListProfiles),
                    self.send(Request::GetStatus),
                ])
            }
            Message::ManageProfileInput(value) => {
                self.manage_input = value;
                Task::none()
            }
            Message::ManageAddProfile => {
                let name = self.manage_input.trim().to_owned();
                if name.is_empty() {
                    return Task::none();
                }
                self.manage_input.clear();
                let profile = ProfileDto {
                    name,
                    buttons: Vec::new(),
                };
                let created = profile.name.clone();
                Task::batch([
                    self.send(Request::SaveProfile { profile }),
                    self.send(Request::SetProfile { name: created }),
                    self.send(Request::ListProfiles),
                    self.send(Request::GetStatus),
                ])
            }
            Message::SelectLocale(locale) => {
                if settings::LOCALES.contains(&locale.as_str()) {
                    rust_i18n::set_locale(locale.as_str());
                    self.settings.locale = Some(locale);
                    self.settings.save();
                }
                Task::none()
            }
            Message::ServiceRequested(action) => self.request_service(action),
            Message::ServiceFinished(result) => self.handle_service_result(result),
            Message::FixAccess(problem) => {
                self.notice = None;
                access::fix_task(problem, self.username.clone(), self.access_persist)
            }
            Message::AccessFixDone(result) => match result {
                Ok(()) => {
                    // The fix ran: remember which problem was solved
                    // (success banner) and ask the daemon to start.
                    self.access_fixed = self.status.as_ref().and_then(|s| s.access_hint);
                    Task::batch([
                        self.send(Request::SetEnabled { enabled: true }),
                        self.send(Request::GetStatus),
                    ])
                }
                Err(message) => {
                    self.toast_error(message);
                    Task::none()
                }
            },
            Message::AccessFixNeedsUsername => {
                self.toast_error(t!("access.username_missing").to_string());
                Task::none()
            }
            Message::ToggleAccessPersist => {
                self.access_persist = !self.access_persist;
                Task::none()
            }
            Message::ToggleAccessCommands => {
                self.access_show_commands = !self.access_show_commands;
                Task::none()
            }
            Message::DismissAccessFixed => {
                self.access_fixed = None;
                Task::none()
            }
        }
    }

    fn handle_response(&mut self, response: Response) -> Task<Message> {
        match response {
            Response::Status(status) => {
                self.connected = Some(true);
                self.service_help = false;
                let previous_profile = self.status.as_ref().and_then(|s| s.profile.clone());
                self.status = Some(status.clone());
                // A running engine clears the access success banner.
                if status.enabled {
                    self.access_fixed = None;
                }
                if !status.calibrating {
                    self.finishing_calibration = false;
                }
                let mut tasks = Vec::new();
                if status.calibrating
                    && status.captured_count == status.total_buttons
                    && !self.finishing_calibration
                {
                    self.finishing_calibration = true;
                    tasks.push(self.send(Request::FinishCalibration));
                }
                if previous_profile != status.profile {
                    tasks.push(self.refresh_all());
                }
                // Auto-start calibration on very first launch if not calibrated
                if previous_profile.is_none()
                    && self.status.as_ref().is_none()
                    && !status.calibrated
                    && !status.calibrating
                {
                    tasks.push(self.send(Request::BeginCalibration));
                }
                Task::batch(tasks)
            }
            Response::Profiles { names } => {
                self.profiles = names;
                if let Some(active) = self.status.as_ref().and_then(|s| s.profile.clone()) {
                    if self.loaded_profile.as_ref().map(|p| p.name.as_str())
                        != Some(active.as_str())
                    {
                        return self.send(Request::GetProfile { name: active });
                    }
                }
                Task::none()
            }
            Response::Profile { profile } => {
                self.profiles.retain(|name| *name != profile.name || true);
                if !self.profiles.contains(&profile.name) {
                    self.profiles.push(profile.name.clone());
                    self.profiles.sort_unstable();
                }
                self.loaded_profile = Some(profile);
                Task::none()
            }
            Response::Ok => self.refresh_all(),
            Response::Error { message } => {
                if message.starts_with(DAEMON_UNREACHABLE) {
                    self.connected = Some(false);
                } else {
                    self.connected = Some(true);
                    self.toast_error(message);
                }
                Task::none()
            }
        }
    }

    fn capture_key(&mut self, key: Key, modifiers: Modifiers) -> Task<Message> {
        let Some(button) = self.editing else {
            return Task::none();
        };
        if matches!(key, Key::Named(iced::keyboard::key::Named::Escape)) {
            self.editing = None;
            return Task::none();
        }
        let Some(keycode) = self.resolve_keycode(&key) else {
            return Task::none();
        };
        let mut mods = Vec::new();
        if modifiers.control() {
            mods.push(Modifier::LeftCtrl);
        }
        if modifiers.shift() {
            mods.push(Modifier::LeftShift);
        }
        if modifiers.alt() {
            mods.push(Modifier::LeftAlt);
        }
        if modifiers.logo() {
            mods.push(Modifier::LeftMeta);
        }
        let Ok(combination) = KeyCombination::new(mods, keycode) else {
            return Task::none();
        };
        self.editing = None;

        let Some(profile) = self.loaded_profile.as_mut() else {
            return Task::none();
        };
        let dto = ButtonMappingDto {
            button,
            key: key_name(combination.key()).to_owned(),
            modifiers: combination
                .modifiers()
                .iter()
                .map(|modifier| key_name(modifier.key_code()).to_owned())
                .collect(),
        };
        profile.buttons.retain(|mapping| mapping.button != button);
        profile.buttons.push(dto);
        let request = Request::SaveProfile {
            profile: profile.clone(),
        };
        self.send(request)
    }

    /// Resolves an Iced key to a physical code using the active
    /// layout, falling back to the QWERTY table.
    fn resolve_keycode(&self, key: &Key) -> Option<KeyCode> {
        if let Key::Character(characters) = key {
            let mut iterator = characters.chars();
            if let (Some(single), None) = (iterator.next(), iterator.next()) {
                if let Some(code) = self.layout.code_for_char(single) {
                    return Some(code);
                }
                if let Some(code) = self.layout.code_for_char(single.to_ascii_lowercase()) {
                    return Some(code);
                }
            }
        }
        keys::iced_key_to_keycode(key)
    }

    /// Display label for a code: layout character when available,
    /// compact key name otherwise.
    fn key_label(&self, key: KeyCode) -> String {
        match self.layout.label_for(key) {
            Some(character) => character.to_string(),
            None => keys::keycode_label(key),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let tick = iced::time::every(POLL_INTERVAL).map(|_| Message::Tick);
        let keyboard = iced::keyboard::listen().filter_map(|event| match event {
            iced::keyboard::Event::KeyPressed { key, modifiers, .. } => {
                Some(Message::KeyPressed(key, modifiers))
            }
            _ => None,
        });
        let resizes =
            iced::window::resize_events().map(|(_window, size)| Message::WindowResized(size.width));
        Subscription::batch([tick, keyboard, resizes])
    }

    fn boot() -> (Self, Task<Message>) {
        let app = App::new();
        let task = Task::batch([
            iced::window::oldest().map(Message::MainWindowReady),
            app.refresh_all(),
        ]);
        (app, task)
    }

    fn view(&self) -> Element<'_, Message> {
        view::render(self)
    }
}

fn key_name(key: KeyCode) -> &'static str {
    key.name().unwrap_or("KEY_UNKNOWN")
}

fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .title("Trinity Mapper")
        .subscription(App::subscription)
        .style(|_state: &App, _theme: &iced::Theme| iced::theme::Style {
            background_color: iced::Color::TRANSPARENT,
            text_color: theme::TEXT,
        })
        .font(include_bytes!("../assets/fonts/Inter.ttf"))
        .default_font(iced::Font {
            family: iced::font::Family::Name(theme::FONT_NAME),
            ..iced::Font::DEFAULT
        })
        .window(iced::window::Settings {
            size: iced::Size::new(DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT),
            min_size: Some(iced::Size::new(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT)),
            decorations: !wayland_session(),
            transparent: wayland_session(),
            ..Default::default()
        })
        .theme(|_state: &App| iced::Theme::Dark)
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_switches_at_breakpoint() {
        assert_eq!(layout_for(NARROW_BREAKPOINT), WindowLayout::Wide);
        assert_eq!(layout_for(1080.0), WindowLayout::Wide);
        assert_eq!(layout_for(NARROW_BREAKPOINT - 0.1), WindowLayout::Narrow);
        assert_eq!(layout_for(MIN_WINDOW_WIDTH), WindowLayout::Narrow);
    }
}

#[cfg(test)]
mod responsive_tests {
    use crate::view::responsive_sizes;

    #[test]
    fn grid_max_respects_bounds() {
        // Below window minimum — clamped to 420
        let tiny = responsive_sizes(600.0);
        assert_eq!(tiny.grid_max, 420.0);

        // Default window 880px → 528
        let normal = responsive_sizes(880.0);
        assert!((normal.grid_max - 528.0).abs() < 0.1);

        // Half-screen 1080p (960px) → 576
        let half = responsive_sizes(960.0);
        assert!((half.grid_max - 576.0).abs() < 0.1);

        // Fullscreen 1080p — capped at 700
        let full = responsive_sizes(1920.0);
        assert_eq!(full.grid_max, 700.0);

        // 4K — same cap
        let uhd = responsive_sizes(2560.0);
        assert_eq!(uhd.grid_max, 700.0);
    }

    #[test]
    fn cell_height_maintains_aspect_ratio() {
        for width in [700.0, 880.0, 960.0, 1920.0] {
            let sizes = responsive_sizes(width);
            let ratio = sizes.cell_height / ((sizes.grid_max - 2.0 * sizes.grid_spacing) / 3.0);
            assert!((ratio - 0.6).abs() < 0.01, "ratio {ratio} at width {width}");
        }
    }

    #[test]
    fn spacing_scales_proportionally() {
        let small = responsive_sizes(700.0);
        let large = responsive_sizes(1920.0);
        assert!(large.grid_spacing > small.grid_spacing);
        assert!(large.toolbar_spacing > small.toolbar_spacing);
        assert!(large.cell_height > small.cell_height);
    }
}
