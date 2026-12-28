//! Stateful trigger resolution for chords, tap-hold, and deferred single-key bindings.
//!
//! The resolver is a pure state machine driven by logical milliseconds. The daemon feeds it
//! physical samples and wakes it at [`TriggerResolver::next_deadline_ms`]; tests drive the same
//! interface with exact timestamps. Ordinary keys not participating in a chord fire immediately.
use std::collections::BTreeMap;

use crate::config::{Binding, ProfileFile, TriggerData, TriggerKey, TriggerTarget};
use crate::trigger::{
    InputSample, TRIGGER_EXTRA_BUTTON, TRIGGER_KEYBOARD, TRIGGER_MOUSE_BUTTON, TRIGGER_MOUSE_TILT,
    TRIGGER_MOUSE_WHEEL,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct KeyId {
    page: u8,
    hid_code: u16,
}

fn key_id(key: &TriggerKey) -> KeyId {
    KeyId {
        page: key.page,
        hid_code: key.hid_code,
    }
}

fn sample_key_id(sample: &InputSample) -> Option<KeyId> {
    match sample.trigger_type {
        TRIGGER_KEYBOARD | TRIGGER_MOUSE_BUTTON | TRIGGER_EXTRA_BUTTON => Some(KeyId {
            page: sample.page,
            hid_code: sample.hid_code,
        }),
        _ => None,
    }
}

fn key_matches_sample(key: &TriggerKey, sample: &InputSample) -> bool {
    if key.page != sample.page || key.hid_code != sample.hid_code {
        return false;
    }
    let kind_ok = match key.trigger_type {
        TRIGGER_KEYBOARD => sample.trigger_type == TRIGGER_KEYBOARD,
        TRIGGER_MOUSE_BUTTON => {
            sample.trigger_type == TRIGGER_MOUSE_BUTTON
                || sample.trigger_type == TRIGGER_EXTRA_BUTTON
        }
        TRIGGER_MOUSE_WHEEL => sample.trigger_type == TRIGGER_MOUSE_WHEEL,
        TRIGGER_MOUSE_TILT => sample.trigger_type == TRIGGER_MOUSE_TILT,
        other => sample.trigger_type == other,
    };
    if !kind_ok {
        return false;
    }
    if key.trigger_type == TRIGGER_MOUSE_WHEEL || key.trigger_type == TRIGGER_MOUSE_TILT {
        return key.direction == sample.direction;
    }
    true
}

/// One binding compiled into the active trigger plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedBinding {
    pub index: usize,
    pub gate_key: String,
    pub trigger: TriggerData,
}

#[derive(Debug, Clone)]
struct PlainEntry {
    binding_index: usize,
    key: TriggerKey,
}

#[derive(Debug, Clone)]
struct ChordEntry {
    binding_index: usize,
    keys: Vec<KeyId>,
    timeout_ms: u32,
}

#[derive(Debug, Clone)]
struct TapEntry {
    binding_index: usize,
    tapping_term_ms: u32,
    tap: TriggerTarget,
    hold: TriggerTarget,
}

/// Active profile bindings compiled for trigger resolution.
#[derive(Debug, Clone)]
pub struct TriggerPlan {
    bindings: Vec<PlannedBinding>,
    debounce_ms: u64,
    plain: Vec<PlainEntry>,
    chords: Vec<ChordEntry>,
    taps: Vec<TapEntry>,
    tap_by_key: BTreeMap<KeyId, usize>,
}

impl TriggerPlan {
    pub fn from_profile(profile: Option<&ProfileFile>, debounce_ms: u64) -> Self {
        let bindings: &[Binding] = profile.map(|p| p.bindings.as_slice()).unwrap_or(&[]);
        Self::from_bindings(bindings, debounce_ms)
    }

