//! Daemon service use case: start/restart the daemon through the
//! session service manager, degrading to manual install steps when the
//! unit is absent.
//!
//! The GUI is a thin client: it never spawns processes. When the unit
//! is installed the action is forwarded to the service manager over
//! D-Bus; otherwise the exact install commands are surfaced instead.

use crate::error::AppError;
use crate::ports::ServiceControl;

/// systemd user unit shipping with the project.
pub const SERVICE_UNIT: &str = "trinity-mapper.service";

/// Exact commands to install and enable the user service by hand,
/// shown by the GUI when the unit is not installed.
pub const SERVICE_INSTALL_COMMANDS: &[&str] = &[
    "./install.sh --with-service",
    "# or by hand, from the repository:",
    "mkdir -p ~/.config/systemd/user",
    "cp packaging/trinity-mapper.service ~/.config/systemd/user/",
    "systemctl --user daemon-reload",
    "systemctl --user enable --now trinity-mapper.service",
];

/// Actions the GUI can request on the daemon service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    /// Start the daemon unit.
    Start,
    /// Restart the daemon unit.
    Restart,
}

/// Mechanism chosen for an action, from the unit presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServicePlan {
    /// Forward the action to the service manager.
    Forward(ServiceAction),
    /// No unit installed: surface the manual install steps instead.
    ShowInstallHelp,
}

/// Decides the mechanism from the unit presence — pure, no I/O.
pub fn plan_service_action(action: ServiceAction, unit_installed: bool) -> ServicePlan {
    if unit_installed {
        ServicePlan::Forward(action)
    } else {
        ServicePlan::ShowInstallHelp
    }
}

/// Outcome of a requested service action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceOutcome {
    /// The service manager accepted the job.
    Accepted,
    /// The unit is not installed — show the install help.
    InstallHelpNeeded,
}

/// Service control use case over the [`ServiceControl`] port.
#[derive(Debug, Clone, Copy)]
pub struct ServiceUseCase<C: ServiceControl> {
    control: C,
}

impl<C: ServiceControl> ServiceUseCase<C> {
    pub fn new(control: C) -> Self {
        Self { control }
    }

    /// Requests an action: detects the unit, then forwards to the
    /// manager or reports that install help is needed. When detection
    /// fails nothing is sent to the manager.
    pub fn request(&self, action: ServiceAction) -> Result<ServiceOutcome, AppError> {
        let installed = self.control.unit_installed()?;
        match plan_service_action(action, installed) {
            ServicePlan::Forward(ServiceAction::Start) => {
                self.control.start()?;
                Ok(ServiceOutcome::Accepted)
            }
            ServicePlan::Forward(ServiceAction::Restart) => {
                self.control.restart()?;
                Ok(ServiceOutcome::Accepted)
            }
            ServicePlan::ShowInstallHelp => Ok(ServiceOutcome::InstallHelpNeeded),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Fake port recording which manager calls were made.
    struct FakeControl {
        installed: bool,
        fail_detection: bool,
        calls: Mutex<Vec<&'static str>>,
    }

    impl FakeControl {
        fn installed() -> Self {
            Self {
                installed: true,
                fail_detection: false,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn missing() -> Self {
            Self {
                installed: false,
                fail_detection: false,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ServiceControl for FakeControl {
        fn unit_installed(&self) -> Result<bool, AppError> {
            if self.fail_detection {
                return Err(AppError::Port("session bus unreachable".to_owned()));
            }
            Ok(self.installed)
        }

        fn start(&self) -> Result<(), AppError> {
            self.calls.lock().unwrap().push("start");
            Ok(())
        }

        fn restart(&self) -> Result<(), AppError> {
            self.calls.lock().unwrap().push("restart");
            Ok(())
        }
    }

    #[test]
    fn unit_present_forwards_to_the_manager() {
        assert_eq!(
            plan_service_action(ServiceAction::Start, true),
            ServicePlan::Forward(ServiceAction::Start)
        );
        assert_eq!(
            plan_service_action(ServiceAction::Restart, true),
            ServicePlan::Forward(ServiceAction::Restart)
        );
    }

    #[test]
    fn unit_absent_falls_back_to_install_help() {
        assert_eq!(
            plan_service_action(ServiceAction::Start, false),
            ServicePlan::ShowInstallHelp
        );
        assert_eq!(
            plan_service_action(ServiceAction::Restart, false),
            ServicePlan::ShowInstallHelp
        );
    }

    #[test]
    fn start_request_hits_the_manager_once() {
        let uc = ServiceUseCase::new(FakeControl::installed());
        assert_eq!(
            uc.request(ServiceAction::Start),
            Ok(ServiceOutcome::Accepted)
        );
        assert_eq!(uc.control.calls(), ["start"]);
    }

    #[test]
    fn restart_request_hits_the_manager_once() {
        let uc = ServiceUseCase::new(FakeControl::installed());
        assert_eq!(
            uc.request(ServiceAction::Restart),
            Ok(ServiceOutcome::Accepted)
        );
        assert_eq!(uc.control.calls(), ["restart"]);
    }

    #[test]
    fn missing_unit_never_touches_the_manager() {
        let uc = ServiceUseCase::new(FakeControl::missing());
        assert_eq!(
            uc.request(ServiceAction::Start),
            Ok(ServiceOutcome::InstallHelpNeeded)
        );
        assert_eq!(uc.control.calls(), Vec::<&str>::new());
    }

    #[test]
    fn detection_failure_propagates_without_any_manager_call() {
        let mut fake = FakeControl::installed();
        fake.fail_detection = true;
        let uc = ServiceUseCase::new(fake);
        assert!(matches!(
            uc.request(ServiceAction::Restart),
            Err(AppError::Port(_))
        ));
        assert_eq!(uc.control.calls(), Vec::<&str>::new());
    }

    #[test]
    fn install_help_lists_the_enable_command() {
        assert!(!SERVICE_INSTALL_COMMANDS.is_empty());
        assert!(
            SERVICE_INSTALL_COMMANDS
                .iter()
                .any(|command| command.contains("systemctl --user enable --now")),
            "install help must end with the enable command"
        );
        assert!(SERVICE_UNIT.ends_with(".service"));
    }
}
