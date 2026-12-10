//! systemd user service adapter: drives the daemon unit through the
//! session manager (`org.freedesktop.systemd1`) over D-Bus.
//!
//! One connection per call, mirroring the IPC client's one-request-per-
//! connection pattern: these buttons are pressed rarely. The calls run
//! on the caller's thread (the GUI runs them on a dedicated worker).

use zbus::blocking::Connection;
use zbus::zvariant::OwnedObjectPath;

use trinity_app::error::AppError;
use trinity_app::ports::ServiceControl;
use trinity_app::use_cases::service::SERVICE_UNIT;

const MANAGER_DEST: &str = "org.freedesktop.systemd1";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER_IFACE: &str = "org.freedesktop.systemd1.Manager";
/// Default job mode: queue the job, replacing conflicting queued jobs.
const JOB_MODE: &str = "replace";

/// D-Bus backed control of the daemon user unit.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemdServiceControl;

impl SystemdServiceControl {
    pub fn new() -> Self {
        Self
    }

    /// Runs one manager call on a fresh session-bus connection.
    fn manager<B, R>(&self, method: &'static str, body: &B) -> Result<R, AppError>
    where
        B: serde::ser::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        let connection =
            Connection::session().map_err(|err| AppError::Port(format!("systemd: {err}")))?;
        let proxy =
            zbus::blocking::Proxy::new(&connection, MANAGER_DEST, MANAGER_PATH, MANAGER_IFACE)
                .map_err(|err| AppError::Port(format!("systemd: {err}")))?;
        proxy
            .call(method, body)
            .map_err(|err| AppError::Port(format!("systemd {method}: {err}")))
    }

    /// Enqueues a unit job (StartUnit / RestartUnit).
    fn job(&self, method: &'static str) -> Result<(), AppError> {
        let _: OwnedObjectPath = self.manager(method, &(SERVICE_UNIT, JOB_MODE))?;
        Ok(())
    }

    /// True when the manager answered with `NoSuchUnit`.
    fn no_such_unit(error: &AppError) -> bool {
        match error {
            AppError::Port(message) => message.contains("NoSuchUnit"),
            _ => false,
        }
    }
}

impl ServiceControl for SystemdServiceControl {
    fn unit_installed(&self) -> Result<bool, AppError> {
        // LoadUnit resolves the unit from disk; a missing unit file
        // answers org.freedesktop.systemd1.NoSuchUnit.
        let unit: Result<OwnedObjectPath, AppError> = self.manager("LoadUnit", &(SERVICE_UNIT,));
        match unit {
            Ok(_) => Ok(true),
            Err(error) if Self::no_such_unit(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn start(&self) -> Result<(), AppError> {
        self.job("StartUnit")
    }

    fn restart(&self) -> Result<(), AppError> {
        self.job("RestartUnit")
    }
}