    pub fn from_bindings(bindings: &[Binding], debounce_ms: u64) -> Self {
        let mut plan = Self {
            bindings: Vec::with_capacity(bindings.len()),
            debounce_ms,
            plain: Vec::new(),
            chords: Vec::new(),
            taps: Vec::new(),
            tap_by_key: BTreeMap::new(),
        };
        for (index, binding) in bindings.iter().enumerate() {
            let gate = crate::config::gate_key(
                binding.id.as_deref(),
                index,
                binding.trigger_data.gate_code(),
            );
            plan.bindings.push(PlannedBinding {
                index,
                gate_key: gate,
                trigger: binding.trigger_data.clone(),
            });
            match &binding.trigger_data {
                TriggerData::Key(key) => plan.plain.push(PlainEntry {
                    binding_index: index,
                    key: *key,
                }),
                TriggerData::Chord(chord) => {
                    let keys = chord.keys.iter().map(key_id).collect();
                    plan.chords.push(ChordEntry {
                        binding_index: index,
                        keys,
                        timeout_ms: chord.timeout_ms,
                    });
                }
                TriggerData::TapHold(tap_hold) => {
                    let id = key_id(&tap_hold.key());
                    let tap_index = plan.taps.len();
                    plan.taps.push(TapEntry {
                        binding_index: index,
                        tapping_term_ms: tap_hold.tapping_term_ms,
                        tap: tap_hold.tap.clone(),
                        hold: tap_hold.hold.clone(),
                    });
                    plan.tap_by_key.entry(id).or_insert(tap_index);
                }
            }
        }
        plan
    }

    pub fn bindings(&self) -> &[PlannedBinding] {
        &self.bindings
    }

    pub fn gate_key(&self, binding_index: usize) -> Option<&str> {
        self.bindings
            .iter()
            .find(|binding| binding.index == binding_index)
            .map(|binding| binding.gate_key.as_str())
    }
}

