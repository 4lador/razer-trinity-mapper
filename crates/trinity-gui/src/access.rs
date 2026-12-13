//! Access-fix client: runs the remediation use case on a worker
//! thread — the pkexec adapter blocks for the whole polkit dialog.

use iced::Task;
use iced::futures::channel::oneshot;

use trinity_app::error::AccessProblem;
use trinity_app::use_cases::access_fix::{AccessFix, AccessFixUseCase};
use trinity_infra::PkexecRunner;

use crate::Message;

/// Resolves the current username (`id -un`), used by the group fix.
pub fn current_username() -> Option<String> {
    let output = std::process::Command::new("id").arg("-un").output().ok()?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    output
        .status
        .success()
        .then_some(name)
        .filter(|name| !name.is_empty())
}

/// Starts the remediation for `problem` on a worker thread; the
/// message carries the outcome back to the UI.
pub fn fix_task(problem: AccessProblem, username: Option<String>, persist: bool) -> Task<Message> {
    let fix = AccessFix::for_problem(problem, username.as_deref()).map(|fix| match fix {
        AccessFix::UinputGroup { username } => AccessFix::UinputGroup { username },
        AccessFix::UinputModule { .. } => AccessFix::UinputModule { persist },
    });
    match fix {
        Some(fix) => {
            let (sender, receiver) = oneshot::channel();
            std::thread::spawn(move || {
                let use_case = AccessFixUseCase::new(PkexecRunner::new());
                let result = use_case.apply(&fix).map_err(|err| err.to_string());
                let _ = sender.send(result);
            });
            Task::perform(
                async move {
                    receiver
                        .await
                        .unwrap_or_else(|_| Err("access fix worker stopped".to_owned()))
                },
                Message::AccessFixDone,
            )
        }
        None => Task::perform(async {}, |_| Message::AccessFixNeedsUsername),
    }
}
