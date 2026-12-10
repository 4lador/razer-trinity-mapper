use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use nix::poll::{PollFd, PollFlags, poll};
use trinity_app::error::AppError;
use trinity_app::event::{EV_MSC, EV_SYN, InputEvent};
use trinity_app::ports::{Caps, InputEventSource};
use trinity_core::node::NodeId;

/// Directory of stable input node identifiers.
pub const BY_ID_DIR: &str = "/dev/input/by-id";

/// Internal poll interval (ms); also bounds shutdown latency.
const POLL_TIMEOUT_MS: u16 = 100;

/// Maximum wait for a first event in `read_events` (ms).
const READ_TIMEOUT_MS: u64 = 50;

/// Resolves a `NodeId` (by-id name) to a device path.
pub fn resolve_node(node: &NodeId) -> PathBuf {
    Path::new(BY_ID_DIR).join(node.as_str())
}

/// Capabilities advertised by a node (keys, relative, absolute).
pub fn node_caps(node: &NodeId) -> Result<Caps, AppError> {
    let device = open_node(node)?;
    let mut caps = Caps::new();
    if let Some(keys) = device.supported_keys() {
        for key in keys.iter() {
            caps.add_key_code(key.0);
        }
    }
    if let Some(rels) = device.supported_relative_axes() {
        for rel in rels.iter() {
            caps.add_rel(rel.0);
        }
    }
    if let Some(abss) = device.supported_absolute_axes() {
        for abs in abss.iter() {
            caps.add_abs(abs.0);
        }
    }
    Ok(caps)
}

fn open_node(node: &NodeId) -> Result<evdev::Device, AppError> {
    evdev::Device::open(resolve_node(node))
        .map_err(|err| AppError::Port(format!("opening '{node}': {err}")))
}

/// evdev source: exclusive grab of the nodes, read via a poll thread.
///
/// A single `poll(2)` thread watches every grabbed fd and pushes whole
/// kernel reports (events grouped by `SYN_REPORT`) into a channel;
/// `release` wakes the thread through the shutdown flag and releases
/// the grabs by dropping the devices.
pub struct EvdevSource {
    receiver: Option<Receiver<Vec<InputEvent>>>,
    shutdown: Option<Arc<AtomicBool>>,
    join: Option<JoinHandle<()>>,
    nodes: Vec<NodeId>,
}

impl EvdevSource {
    pub fn new() -> Self {
        Self {
            receiver: None,
            shutdown: None,
            join: None,
            nodes: Vec::new(),
        }
    }
}

impl Default for EvdevSource {
    fn default() -> Self {
        Self::new()
    }
}

impl InputEventSource for EvdevSource {
    fn grab(&mut self, nodes: &[NodeId]) -> Result<(), AppError> {
        if self.join.is_some() {
            return Err(AppError::InvalidState("source already grabbed".into()));
        }
        let mut devices = Vec::with_capacity(nodes.len());
        for node in nodes {
            let mut device = open_node(node)?;
            device
                .grab()
                .map_err(|err| AppError::Port(format!("grabbing '{node}': {err}")))?;
            devices.push((node.clone(), device));
        }

        let (sender, receiver) = std::sync::mpsc::channel::<Vec<InputEvent>>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&shutdown);
        let join = std::thread::Builder::new()
            .name("evdev-reader".into())
            .spawn(move || reader_loop(devices, sender, flag))
            .map_err(|err| AppError::Port(format!("starting reader: {err}")))?;

        self.receiver = Some(receiver);
        self.shutdown = Some(shutdown);
        self.join = Some(join);
        self.nodes = nodes.to_vec();
        Ok(())
    }

    fn release(&mut self) -> Result<(), AppError> {
        if let (Some(flag), Some(join), Some(receiver)) =
            (self.shutdown.take(), self.join.take(), self.receiver.take())
        {
            flag.store(true, Ordering::Relaxed);
            drop(receiver);
            let _ = join.join();
        }
        self.nodes.clear();
        Ok(())
    }

    fn read_events(&mut self) -> Result<Vec<InputEvent>, AppError> {
        let Some(receiver) = self.receiver.as_ref() else {
            return Err(AppError::InvalidState("source not grabbed".into()));
        };
        match receiver.recv_timeout(Duration::from_millis(READ_TIMEOUT_MS)) {
            Ok(first_report) => {
                let mut events = first_report;
                while let Ok(report) = receiver.try_recv() {
                    events.extend(report);
                }
                Ok(events)
            }
            Err(RecvTimeoutError::Timeout) => Ok(Vec::new()),
            Err(RecvTimeoutError::Disconnected) => {
                Err(AppError::SourceLost("evdev reader stopped".into()))
            }
        }
    }

    fn grabbed(&self) -> &[NodeId] {
        &self.nodes
    }
}