/// One observable trigger decision. The daemon turns these into macro runs, gate releases, or
/// key target emissions; tests assert on the same values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerAction {
    FireBinding {
        binding_index: usize,
    },
    ReleaseBinding {
        binding_index: usize,
    },
    TapKey {
        binding_index: usize,
        key: TriggerKey,
    },
    HoldKeyDown {
        binding_index: usize,
        key: TriggerKey,
    },
    HoldKeyUp {
        binding_index: usize,
        key: TriggerKey,
    },
    TapMacro {
        binding_index: usize,
        macro_id: String,
    },
    HoldMacroStart {
        binding_index: usize,
        macro_id: String,
    },
    HoldMacroStop {
        binding_index: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SingleState {
    Pending {
        due_ms: u64,
        binding_indices: Vec<usize>,
    },
    Fired {
        binding_indices: Vec<usize>,
    },
    Suppressed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveChord {
    binding_index: usize,
    keys: Vec<KeyId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TapState {
    Idle,
    Pending { pressed_at: u64 },
    Holding { emitted: bool },
}

/// Pure state machine over trigger samples and logical milliseconds.
#[derive(Debug, Clone)]
pub struct TriggerResolver {
    plan: TriggerPlan,
    held: BTreeMap<KeyId, u64>,
    single_states: BTreeMap<KeyId, SingleState>,
    active_chords: Vec<ActiveChord>,
    tap_states: Vec<TapState>,
    last_fire: BTreeMap<usize, u64>,
}

impl TriggerResolver {
    pub fn new(plan: TriggerPlan) -> Self {
        let tap_states = vec![TapState::Idle; plan.taps.len()];
        Self {
            plan,
            held: BTreeMap::new(),
            single_states: BTreeMap::new(),
            active_chords: Vec::new(),
            tap_states,
            last_fire: BTreeMap::new(),
        }
    }

    pub fn plan(&self) -> &TriggerPlan {
        &self.plan
    }

    /// Earliest logical millisecond at which an automatic action becomes due.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        let mut next: Option<u64> = None;
        for (index, state) in self.tap_states.iter().enumerate() {
            if let TapState::Pending { pressed_at } = state {
                let deadline =
                    pressed_at.saturating_add(u64::from(self.plan.taps[index].tapping_term_ms));
                next = Some(next.map_or(deadline, |current| current.min(deadline)));
            }
        }
        for state in self.single_states.values() {
            if let SingleState::Pending { due_ms, .. } = state {
                next = Some(next.map_or(*due_ms, |current| current.min(*due_ms)));
            }
        }
        next
    }

    /// Stop everything without firing pending taps or chords. Returns cleanup actions for
    /// hold targets that were active (key-up or hold-macro stop).
    pub fn reset(&mut self) -> Vec<TriggerAction> {
        let mut actions = Vec::new();
        for index in 0..self.tap_states.len() {
            if matches!(self.tap_states[index], TapState::Holding { emitted: true }) {
                let tap = &self.plan.taps[index];
                match &tap.hold {
                    TriggerTarget::Key(key) => actions.push(TriggerAction::HoldKeyUp {
                        binding_index: tap.binding_index,
                        key: *key,
                    }),
                    TriggerTarget::Macro(_) => actions.push(TriggerAction::HoldMacroStop {
                        binding_index: tap.binding_index,
                    }),
                }
            }
            self.tap_states[index] = TapState::Idle;
        }
        self.held.clear();
        self.single_states.clear();
        self.active_chords.clear();
        self.last_fire.clear();
        actions
    }

    /// Fire timers due at or before `now_ms`.
    pub fn advance(&mut self, now_ms: u64) -> Vec<TriggerAction> {
        let mut actions = Vec::new();
        self.advance_into(now_ms, &mut actions);
        actions
    }

    /// Advance timers to `now_ms`, then resolve one physical sample observed at `now_ms`.
    pub fn handle(&mut self, sample: &InputSample, now_ms: u64) -> Vec<TriggerAction> {
        let mut actions = Vec::new();
        self.advance_into(now_ms, &mut actions);
        if let Some(id) = sample_key_id(sample) {
            if sample.pressed {
                self.press(id, sample, now_ms, &mut actions);
            } else {
                self.release(id, sample, now_ms, &mut actions);
            }
        } else if sample.pressed {
            self.fire_pulse(sample, now_ms, &mut actions);
        } else {
            for index in self.plain_matching(sample) {
                actions.push(TriggerAction::ReleaseBinding {
                    binding_index: index,
                });
            }
        }
        actions
    }

    fn advance_into(&mut self, now_ms: u64, actions: &mut Vec<TriggerAction>) {
        enum Due {
            Tap(usize),
            Single(KeyId),
        }
        let mut due: Vec<(u64, u8, u64, Due)> = Vec::new();
        for (index, state) in self.tap_states.iter().enumerate() {
            if let TapState::Pending { pressed_at } = state {
                let deadline =
                    pressed_at.saturating_add(u64::from(self.plan.taps[index].tapping_term_ms));
                if deadline <= now_ms {
                    due.push((deadline, 0, index as u64, Due::Tap(index)));
                }
            }
        }
        for (id, state) in &self.single_states {
            if let SingleState::Pending { due_ms, .. } = state {
                if *due_ms <= now_ms {
                    let sort_key = (u64::from(id.page) << 16) | u64::from(id.hid_code);
                    due.push((*due_ms, 1, sort_key, Due::Single(*id)));
                }
            }
        }
        due.sort_by_key(|(deadline, order, id, _)| (*deadline, *order, *id));
        for (at, _, _, due) in due {
            match due {
                Due::Tap(index) => self.activate_hold(index, at, actions),
                Due::Single(id) => self.expire_single(id, at, actions),
            }
        }
    }

    fn allow_fire(&mut self, binding_index: usize, at_ms: u64) -> bool {
        if let Some(previous) = self.last_fire.get(&binding_index) {
            if at_ms.saturating_sub(*previous) < self.plan.debounce_ms {
                return false;
            }
        }
        self.last_fire.insert(binding_index, at_ms);
        true
    }

    fn activate_hold(&mut self, tap_index: usize, at_ms: u64, actions: &mut Vec<TriggerAction>) {
        if !matches!(self.tap_states[tap_index], TapState::Pending { .. }) {
            return;
        }
        let tap = self.plan.taps[tap_index].clone();
        let emitted = if self.allow_fire(tap.binding_index, at_ms) {
            match &tap.hold {
                TriggerTarget::Key(key) => actions.push(TriggerAction::HoldKeyDown {
                    binding_index: tap.binding_index,
                    key: *key,
                }),
                TriggerTarget::Macro(target) => actions.push(TriggerAction::HoldMacroStart {
                    binding_index: tap.binding_index,
                    macro_id: target.macro_id.clone(),
                }),
            }
            true
        } else {
            false
        };
        self.tap_states[tap_index] = TapState::Holding { emitted };
    }

    fn expire_single(&mut self, id: KeyId, at_ms: u64, actions: &mut Vec<TriggerAction>) {
        let Some(SingleState::Pending {
            binding_indices, ..
        }) = self.single_states.remove(&id)
        else {
            return;
        };
        let mut fired = Vec::new();
        for index in binding_indices {
            if self.allow_fire(index, at_ms) {
                actions.push(TriggerAction::FireBinding {
                    binding_index: index,
                });
                fired.push(index);
            }
        }
        if !fired.is_empty() {
            self.single_states.insert(
                id,
                SingleState::Fired {
                    binding_indices: fired,
                },
            );
        }
    }

    fn plain_matching(&self, sample: &InputSample) -> Vec<usize> {
        self.plan
            .plain
            .iter()
            .filter(|entry| key_matches_sample(&entry.key, sample))
            .map(|entry| entry.binding_index)
            .collect()
    }

    fn fire_pulse(&mut self, sample: &InputSample, now_ms: u64, actions: &mut Vec<TriggerAction>) {
        for index in self.plain_matching(sample) {
            if self.allow_fire(index, now_ms) {
                actions.push(TriggerAction::FireBinding {
                    binding_index: index,
                });
            }
        }
    }

    fn chord_candidate(&self, pressed: KeyId, now_ms: u64) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (index, chord) in self.plan.chords.iter().enumerate() {
            if !chord.keys.contains(&pressed) {
                continue;
            }
            if !chord.keys.iter().all(|key| self.held.contains_key(key)) {
                continue;
            }
            let Some(first) = chord
                .keys
                .iter()
                .filter_map(|key| self.held.get(key))
                .min()
                .copied()
            else {
                continue;
            };
            if now_ms.saturating_sub(first) > u64::from(chord.timeout_ms) {
                continue;
            }
            // A chord that extends a still-held active chord waits until that chord breaks.
            let extends_active = self
                .active_chords
                .iter()
                .any(|active| active.keys.iter().all(|key| chord.keys.contains(key)));
            if extends_active {
                continue;
            }
            let better = match best {
                None => true,
                Some((best_len, best_index)) => {
                    chord.keys.len() > best_len
                        || (chord.keys.len() == best_len && index < best_index)
                }
            };
            if better {
                best = Some((chord.keys.len(), index));
            }
        }
        best.map(|(_, index)| index)
    }

    fn single_deadline(&self, pressed: KeyId, now_ms: u64) -> Option<u64> {
        let mut deadline: Option<u64> = None;
        for chord in &self.plan.chords {
            if !chord.keys.contains(&pressed) {
                continue;
            }
            let Some(first) = chord
                .keys
                .iter()
                .filter_map(|key| self.held.get(key))
                .min()
                .copied()
            else {
                continue;
            };
            let end = first.saturating_add(u64::from(chord.timeout_ms));
            if now_ms > end {
                continue;
            }
            deadline = Some(deadline.map_or(end, |current| current.max(end)));
        }
        deadline
    }

    fn has_plain_for_key(&self, id: KeyId) -> bool {
        self.plan.plain.iter().any(|entry| key_id(&entry.key) == id)
    }

    fn press(
        &mut self,
        id: KeyId,
        sample: &InputSample,
        now_ms: u64,
        actions: &mut Vec<TriggerAction>,
    ) {
        if self.held.contains_key(&id) {
            return; // kernel or synthetic repeat while the key is already down
        }
        self.held.insert(id, now_ms);

        if let Some(&tap_index) = self.plan.tap_by_key.get(&id) {
            if matches!(self.tap_states[tap_index], TapState::Idle) {
                self.tap_states[tap_index] = TapState::Pending { pressed_at: now_ms };
            }
            return;
        }

        let single_indices = self.plain_matching(sample);

        if let Some(chord_index) = self.chord_candidate(id, now_ms) {
            let chord = self.plan.chords[chord_index].clone();
            if self.allow_fire(chord.binding_index, now_ms) {
                actions.push(TriggerAction::FireBinding {
                    binding_index: chord.binding_index,
                });
            }
            self.active_chords.push(ActiveChord {
                binding_index: chord.binding_index,
                keys: chord.keys.clone(),
            });
            for key in &chord.keys {
                match self.single_states.get(key).cloned() {
                    Some(SingleState::Pending { .. }) => {
                        self.single_states.insert(*key, SingleState::Suppressed);
                    }
                    Some(SingleState::Fired { .. }) | Some(SingleState::Suppressed) => {}
                    None => {
                        if self.has_plain_for_key(*key) {
                            self.single_states.insert(*key, SingleState::Suppressed);
                        }
                    }
                }
            }
            return;
        }

        if single_indices.is_empty() {
            return;
        }
        if let Some(deadline) = self.single_deadline(id, now_ms) {
            self.single_states.insert(
                id,
                SingleState::Pending {
                    due_ms: deadline.saturating_add(1),
                    binding_indices: single_indices,
                },
            );
        } else {
            let mut fired = Vec::new();
            for index in single_indices {
                if self.allow_fire(index, now_ms) {
                    actions.push(TriggerAction::FireBinding {
                        binding_index: index,
                    });
                    fired.push(index);
                }
            }
            if !fired.is_empty() {
                self.single_states.insert(
                    id,
                    SingleState::Fired {
                        binding_indices: fired,
                    },
                );
            }
        }
    }

    fn release(
        &mut self,
        id: KeyId,
        sample: &InputSample,
        now_ms: u64,
        actions: &mut Vec<TriggerAction>,
    ) {
        self.held.remove(&id);

        if let Some(&tap_index) = self.plan.tap_by_key.get(&id) {
            let tap = self.plan.taps[tap_index].clone();
            let state = std::mem::replace(&mut self.tap_states[tap_index], TapState::Idle);
            match state {
                TapState::Idle => {}
                TapState::Pending { .. } => {
                    if self.allow_fire(tap.binding_index, now_ms) {
                        match &tap.tap {
                            TriggerTarget::Key(key) => actions.push(TriggerAction::TapKey {
                                binding_index: tap.binding_index,
                                key: *key,
                            }),
                            TriggerTarget::Macro(target) => actions.push(TriggerAction::TapMacro {
                                binding_index: tap.binding_index,
                                macro_id: target.macro_id.clone(),
                            }),
                        }
                    }
                }
                TapState::Holding { emitted } => {
                    if emitted {
                        match &tap.hold {
                            TriggerTarget::Key(key) => actions.push(TriggerAction::HoldKeyUp {
                                binding_index: tap.binding_index,
                                key: *key,
                            }),
                            TriggerTarget::Macro(_) => actions.push(TriggerAction::HoldMacroStop {
                                binding_index: tap.binding_index,
                            }),
                        }
                    }
                }
            }
            self.active_chords.retain(|chord| !chord.keys.contains(&id));
            self.single_states.remove(&id);
            self.recompute_pending_singles(now_ms);
            return;
        }

        let mut broken = Vec::new();
        let mut kept = Vec::new();
        for active in self.active_chords.drain(..) {
            if active.keys.contains(&id) {
                broken.push(active.binding_index);
            } else {
                kept.push(active);
            }
        }
        self.active_chords = kept;
        broken.sort_unstable();
        broken.dedup();
        for index in broken {
            actions.push(TriggerAction::ReleaseBinding {
                binding_index: index,
            });
        }

        let single_indices = self.plain_matching(sample);
        match self.single_states.remove(&id) {
            Some(SingleState::Pending {
                binding_indices, ..
            }) => {
                let mut fired = Vec::new();
                for index in binding_indices {
                    if self.allow_fire(index, now_ms) {
                        actions.push(TriggerAction::FireBinding {
                            binding_index: index,
                        });
                        fired.push(index);
                    }
                }
                for index in fired {
                    actions.push(TriggerAction::ReleaseBinding {
                        binding_index: index,
                    });
                }
            }
            Some(SingleState::Fired { binding_indices }) => {
                for index in binding_indices {
                    actions.push(TriggerAction::ReleaseBinding {
                        binding_index: index,
                    });
                }
            }
            Some(SingleState::Suppressed) => {}
            None => {
                for index in single_indices {
                    actions.push(TriggerAction::ReleaseBinding {
                        binding_index: index,
                    });
                }
            }
        }
        self.recompute_pending_singles(now_ms);
    }

    fn recompute_pending_singles(&mut self, now_ms: u64) {
        let pending: Vec<KeyId> = self
            .single_states
            .iter()
            .filter_map(|(id, state)| matches!(state, SingleState::Pending { .. }).then_some(*id))
            .collect();
        for id in pending {
            if !self.held.contains_key(&id) {
                continue;
            }
            if let Some(deadline) = self.single_deadline(id, now_ms) {
                let due = deadline.saturating_add(1);
                if let Some(SingleState::Pending { due_ms, .. }) = self.single_states.get_mut(&id) {
                    if due > *due_ms {
                        *due_ms = due;
                    }
                }
            }
        }
    }
}
