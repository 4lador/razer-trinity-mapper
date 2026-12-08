use std::collections::{HashMap, HashSet};

use trinity_core::key::KeyCode;
use trinity_core::node::NodeId;
use trinity_core::translation::TranslationTable;

use crate::event::{Action, EV_KEY, InputEvent, KEY_PRESS, KEY_RELEASE};

/// Stateful event translator.
///
/// Forwards everything as-is, except calibrated and mapped codes, which are
/// translated to key combinations. Injected codes are reference-counted:
/// two buttons holding the same key or modifier inject it once and release
/// it only when the last holder releases.
///
/// Firmware chords: some Trinity buttons emit several codes per press
/// in a single kernel report (button 11 sends `Shift`+`` ² ``). The
/// first mapped press of a batch owns the whole batch on its node;
/// the other key presses are companion codes, swallowed and tracked
/// as ghosts so their releases are swallowed too.
pub struct Translator {
    table: TranslationTable,
    held: HashMap<(NodeId, u16), Vec<KeyCode>>,
    down: HashMap<KeyCode, u32>,
    ghost: HashSet<(NodeId, u16)>,
}

impl Translator {
    pub fn new(table: TranslationTable) -> Self {
        Self {
            table,
            held: HashMap::new(),
            down: HashMap::new(),
            ghost: HashSet::new(),
        }
    }

    pub fn table(&self) -> &TranslationTable {
        &self.table
    }

    /// Replaces the table and releases everything held.
    pub fn set_table(&mut self, table: TranslationTable) -> Vec<Action> {
        let cleanup = self.release_all();
        self.table = table;
        cleanup
    }

    pub fn translate(&mut self, event: &InputEvent) -> Vec<Action> {
        if event.event_type != EV_KEY {
            return vec![forwarded(event)];
        }
        let Self {
            table, held, down, ..
        } = self;
        let Some((_, combination)) = table.lookup(&event.node, event.code) else {
            return vec![forwarded(event)];
        };
        match event.value {
            KEY_PRESS => {
                let sequence = combination.press_sequence();
                let mut actions = Vec::with_capacity(sequence.len());
                let mut pressed = Vec::with_capacity(sequence.len());
                for key in sequence {
                    let count = down.entry(key).or_insert(0);
                    *count += 1;
                    if *count == 1 {
                        actions.push(Action::Key { key, pressed: true });
                    }
                    pressed.push(key);
                }
                held.insert((event.node.clone(), event.code), pressed);
                actions
            }
            KEY_RELEASE => {
                let Some(pressed) = held.remove(&(event.node.clone(), event.code)) else {
                    return Vec::new();
                };
                let mut actions = Vec::with_capacity(pressed.len());
                for key in pressed.into_iter().rev() {
                    if let Some(count) = down.get_mut(&key) {
                        *count -= 1;
                        if *count == 0 {
                            down.remove(&key);
                            actions.push(Action::Key {
                                key,
                                pressed: false,
                            });
                        }
                    }
                }
                actions
            }
            _ => Vec::new(),
        }
    }

    /// Releases all injected keys still held.
    pub fn release_all(&mut self) -> Vec<Action> {
        let mut keys: Vec<KeyCode> = self.down.keys().copied().collect();
        keys.sort_unstable();
        let actions = keys
            .into_iter()
            .map(|key| Action::Key {
                key,
                pressed: false,
            })
            .collect();
        self.down.clear();
        self.held.clear();
        self.ghost.clear();
        actions
    }

    /// Translates a read batch (one or more whole kernel reports).
    ///
    /// Per node, the first mapped key press owns the batch: every
    /// other key press on that node — before or after the owner — is
    /// a firmware companion code and is swallowed, its release too
    /// through the ghost set. Nodes without a mapped press keep the
    /// raw passthrough.
    pub fn translate_batch(&mut self, events: &[InputEvent]) -> Vec<Action> {
        let mut owner: HashMap<&NodeId, usize> = HashMap::new();
        for (index, event) in events.iter().enumerate() {
            let code = (event.node.clone(), event.code);
            if event.is_key_press()
                && !self.ghost.contains(&code)
                && self.table.lookup(&event.node, event.code).is_some()
            {
                owner.entry(&event.node).or_insert(index);
            }
        }
        let mut actions = Vec::new();
        for (index, event) in events.iter().enumerate() {
            if !event.is_key() {
                actions.push(forwarded(event));
                continue;
            }
            let ghost_code = (event.node.clone(), event.code);
            let node_owner = owner.get(&event.node);
            let is_owner = node_owner == Some(&index);
            match event.value {
                KEY_PRESS => {
                    // A press passes through when it is the batch owner,
                    // or when neither an owner nor an active ghost makes
                    // it a companion; otherwise it is swallowed.
                    let passes_through =
                        is_owner || (node_owner.is_none() && !self.ghost.contains(&ghost_code));
                    if passes_through {
                        actions.extend(self.translate(event));
                    } else {
                        self.ghost.insert(ghost_code);
                    }
                }
                KEY_RELEASE => {
                    if self.ghost.remove(&ghost_code) {
                        continue;
                    }
                    actions.extend(self.translate(event));
                }
                _ => {
                    if self.ghost.contains(&ghost_code) {
                        continue;
                    }
                    actions.extend(self.translate(event));
                }
            }
        }
        actions
    }

