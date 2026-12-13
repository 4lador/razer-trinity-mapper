use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use trinity_app::engine::Engine;
use trinity_app::error::{AccessProblem, AppError};
use trinity_app::event::{BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE};
use trinity_app::ports::{CalibrationRepository, Caps, DeviceLocator, ProfileRepository};
use trinity_core::calibration::Calibration;
use trinity_core::error::DomainError;
use trinity_core::key::KeyCode;
use trinity_core::node::NodeId;
use trinity_infra::{
    ByIdLocator, EvdevSource, TomlCalibrationRepository, TomlProfileRepository, UinputSink,
    node_caps,
};

use trinity_app::ipc::{ProfileDto, Request, Response, Status, decode_request, encode_response};
use trinity_app::use_cases::recovery::{RecoveryUseCase, RegrabOutcome, regrab_delay};

const IDLE_SLEEP: Duration = Duration::from_millis(50);
const ERROR_SLEEP: Duration = Duration::from_millis(500);
/// Off-lock pause between iterations: lets the IPC thread acquire the
/// lock (otherwise the engine loop would hold it continuously and starve
/// IPC responses).
const YIELD_SLEEP: Duration = Duration::from_millis(1);
/// Consecutive `run_once` errors before the engine stops itself and
/// releases the grab (fail-open): a broken engine must never leave the
/// mouse dead with the grab held.
const FAIL_OPEN_AFTER: u32 = 5;
/// Startup re-grab attempts before giving up (~48 s with the backoff):
/// the GUI then shows the access hint and the user acts. A device lost
/// while the engine was running keeps retrying forever (SPEC-019).
const MAX_STARTUP_ATTEMPTS: usize = 12;

/// Status shown while the device is lost and the daemon re-grabs it
/// automatically (instead of a generic adapter error).
const DEVICE_LOST_ERROR: &str = "device lost, reconnecting automatically";

/// Server configuration (overridable paths, mostly for tests).
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub socket_path: PathBuf,
    pub profiles_dir: PathBuf,
    pub calibration_path: PathBuf,
    pub default_profile: String,
    pub device_prefix: String,
}

impl ServerConfig {
    pub fn with_socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.socket_path = path.into();
        self
    }

    pub fn with_profiles_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.profiles_dir = dir.into();
        self
    }

    pub fn with_calibration_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.calibration_path = path.into();
        self
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("TMPDIR").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let root = trinity_infra::default_profiles_dir()
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            socket_path: runtime.join("trinity-mapper.sock"),
            calibration_path: root.join("calibration.toml"),
            profiles_dir: root.join("profiles"),
            default_profile: "default".to_owned(),
            device_prefix: ByIdLocator::trinity().prefix().to_owned(),
        }
    }
}

/// Type alias for the caps provider injected in `EngineState.recovery`
/// (device capabilities are computed by the daemon composition root).
type CapsProvider = fn(&[NodeId]) -> Result<Caps, AppError>;

struct EngineState {
    engine: Engine<EvdevSource, UinputSink>,
    recovery: RecoveryUseCase<ByIdLocator, CapsProvider>,
    /// `Some(attempt)` while the device is lost and the re-grab
    /// backoff runs; `None` once the device is back (or was never
    /// lost).
    regrab: Option<usize>,
    /// True when the re-grab follows a running engine losing the
    /// device (SPEC-019: retry forever). False for startup retries
    /// (engine never started), which give up at
    /// [`MAX_STARTUP_ATTEMPTS`].
    persistent_regrab: bool,
    suspended: bool,
    profile_name: Option<String>,
    calibration: Option<Calibration>,
    /// Why the engine could not access `/dev/uinput`, when known —
    /// surfaced in `Status` for the GUI one-click fix.
    access_hint: Option<AccessProblem>,
    /// Consecutive `run_once` errors; triggers fail-open at
    /// [`FAIL_OPEN_AFTER`], reset on the first success.
    consecutive_errors: u32,
    error: Option<String>,
    error_at: Option<String>,
    calibration_log: usize,
}

/// Formats the current time as `YYYY-MM-DD HH:MM:SS` (no external deps).
fn timestamp_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let time = secs % 86_400;
    let (h, m, s) = (time / 3600, (time % 3600) / 60, time % 60);
    // Civil-from-days algorithm (Howard Hinnant)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    format!("{y:04}-{mth:02}-{d:02} {h:02}:{m:02}:{s:02}")
}