impl Drop for EvdevSource {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Whether `revents` mark the reader dead: `POLLERR` or `POLLHUP`
/// mean the kernel dropped the device (USB removal), with or without a
/// readable `POLLIN` — reading stays signaled by `POLLIN` alone.
fn reader_dead(revents: PollFlags) -> bool {
    revents.intersects(PollFlags::POLLERR | PollFlags::POLLHUP)
}

fn reader_loop(
    mut devices: Vec<(NodeId, evdev::Device)>,
    sender: std::sync::mpsc::Sender<Vec<InputEvent>>,
    shutdown: Arc<AtomicBool>,
) {
    'reader: while !shutdown.load(Ordering::Relaxed) {
        let ready = {
            let mut fds: Vec<PollFd> = devices
                .iter()
                .map(|(_, device)| PollFd::new(device.as_fd(), PollFlags::POLLIN))
                .collect();
            match poll(&mut fds, POLL_TIMEOUT_MS) {
                Ok(_) => {
                    // The poll interest is POLLIN only, so revents is
                    // the sole place the kernel reports a dead fd;
                    // exit so the channel closes and the app sees the
                    // source as lost.
                    if fds.iter().any(|fd| fd.revents().is_some_and(reader_dead)) {
                        break 'reader;
                    }
                    (0..devices.len())
                        .filter(|&index| {
                            fds[index]
                                .revents()
                                .is_some_and(|revents| revents.contains(PollFlags::POLLIN))
                        })
                        .collect::<Vec<usize>>()
                }
                Err(_) => break,
            }
        };
        for index in ready {
            let (node, device) = &mut devices[index];
            // A failed read (ENODEV after removal) is reader death
            // too: exit instead of silently skipping the device.
            let Ok(events) = device.fetch_events() else {
                break 'reader;
            };
            let reports = group_reports(
                node,
                events
                    .into_iter()
                    .map(|event| (event.event_type().0, event.code(), event.value())),
            );
            for report in reports {
                if sender.send(report).is_err() {
                    return;
                }
            }
        }
    }
    for (_, mut device) in devices {
        let _ = device.ungrab();
    }
}

/// Splits a fetched event list into whole kernel reports: every group
/// ends with `SYN_REPORT`. SYN and MSC are implicit on injection, so
/// they are dropped here.
///
/// The report is the atomic unit the kernel delivers (the button-11
/// chord of the Trinity arrives as one report), which the translator
/// relies on to swallow firmware companion codes.
fn group_reports(
    node: &NodeId,
    events: impl IntoIterator<Item = (u16, u16, i32)>,
) -> Vec<Vec<InputEvent>> {
    let mut reports: Vec<Vec<InputEvent>> = Vec::new();
    let mut current: Vec<InputEvent> = Vec::new();
    for (event_type, code, value) in events {
        match event_type {
            EV_SYN => {
                if !current.is_empty() {
                    reports.push(std::mem::take(&mut current));
                }
            }
            EV_MSC => {}
            _ => current.push(InputEvent {
                node: node.clone(),
                event_type,
                code,
                value,
            }),
        }
    }
    // Defensive: a truncated read without its trailing SYN stays usable.
    if !current.is_empty() {
        reports.push(current);
    }
    reports
}

#[cfg(test)]
mod tests {
    use super::*;
    use trinity_app::event::EV_KEY;

    #[test]
    fn resolve_node_uses_by_id_dir() {
        let node = NodeId::new("usb-Razer-event-kbd").unwrap();
        assert_eq!(
            resolve_node(&node),
            Path::new("/dev/input/by-id/usb-Razer-event-kbd")
        );
    }

    #[test]
    fn groups_events_by_syn_report() {
        // Shape of the real button-11 chord: shift+grave pressed and
        // released in one report each, then an isolated key press.
        let node = NodeId::new("usb-Razer-event-kbd").unwrap();
        let reports = group_reports(
            &node,
            [
                (EV_KEY, 42, 1),
                (EV_KEY, 41, 1),
                (EV_SYN, 0, 0),
                (EV_MSC, 4, 786_485),
                (EV_KEY, 42, 0),
                (EV_KEY, 41, 0),
                (EV_SYN, 0, 0),
                (EV_KEY, 13, 1),
            ],
        );
        assert_eq!(
            reports,
            vec![
                vec![
                    InputEvent::key(node.clone(), 42, 1),
                    InputEvent::key(node.clone(), 41, 1),
                ],
                vec![
                    InputEvent::key(node.clone(), 42, 0),
                    InputEvent::key(node.clone(), 41, 0),
                ],
                vec![InputEvent::key(node.clone(), 13, 1)],
            ]
        );
    }

    #[test]
    fn pollin_alone_keeps_the_reader_alive() {
        assert!(!reader_dead(PollFlags::POLLIN));
        assert!(!reader_dead(PollFlags::empty()));
    }

    #[test]
    fn hangup_kills_the_reader_even_with_pollin() {
        assert!(reader_dead(PollFlags::POLLHUP));
        assert!(reader_dead(PollFlags::POLLIN | PollFlags::POLLHUP));
    }

    #[test]
    fn error_kills_the_reader_even_with_pollin() {
        assert!(reader_dead(PollFlags::POLLERR));
        assert!(reader_dead(PollFlags::POLLIN | PollFlags::POLLERR));
    }

    #[test]
    #[ignore = "requires node access (input group)"]
    fn trinity_nodes_expose_caps() {
        let node = NodeId::new("usb-Razer_Razer_Naga_Trinity_00000000001A-event-mouse").unwrap();
        let caps = node_caps(&node).unwrap();
        assert!(caps.keys().contains(&272));
        assert!(caps.rels().contains(&0));
    }

    #[test]
    #[ignore = "requires node access (input group)"]
    fn grab_release_roundtrip() {
        let node = NodeId::new("usb-Razer_Razer_Naga_Trinity_00000000001A-event-mouse").unwrap();
        let mut source = EvdevSource::new();
        source.grab(std::slice::from_ref(&node)).unwrap();
        assert_eq!(source.grabbed(), std::slice::from_ref(&node));
        let _ = source.read_events();
        source.release().unwrap();
        assert!(source.grabbed().is_empty());
    }

    #[test]
    fn read_events_without_grab_is_rejected() {
        let mut source = EvdevSource::new();
        assert!(matches!(
            source.read_events().unwrap_err(),
            AppError::InvalidState(_)
        ));
    }

    #[test]
    fn grab_missing_node_is_a_port_error() {
        let mut source = EvdevSource::new();
        let node = NodeId::new("usb-inexistant-event-kbd").unwrap();
        assert!(matches!(
            source.grab(&[node]).unwrap_err(),
            AppError::Port(_)
        ));
    }
}
