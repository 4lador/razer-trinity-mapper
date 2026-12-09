//! Hotplug recovery: re-grab the event source after the device
//! disappears (unplug, suspend/resume), without losing the remembered
//! state.
//!
//! The daemon's engine loop drives the cadence: on a source-lost error
//! it stops the engine, then repeatedly calls
//! [`RecoveryUseCase::attempt_regrab`] — sleeping [`regrab_delay`]
//! between attempts — until the locator finds the nodes again and the
//! engine restarts with translation re-armed.

use std::time::Duration;

use trinity_core::node::NodeId;

use crate::engine::Engine;
use crate::error::AppError;
use crate::ports::{Caps, DeviceLocator, InputEventSource, OutputEventSink};

/// Backoff delays between re-grab attempts: 500 ms, 1 s, 2 s, then the
/// 5 s cap repeats until the device comes back.
pub const REGRAB_DELAYS: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// Delay to wait before re-grab attempt number `attempt` (0-based).
/// The sequence backs off, then stays at the last (capped) delay.
pub fn regrab_delay(attempt: usize) -> Duration {
    REGRAB_DELAYS[attempt.min(REGRAB_DELAYS.len() - 1)]
}

/// Outcome of one re-grab attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegrabOutcome {
    /// Device found: the engine restarted and translation is re-armed.
    Regrabbed,
    /// Device still absent: retry after the next backoff delay.
    DeviceAbsent,
}

/// Re-grab use case behind the existing ports: a [`DeviceLocator`]
/// finds the nodes, a caps provider describes the mirror to create
/// (device capabilities are adapter knowledge, injected by the
/// composition root).
pub struct RecoveryUseCase<L, C> {
    locator: L,
    caps_for: C,
}