fn set_error(state: &mut EngineState, message: impl Into<String>) {
    state.error = Some(message.into());
    state.error_at = Some(timestamp_now());
}

fn clear_error(state: &mut EngineState) {
    state.error = None;
    state.error_at = None;
}

/// Access problem carried by a start error, if any.
fn access_hint_of(err: &AppError) -> Option<AccessProblem> {
    match err {
        AppError::Access(problem) => Some(*problem),
        _ => None,
    }
}

/// Kicks the bounded re-grab backoff after a failed engine start
/// (bootstrap or IPC enable): the daemon retries on its own — with
/// the uinput ACL race at login, the second attempt usually succeeds
/// — instead of staying idle until the next GUI click.
fn schedule_startup_retry(state: &mut EngineState) {
    state.regrab = Some(0);
    state.persistent_regrab = false;
}

/// Whether a bounded startup retry sequence gives up on the next
/// attempt — pure, tested. Persistent re-grabs (device lost while
/// running, SPEC-019) never give up.
fn startup_gives_up(persistent: bool, next_attempt: usize) -> bool {
    !persistent && next_attempt >= MAX_STARTUP_ATTEMPTS
}

/// Records one `run_once` failure; `true` when the engine reached
/// [`FAIL_OPEN_AFTER`] and must stop itself (fail-open). Pure state
/// transition, tested.
fn note_run_failure(state: &mut EngineState) -> bool {
    state.consecutive_errors = state.consecutive_errors.saturating_add(1);
    state.consecutive_errors >= FAIL_OPEN_AFTER
}

/// Daemon: remapping engine + JSON-lines IPC server.
pub struct Server {
    config: ServerConfig,
    container: crate::container::Container,
    state: Arc<Mutex<EngineState>>,
    shutdown: Arc<AtomicBool>,
}

impl Server {
    pub fn new(config: ServerConfig) -> Self {
        let container = crate::container::Container::new(&config);
        let recovery = RecoveryUseCase::new(
            ByIdLocator::new(&config.device_prefix),
            full_caps as CapsProvider,
        );
        Self {
            config,
            container,
            state: Arc::new(Mutex::new(EngineState {
                engine: Engine::new(EvdevSource::new(), UinputSink::new()),
                recovery,
                regrab: None,
                persistent_regrab: false,
                suspended: false,
                profile_name: None,
                calibration: None,
                access_hint: None,
                consecutive_errors: 0,
                error: None,
                error_at: None,
                calibration_log: 0,
            })),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn socket_path(&self) -> &std::path::Path {
        &self.config.socket_path
    }

    /// Main loop: loads state, starts the engine, serves IPC.
    pub fn run(&self) -> Result<(), AppError> {
        self.bootstrap()?;

        let listener = self.bind_socket()?;

        let engine_loop = {
            let state = Arc::clone(&self.state);
            let shutdown = Arc::clone(&self.shutdown);
            std::thread::Builder::new()
                .name("engine-loop".into())
                .spawn(move || engine_loop(state, shutdown))
                .map_err(|err| AppError::Port(format!("starting engine loop: {err}")))?
        };

        for stream in listener.incoming() {
            if self.shutdown.load(Ordering::Relaxed) {
                break;
            }
            match stream {
                Ok(stream) => {
                    if self.handle_connection(stream) {
                        break;
                    }
                }
                Err(err) => {
                    eprintln!("trinity-daemon: IPC connection refused: {err}");
                }
            }
        }

        self.shutdown.store(true, Ordering::Relaxed);
        let _ = engine_loop.join();
        if let Ok(mut state) = self.state.lock() {
            if state.engine.is_active() {
                let _ = state.engine.stop();
            }
        }
        let _ = std::fs::remove_file(&self.config.socket_path);
        Ok(())
    }

    /// Initializes state (default profile, calibration) — public for tests.
    pub fn bootstrap(&self) -> Result<(), AppError> {
        let mut profiles = self.container.profile_use_case();
        profiles.ensure_default()?;
        let calibration = TomlCalibrationRepository::new(&self.config.calibration_path).load()?;
        let profile = profiles.load(&self.config.default_profile).ok();

        let mut state = self.lock_state();
        state.calibration = calibration;
        state.profile_name = Some(self.config.default_profile.clone());
        if let Some(profile) = profile {
            let _ = state.engine.set_profile(profile);
        }
        if let Some(calibration) = state.calibration.clone() {
            let _ = state.engine.set_calibration(calibration);
        }
        if let Err(err) = self.try_enable(&mut state) {
            eprintln!("trinity-daemon: engine not started: {err}");
            set_error(&mut state, err.to_string());
            state.access_hint = access_hint_of(&err);
            // Retry on our own (bounded): the failure at boot is often
            // a permission race that resolves seconds later.
            schedule_startup_retry(&mut state);
        }
        Ok(())
    }

    fn bind_socket(&self) -> Result<UnixListener, AppError> {
        // A live daemon owns the socket: binding over it would steal
        // the endpoint and leave two engines fighting for the mouse.
        // Only a stale socket (nobody answering) gets replaced.
        if UnixStream::connect(&self.config.socket_path).is_ok() {
            return Err(AppError::InvalidState(format!(
                "another daemon already listens on {}; two instances cannot share the mouse, refusing to start",
                self.config.socket_path.display()
            )));
        }
        if let Some(parent) = self.config.socket_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| AppError::Port(format!("socket directory: {err}")))?;
        }
        let _ = std::fs::remove_file(&self.config.socket_path);
        UnixListener::bind(&self.config.socket_path)
            .map_err(|err| AppError::Port(format!("socket bind: {err}")))
    }

