//! OS signal adapter: turns SIGTERM and SIGINT into an IPC shutdown
//! request so the daemon tears its engine down cleanly.
//!
//! The daemon blocks these signals on its main thread before any
//! other thread exists (the mask is inherited by every thread), then
//! [`spawn_shutdown_signaler`] consumes them on a dedicated thread:
//! instead of dying mid-grab, the process asks itself to shut down
//! through the normal IPC path — the engine is stopped, the mirror
//! destroyed, the socket removed.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::signal::{SigSet, Signal};
use trinity_app::error::AppError;
use trinity_app::ipc::{Request, decode_response, encode_request};

/// How long the signal thread keeps retrying the IPC shutdown
/// request before exiting hard: the socket may not be bound yet
/// (startup) or already removed (teardown).
const IPC_RETRY_WINDOW: Duration = Duration::from_secs(5);
const IPC_RETRY_DELAY: Duration = Duration::from_millis(100);
/// Bound on waiting for the daemon's shutdown response.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);

fn termination_set() -> SigSet {
    let mut signals = SigSet::empty();
    signals.add(Signal::SIGTERM);
    signals.add(Signal::SIGINT);
    signals
}

/// Blocks SIGTERM and SIGINT for the calling thread. Must be called
/// from the main thread before any other thread is spawned so every
/// thread inherits the mask: termination signals are then consumed by
/// [`spawn_shutdown_signaler`], never by a default handler. A failure
/// only degrades to the default behavior (no cleanup on kill).
pub fn block_termination_signals() {
    let _ = termination_set().thread_block();
}

/// Spawns the thread that consumes termination signals and forwards
/// them to the daemon as IPC shutdown requests. When the thread
/// cannot start, the signals are unblocked again so termination
/// still works (default disposition).
pub fn spawn_shutdown_signaler(socket: impl Into<PathBuf>) -> Result<(), AppError> {
    let socket = socket.into();
    let spawned = thread::Builder::new()
        .name("shutdown-signaler".into())
        .spawn(move || signal_loop(socket));
    match spawned {
        Ok(_) => Ok(()),
        Err(err) => {
            let _ = termination_set().thread_unblock();
            Err(AppError::Port(format!(
                "starting the shutdown signaler: {err}"
            )))
        }
    }
}

fn signal_loop(socket: PathBuf) {
    let signals = termination_set();
    loop {
        if signals.wait().is_err() {
            continue;
        }
        eprintln!("trinity-daemon: termination signal received, requesting clean shutdown");
        if !request_shutdown_with_retry(&socket) {
            // Socket unreachable for the whole window (startup
            // failure or teardown race): exit hard — the behavior
            // before clean shutdown existed; the kernel releases the
            // grab either way.
            eprintln!("trinity-daemon: daemon socket unreachable, exiting");
            std::process::exit(0);
        }
        // Clean teardown in progress; keep waiting so a second
        // signal still force-quits.
    }
}

fn request_shutdown_with_retry(socket: &Path) -> bool {
    let deadline = Instant::now() + IPC_RETRY_WINDOW;
    loop {
        if request_shutdown(socket) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(IPC_RETRY_DELAY);
    }
}

/// Sends one IPC shutdown request; `true` when the daemon answered.
fn request_shutdown(socket: &Path) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let request = encode_request(&Request::Shutdown);
    let sent = writeln!(stream, "{request}")
        .and_then(|()| stream.flush())
        .and_then(|()| stream.set_read_timeout(Some(RESPONSE_TIMEOUT)));
    if sent.is_err() {
        return false;
    }
    // Read the response so the daemon completes its handling: the
    // shutdown acknowledgement is the last line it writes.
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).is_ok() && decode_response(line.trim_end()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn shutdown_request_reaches_a_live_listener() {
        let socket = std::env::temp_dir().join(format!(
            "trinity-shutdown-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let listener = UnixListener::bind(&socket).unwrap();
        let path = socket.clone();
        let responder = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let mut writer = stream.try_clone().unwrap();
            writeln!(writer, "{}", encode_response_for_test()).unwrap();
            line
        });
        assert!(request_shutdown(&path));
        let received = responder.join().unwrap();
        assert!(received.contains("shutdown"));
        let _ = std::fs::remove_file(&socket);
    }

    fn encode_response_for_test() -> String {
        use trinity_app::ipc::{Response, encode_response};
        encode_response(&Response::Ok)
    }
}
