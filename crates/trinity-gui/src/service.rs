//! Blocking service control client, with an async wrapper for Iced.
//!
//! The systemd adapter blocks on the session bus, so the use case runs
//! on a dedicated thread — the same pattern as the IPC client.

use std::sync::Arc;

use trinity_app::ports::ServiceControl;
use trinity_app::use_cases::service::{ServiceAction, ServiceOutcome, ServiceUseCase};

/// Runs the service use case on a dedicated thread.
pub fn request_async(
    control: Arc<dyn ServiceControl>,
    action: ServiceAction,
) -> impl Future<Output = Result<ServiceOutcome, String>> {
    let (sender, receiver) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let outcome = ServiceUseCase::new(&*control).request(action);
        let _ = sender.send(outcome.map_err(|err| err.to_string()));
    });
    async move {
        receiver
            .await
            .unwrap_or_else(|_| Err("service worker stopped".to_owned()))
    }
}