    /// Handles one connection; returns `true` if shutdown was requested.
    fn handle_connection(&self, stream: UnixStream) -> bool {
        let mut writer = match stream.try_clone() {
            Ok(writer) => writer,
            Err(err) => {
                eprintln!("trinity-daemon: IPC stream clone failed: {err}");
                return false;
            }
        };
        let reader = BufReader::new(stream);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let response = match decode_request(&line) {
                Ok(request) => self.handle_request(request),
                Err(message) => Response::Error { message },
            };
            let encoded = encode_response(&response);
            if writeln!(writer, "{encoded}")
                .and_then(|_| writer.flush())
                .is_err()
            {
                break;
            }
            if matches!(response, Response::Ok) && self.shutdown.load(Ordering::Relaxed) {
                return true;
            }
        }
        false
    }

    /// Handles a single IPC request — public for integration tests.
    pub fn handle_request(&self, request: Request) -> Response {
        let result = match request {
            Request::GetStatus => return self.build_status(),
            Request::SetEnabled { enabled } => self.set_enabled(enabled),
            Request::SetProfile { name } => self.set_profile(&name),
            Request::DeleteProfile { name } => self.delete_profile(&name),
            Request::RenameProfile { from, to } => self.rename_profile(&from, &to),
            Request::ListProfiles => {
                let profiles = TomlProfileRepository::new(&self.config.profiles_dir);
                return match profiles.list() {
                    Ok(names) => Response::Profiles { names },
                    Err(err) => Response::Error {
                        message: err.to_string(),
                    },
                };
            }
            Request::GetProfile { name } => {
                return match self.load_profile_dto(&name) {
                    Ok(profile) => Response::Profile { profile },
                    Err(err) => Response::Error {
                        message: err.to_string(),
                    },
                };
            }
            Request::SaveProfile { profile } => self.save_profile_dto(profile),
            Request::BeginCalibration => self.lock_state().engine.begin_calibration(),
            Request::CancelCalibration => {
                self.lock_state().engine.cancel_calibration();
                Ok(())
            }
            Request::FinishCalibration => self.finish_calibration(),
            Request::Shutdown => {
                self.shutdown.store(true, Ordering::Relaxed);
                Ok(())
            }
        };
        match result {
            Ok(()) => Response::Ok,
            Err(err) => {
                let mut state = self.lock_state();
                set_error(&mut state, err.to_string());
                Response::Error {
                    message: err.to_string(),
                }
            }
        }
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), AppError> {
        let mut state = self.lock_state();
        if !state.engine.is_active() {
            // Engine never started: only `true` attempts the grab;
            // otherwise just remember the suspended state.
            if enabled {
                if let Err(err) = self.try_enable(&mut state) {
                    // A user-triggered start failing (ACL race, module
                    // gone): keep retrying on our own, bounded.
                    state.access_hint = access_hint_of(&err);
                    schedule_startup_retry(&mut state);
                    return Err(err);
                }
            } else {
                // The user disabled while the engine never started:
                // cancel any pending startup retry.
                state.regrab = None;
                clear_error(&mut state);
                state.access_hint = None;
            }
            state.suspended = !enabled;
            return Ok(());
        }
        state.suspended = !enabled;
        if enabled {
            clear_error(&mut state);
            state.engine.resume_translation()
        } else {
            // Devices are never torn down: full passthrough instead
            // (recreating mirror + grab on toggle races the Wayland
            // compositor). The system is in the state the user asked
            // for: no stale error banner.
            clear_error(&mut state);
            state.engine.suspend_translation()
        }
    }

    fn set_profile(&self, name: &str) -> Result<(), AppError> {
        let profile = TomlProfileRepository::new(&self.config.profiles_dir).load(name)?;
        let mut state = self.lock_state();
        state.engine.set_profile(profile)?;
        state.profile_name = Some(name.to_owned());
        Ok(())
    }

    fn rename_profile(&self, from: &str, to: &str) -> Result<(), AppError> {
        let mut profiles = self.container.profile_use_case();
        let renamed = profiles.rename(from, to)?;
        let mut state = self.lock_state();
        if state.profile_name.as_deref() == Some(from) {
            state.engine.set_profile(renamed)?;
            state.profile_name = Some(to.to_owned());
        }
        Ok(())
    }

    fn delete_profile(&self, name: &str) -> Result<(), AppError> {
        let mut profiles = self.container.profile_use_case();
        profiles.delete(name)?;
        let mut state = self.lock_state();
        if state.profile_name.as_deref() == Some(name) {
            let default = profiles.load(&self.config.default_profile)?;
            state.engine.set_profile(default)?;
            state.profile_name = Some(self.config.default_profile.clone());
        }
        Ok(())
    }

    fn load_profile_dto(&self, name: &str) -> Result<ProfileDto, AppError> {
        let profiles = self.container.profile_use_case();
        let profile = profiles.load(name)?;
        trinity_infra::profile_to_dto(&profile)
    }

    fn save_profile_dto(&self, dto: ProfileDto) -> Result<(), AppError> {
        let profile = trinity_infra::profile_from_dto(&dto)?;
        let mut profiles = self.container.profile_use_case();
        profiles.save(&profile)?;
        let mut state = self.lock_state();
        if state.profile_name.as_deref() == Some(profile.name()) {
            state.engine.set_profile(profile)?;
        }
        Ok(())
    }

    fn finish_calibration(&self) -> Result<(), AppError> {
        let mut state = self.lock_state();
        let calibration = state.engine.finish_calibration()?;
        TomlCalibrationRepository::new(&self.config.calibration_path).save(&calibration)?;
        state.calibration = Some(calibration);
        Ok(())
    }

    fn try_enable(&self, state: &mut EngineState) -> Result<(), AppError> {
        if state.engine.is_active() {
            state.suspended = false;
            state.engine.resume_translation()?;
            clear_error(state);
            return Ok(());
        }
        let nodes = ByIdLocator::new(&self.config.device_prefix).locate()?;
        if nodes.is_empty() {
            return Err(AppError::Port("no Trinity node found".into()));
        }
        let caps = full_caps(&nodes)?;
        state.engine.start(&nodes, &caps)?;
        eprintln!("trinity-daemon: engine started ({} nodes)", nodes.len());
        // A successful start cancels pending startup retries and any
        // stale hint from the previous failure.
        state.regrab = None;
        state.access_hint = None;
        // Restore remembered state: without this, an engine restart
        // would run in passthrough with no remapping.
        if let Some(calibration) = state.calibration.clone() {
            state.engine.set_calibration(calibration)?;
        }
        state.engine.resume_translation()?;
        state.suspended = false;
        clear_error(state);
        Ok(())
    }

    fn build_status(&self) -> Response {
        let device_present = ByIdLocator::new(&self.config.device_prefix)
            .locate()
            .map(|nodes| !nodes.is_empty())
            .unwrap_or(false);
        let calibrated = TomlCalibrationRepository::new(&self.config.calibration_path)
            .load()
            .map(|calibration| calibration.is_some_and(|c| c.is_complete()))
            .unwrap_or(false);
        let state = self.lock_state();
        let (current_button, captured_count) =
            state.engine.calibration_progress().unwrap_or((None, 0));
        Response::Status(Status {
            device_present,
            enabled: state.engine.is_active() && !state.suspended,
            calibrated: calibrated || state.calibration.is_some(),
            profile: state.profile_name.clone(),
            calibrating: state.engine.is_calibrating(),
            current_button,
            captured_count,
            total_buttons: 12,
            recovering: state.regrab.is_some(),
            access_hint: state.access_hint,
            error: state.error.clone(),
            error_at: state.error_at.clone(),
        })
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn engine_loop(state: Arc<Mutex<EngineState>>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Relaxed) {
        let mut guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // Device lost: the re-grab backoff owns the cadence until the
        // Trinity comes back. The lock is dropped while sleeping so
        // the IPC thread is never starved.
        if let Some(attempt) = guard.regrab {
            let delay = regrab_delay(attempt);
            drop(guard);
            std::thread::sleep(delay);
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            let mut guard = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let suspended = guard.suspended;
            let persistent = guard.persistent_regrab;
            let outcome = {
                let EngineState {
                    engine, recovery, ..
                } = &mut *guard;
                recovery.attempt_regrab(engine, suspended)
            };
            match outcome {
                Ok(RegrabOutcome::Regrabbed) => {
                    guard.regrab = None;
                    clear_error(&mut guard);
                    guard.access_hint = None;
                    eprintln!("trinity-daemon: device back, translation re-armed");
                }
                Ok(RegrabOutcome::DeviceAbsent) => {
                    // Absent device (mouse not plugged yet, startup or
                    // after a loss): silent, unbounded retry.
                    guard.regrab = Some(attempt.saturating_add(1));
                }
                Err(err) => {
                    let next = attempt.saturating_add(1);
                    guard.access_hint = access_hint_of(&err);
                    // Startup retries give up (bounded): the GUI shows
                    // the access hint and the user acts. A device lost
                    // while running (SPEC-019) retries forever.
                    if startup_gives_up(persistent, next) {
                        guard.regrab = None;
                        set_error(&mut guard, err.to_string());
                        eprintln!(
                            "trinity-daemon: giving up startup retries after {next} attempts: {err}"
                        );
                    } else {
                        guard.regrab = Some(next);
                        eprintln!("trinity-daemon: re-grab attempt failed: {err}");
                    }
                }
            }
            drop(guard);
            continue;
        }

        if !guard.engine.is_active() {
            drop(guard);
            std::thread::sleep(IDLE_SLEEP);
            continue;
        }
        match guard.engine.run_once() {
            Ok(_) => {
                guard.consecutive_errors = 0;
                log_new_captures(&mut guard)
            }
            Err(AppError::Domain(DomainError::PhysicalCodeConflict {
                node,
                code,
                first,
                second,
            })) => {
                // Log captures before cancelling: the faulty batch may
                // contain an otherwise invisible successful capture.
                log_new_captures(&mut guard);
                guard.engine.cancel_calibration();
                set_error(
                    &mut guard,
                    format!(
                        "calibration conflict: code {code} on {node} is emitted by both button {first} and button {second}"
                    ),
                );
            }
            Err(AppError::SourceLost(detail)) => {
                // The device is gone (unplug, suspend): tear the dead
                // grab down cleanly, surface an explicit "device lost"
                // status, and start the re-grab backoff (500 ms -> 1 s
                // -> 2 s -> 5 s capped, forever — SPEC-019).
                // Calibration, profile and the suspended choice are
                // remembered for the re-grab.
                eprintln!("trinity-daemon: event source lost ({detail}), re-grab backoff started");
                if let Err(err) = guard.engine.stop() {
                    eprintln!("trinity-daemon: stopping after device loss: {err}");
                }
                set_error(&mut guard, DEVICE_LOST_ERROR);
                guard.regrab = Some(0);
                guard.persistent_regrab = true;
                drop(guard);
                continue;
            }
            Err(err) => {
                let message = err.to_string();
                // Log the first occurrence of each distinct error: the
                // loop retries every ERROR_SLEEP and must not flood
                // the journal.
                if guard.error.as_deref() != Some(message.as_str()) {
                    eprintln!("trinity-daemon: engine error: {message}");
                }
                if note_run_failure(&mut guard) {
                    // Fail-open: a broken engine releases the grab
                    // instead of leaving a dead mouse behind.
                    eprintln!(
                        "trinity-daemon: fail-open: stopping the engine after {FAIL_OPEN_AFTER} consecutive errors, grab released"
                    );
                    if let Err(stop_err) = guard.engine.stop() {
                        eprintln!("trinity-daemon: stopping after repeated errors: {stop_err}");
                    }
                    set_error(
                        &mut guard,
                        format!("engine stopped after repeated errors: {message}"),
                    );
                    guard.consecutive_errors = 0;
                } else {
                    set_error(&mut guard, message);
                }
                drop(guard);
                std::thread::sleep(ERROR_SLEEP);
                continue;
            }
        }
        drop(guard);
        std::thread::sleep(YIELD_SLEEP);
    }
}