impl<L, C> RecoveryUseCase<L, C>
where
    L: DeviceLocator,
    C: Fn(&[NodeId]) -> Result<Caps, AppError>,
{
    pub fn new(locator: L, caps_for: C) -> Self {
        Self { locator, caps_for }
    }

    /// One re-grab attempt. Nothing is touched before the whole
    /// sequence can succeed: when the device is absent or the grab
    /// fails, the engine keeps its remembered calibration and profile
    /// for the next attempt.
    ///
    /// `suspended` preserves the user's active/passthrough choice
    /// across the re-grab: a suspended engine comes back suspended.
    pub fn attempt_regrab<S: InputEventSource, O: OutputEventSink>(
        &self,
        engine: &mut Engine<S, O>,
        suspended: bool,
    ) -> Result<RegrabOutcome, AppError> {
        let nodes = self.locator.locate()?;
        if nodes.is_empty() {
            return Ok(RegrabOutcome::DeviceAbsent);
        }
        let caps = (self.caps_for)(&nodes)?;
        // A previous attempt may have stopped after a successful start
        // (re-arm failure): skip start instead of failing forever on
        // "engine already active".
        if !engine.is_active() {
            engine.start(&nodes, &caps)?;
        }
        // Re-arm from the engine's remembered calibration and profile.
        if suspended {
            engine.suspend_translation()?;
        } else {
            engine.resume_translation()?;
        }
        Ok(RegrabOutcome::Regrabbed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::MIRROR_DEVICE_NAME;
    use crate::event::{Action, InputEvent, KEY_PRESS};
    use crate::testing::{FakeSink, FakeSource};
    use crate::testkit::{full_calibration, node, profile_fixture};

    use std::cell::Cell;

    use trinity_core::key::KeyCode;
    use trinity_core::modifier::Modifier;

    fn caps_stub(_: &[NodeId]) -> Result<Caps, AppError> {
        Ok(Caps::new())
    }

    fn caps_unavailable(_: &[NodeId]) -> Result<Caps, AppError> {
        Err(AppError::Port("caps unavailable".into()))
    }

    fn ctrl_1() -> (u8, Vec<Modifier>, KeyCode) {
        (1, vec![Modifier::LeftCtrl], KeyCode::KEY_1)
    }

    /// Locator simulating the unplug/replug sequence: the device is
    /// switchable between attempts.
    struct SwitchingLocator {
        present: Cell<bool>,
    }

    impl SwitchingLocator {
        fn absent() -> Self {
            Self {
                present: Cell::new(false),
            }
        }
    }

    impl DeviceLocator for SwitchingLocator {
        fn locate(&self) -> Result<Vec<NodeId>, AppError> {
            if self.present.get() {
                Ok(vec![node()])
            } else {
                Ok(vec![])
            }
        }
    }

    /// Engine started, armed with the fixture calibration and profile.
    fn started_engine() -> Engine<FakeSource, FakeSink> {
        let mut engine = Engine::new(FakeSource::new(), FakeSink::new());
        engine.start(&[node()], &Caps::new()).unwrap();
        engine.set_calibration(full_calibration()).unwrap();
        engine.set_profile(profile_fixture(&[ctrl_1()])).unwrap();
        engine
    }

    #[test]
    fn regrab_delay_backs_off_then_caps() {
        let expected = [
            Duration::from_millis(500),
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_secs(5),
        ];
        for (attempt, delay) in expected.iter().enumerate() {
            assert_eq!(&regrab_delay(attempt), delay, "attempt {attempt}");
        }
    }

    #[test]
    fn device_absent_touches_nothing() {
        let mut engine = started_engine();
        engine.source.disconnect();
        engine.stop().unwrap();
        let recovery = RecoveryUseCase::new(SwitchingLocator::absent(), caps_stub);

        assert_eq!(
            recovery.attempt_regrab(&mut engine, false),
            Ok(RegrabOutcome::DeviceAbsent)
        );
        assert!(!engine.is_active());
        assert_eq!(
            engine.active_profile().map(|profile| profile.name()),
            Some("fixture")
        );
    }

    #[test]
    fn regrab_restarts_and_rearms_translation() {
        // The device vanishes: the engine loop would stop the engine
        // and enter the re-grab backoff.
        let mut engine = started_engine();
        engine.source.disconnect();
        let lost = engine.run_once().unwrap_err();
        assert!(matches!(lost, AppError::SourceLost(_)));
        engine.stop().unwrap();

        let locator = SwitchingLocator::absent();
        let recovery = RecoveryUseCase::new(&locator, caps_stub);
        assert_eq!(
            recovery.attempt_regrab(&mut engine, false),
            Ok(RegrabOutcome::DeviceAbsent)
        );
        assert!(!engine.is_active());

        // The device comes back: profile and calibration survive, and
        // translation is re-armed on the fresh grab.
        engine.source.reconnect();
        locator.present.set(true);
        assert_eq!(
            recovery.attempt_regrab(&mut engine, false),
            Ok(RegrabOutcome::Regrabbed)
        );
        assert_eq!(engine.grabbed_nodes(), &[node()]);
        assert_eq!(
            engine.active_profile().map(|profile| profile.name()),
            Some("fixture")
        );

        engine
            .source
            .push_batch(vec![InputEvent::key(node(), 101, KEY_PRESS)]);
        engine.run_once().unwrap();
        let sink = &engine.sink;
        assert_eq!(
            sink.emitted(),
            vec![
                Action::Key {
                    key: KeyCode::KEY_LEFTCTRL,
                    pressed: true
                },
                Action::Key {
                    key: KeyCode::KEY_1,
                    pressed: true
                },
            ]
        );
    }

    #[test]
    fn suspended_engine_stays_passthrough_after_regrab() {
        let mut engine = started_engine();
        engine.suspend_translation().unwrap();
        engine.source.disconnect();
        let _ = engine.run_once();
        engine.stop().unwrap();

        engine.source.reconnect();
        let locator = SwitchingLocator {
            present: Cell::new(true),
        };
        let recovery = RecoveryUseCase::new(&locator, caps_stub);
        assert_eq!(
            recovery.attempt_regrab(&mut engine, true),
            Ok(RegrabOutcome::Regrabbed)
        );

        engine
            .source
            .push_batch(vec![InputEvent::key(node(), 101, KEY_PRESS)]);
        engine.run_once().unwrap();
        let sink = &engine.sink;
        assert_eq!(
            sink.emitted(),
            vec![Action::Forward {
                event_type: crate::event::EV_KEY,
                code: 101,
                value: KEY_PRESS
            }]
        );
    }

    #[test]
    fn failed_regrab_keeps_remembered_state() {
        // The locator finds nodes but the grab fails (device not ready):
        // nothing is erased, the engine stays inactive and retryable.
        let mut engine = started_engine();
        engine.source.disconnect();
        engine.stop().unwrap();
        let locator = SwitchingLocator {
            present: Cell::new(true),
        };
        let recovery = RecoveryUseCase::new(&locator, caps_stub);

        assert!(recovery.attempt_regrab(&mut engine, false).is_err());
        assert!(!engine.is_active());
        assert!(engine.sink.device().is_none());
        assert_eq!(
            engine.active_profile().map(|profile| profile.name()),
            Some("fixture")
        );
    }

    #[test]
    fn caps_failure_reports_error_without_starting() {
        let mut engine = started_engine();
        engine.stop().unwrap();
        let locator = SwitchingLocator {
            present: Cell::new(true),
        };
        let recovery = RecoveryUseCase::new(&locator, caps_unavailable);

        assert!(matches!(
            recovery.attempt_regrab(&mut engine, false),
            Err(AppError::Port(_))
        ));
        assert!(!engine.is_active());
    }

    #[test]
    fn attempt_on_active_engine_skips_start() {
        // A previous attempt may have stopped between start and re-arm:
        // the next attempt re-arms the running engine instead of
        // failing forever on "engine already active".
        let mut engine = started_engine();
        let locator = SwitchingLocator {
            present: Cell::new(true),
        };
        let recovery = RecoveryUseCase::new(&locator, caps_stub);

        assert_eq!(
            recovery.attempt_regrab(&mut engine, false),
            Ok(RegrabOutcome::Regrabbed)
        );
        assert_eq!(engine.grabbed_nodes(), &[node()]);
        assert_eq!(engine.sink.device(), Some(MIRROR_DEVICE_NAME));
    }
}
