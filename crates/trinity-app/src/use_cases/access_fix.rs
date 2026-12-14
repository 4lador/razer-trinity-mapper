//! Device access remediation: plans the privileged commands that fix
//! `/dev/uinput` access (missing group, missing kernel module) and
//! runs them one by one after the user confirms the polkit dialog.

use crate::error::AccessProblem;
use crate::error::AppError;
use crate::ports::{PrivilegedCommand, PrivilegedRunner};

/// The remediation matching an [`AccessProblem`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessFix {
    /// Create the `uinput` group if missing and add the user to it.
    /// Effective at the next login.
    UinputGroup { username: String },
    /// Load the `uinput` kernel module, optionally at every boot.
    UinputModule { persist: bool },
}

impl AccessFix {
    /// The remediation for a status hint; `None` when the group fix
    /// cannot be planned without a username.
    pub fn for_problem(problem: AccessProblem, username: Option<&str>) -> Option<Self> {
        match problem {
            AccessProblem::UinputPermissionDenied => {
                username
                    .filter(|name| !name.is_empty())
                    .map(|name| Self::UinputGroup {
                        username: name.to_owned(),
                    })
            }
            AccessProblem::UinputModuleMissing => Some(Self::UinputModule { persist: true }),
        }
    }
}

/// Commands of the fix, in order — pure, tested.
pub fn plan_access_fix(fix: &AccessFix) -> Vec<PrivilegedCommand> {
    match fix {
        AccessFix::UinputGroup { username } => vec![
            PrivilegedCommand::args("groupadd", &["uinput"]),
            PrivilegedCommand::args("usermod", &["-aG", "uinput", username]),
        ],
        AccessFix::UinputModule { persist } => {
            let mut commands = vec![PrivilegedCommand::args("modprobe", &["uinput"])];
            if *persist {
                commands.push(PrivilegedCommand::piped(
                    "tee",
                    &["/etc/modules-load.d/uinput.conf"],
                    "uinput\n",
                ));
            }
            commands
        }
    }
}

/// Tolerated failure text for `groupadd`: the group legitimately
/// exists (second run, or a distro shipping it).
const GROUP_ALREADY_EXISTS: &str = "already exists";

/// Whether a failed command can be ignored — pure, tested.
fn tolerated_failure(fix: &AccessFix, command: &PrivilegedCommand, err: &AppError) -> bool {
    match fix {
        AccessFix::UinputGroup { .. } => {
            command.program == "groupadd" && err.to_string().contains(GROUP_ALREADY_EXISTS)
        }
        AccessFix::UinputModule { .. } => false,
    }
}

/// Runs the planned commands in order through the runner.
#[derive(Debug, Clone, Copy)]
pub struct AccessFixUseCase<R: PrivilegedRunner> {
    runner: R,
}

impl<R: PrivilegedRunner> AccessFixUseCase<R> {
    pub fn new(runner: R) -> Self {
        Self { runner }
    }

    pub fn apply(&self, fix: &AccessFix) -> Result<(), AppError> {
        for command in plan_access_fix(fix) {
            if let Err(err) = self.runner.run(&command) {
                if tolerated_failure(fix, &command, &err) {
                    continue;
                }
                return Err(err);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Fake runner recording commands, with scripted failures.
    struct FakeRunner {
        failures: Vec<Option<&'static str>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeRunner {
        fn new(failures: Vec<Option<&'static str>>) -> Self {
            Self {
                failures,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl PrivilegedRunner for FakeRunner {
        fn run(&self, command: &PrivilegedCommand) -> Result<(), AppError> {
            let label = command.summary();
            let index = self.calls.lock().unwrap().len();
            self.calls.lock().unwrap().push(label.clone());
            match self.failures.get(index).and_then(|failure| *failure) {
                Some(message) => Err(AppError::Port(format!("pkexec {label}: {message}"))),
                None => Ok(()),
            }
        }
    }

    #[test]
    fn group_fix_plans_groupadd_then_usermod() {
        let commands = plan_access_fix(&AccessFix::UinputGroup {
            username: "visi0n".into(),
        });
        assert_eq!(
            commands
                .iter()
                .map(PrivilegedCommand::summary)
                .collect::<Vec<_>>(),
            vec!["groupadd uinput", "usermod -aG uinput visi0n"]
        );
        assert!(commands.iter().all(|command| command.stdin.is_none()));
    }

    #[test]
    fn module_fix_plans_modprobe_and_optional_persistence() {
        let commands = plan_access_fix(&AccessFix::UinputModule { persist: false });
        assert_eq!(
            commands
                .iter()
                .map(PrivilegedCommand::summary)
                .collect::<Vec<_>>(),
            vec!["modprobe uinput"]
        );

        let commands = plan_access_fix(&AccessFix::UinputModule { persist: true });
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[1].summary(), "tee /etc/modules-load.d/uinput.conf");
        assert_eq!(commands[1].stdin.as_deref(), Some("uinput\n"));
    }

    #[test]
    fn problem_without_username_has_no_group_fix() {
        assert!(AccessFix::for_problem(AccessProblem::UinputPermissionDenied, None).is_none());
        assert!(AccessFix::for_problem(AccessProblem::UinputPermissionDenied, Some("")).is_none());
        assert_eq!(
            AccessFix::for_problem(AccessProblem::UinputPermissionDenied, Some("visi0n")),
            Some(AccessFix::UinputGroup {
                username: "visi0n".into()
            })
        );
        assert_eq!(
            AccessFix::for_problem(AccessProblem::UinputModuleMissing, None),
            Some(AccessFix::UinputModule { persist: true })
        );
    }

    #[test]
    fn existing_group_is_tolerated() {
        // First command fails with "already exists": usermod still
        // runs and the fix succeeds.
        let runner = FakeRunner::new(vec![Some("groupadd: group 'uinput' already exists")]);
        let use_case = AccessFixUseCase::new(runner);
        let fix = AccessFix::UinputGroup {
            username: "visi0n".into(),
        };
        assert_eq!(use_case.apply(&fix), Ok(()));
        assert_eq!(
            use_case.runner.calls(),
            ["groupadd uinput", "usermod -aG uinput visi0n"]
        );
    }

    #[test]
    fn other_groupadd_failure_propagates() {
        let runner = FakeRunner::new(vec![Some("groupadd: invalid option")]);
        let use_case = AccessFixUseCase::new(runner);
        let fix = AccessFix::UinputGroup {
            username: "visi0n".into(),
        };
        assert!(use_case.apply(&fix).is_err());
        assert_eq!(use_case.runner.calls(), ["groupadd uinput"]);
    }

    #[test]
    fn usermod_failure_stops_the_fix() {
        let runner = FakeRunner::new(vec![None, Some("usermod: lock file busy")]);
        let use_case = AccessFixUseCase::new(runner);
        let fix = AccessFix::UinputGroup {
            username: "visi0n".into(),
        };
        assert!(use_case.apply(&fix).is_err());
        assert_eq!(
            use_case.runner.calls(),
            ["groupadd uinput", "usermod -aG uinput visi0n"]
        );
    }

    #[test]
    fn module_failure_propagates() {
        let runner = FakeRunner::new(vec![Some("modprobe: module not found")]);
        let use_case = AccessFixUseCase::new(runner);
        let fix = AccessFix::UinputModule { persist: true };
        assert!(use_case.apply(&fix).is_err());
        assert_eq!(use_case.runner.calls(), ["modprobe uinput"]);
    }
}