/// Prints calibration captures not logged yet.
fn log_new_captures(guard: &mut EngineState) {
    if !guard.engine.is_calibrating() {
        guard.calibration_log = 0;
        return;
    }
    let fresh: Vec<(u8, String, u16)> = guard
        .engine
        .calibration_snapshot()
        .iter()
        .skip(guard.calibration_log)
        .map(|(button, node, code)| (*button, node.to_string(), *code))
        .collect();
    for (button, node, code) in fresh {
        eprintln!("trinity-daemon: calibration button {button} <- code {code} on {node}");
        guard.calibration_log += 1;
    }
}

/// Mirror caps: union of node caps plus every known key.
fn full_caps(nodes: &[NodeId]) -> Result<Caps, AppError> {
    let mut caps = Caps::new();
    for node in nodes {
        caps.merge(&node_caps(node)?);
    }
    for &(_, code) in KeyCode::known() {
        caps.add_key_code(code);
    }
    for code in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
        caps.add_key_code(code);
    }
    Ok(caps)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "trinity-daemon-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn server(tag: &str) -> (Server, TempDir) {
        let temp = TempDir::new(tag);
        let mut config = ServerConfig::default()
            .with_socket(temp.0.join("sock"))
            .with_profiles_dir(temp.0.join("profiles"))
            .with_calibration_path(temp.0.join("calibration.toml"));
        config.device_prefix = "usb-Trinity-Mapper-Test-Inexistant".to_owned();
        (Server::new(config), temp)
    }

    #[test]
    fn bootstrap_creates_default_profile() {
        let (server, _temp) = server("bootstrap");
        server.bootstrap().unwrap();
        let profiles = TomlProfileRepository::new(&server.config.profiles_dir);
        assert_eq!(profiles.list().unwrap(), vec!["default".to_owned()]);
    }

    #[test]
    fn status_reports_uncalibrated_device() {
        let (server, _temp) = server("status");
        server.bootstrap().unwrap();
        let Response::Status(status) = server.build_status() else {
            panic!("expected status");
        };
        assert_eq!(status.profile.as_deref(), Some("default"));
        assert!(!status.calibrated);
        assert!(!status.calibrating);
    }

    #[test]
    fn unknown_profile_yields_not_found() {
        let (server, _temp) = server("profile");
        server.bootstrap().unwrap();
        let response = server.handle_request(Request::SetProfile {
            name: "inexistant".into(),
        });
        let Response::Error { message } = response else {
            panic!("expected error");
        };
        assert!(message.contains("inexistant"));
    }

    #[test]
    fn shutdown_request_stops_loop() {
        let (server, _temp) = server("shutdown");
        assert!(!server.shutdown.load(Ordering::Relaxed));
        let response = server.handle_request(Request::Shutdown);
        assert_eq!(response, Response::Ok);
        assert!(server.shutdown.load(Ordering::Relaxed));
    }

    #[test]
    fn enable_without_device_reports_error() {
        let (server, _temp) = server("enable");
        server.bootstrap().unwrap();
        let response = server.handle_request(Request::SetEnabled { enabled: true });
        let Response::Error { message } = response else {
            panic!("expected error");
        };
        // Either the device directory exists but no Trinity is found,
        // or the directory itself is missing (Docker/CI environment).
        assert!(
            message.contains("no Trinity node") || message.contains("reading"),
            "message: {message}"
        );
    }

    #[test]
    fn status_reports_reconnecting_while_device_is_lost() {
        let (server, _temp) = server("reconnecting");
        server.bootstrap().unwrap();
        {
            let mut state = server.lock_state();
            state.regrab = Some(2);
            set_error(&mut state, DEVICE_LOST_ERROR);
        }
        let Response::Status(status) = server.build_status() else {
            panic!("expected status");
        };
        assert!(status.recovering);
        assert!(!status.enabled);
        assert_eq!(status.error.as_deref(), Some(DEVICE_LOST_ERROR));
        assert!(status.error_at.is_some());
    }

    #[test]
    fn socket_binds_and_cleans_up() {
        let (server, _temp) = server("socket");
        let listener = server.bind_socket().unwrap();
        assert!(server.socket_path().exists());
        drop(listener);
        let _ = std::fs::remove_file(server.socket_path());
    }

    #[test]
    fn bind_socket_refuses_when_another_daemon_listens() {
        let (server, _temp) = server("doublebind");
        let listener = server.bind_socket().unwrap();
        // A second instance must not steal the socket of a live one.
        let second = Server::new(server.config.clone());
        let err = second.bind_socket().unwrap_err();
        assert!(matches!(err, AppError::InvalidState(_)));
        drop(listener);
        let _ = std::fs::remove_file(server.socket_path());
        // With the first gone, a stale file gets replaced.
        std::fs::File::create(server.socket_path()).unwrap();
        server.bind_socket().unwrap();
        let _ = std::fs::remove_file(server.socket_path());
    }

    #[test]
    fn bootstrap_failure_schedules_bounded_startup_retry() {
        let (server, _temp) = server("retry");
        server.bootstrap().unwrap();
        let state = server.lock_state();
        assert!(!state.engine.is_active());
        assert_eq!(state.regrab, Some(0));
        assert!(!state.persistent_regrab);
        assert!(!state.suspended);
        assert!(state.error.is_some());
    }

    #[test]
    fn disabling_cancels_startup_retries() {
        let (server, _temp) = server("cancel");
        server.bootstrap().unwrap();
        let response = server.handle_request(Request::SetEnabled { enabled: false });
        assert_eq!(response, Response::Ok);
        let state = server.lock_state();
        assert_eq!(state.regrab, None);
        assert!(state.error.is_none());
        assert!(state.access_hint.is_none());
        assert!(state.suspended);
    }

    #[test]
    fn access_hint_extracts_typed_errors_only() {
        use trinity_app::error::AccessProblem;
        assert_eq!(
            access_hint_of(&AppError::Access(AccessProblem::UinputPermissionDenied)),
            Some(AccessProblem::UinputPermissionDenied)
        );
        assert_eq!(
            access_hint_of(&AppError::Port("adapter error".into())),
            None
        );
        assert_eq!(
            access_hint_of(&AppError::SourceLost("reader gone".into())),
            None
        );
    }

    #[test]
    fn bounded_startup_retries_give_up_but_lost_devices_do_not() {
        assert!(startup_gives_up(false, MAX_STARTUP_ATTEMPTS));
        assert!(!startup_gives_up(false, MAX_STARTUP_ATTEMPTS - 1));
        assert!(!startup_gives_up(true, MAX_STARTUP_ATTEMPTS + 40));
    }

    #[test]
    fn run_failures_trigger_fail_open_at_the_threshold() {
        let (server, _temp) = server("failopen");
        let mut state = server.lock_state();
        state.consecutive_errors = 0;
        // Below the threshold: counted, no fail-open.
        for expected in 1..FAIL_OPEN_AFTER {
            assert!(!note_run_failure(&mut state));
            assert_eq!(state.consecutive_errors, expected);
        }
        // The FAIL_OPEN_AFTER-th consecutive failure trips it.
        assert!(note_run_failure(&mut state));
        assert_eq!(state.consecutive_errors, FAIL_OPEN_AFTER);
    }
}