    /// Number of source codes whose combination is still held.
    pub fn held_count(&self) -> usize {
        self.held.len()
    }
}

fn forwarded(event: &InputEvent) -> Action {
    Action::Forward {
        event_type: event.event_type,
        code: event.code,
        value: event.value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{EV_REL, KEY_REPEAT};
    use crate::testkit::{full_calibration, node, profile_fixture};

    use trinity_core::key::KeyCode;
    use trinity_core::modifier::Modifier;

    fn translator(mappings: &[(u8, Vec<Modifier>, KeyCode)]) -> Translator {
        Translator::new(
            TranslationTable::build(&full_calibration(), &profile_fixture(mappings)).unwrap(),
        )
    }

    fn ctrl(number: u8, key: KeyCode) -> (u8, Vec<Modifier>, KeyCode) {
        (number, vec![Modifier::LeftCtrl], key)
    }

    #[test]
    fn forwards_non_key_events() {
        let mut translator = translator(&[]);
        let event = InputEvent {
            node: node(),
            event_type: EV_REL,
            code: 0,
            value: 7,
        };
        assert_eq!(
            translator.translate(&event),
            vec![Action::Forward {
                event_type: EV_REL,
                code: 0,
                value: 7
            }]
        );
    }

    #[test]
    fn forwards_unmapped_keys() {
        let mut translator = translator(&[ctrl(1, KeyCode::KEY_1)]);
        let event = InputEvent::key(node(), 42, KEY_PRESS);
        assert_eq!(
            translator.translate(&event),
            vec![Action::Forward {
                event_type: EV_KEY,
                code: 42,
                value: KEY_PRESS
            }]
        );
    }

    #[test]
    fn press_emits_modifiers_then_key() {
        let mut translator = translator(&[ctrl(1, KeyCode::KEY_1)]);
        let event = InputEvent::key(node(), 101, KEY_PRESS);
        assert_eq!(
            translator.translate(&event),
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
        assert_eq!(translator.held_count(), 1);
    }

    #[test]
    fn release_emits_key_then_modifiers_in_reverse() {
        let mut translator = translator(&[ctrl(1, KeyCode::KEY_1)]);
        translator.translate(&InputEvent::key(node(), 101, KEY_PRESS));
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_RELEASE)),
            vec![
                Action::Key {
                    key: KeyCode::KEY_1,
                    pressed: false
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTCTRL,
                    pressed: false
                },
            ]
        );
        assert_eq!(translator.held_count(), 0);
    }

    #[test]
    fn auto_repeat_is_swallowed() {
        let mut translator = translator(&[ctrl(1, KeyCode::KEY_1)]);
        translator.translate(&InputEvent::key(node(), 101, KEY_PRESS));
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_REPEAT)),
            Vec::<Action>::new()
        );
    }

    #[test]
    fn release_without_press_is_ignored() {
        let mut translator = translator(&[ctrl(1, KeyCode::KEY_1)]);
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_RELEASE)),
            Vec::<Action>::new()
        );
    }

    #[test]
    fn shared_modifier_is_injected_once_and_released_by_last_holder() {
        let mut translator = translator(&[ctrl(1, KeyCode::KEY_A), ctrl(2, KeyCode::KEY_B)]);
        translator.translate(&InputEvent::key(node(), 101, KEY_PRESS));
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 102, KEY_PRESS)),
            vec![Action::Key {
                key: KeyCode::KEY_B,
                pressed: true
            }]
        );
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_RELEASE)),
            vec![Action::Key {
                key: KeyCode::KEY_A,
                pressed: false
            }]
        );
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 102, KEY_RELEASE)),
            vec![
                Action::Key {
                    key: KeyCode::KEY_B,
                    pressed: false
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTCTRL,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn shared_plain_key_is_refcounted() {
        let mappings = vec![
            (1u8, Vec::new(), KeyCode::KEY_A),
            (2u8, Vec::new(), KeyCode::KEY_A),
        ];
        let mut translator = translator(&mappings);
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_PRESS)),
            vec![Action::Key {
                key: KeyCode::KEY_A,
                pressed: true
            }]
        );
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 102, KEY_PRESS)),
            Vec::<Action>::new()
        );
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_RELEASE)),
            Vec::<Action>::new()
        );
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 102, KEY_RELEASE)),
            vec![Action::Key {
                key: KeyCode::KEY_A,
                pressed: false
            }]
        );
    }

    #[test]
    fn set_table_releases_every_held_key() {
        let mut translator = translator(&[ctrl(1, KeyCode::KEY_1)]);
        translator.translate(&InputEvent::key(node(), 101, KEY_PRESS));
        let cleanup = translator.set_table(TranslationTable::default());
        assert_eq!(
            cleanup,
            vec![
                Action::Key {
                    key: KeyCode::KEY_1,
                    pressed: false
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTCTRL,
                    pressed: false
                },
            ]
        );
        assert_eq!(translator.held_count(), 0);
        assert!(translator.table().is_empty());
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_PRESS)),
            vec![Action::Forward {
                event_type: EV_KEY,
                code: 101,
                value: KEY_PRESS
            }]
        );
    }

    #[test]
    fn canonical_modifier_order_is_applied() {
        let mappings = vec![(
            1u8,
            vec![Modifier::LeftShift, Modifier::LeftCtrl, Modifier::LeftAlt],
            KeyCode::KEY_X,
        )];
        let mut translator = translator(&mappings);
        assert_eq!(
            translator.translate(&InputEvent::key(node(), 101, KEY_PRESS)),
            vec![
                Action::Key {
                    key: KeyCode::KEY_LEFTCTRL,
                    pressed: true
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTSHIFT,
                    pressed: true
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTALT,
                    pressed: true
                },
                Action::Key {
                    key: KeyCode::KEY_X,
                    pressed: true
                },
            ]
        );
    }

    #[test]
    fn companion_after_owner_is_swallowed() {
        // Real button-11 chord shape: the mapped code is followed by a
        // companion code in the same report.
        let mut translator = translator(&[(11, Vec::new(), KeyCode::KEY_P)]);
        let actions = translator.translate_batch(&[
            InputEvent::key(node(), 111, KEY_PRESS),
            InputEvent::key(node(), 110, KEY_PRESS),
        ]);
        assert_eq!(
            actions,
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: true
            }]
        );
        let actions = translator.translate_batch(&[
            InputEvent::key(node(), 111, KEY_RELEASE),
            InputEvent::key(node(), 110, KEY_RELEASE),
        ]);
        assert_eq!(
            actions,
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: false
            }]
        );
    }

    #[test]
    fn companion_before_owner_is_swallowed() {
        let mut translator = translator(&[(11, Vec::new(), KeyCode::KEY_P)]);
        let actions = translator.translate_batch(&[
            InputEvent::key(node(), 110, KEY_PRESS),
            InputEvent::key(node(), 111, KEY_PRESS),
        ]);
        assert_eq!(
            actions,
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: true
            }]
        );
    }

    #[test]
    fn companion_release_in_separate_batch_is_swallowed() {
        let mut translator = translator(&[(11, Vec::new(), KeyCode::KEY_P)]);
        translator.translate_batch(&[
            InputEvent::key(node(), 111, KEY_PRESS),
            InputEvent::key(node(), 110, KEY_PRESS),
        ]);
        assert!(
            translator
                .translate_batch(&[InputEvent::key(node(), 110, KEY_RELEASE)])
                .is_empty()
        );
        assert_eq!(
            translator.translate_batch(&[InputEvent::key(node(), 111, KEY_RELEASE)]),
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: false
            }]
        );
    }

    #[test]
    fn unmapped_chord_without_mapped_owner_is_forwarded() {
        // Buttons 10/11 unmapped: the raw firmware passthrough stands.
        let mut translator = translator(&[]);
        assert_eq!(
            translator.translate_batch(&[
                InputEvent::key(node(), 110, KEY_PRESS),
                InputEvent::key(node(), 111, KEY_PRESS),
            ]),
            vec![
                Action::Forward {
                    event_type: EV_KEY,
                    code: 110,
                    value: KEY_PRESS
                },
                Action::Forward {
                    event_type: EV_KEY,
                    code: 111,
                    value: KEY_PRESS
                },
            ]
        );
    }

    #[test]
    fn ghost_repeat_is_swallowed() {
        let mut translator = translator(&[(11, Vec::new(), KeyCode::KEY_P)]);
        translator.translate_batch(&[
            InputEvent::key(node(), 111, KEY_PRESS),
            InputEvent::key(node(), 110, KEY_PRESS),
        ]);
        assert!(
            translator
                .translate_batch(&[InputEvent::key(node(), 110, KEY_REPEAT)])
                .is_empty()
        );
    }

    #[test]
    fn set_table_clears_ghost_codes() {
        let mut translator = translator(&[(11, Vec::new(), KeyCode::KEY_P)]);
        translator.translate_batch(&[
            InputEvent::key(node(), 111, KEY_PRESS),
            InputEvent::key(node(), 110, KEY_PRESS),
        ]);
        translator.set_table(TranslationTable::default());
        assert_eq!(
            translator.translate_batch(&[InputEvent::key(node(), 110, KEY_PRESS)]),
            vec![Action::Forward {
                event_type: EV_KEY,
                code: 110,
                value: KEY_PRESS
            }]
        );
    }

    #[test]
    fn second_mapped_press_of_a_batch_is_swallowed() {
        // Two mapped buttons land in one read window: the batch owner
        // wins, the other press is a companion by construction.
        let mappings = vec![
            (11u8, Vec::new(), KeyCode::KEY_P),
            (12u8, Vec::new(), KeyCode::KEY_M),
        ];
        let mut translator = translator(&mappings);
        let actions = translator.translate_batch(&[
            InputEvent::key(node(), 111, KEY_PRESS),
            InputEvent::key(node(), 112, KEY_PRESS),
        ]);
        assert_eq!(
            actions,
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: true
            }]
        );
        let actions = translator.translate_batch(&[
            InputEvent::key(node(), 112, KEY_RELEASE),
            InputEvent::key(node(), 111, KEY_RELEASE),
        ]);
        assert_eq!(
            actions,
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: false
            }]
        );
    }

    #[test]
    fn ghost_mapped_code_does_not_become_owner() {
        // Buttons 10 and 11 both mapped: pressing 11 must not fire the
        // 10 mapping through its chord companion; a physical press of
        // 10 while 11 is held is lost (documented compromise).
        let mappings = vec![
            (10u8, Vec::new(), KeyCode::KEY_Q),
            (11u8, Vec::new(), KeyCode::KEY_P),
        ];
        let mut translator = translator(&mappings);
        let actions = translator.translate_batch(&[
            InputEvent::key(node(), 111, KEY_PRESS),
            InputEvent::key(node(), 110, KEY_PRESS),
        ]);
        assert_eq!(
            actions,
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: true
            }]
        );
        assert!(
            translator
                .translate_batch(&[InputEvent::key(node(), 110, KEY_PRESS)])
                .is_empty()
        );
        assert!(
            translator
                .translate_batch(&[InputEvent::key(node(), 110, KEY_RELEASE)])
                .is_empty()
        );
        assert_eq!(
            translator.translate_batch(&[InputEvent::key(node(), 111, KEY_RELEASE)]),
            vec![Action::Key {
                key: KeyCode::KEY_P,
                pressed: false
            }]
        );
    }

    #[test]
    fn ctrl_alt_combo_survives_the_batch_path() {
        // Lock-in for CTRL+ALT+A style mappings through translate_batch.
        let mut translator = translator(&[(
            5u8,
            vec![Modifier::LeftCtrl, Modifier::LeftAlt],
            KeyCode::KEY_A,
        )]);
        assert_eq!(
            translator.translate_batch(&[InputEvent::key(node(), 105, KEY_PRESS)]),
            vec![
                Action::Key {
                    key: KeyCode::KEY_LEFTCTRL,
                    pressed: true
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTALT,
                    pressed: true
                },
                Action::Key {
                    key: KeyCode::KEY_A,
                    pressed: true
                },
            ]
        );
        assert_eq!(
            translator.translate_batch(&[InputEvent::key(node(), 105, KEY_RELEASE)]),
            vec![
                Action::Key {
                    key: KeyCode::KEY_A,
                    pressed: false
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTALT,
                    pressed: false
                },
                Action::Key {
                    key: KeyCode::KEY_LEFTCTRL,
                    pressed: false
                },
            ]
        );
    }
}
