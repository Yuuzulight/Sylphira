//! Clean-room Cubism-comparable animation playback, procedural controllers,
//! layered evaluation, and [`sylphira::Avatar`] integration.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::f32::consts::{PI, TAU};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sylphira::{Avatar, AvatarState, Capabilities, Frame, LipSync};

use crate::animation::{
    ChannelTarget, DEFAULT_FADE_TIME, Expression, ModelPose, Motion, ParameterPose,
};
use crate::physics::{ParameterRange, Physics};
use crate::pose::PoseController;
use crate::vtube::{VtubeConfig, VtubeHotkey, VtubeHotkeyAction, resolve_vtube_asset};
use crate::{Error, Live2dModel, LoadLimits, Result};

const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

/// Deterministic SplitMix64 PRNG so playback and blinking are reproducible.
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f32(&mut self) -> f32 {
        // Upper 24 bits mapped uniformly into [0.0, 1.0).
        ((self.next_u64() >> 40) as f32) * (1.0 / ((1u64 << 24) as f32))
    }

    fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        if max <= min {
            min
        } else {
            min + (max - min) * self.next_f32()
        }
    }

    fn index(&mut self, len: usize) -> usize {
        if len <= 1 {
            0
        } else {
            (self.next_u64() as usize) % len
        }
    }
}

fn cosine_fade(elapsed: f32, duration: f32) -> f32 {
    if !elapsed.is_finite() || elapsed <= 0.0 {
        return if duration <= 0.0 { 1.0 } else { 0.0 };
    }
    if duration <= 0.0 || elapsed >= duration {
        return 1.0;
    }
    0.5 - 0.5 * (PI * (elapsed / duration)).cos()
}

fn damp(current: f32, target: f32, tau: f32, dt: f32) -> f32 {
    if dt <= 0.0 || !dt.is_finite() {
        return current;
    }
    if tau <= 0.0 || dt >= 12.0 * tau {
        return target;
    }
    let alpha = 1.0 - (-dt / tau).exp();
    current + (target - current) * alpha
}

fn clean_dt(dt_seconds: f32) -> f32 {
    if dt_seconds.is_finite() && dt_seconds > 0.0 {
        dt_seconds
    } else {
        0.0
    }
}

/// Priority levels governing motion preemption.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MotionPriority {
    Idle = 1,
    #[default]
    Normal = 2,
    Force = 3,
}

impl MotionPriority {
    fn can_preempt(self, current: Self) -> bool {
        match self {
            Self::Force => true,
            Self::Normal => current != Self::Force,
            Self::Idle => current == Self::Idle,
        }
    }
}

/// Order used when cycling through clips in the `Idle` group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IdleOrder {
    #[default]
    Sequential,
    Shuffled,
}

/// Timeline events emitted by [`MotionPlayer::step`].
#[derive(Clone, Debug, PartialEq)]
pub enum MotionEvent {
    Started {
        group: String,
        index: usize,
    },
    UserData {
        group: String,
        index: usize,
        time: f32,
        value: String,
    },
    Finished {
        group: String,
        index: usize,
    },
}

#[derive(Clone)]
struct PlayingClip {
    group: String,
    index: usize,
    priority: MotionPriority,
    motion: Arc<Motion>,
    elapsed: f32,
    just_started: bool,
    crossfading_out: bool,
    finished_emitted: bool,
}

impl PlayingClip {
    fn new(group: String, index: usize, priority: MotionPriority, motion: Arc<Motion>) -> Self {
        Self {
            group,
            index,
            priority,
            motion,
            elapsed: 0.0,
            just_started: true,
            crossfading_out: false,
            finished_emitted: false,
        }
    }

    fn collect_user_data(&mut self, prev_elapsed: f32, events: &mut Vec<MotionEvent>) {
        if self.motion.user_data().is_empty() {
            self.just_started = false;
            return;
        }
        let curr_elapsed = self.elapsed;
        if !self.just_started && curr_elapsed <= prev_elapsed {
            return;
        }
        let duration = self.motion.duration();
        let prev_mod = if self.motion.is_looping() {
            prev_elapsed.rem_euclid(duration)
        } else {
            prev_elapsed
        };
        let span = curr_elapsed - prev_elapsed;
        let mut skipped_boundary = false;
        for ev in self.motion.events_between(prev_elapsed, curr_elapsed) {
            if !self.just_started && span < duration {
                let at_prev_boundary = if self.motion.is_looping() {
                    if prev_elapsed == 0.0 {
                        ev.time == 0.0
                    } else {
                        prev_mod > 0.0 && prev_mod < duration && ev.time == prev_mod
                    }
                } else {
                    ev.time == prev_elapsed
                };
                if at_prev_boundary && !skipped_boundary {
                    skipped_boundary = true;
                    continue;
                }
            }
            events.push(MotionEvent::UserData {
                group: self.group.clone(),
                index: self.index,
                time: ev.time,
                value: ev.value.clone(),
            });
        }
        self.just_started = false;
    }

    fn fade_in_alpha(&self) -> f32 {
        cosine_fade(self.elapsed, self.motion.fade_in_time())
    }
}

#[derive(Clone)]
struct FadingOutClip {
    clip: PlayingClip,
    fade_elapsed: f32,
    fade_duration: f32,
    initial_weight: f32,
    finish_at_clip_end: bool,
}

impl FadingOutClip {
    fn weight(&self) -> f32 {
        let fade_out = 1.0 - cosine_fade(self.fade_elapsed, self.fade_duration);
        (self.initial_weight * fade_out).clamp(0.0, 1.0)
    }
}

#[derive(Clone)]
struct QueuedMotion {
    group: String,
    index: usize,
    priority: MotionPriority,
}

/// Manages layered Cubism motion playback, priority preemption, smooth crossfades,
/// timeline `UserData` events, and automatic `Idle` group cycling.
#[derive(Clone)]
pub struct MotionPlayer {
    clips: BTreeMap<String, Vec<Arc<Motion>>>,
    active: Option<PlayingClip>,
    fading_out: Vec<FadingOutClip>,
    queue: VecDeque<QueuedMotion>,
    pending_events: Vec<MotionEvent>,
    auto_idle: bool,
    idle_order: IdleOrder,
    idle_cursor: usize,
    rng: Rng,
}

impl Default for MotionPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionPlayer {
    pub fn new() -> Self {
        Self {
            clips: BTreeMap::new(),
            active: None,
            fading_out: Vec::new(),
            queue: VecDeque::new(),
            pending_events: Vec::new(),
            auto_idle: true,
            idle_order: IdleOrder::Sequential,
            idle_cursor: 0,
            rng: Rng::new(0x517C_C1B7_2722_0A95),
        }
    }

    pub fn from_clips(clips: BTreeMap<String, Vec<Arc<Motion>>>) -> Self {
        let mut player = Self::new();
        player.clips = clips;
        player
    }

    pub fn add_clip(&mut self, group: impl Into<String>, motion: Motion) {
        self.add_clip_arc(group, Arc::new(motion));
    }

    pub fn add_clip_arc(&mut self, group: impl Into<String>, motion: Arc<Motion>) {
        self.clips.entry(group.into()).or_default().push(motion);
    }

    pub fn set_auto_idle(&mut self, enabled: bool) {
        self.auto_idle = enabled;
    }

    pub fn auto_idle(&self) -> bool {
        self.auto_idle
    }

    pub fn set_idle_order(&mut self, order: IdleOrder) {
        self.idle_order = order;
    }

    pub fn idle_order(&self) -> IdleOrder {
        self.idle_order
    }

    pub fn set_seed(&mut self, seed: u64) {
        self.rng = Rng::new(seed);
    }

    pub fn motion_groups(&self) -> Vec<&str> {
        self.clips.keys().map(String::as_str).collect()
    }

    pub fn motion_count(&self, group: &str) -> usize {
        self.clips.get(group).map_or(0, Vec::len)
    }

    pub fn active_motion(&self) -> Option<(&str, usize, MotionPriority)> {
        self.active
            .as_ref()
            .map(|clip| (clip.group.as_str(), clip.index, clip.priority))
    }

    pub fn is_playing(&self) -> bool {
        self.active.is_some() || !self.fading_out.is_empty()
    }

    pub fn is_fading(&self) -> bool {
        !self.fading_out.is_empty()
            || self
                .active
                .as_ref()
                .is_some_and(|c| c.elapsed < c.motion.fade_in_time())
    }

    /// Starts a motion immediately if `priority` can preempt the current active motion.
    pub fn start_motion(&mut self, group: &str, index: usize, priority: MotionPriority) -> bool {
        let Some(motion) = self
            .clips
            .get(group)
            .and_then(|list| list.get(index))
            .cloned()
        else {
            return false;
        };
        if let Some(current) = &self.active
            && !priority.can_preempt(current.priority)
        {
            return false;
        }
        self.activate_clip(group.to_owned(), index, priority, motion);
        true
    }

    /// Queues a motion to play after the active non-idle motion finishes, or starts
    /// immediately if nothing higher than `Idle` is currently active.
    pub fn queue_motion(&mut self, group: &str, index: usize, priority: MotionPriority) -> bool {
        let Some(motion) = self
            .clips
            .get(group)
            .and_then(|list| list.get(index))
            .cloned()
        else {
            return false;
        };
        let can_start_now = match &self.active {
            None => true,
            Some(cur) => cur.priority == MotionPriority::Idle && priority > MotionPriority::Idle,
        };
        if can_start_now {
            self.activate_clip(group.to_owned(), index, priority, motion);
            return true;
        }
        if priority == MotionPriority::Force {
            // Place Force before queued Normal/Idle items while preserving FIFO among Force items.
            let pos = self
                .queue
                .iter()
                .position(|q| q.priority < MotionPriority::Force)
                .unwrap_or(self.queue.len());
            self.queue.insert(
                pos,
                QueuedMotion {
                    group: group.to_owned(),
                    index,
                    priority,
                },
            );
        } else {
            self.queue.push_back(QueuedMotion {
                group: group.to_owned(),
                index,
                priority,
            });
        }
        true
    }

    /// Smoothly fades out the current motion and clears queued motions.
    pub fn stop_motion(&mut self) {
        self.queue.clear();
        if let Some(prev) = self.active.take() {
            self.push_fading_out(prev, None, false);
        }
    }

    /// Immediately resets playback state without fading.
    pub fn clear(&mut self) {
        self.active = None;
        self.fading_out.clear();
        self.queue.clear();
        self.pending_events.clear();
        self.idle_cursor = 0;
    }

    fn activate_clip(
        &mut self,
        group: String,
        index: usize,
        priority: MotionPriority,
        motion: Arc<Motion>,
    ) {
        if let Some(prev) = self.active.take() {
            self.push_fading_out(prev, None, false);
        }
        self.pending_events.push(MotionEvent::Started {
            group: group.clone(),
            index,
        });
        self.active = Some(PlayingClip::new(group, index, priority, motion));
    }

    fn push_fading_out(
        &mut self,
        mut prev: PlayingClip,
        override_fade: Option<f32>,
        finish_at_clip_end: bool,
    ) {
        let fade_duration = override_fade.unwrap_or_else(|| prev.motion.fade_out_time());
        let initial_weight = prev.fade_in_alpha();
        if fade_duration <= 0.0 || initial_weight <= 0.0 {
            if !prev.finished_emitted {
                prev.finished_emitted = true;
                self.pending_events.push(MotionEvent::Finished {
                    group: prev.group,
                    index: prev.index,
                });
            }
            return;
        }
        prev.crossfading_out = true;
        self.fading_out.push(FadingOutClip {
            clip: prev,
            fade_elapsed: 0.0,
            fade_duration,
            initial_weight,
            finish_at_clip_end,
        });
    }

    fn idle_group_name(&self) -> Option<&str> {
        if self.clips.contains_key("Idle") {
            return Some("Idle");
        }
        self.clips
            .keys()
            .find(|name| name.eq_ignore_ascii_case("idle"))
            .map(String::as_str)
    }

    fn pick_next_idle_index(&mut self, current: Option<usize>, len: usize) -> usize {
        if len <= 1 {
            return 0;
        }
        match self.idle_order {
            IdleOrder::Sequential => match current {
                None => {
                    let idx = self.idle_cursor % len;
                    self.idle_cursor = (idx + 1) % len;
                    idx
                }
                Some(cur) => {
                    let idx = (cur + 1) % len;
                    self.idle_cursor = (idx + 1) % len;
                    idx
                }
            },
            IdleOrder::Shuffled => {
                let Some(cur) = current else {
                    return self.rng.index(len);
                };
                let pick = self.rng.index(len - 1);
                if pick >= cur { pick + 1 } else { pick }
            }
        }
    }

    fn start_idle_if_needed(&mut self) {
        if self.active.is_some() {
            return;
        }
        if let Some(next) = self.pop_next_queued()
            && let Some(motion) = self
                .clips
                .get(&next.group)
                .and_then(|list| list.get(next.index))
                .cloned()
        {
            self.activate_clip(next.group, next.index, next.priority, motion);
            return;
        }
        if !self.auto_idle {
            return;
        }
        let Some(group) = self.idle_group_name().map(str::to_owned) else {
            return;
        };
        let len = self.clips.get(&group).map_or(0, Vec::len);
        if len == 0 {
            return;
        }
        let idx = self.pick_next_idle_index(None, len);
        let motion = self.clips[&group][idx].clone();
        self.activate_clip(group, idx, MotionPriority::Idle, motion);
    }

    fn pop_next_queued(&mut self) -> Option<QueuedMotion> {
        while let Some(next) = self.queue.pop_front() {
            if self
                .clips
                .get(&next.group)
                .is_some_and(|list| next.index < list.len())
            {
                return Some(next);
            }
        }
        None
    }

    /// Advances all playing and fading-out motions by `dt_seconds`, returning
    /// all [`MotionEvent`] items fired during this interval.
    pub fn step(&mut self, dt_seconds: f32) -> Vec<MotionEvent> {
        let dt = clean_dt(dt_seconds);
        let mut events = std::mem::take(&mut self.pending_events);

        // If nothing is active yet, start queued or Idle motion before stepping.
        if self.active.is_none() {
            self.start_idle_if_needed();
            events.append(&mut self.pending_events);
        }

        // Advance fading-out layers first.
        let mut idx = 0;
        while idx < self.fading_out.len() {
            let entry = &mut self.fading_out[idx];
            let prev_elapsed = entry.clip.elapsed;
            entry.clip.elapsed += dt;
            entry.fade_elapsed += dt;
            let duration = entry.clip.motion.duration();
            if !entry.clip.motion.is_looping() && entry.clip.elapsed > duration {
                entry.clip.elapsed = duration;
            }
            entry.clip.collect_user_data(prev_elapsed, &mut events);

            let clip_done = !entry.clip.motion.is_looping() && entry.clip.elapsed >= duration;
            let fade_done = entry.fade_elapsed >= entry.fade_duration;
            let remove = if entry.finish_at_clip_end {
                clip_done && fade_done
            } else {
                fade_done || clip_done
            };
            if remove {
                let mut removed = self.fading_out.remove(idx);
                if !removed.clip.finished_emitted {
                    removed.clip.finished_emitted = true;
                    events.push(MotionEvent::Finished {
                        group: removed.clip.group,
                        index: removed.clip.index,
                    });
                }
            } else {
                idx += 1;
            }
        }

        // Advance active motion and handle completion / Idle cycling.
        if let Some(mut cur) = self.active.take() {
            let prev_elapsed = cur.elapsed;
            cur.elapsed += dt;
            let duration = cur.motion.duration();
            if !cur.motion.is_looping() && cur.elapsed > duration {
                cur.elapsed = duration;
            }
            cur.collect_user_data(prev_elapsed, &mut events);

            let idle_group = self.idle_group_name().map(str::to_owned);
            let idle_len = idle_group
                .as_deref()
                .and_then(|g| self.clips.get(g))
                .map_or(0, Vec::len);

            let is_idle_cycle = cur.priority == MotionPriority::Idle
                && self.auto_idle
                && self.queue.is_empty()
                && idle_group.as_deref() == Some(cur.group.as_str())
                && (idle_len > 1 || !cur.motion.is_looping());

            if is_idle_cycle {
                let next_idx = self.pick_next_idle_index(Some(cur.index), idle_len);
                let next_motion = self.clips[cur.group.as_str()][next_idx].clone();
                let crossfade = if cur.motion.is_looping() {
                    next_motion.fade_in_time().min(duration * 0.5)
                } else {
                    cur.motion
                        .fade_out_time()
                        .min(next_motion.fade_in_time())
                        .min(duration * 0.5)
                };
                let threshold = (duration - crossfade).max(0.0);
                if !cur.motion.is_looping() && cur.elapsed >= duration {
                    let group = cur.group.clone();
                    cur.finished_emitted = true;
                    events.push(MotionEvent::Finished {
                        group: cur.group,
                        index: cur.index,
                    });
                    events.push(MotionEvent::Started {
                        group: group.clone(),
                        index: next_idx,
                    });
                    self.active = Some(PlayingClip::new(
                        group,
                        next_idx,
                        MotionPriority::Idle,
                        next_motion,
                    ));
                } else if cur.elapsed >= threshold {
                    let group = cur.group.clone();
                    let finish_at_clip_end = !cur.motion.is_looping();
                    if crossfade > 0.0 {
                        let remaining = (duration - cur.elapsed).max(0.0);
                        let fade_dur = remaining.max(crossfade);
                        self.push_fading_out(cur, Some(fade_dur), finish_at_clip_end);
                    } else {
                        cur.finished_emitted = true;
                        events.push(MotionEvent::Finished {
                            group: cur.group,
                            index: cur.index,
                        });
                    }
                    events.push(MotionEvent::Started {
                        group: group.clone(),
                        index: next_idx,
                    });
                    self.active = Some(PlayingClip::new(
                        group,
                        next_idx,
                        MotionPriority::Idle,
                        next_motion,
                    ));
                } else {
                    self.active = Some(cur);
                }
            } else if !cur.motion.is_looping() && cur.elapsed >= duration {
                cur.finished_emitted = true;
                events.push(MotionEvent::Finished {
                    group: cur.group,
                    index: cur.index,
                });
                self.start_idle_if_needed();
                events.append(&mut self.pending_events);
            } else {
                self.active = Some(cur);
            }
        }

        events
    }

    /// Evaluates active and fading-out motion layers into `pose`, blending
    /// newest-to-oldest without dipping to defaults across overlapping clips.
    pub fn apply_model(&self, pose: &mut ModelPose) {
        if self.active.is_none() && self.fading_out.is_empty() {
            return;
        }
        let mut param_acc: HashMap<String, (f32, f32)> = HashMap::new();
        let mut part_acc: HashMap<String, (f32, f32)> = HashMap::new();
        let mut opacity_acc = (1.0_f32, 0.0_f32);
        let mut eye_acc: Option<(f32, f32)> = None;
        let mut lip_acc: Option<(f32, f32)> = None;

        let mut accumulate_layer =
            |motion: &Motion, elapsed: f32, weight: f32| {
                motion.sample_channels(elapsed, weight, |target, value, alpha, part_weight| {
                    match target {
                        ChannelTarget::Parameter(id) => {
                            if pose.parameters.contains_key(id) {
                                let entry = param_acc.entry(id.to_owned()).or_insert((1.0, 0.0));
                                let c = alpha.clamp(0.0, 1.0).min(entry.0);
                                entry.1 += value * c;
                                entry.0 -= c;
                            } else if pose.parts.contains_key(id) {
                                let entry = part_acc.entry(id.to_owned()).or_insert((1.0, 0.0));
                                let c = part_weight.clamp(0.0, 1.0).min(entry.0);
                                entry.1 += value * c;
                                entry.0 -= c;
                            }
                        }
                        ChannelTarget::Part(id) => {
                            if pose.parts.contains_key(id) {
                                let entry = part_acc.entry(id.to_owned()).or_insert((1.0, 0.0));
                                let c = part_weight.clamp(0.0, 1.0).min(entry.0);
                                entry.1 += value * c;
                                entry.0 -= c;
                            }
                        }
                        ChannelTarget::ModelOpacity => {
                            let c = alpha.clamp(0.0, 1.0).min(opacity_acc.0);
                            opacity_acc.1 += value * c;
                            opacity_acc.0 -= c;
                        }
                        ChannelTarget::EyeBlink => {
                            let entry = eye_acc.get_or_insert((1.0, 0.0));
                            let c = alpha.clamp(0.0, 1.0).min(entry.0);
                            entry.1 += value * c;
                            entry.0 -= c;
                        }
                        ChannelTarget::LipSync => {
                            let entry = lip_acc.get_or_insert((1.0, 0.0));
                            let c = alpha.clamp(0.0, 1.0).min(entry.0);
                            entry.1 += value * c;
                            entry.0 -= c;
                        }
                    }
                });
            };

        if let Some(cur) = &self.active {
            accumulate_layer(&cur.motion, cur.elapsed, 1.0);
        }
        for fading in self.fading_out.iter().rev() {
            let w = fading.weight();
            if w > 0.0 {
                accumulate_layer(&fading.clip.motion, fading.clip.elapsed, w);
            }
        }

        for (id, (rem, acc)) in param_acc {
            if let Some(slot) = pose.parameters.get_mut(&id) {
                *slot = acc + *slot * rem;
            }
        }
        for (id, (rem, acc)) in part_acc {
            if let Some(slot) = pose.parts.get_mut(&id) {
                *slot = acc + *slot * rem;
            }
        }
        if opacity_acc.0 < 1.0 {
            pose.model_opacity =
                (opacity_acc.1 + pose.model_opacity * opacity_acc.0).clamp(0.0, 1.0);
        }
        if let Some((rem, acc)) = eye_acc {
            pose.eye_blink = Some(acc + pose.eye_blink.unwrap_or(1.0) * rem);
        }
        if let Some((rem, acc)) = lip_acc {
            pose.lip_sync = Some(acc + pose.lip_sync.unwrap_or(0.0) * rem);
        }
    }
}

#[derive(Clone, Debug)]
struct FadeSlot {
    enabled: bool,
    weight: f32,
    transition: Option<(f32, f32, f32)>,
}

impl FadeSlot {
    fn new(enabled: bool, fade_in: f32, fade_out: f32) -> Self {
        let mut slot = Self {
            enabled: false,
            weight: 0.0,
            transition: None,
        };
        slot.set_enabled(enabled, fade_in, fade_out);
        slot
    }

    fn set_enabled(&mut self, enabled: bool, fade_in: f32, fade_out: f32) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        let duration = if enabled { fade_in } else { fade_out };
        if duration <= 0.0 || !duration.is_finite() {
            self.weight = f32::from(enabled);
            self.transition = None;
        } else {
            self.transition = Some((self.weight, 0.0, duration));
        }
    }

    fn step(&mut self, dt: f32) {
        if let Some((initial, elapsed, duration)) = &mut self.transition {
            *elapsed += dt;
            let alpha = cosine_fade(*elapsed, *duration);
            let target = f32::from(self.enabled);
            self.weight = *initial + (target - *initial) * alpha;
            if *elapsed >= *duration {
                self.weight = target;
                self.transition = None;
            }
        }
    }

    fn is_done_disabled(&self) -> bool {
        !self.enabled && self.weight <= 0.0 && self.transition.is_none()
    }
}

/// Manages a primary crossfaded expression slot plus independent toggleable
/// expression overlays (e.g. glasses, tears, accessories).
#[derive(Clone)]
pub struct ExpressionPlayer {
    expressions: BTreeMap<String, Arc<Expression>>,
    primary: Option<String>,
    primary_slots: BTreeMap<String, FadeSlot>,
    overlays: BTreeMap<String, FadeSlot>,
}

impl Default for ExpressionPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl ExpressionPlayer {
    pub fn new() -> Self {
        Self {
            expressions: BTreeMap::new(),
            primary: None,
            primary_slots: BTreeMap::new(),
            overlays: BTreeMap::new(),
        }
    }

    pub fn from_expressions(expressions: BTreeMap<String, Arc<Expression>>) -> Self {
        let mut player = Self::new();
        player.expressions = expressions;
        player
    }

    pub fn add_expression(&mut self, name: impl Into<String>, expression: Expression) {
        self.expressions.insert(name.into(), Arc::new(expression));
    }

    pub fn expression_names(&self) -> Vec<&str> {
        self.expressions.keys().map(String::as_str).collect()
    }

    pub fn has_expression(&self, name: &str) -> bool {
        self.expressions.contains_key(name)
    }

    pub fn primary_expression(&self) -> Option<&str> {
        self.primary.as_deref()
    }

    /// Sets the primary expression, crossfading smoothly from any previous primary.
    pub fn set_expression(&mut self, name: &str) -> bool {
        let Some(exp) = self.expressions.get(name) else {
            return false;
        };
        if self.primary.as_deref() == Some(name) {
            return true;
        }
        let fade_in = exp.fade_in_time();
        let fade_out = exp.fade_out_time();
        for (existing_name, slot) in &mut self.primary_slots {
            if existing_name != name {
                let exp_fade_out = self
                    .expressions
                    .get(existing_name)
                    .map_or(DEFAULT_FADE_TIME, |e| e.fade_out_time());
                slot.set_enabled(false, fade_in, exp_fade_out);
            }
        }
        if let Some(slot) = self.primary_slots.get_mut(name) {
            slot.set_enabled(true, fade_in, fade_out);
        } else {
            self.primary_slots
                .insert(name.to_owned(), FadeSlot::new(true, fade_in, fade_out));
        }
        self.primary = Some(name.to_owned());
        true
    }

    /// Smoothly fades out the current primary expression back to neutral.
    pub fn clear_expression(&mut self) {
        self.primary = None;
        for (name, slot) in &mut self.primary_slots {
            let fade_out = self
                .expressions
                .get(name)
                .map_or(DEFAULT_FADE_TIME, |e| e.fade_out_time());
            slot.set_enabled(false, DEFAULT_FADE_TIME, fade_out);
        }
    }

    /// Enables or disables an independent overlay expression with smooth fading.
    pub fn set_overlay(&mut self, name: &str, enabled: bool) -> bool {
        let Some(exp) = self.expressions.get(name) else {
            return false;
        };
        let fade_in = exp.fade_in_time();
        let fade_out = exp.fade_out_time();
        if let Some(slot) = self.overlays.get_mut(name) {
            slot.set_enabled(enabled, fade_in, fade_out);
        } else if enabled {
            self.overlays
                .insert(name.to_owned(), FadeSlot::new(true, fade_in, fade_out));
        }
        true
    }

    /// Toggles an overlay expression, returning its new enabled state if known.
    pub fn toggle_overlay(&mut self, name: &str) -> Option<bool> {
        if !self.expressions.contains_key(name) {
            return None;
        }
        let next = !self.is_overlay_enabled(name);
        self.set_overlay(name, next);
        Some(next)
    }

    pub fn clear_overlays(&mut self) {
        for (name, slot) in &mut self.overlays {
            let fade_out = self
                .expressions
                .get(name)
                .map_or(DEFAULT_FADE_TIME, |e| e.fade_out_time());
            slot.set_enabled(false, DEFAULT_FADE_TIME, fade_out);
        }
    }

    pub fn is_overlay_enabled(&self, name: &str) -> bool {
        self.overlays.get(name).is_some_and(|slot| slot.enabled)
    }

    pub fn active_overlays(&self) -> Vec<&str> {
        self.overlays
            .iter()
            .filter(|(_, slot)| slot.enabled)
            .map(|(name, _)| name.as_str())
            .collect()
    }

    pub fn primary_weight(&self, name: &str) -> f32 {
        self.primary_slots.get(name).map_or(0.0, |slot| slot.weight)
    }

    pub fn overlay_weight(&self, name: &str) -> f32 {
        self.overlays.get(name).map_or(0.0, |slot| slot.weight)
    }

    pub fn is_transitioning(&self) -> bool {
        self.primary_slots
            .values()
            .chain(self.overlays.values())
            .any(|slot| slot.transition.is_some())
    }

    pub fn step(&mut self, dt_seconds: f32) {
        let dt = clean_dt(dt_seconds);
        for slot in self.primary_slots.values_mut() {
            slot.step(dt);
        }
        self.primary_slots
            .retain(|_, slot| !slot.is_done_disabled());

        for slot in self.overlays.values_mut() {
            slot.step(dt);
        }
        self.overlays.retain(|_, slot| !slot.is_done_disabled());
    }

    pub fn apply(&self, pose: &mut ParameterPose) {
        // Apply fading-out primary slots first, then the active primary slot.
        for (name, slot) in &self.primary_slots {
            if !slot.enabled
                && slot.weight > 0.0
                && let Some(exp) = self.expressions.get(name)
            {
                exp.apply(pose, slot.weight);
            }
        }
        if let Some(active) = &self.primary
            && let Some(slot) = self.primary_slots.get(active)
            && slot.weight > 0.0
            && let Some(exp) = self.expressions.get(active)
        {
            exp.apply(pose, slot.weight);
        }

        for (name, slot) in &self.overlays {
            if slot.weight > 0.0
                && let Some(exp) = self.expressions.get(name)
            {
                exp.apply(pose, slot.weight);
            }
        }
    }
}

#[derive(Clone, Debug)]
enum BlinkPhase {
    Open { remaining: f32 },
    Closing { elapsed: f32 },
    Closed { elapsed: f32 },
    Opening { elapsed: f32 },
}

/// Natural procedural eye blinking with seedable interval timing that
/// automatically yields when an active motion supplies `Model/EyeBlink`.
#[derive(Clone, Debug)]
pub struct EyeBlinkController {
    enabled: bool,
    min_interval: f32,
    max_interval: f32,
    closing_seconds: f32,
    closed_seconds: f32,
    opening_seconds: f32,
    phase: BlinkPhase,
    rng: Rng,
}

impl Default for EyeBlinkController {
    fn default() -> Self {
        Self::new()
    }
}

impl EyeBlinkController {
    pub fn new() -> Self {
        Self::with_seed(0xE7E_B11C_0000_0001)
    }

    pub fn with_seed(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let min_interval = 2.0;
        let max_interval = 5.0;
        let remaining = rng.range_f32(min_interval, max_interval);
        Self {
            enabled: true,
            min_interval,
            max_interval,
            closing_seconds: 0.06,
            closed_seconds: 0.04,
            opening_seconds: 0.12,
            phase: BlinkPhase::Open { remaining },
            rng,
        }
    }

    pub fn set_seed(&mut self, seed: u64) {
        self.rng = Rng::new(seed);
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_interval(&mut self, min_seconds: f32, max_seconds: f32) {
        if min_seconds.is_finite() && max_seconds.is_finite() {
            self.min_interval = min_seconds.max(0.05);
            self.max_interval = max_seconds.max(self.min_interval);
            if let BlinkPhase::Open { remaining } = &mut self.phase {
                *remaining = (*remaining).clamp(self.min_interval, self.max_interval);
            }
        }
    }

    pub fn set_timings(&mut self, closing_seconds: f32, closed_seconds: f32, opening_seconds: f32) {
        if closing_seconds.is_finite() && closed_seconds.is_finite() && opening_seconds.is_finite()
        {
            self.closing_seconds = closing_seconds.max(0.001);
            self.closed_seconds = closed_seconds.max(0.0);
            self.opening_seconds = opening_seconds.max(0.001);
        }
    }

    /// Triggers a blink immediately if the eyes are currently open.
    pub fn trigger(&mut self) {
        if matches!(self.phase, BlinkPhase::Open { .. }) {
            self.phase = BlinkPhase::Closing { elapsed: 0.0 };
        }
    }

    pub fn is_blinking(&self) -> bool {
        !matches!(self.phase, BlinkPhase::Open { .. })
    }

    pub fn openness(&self) -> f32 {
        match self.phase {
            BlinkPhase::Open { .. } => 1.0,
            BlinkPhase::Closing { elapsed } => 1.0 - cosine_fade(elapsed, self.closing_seconds),
            BlinkPhase::Closed { .. } => 0.0,
            BlinkPhase::Opening { elapsed } => cosine_fade(elapsed, self.opening_seconds),
        }
    }

    pub fn step(&mut self, dt_seconds: f32) -> f32 {
        if !self.enabled {
            return 1.0;
        }
        let mut dt = clean_dt(dt_seconds);
        // Bound iterations to prevent runaway work on extreme dt values.
        for _ in 0..8 {
            if dt <= 0.0 {
                break;
            }
            match &mut self.phase {
                BlinkPhase::Open { remaining } => {
                    if dt < *remaining {
                        *remaining -= dt;
                        dt = 0.0;
                    } else {
                        dt -= *remaining;
                        self.phase = BlinkPhase::Closing { elapsed: 0.0 };
                    }
                }
                BlinkPhase::Closing { elapsed } => {
                    let left = (self.closing_seconds - *elapsed).max(0.0);
                    if dt < left {
                        *elapsed += dt;
                        dt = 0.0;
                    } else {
                        dt -= left;
                        self.phase = BlinkPhase::Closed { elapsed: 0.0 };
                    }
                }
                BlinkPhase::Closed { elapsed } => {
                    let left = (self.closed_seconds - *elapsed).max(0.0);
                    if dt < left {
                        *elapsed += dt;
                        dt = 0.0;
                    } else {
                        dt -= left;
                        self.phase = BlinkPhase::Opening { elapsed: 0.0 };
                    }
                }
                BlinkPhase::Opening { elapsed } => {
                    let left = (self.opening_seconds - *elapsed).max(0.0);
                    if dt < left {
                        *elapsed += dt;
                        dt = 0.0;
                    } else {
                        dt -= left;
                        let remaining = self.rng.range_f32(self.min_interval, self.max_interval);
                        self.phase = BlinkPhase::Open { remaining };
                    }
                }
            }
        }
        self.openness()
    }

    /// Applies eye openness to `group_ids` (or `ParamEyeLOpen`/`ParamEyeROpen` if empty),
    /// yielding to `pose.eye_blink` whenever an active motion supplies `Model/EyeBlink`.
    pub fn apply(&self, pose: &mut ModelPose, group_ids: &[String]) {
        let factor = if let Some(motion_blink) = pose.eye_blink {
            motion_blink.clamp(0.0, 1.0)
        } else if self.enabled {
            self.openness()
        } else {
            return;
        };
        if group_ids.is_empty() {
            for id in ["ParamEyeLOpen", "ParamEyeROpen"] {
                if let Some(value) = pose.parameters.get_mut(id) {
                    *value *= factor;
                }
            }
        } else {
            for id in group_ids {
                if let Some(value) = pose.parameters.get_mut(id) {
                    *value *= factor;
                }
            }
        }
    }
}

/// Multi-harmonic procedural breathing curves for head, body, and `ParamBreath`.
#[derive(Clone, Debug)]
pub struct BreathController {
    enabled: bool,
    weight: f32,
    elapsed: f64,
}

impl Default for BreathController {
    fn default() -> Self {
        Self::new()
    }
}

impl BreathController {
    pub fn new() -> Self {
        Self {
            enabled: true,
            weight: 1.0,
            elapsed: 0.0,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_weight(&mut self, weight: f32) {
        if weight.is_finite() {
            self.weight = weight.clamp(0.0, 2.0);
        }
    }

    pub fn weight(&self) -> f32 {
        self.weight
    }

    pub fn reset(&mut self) {
        self.elapsed = 0.0;
    }

    pub fn step(&mut self, dt_seconds: f32) {
        if self.enabled {
            self.elapsed += f64::from(clean_dt(dt_seconds));
        }
    }

    pub fn apply(&self, pose: &mut ParameterPose) {
        let effective = if self.enabled { self.weight } else { 0.0 };
        if effective <= 0.0 {
            return;
        }
        let t = self.elapsed as f32;
        let angle_x = (3.5 * (t * TAU / 6.5345).sin() + 1.5 * (t * TAU / 3.71).sin()) * effective;
        let angle_y = (2.5 * (t * TAU / 3.512).sin() + 1.0 * (t * TAU / 5.23).sin()) * effective;
        let angle_z = (2.5 * (t * TAU / 5.52).sin() + 0.8 * (t * TAU / 2.91).sin()) * effective;
        let body_x = (1.5 * (t * TAU / 7.51).sin() + 0.5 * (t * TAU / 4.13).sin()) * effective;
        let breath = (0.5 + 0.5 * (t * TAU / 3.2345).sin()) * effective;

        for (id, delta) in [
            ("ParamAngleX", angle_x),
            ("ParamAngleY", angle_y),
            ("ParamAngleZ", angle_z),
            ("ParamBodyAngleX", body_x),
            ("ParamBreath", breath),
        ] {
            if let Some(value) = pose.get_mut(id) {
                *value += delta;
            }
        }
    }
}

/// Smooth exponential attack/release lip-sync controller driven by [`LipSync`].
#[derive(Clone, Debug)]
pub struct LipSyncController {
    target: LipSync,
    current: LipSync,
    attack_seconds: f32,
    release_seconds: f32,
    form_smoothing_seconds: f32,
}

impl Default for LipSyncController {
    fn default() -> Self {
        Self::new()
    }
}

impl LipSyncController {
    pub fn new() -> Self {
        Self {
            target: LipSync::default(),
            current: LipSync::default(),
            attack_seconds: 0.04,
            release_seconds: 0.14,
            form_smoothing_seconds: 0.08,
        }
    }

    pub fn set_input(&mut self, lip: LipSync) {
        self.target = LipSync::new(lip.open, lip.form);
    }

    pub fn input(&self) -> LipSync {
        self.target
    }

    pub fn current(&self) -> LipSync {
        self.current
    }

    pub fn set_attack_release(&mut self, attack_seconds: f32, release_seconds: f32) {
        if attack_seconds.is_finite() && release_seconds.is_finite() {
            self.attack_seconds = attack_seconds.max(0.0);
            self.release_seconds = release_seconds.max(0.0);
        }
    }

    pub fn is_settling(&self) -> bool {
        (self.current.open - self.target.open).abs() > 1e-4
            || (self.current.form - self.target.form).abs() > 1e-4
    }

    pub fn reset(&mut self) {
        self.target = LipSync::default();
        self.current = LipSync::default();
    }

    pub fn step(&mut self, dt_seconds: f32) -> LipSync {
        let dt = clean_dt(dt_seconds);
        let tau = if self.target.open >= self.current.open {
            self.attack_seconds
        } else {
            self.release_seconds
        };
        self.current.open = damp(self.current.open, self.target.open, tau, dt).clamp(0.0, 1.0);
        self.current.form = damp(
            self.current.form,
            self.target.form,
            self.form_smoothing_seconds,
            dt,
        )
        .clamp(-1.0, 1.0);
        self.current
    }

    /// Applies mouth openness onto `group_ids` (or `ParamMouthOpenY` if empty)
    /// and mouth shape onto `ParamMouthForm`, combining cleanly with `pose.lip_sync`.
    pub fn apply(&self, pose: &mut ModelPose, group_ids: &[String]) {
        let open = match pose.lip_sync {
            Some(motion_lip) => motion_lip.clamp(0.0, 1.0).max(self.current.open),
            None => self.current.open,
        };
        if open > 0.0 || pose.lip_sync.is_some() {
            if group_ids.is_empty() {
                if let Some(value) = pose.parameters.get_mut("ParamMouthOpenY") {
                    *value = (*value).max(open);
                }
            } else {
                for id in group_ids {
                    if let Some(value) = pose.parameters.get_mut(id) {
                        *value = (*value).max(open);
                    }
                }
            }
        }
        if self.current.form.abs() > 1e-5
            && let Some(form) = pose.parameters.get_mut("ParamMouthForm")
        {
            *form += self.current.form;
        }
    }
}

/// Exponentially damped gaze and head turn controller for `(x, y)` in `[-1.0, 1.0]`.
#[derive(Clone, Debug)]
pub struct LookAtController {
    enabled: bool,
    weight: f32,
    smoothing_seconds: f32,
    target_x: f32,
    target_y: f32,
    current_x: f32,
    current_y: f32,
}

impl Default for LookAtController {
    fn default() -> Self {
        Self::new()
    }
}

impl LookAtController {
    pub fn new() -> Self {
        Self {
            enabled: true,
            weight: 1.0,
            smoothing_seconds: 0.15,
            target_x: 0.0,
            target_y: 0.0,
            current_x: 0.0,
            current_y: 0.0,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_weight(&mut self, weight: f32) {
        if weight.is_finite() {
            self.weight = weight.clamp(0.0, 1.0);
        }
    }

    pub fn set_smoothing(&mut self, seconds: f32) {
        if seconds.is_finite() {
            self.smoothing_seconds = seconds.max(0.0);
        }
    }

    pub fn set_target(&mut self, x: f32, y: f32) {
        let clean = |v: f32| {
            if v.is_finite() {
                v.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        };
        self.target_x = clean(x);
        self.target_y = clean(y);
    }

    pub fn clear_target(&mut self) {
        self.target_x = 0.0;
        self.target_y = 0.0;
    }

    pub fn target(&self) -> (f32, f32) {
        (self.target_x, self.target_y)
    }

    pub fn current(&self) -> (f32, f32) {
        (self.current_x, self.current_y)
    }

    pub fn is_settling(&self) -> bool {
        self.enabled
            && self.weight > 0.0
            && ((self.current_x - self.target_x).abs() > 1e-4
                || (self.current_y - self.target_y).abs() > 1e-4)
    }

    pub fn reset(&mut self) {
        self.target_x = 0.0;
        self.target_y = 0.0;
        self.current_x = 0.0;
        self.current_y = 0.0;
    }

    pub fn step(&mut self, dt_seconds: f32) -> (f32, f32) {
        let dt = clean_dt(dt_seconds);
        self.current_x = damp(self.current_x, self.target_x, self.smoothing_seconds, dt);
        self.current_y = damp(self.current_y, self.target_y, self.smoothing_seconds, dt);
        (self.current_x, self.current_y)
    }

    pub fn apply(&self, pose: &mut ParameterPose) {
        let w = if self.enabled { self.weight } else { 0.0 };
        if w <= 0.0 || (self.current_x.abs() < 1e-6 && self.current_y.abs() < 1e-6) {
            return;
        }
        let (x, y) = (self.current_x, self.current_y);
        for (id, delta) in [
            ("ParamAngleX", 30.0 * x * w),
            ("ParamAngleY", 30.0 * y * w),
            ("ParamAngleZ", -15.0 * x * y * w),
            ("ParamBodyAngleX", 10.0 * x * w),
            ("ParamEyeBallX", x * w),
            ("ParamEyeBallY", y * w),
        ] {
            if let Some(value) = pose.get_mut(id) {
                *value += delta;
            }
        }
    }
}

/// External face/head tracking pose injected on top of procedural idle playback.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackingInputs {
    pub parameters: ParameterPose,
    pub weight: f32,
}

impl Default for TrackingInputs {
    fn default() -> Self {
        Self {
            parameters: ParameterPose::new(),
            weight: 1.0,
        }
    }
}

impl TrackingInputs {
    pub fn new(parameters: ParameterPose) -> Self {
        Self {
            parameters,
            weight: 1.0,
        }
    }

    pub fn with_weight(mut self, weight: f32) -> Self {
        if weight.is_finite() {
            self.weight = weight.clamp(0.0, 1.0);
        }
        self
    }
}

#[derive(Clone)]
enum VtubeHotkeyTarget {
    Expression(String),
    Motion { group: String, index: usize },
    RemoveAllExpressions,
}

/// Full 10-step clean-room Cubism frame evaluator combining motion, expression,
/// blink, breathing, look-at, tracking, lip-sync, physics, and pose groups.
pub struct Live2dPlayer {
    defaults: ModelPose,
    ranges: BTreeMap<String, ParameterRange>,
    eye_blink_ids: Vec<String>,
    lip_sync_ids: Vec<String>,
    pub motion: MotionPlayer,
    pub expression: ExpressionPlayer,
    pub eye_blink: EyeBlinkController,
    pub breath: BreathController,
    pub look_at: LookAtController,
    pub lip_sync: LipSyncController,
    pub physics: Option<Physics>,
    pub pose_controller: Option<PoseController>,
    tracking: Option<TrackingInputs>,
    retained_tracking: ParameterPose,
    tracking_weight: f32,
    tracking_smoothing: f32,
    vtube_hotkeys: Vec<VtubeHotkey>,
    vtube_hotkey_bindings: Vec<Option<VtubeHotkeyTarget>>,
}

impl Live2dPlayer {
    /// Loads all motions, expressions, physics, pose groups, parameter ranges,
    /// and group IDs from `model` in one call.
    pub fn from_model(model: &Live2dModel) -> Result<Self> {
        let mut motions = BTreeMap::new();
        for group in model.motion_groups() {
            let count = model.motion_count(group);
            let mut list = Vec::with_capacity(count);
            for index in 0..count {
                if let Some(clip) = model.motion(group, index)? {
                    list.push(Arc::new(clip));
                }
            }
            if !list.is_empty() {
                motions.insert(group.to_owned(), list);
            }
        }
        let mut expressions = BTreeMap::new();
        for name in model.expression_names() {
            if let Some(exp) = model.expression(name)? {
                expressions.insert(name.to_owned(), Arc::new(exp));
            }
        }
        let eye_blink_ids = model
            .eye_blink_parameters()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let lip_sync_ids = model
            .lip_sync_parameters()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut player = Self::from_parts(
            model.default_model_pose(),
            model.parameter_ranges(),
            motions,
            expressions,
            model.physics()?,
            model.pose_controller()?,
            eye_blink_ids,
            lip_sync_ids,
        );
        if let Some(config) = model.vtube_config() {
            player.apply_vtube_config(model, config)?;
        }
        Ok(player)
    }

    /// Loads all playback assets from a [`crate::gpu::GpuAvatar`] in one call.
    #[cfg(feature = "gpu")]
    pub fn from_gpu(avatar: &crate::gpu::GpuAvatar) -> Result<Self> {
        let mut motions = BTreeMap::new();
        for group in avatar.motion_groups() {
            let count = avatar.motion_count(group);
            let mut list = Vec::with_capacity(count);
            for index in 0..count {
                if let Some(clip) = avatar.motion(group, index)? {
                    list.push(Arc::new(clip));
                }
            }
            if !list.is_empty() {
                motions.insert(group.to_owned(), list);
            }
        }
        let mut expressions = BTreeMap::new();
        for name in avatar.expression_names() {
            if let Some(exp) = avatar.expression(name)? {
                expressions.insert(name.to_owned(), Arc::new(exp));
            }
        }
        let eye_blink_ids = avatar
            .eye_blink_parameters()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let lip_sync_ids = avatar
            .lip_sync_parameters()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut player = Self::from_parts(
            avatar.default_model_pose(),
            avatar.parameter_ranges(),
            motions,
            expressions,
            avatar.physics()?,
            avatar.pose_controller()?,
            eye_blink_ids,
            lip_sync_ids,
        );
        if let Some(config) = avatar.vtube_config() {
            player.apply_vtube_config_in_folder(
                avatar.metadata().folder(),
                avatar.metadata().limits(),
                config,
            )?;
        }
        Ok(player)
    }

    /// Constructs a standalone pure-Rust player without requiring Cubism Core.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        defaults: ModelPose,
        ranges: BTreeMap<String, ParameterRange>,
        motions: BTreeMap<String, Vec<Arc<Motion>>>,
        expressions: BTreeMap<String, Arc<Expression>>,
        physics: Option<Physics>,
        pose_controller: Option<PoseController>,
        eye_blink_ids: Vec<String>,
        lip_sync_ids: Vec<String>,
    ) -> Self {
        Self {
            defaults,
            ranges,
            eye_blink_ids,
            lip_sync_ids,
            motion: MotionPlayer::from_clips(motions),
            expression: ExpressionPlayer::from_expressions(expressions),
            eye_blink: EyeBlinkController::new(),
            breath: BreathController::new(),
            look_at: LookAtController::new(),
            lip_sync: LipSyncController::new(),
            physics,
            pose_controller,
            tracking: None,
            retained_tracking: ParameterPose::new(),
            tracking_weight: 0.0,
            tracking_smoothing: 0.12,
            vtube_hotkeys: Vec::new(),
            vtube_hotkey_bindings: Vec::new(),
        }
    }

    /// Applies VTube Studio `.vtube.json` physics settings, fallback idle
    /// animation, and hotkey assets relative to `model`'s folder.
    pub fn apply_vtube_config(&mut self, model: &Live2dModel, config: &VtubeConfig) -> Result<()> {
        self.apply_vtube_config_in_folder(model.metadata.folder(), model.metadata.limits(), config)
    }

    pub(crate) fn apply_vtube_config_in_folder(
        &mut self,
        folder: &Path,
        limits: LoadLimits,
        config: &VtubeConfig,
    ) -> Result<()> {
        if !config.physics_settings.use_physics {
            self.physics = None;
        } else if let Some(physics) = &mut self.physics {
            physics.set_strength(config.physics_settings.physics_strength_scale());
            physics.set_wind_strength(config.physics_settings.wind_strength_normalized());
        }

        let has_idle = self
            .motion
            .motion_groups()
            .into_iter()
            .any(|g| g.eq_ignore_ascii_case("idle"));
        if !has_idle
            && !config.file_references.idle_animation.trim().is_empty()
            && let Some(path) = resolve_vtube_asset(folder, &config.file_references.idle_animation)?
            && let Ok(clip) =
                Motion::open_with_fades_and_limit(&path, None, None, limits.max_animation_bytes)
        {
            self.motion.add_clip("Idle", clip);
        }

        self.vtube_hotkeys = config.hotkeys.clone();
        self.vtube_hotkey_bindings.clear();
        self.vtube_hotkey_bindings.reserve(self.vtube_hotkeys.len());

        for (idx, hk) in self.vtube_hotkeys.iter().enumerate() {
            if !hk.is_active {
                self.vtube_hotkey_bindings.push(None);
                continue;
            }
            let target = match &hk.action {
                VtubeHotkeyAction::RemoveAllExpressions => {
                    Some(VtubeHotkeyTarget::RemoveAllExpressions)
                }
                VtubeHotkeyAction::ToggleExpression => {
                    if let Some(path) = resolve_vtube_asset(folder, &hk.file)? {
                        let fade = (hk.fade_seconds_amount.is_finite()
                            && hk.fade_seconds_amount > 0.0)
                            .then_some(hk.fade_seconds_amount);
                        if let Ok(exp) = Expression::open_with_fades_and_limit(
                            &path,
                            fade,
                            fade,
                            limits.max_animation_bytes,
                        ) {
                            let stem = path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .map(|s| s.strip_suffix(".exp3").unwrap_or(s))
                                .unwrap_or("");
                            let key = if !stem.is_empty() && self.expression.has_expression(stem) {
                                stem.to_owned()
                            } else if !hk.name.is_empty()
                                && !self.expression.has_expression(&hk.name)
                            {
                                self.expression.add_expression(hk.name.clone(), exp);
                                hk.name.clone()
                            } else if !stem.is_empty() && !self.expression.has_expression(stem) {
                                self.expression.add_expression(stem.to_owned(), exp);
                                stem.to_owned()
                            } else {
                                let fallback = format!("__vtube_hk_{idx}");
                                self.expression.add_expression(fallback.clone(), exp);
                                fallback
                            };
                            Some(VtubeHotkeyTarget::Expression(key))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                VtubeHotkeyAction::TriggerAnimation => {
                    if let Some(path) = resolve_vtube_asset(folder, &hk.file)? {
                        let fade = (hk.fade_seconds_amount.is_finite()
                            && hk.fade_seconds_amount > 0.0)
                            .then_some(hk.fade_seconds_amount);
                        if let Ok(clip) = Motion::open_with_fades_and_limit(
                            &path,
                            fade,
                            fade,
                            limits.max_animation_bytes,
                        ) {
                            let group = "VtubeHotkeys".to_owned();
                            let index = self.motion.motion_count(&group);
                            self.motion.add_clip(group.clone(), clip);
                            Some(VtubeHotkeyTarget::Motion { group, index })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                VtubeHotkeyAction::Other(_) => None,
            };
            self.vtube_hotkey_bindings.push(target);
        }
        Ok(())
    }

    /// Returns the loaded VTube Studio hotkey entries, if any.
    pub fn vtube_hotkeys(&self) -> &[VtubeHotkey] {
        &self.vtube_hotkeys
    }

    /// Triggers a VTube Studio hotkey by `HotkeyID` or `Name`.
    pub fn trigger_vtube_hotkey(&mut self, name_or_id: &str) -> bool {
        if name_or_id.is_empty() {
            return false;
        }
        let idx = self
            .vtube_hotkeys
            .iter()
            .position(|hk| hk.is_active && !hk.hotkey_id.is_empty() && hk.hotkey_id == name_or_id)
            .or_else(|| {
                self.vtube_hotkeys
                    .iter()
                    .position(|hk| hk.is_active && !hk.name.is_empty() && hk.name == name_or_id)
            });
        let Some(idx) = idx else {
            return false;
        };
        match self.vtube_hotkey_bindings.get(idx).and_then(|t| t.as_ref()) {
            Some(VtubeHotkeyTarget::Expression(name)) => {
                self.expression.toggle_overlay(name).is_some()
            }
            Some(VtubeHotkeyTarget::Motion { group, index }) => {
                self.motion
                    .start_motion(group, *index, MotionPriority::Force)
            }
            Some(VtubeHotkeyTarget::RemoveAllExpressions) => {
                self.expression.clear_expression();
                self.expression.clear_overlays();
                true
            }
            None => false,
        }
    }

    pub fn defaults(&self) -> &ModelPose {
        &self.defaults
    }

    pub fn parameter_ranges(&self) -> &BTreeMap<String, ParameterRange> {
        &self.ranges
    }

    pub fn eye_blink_parameters(&self) -> &[String] {
        &self.eye_blink_ids
    }

    pub fn lip_sync_parameters(&self) -> &[String] {
        &self.lip_sync_ids
    }

    pub fn start_motion(&mut self, group: &str, index: usize, priority: MotionPriority) -> bool {
        self.motion.start_motion(group, index, priority)
    }

    pub fn queue_motion(&mut self, group: &str, index: usize, priority: MotionPriority) -> bool {
        self.motion.queue_motion(group, index, priority)
    }

    pub fn set_expression(&mut self, name: &str) -> bool {
        self.expression.set_expression(name)
    }

    pub fn clear_expression(&mut self) {
        self.expression.clear_expression();
    }

    pub fn set_overlay(&mut self, name: &str, enabled: bool) -> bool {
        self.expression.set_overlay(name, enabled)
    }

    pub fn toggle_overlay(&mut self, name: &str) -> Option<bool> {
        self.expression.toggle_overlay(name)
    }

    pub fn active_overlays(&self) -> Vec<&str> {
        self.expression.active_overlays()
    }

    pub fn set_lip_sync(&mut self, lip: LipSync) {
        self.lip_sync.set_input(lip);
    }

    pub fn set_look_at(&mut self, x: f32, y: f32) {
        self.look_at.set_target(x, y);
    }

    pub fn clear_look_at(&mut self) {
        self.look_at.clear_target();
    }

    pub fn set_tracking(&mut self, tracking: Option<TrackingInputs>) {
        self.tracking = tracking;
    }

    pub fn tracking_weight(&self) -> f32 {
        self.tracking_weight
    }

    pub fn is_animating(&self) -> bool {
        self.motion.is_playing()
            || self.expression.is_transitioning()
            || self.eye_blink.is_enabled()
            || self.breath.is_enabled()
            || self.look_at.is_settling()
            || self.lip_sync.is_settling()
            || self.physics.is_some()
            || self
                .pose_controller
                .as_ref()
                .is_some_and(PoseController::is_transitioning)
            || self.tracking.is_some()
            || self.tracking_weight > 1e-4
    }

    pub fn reset(&mut self) {
        self.motion.clear();
        self.expression.clear_expression();
        self.expression.clear_overlays();
        self.breath.reset();
        self.look_at.reset();
        self.lip_sync.reset();
        self.tracking = None;
        self.retained_tracking.clear();
        self.tracking_weight = 0.0;
        if let Some(physics) = &mut self.physics {
            physics.reset();
        }
        if let Some(pose_controller) = &mut self.pose_controller {
            pose_controller.reset();
        }
    }

    fn step_tracking(&mut self, dt: f32) {
        let target_weight = self.tracking.as_ref().map_or(0.0, |t| {
            if t.weight.is_finite() {
                t.weight.clamp(0.0, 1.0)
            } else {
                0.0
            }
        });
        self.tracking_weight = damp(
            self.tracking_weight,
            target_weight,
            self.tracking_smoothing,
            dt,
        );
        if let Some(tracking) = &self.tracking {
            for (id, &val) in &tracking.parameters {
                if !val.is_finite() {
                    continue;
                }
                let default_val = self.defaults.parameters.get(id).copied().unwrap_or(0.0);
                let prev = self
                    .retained_tracking
                    .get(id)
                    .copied()
                    .unwrap_or(default_val);
                let smoothed = damp(prev, val, self.tracking_smoothing * 0.5, dt);
                self.retained_tracking.insert(id.clone(), smoothed);
            }
            // Decay parameters omitted from the latest tracking snapshot back toward default.
            for (id, val) in &mut self.retained_tracking {
                if !tracking.parameters.contains_key(id) {
                    let default_val = self.defaults.parameters.get(id).copied().unwrap_or(0.0);
                    *val = damp(*val, default_val, self.tracking_smoothing, dt);
                }
            }
        } else if self.tracking_weight <= 1e-4 {
            self.tracking_weight = 0.0;
            self.retained_tracking.clear();
        }
    }

    fn apply_tracking(&self, pose: &mut ParameterPose) {
        if self.tracking_weight <= 1e-6 || self.retained_tracking.is_empty() {
            return;
        }
        for (id, &tracked) in &self.retained_tracking {
            if let Some(slot) = pose.get_mut(id) {
                let default_val = self.defaults.parameters.get(id).copied().unwrap_or(0.0);
                let delta = (tracked - default_val) * self.tracking_weight;
                *slot += delta;
            }
        }
    }

    fn clamp_pose(&self, pose: &mut ModelPose) {
        for (id, value) in &mut pose.parameters {
            if !value.is_finite() {
                *value = self.defaults.parameters.get(id).copied().unwrap_or(0.0);
            }
            if let Some(range) = self.ranges.get(id) {
                *value = value.clamp(range.minimum, range.maximum);
            }
        }
        for opacity in pose.parts.values_mut() {
            if opacity.is_finite() {
                *opacity = opacity.clamp(0.0, 1.0);
            } else {
                *opacity = 0.0;
            }
        }
        pose.model_opacity = if pose.model_opacity.is_finite() {
            pose.model_opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }

    /// Evaluates one frame using the 10-step Cubism evaluation order.
    pub fn step(&mut self, dt_seconds: f32) -> (ModelPose, Vec<MotionEvent>) {
        let dt = clean_dt(dt_seconds);

        // 1. Start from model default ModelPose (model_opacity = 1.0).
        let mut pose = self.defaults.clone();
        pose.model_opacity = 1.0;
        pose.eye_blink = None;
        pose.lip_sync = None;

        // 2. Sample active & fading MotionPlayer layers.
        let events = self.motion.step(dt);
        self.motion.apply_model(&mut pose);

        // 3. Apply EyeBlink (active motion Model/EyeBlink if present, else EyeBlinkController).
        self.eye_blink.step(dt);
        self.eye_blink.apply(&mut pose, &self.eye_blink_ids);

        // 4. Apply ExpressionPlayer (crossfaded primary + active fading overlays).
        self.expression.step(dt);
        self.expression.apply(&mut pose.parameters);

        // 5. Add BreathController offsets.
        self.breath.step(dt);
        self.breath.apply(&mut pose.parameters);

        // 6. Apply LookAtController and external tracking offsets/blend.
        self.look_at.step(dt);
        self.look_at.apply(&mut pose.parameters);
        self.step_tracking(dt);
        self.apply_tracking(&mut pose.parameters);

        // 7. Apply LipSync.
        self.lip_sync.step(dt);
        self.lip_sync.apply(&mut pose, &self.lip_sync_ids);

        // Clamp parameters into authored ranges before physics evaluation.
        self.clamp_pose(&mut pose);

        // 8. Step Physics.
        if let Some(physics) = &mut self.physics {
            physics.apply(&mut pose.parameters, dt);
        }

        // 9. Apply PoseController part transitions.
        if let Some(pose_controller) = &mut self.pose_controller {
            pose_controller.apply(&mut pose, dt);
        }

        // 10. Clamp and return final ModelPose + motion events.
        self.clamp_pose(&mut pose);
        (pose, events)
    }

    /// Evaluates one step and submits the resulting pose to `model`.
    pub fn apply_to_model(
        &mut self,
        model: &mut Live2dModel,
        dt_seconds: f32,
    ) -> Result<(bool, Vec<MotionEvent>)> {
        let (pose, events) = self.step(dt_seconds);
        let changed = model.apply_model_pose(&pose)?;
        Ok((changed, events))
    }

    /// Evaluates one step and submits the resulting pose to `avatar`.
    #[cfg(feature = "gpu")]
    pub fn apply_to_gpu(
        &mut self,
        avatar: &mut crate::gpu::GpuAvatar,
        dt_seconds: f32,
    ) -> Result<(bool, Vec<MotionEvent>)> {
        let (pose, events) = self.step(dt_seconds);
        let changed = avatar.apply_model_pose(&pose)?;
        Ok((changed, events))
    }
}

trait AvatarBackend {
    fn apply_model_pose(&mut self, pose: &ModelPose) -> Result<bool>;
    fn render(&self, width: u32, height: u32) -> Result<Frame>;
}

impl AvatarBackend for Live2dModel {
    fn apply_model_pose(&mut self, pose: &ModelPose) -> Result<bool> {
        Live2dModel::apply_model_pose(self, pose)
    }

    fn render(&self, width: u32, height: u32) -> Result<Frame> {
        Live2dModel::render(self, width, height)
    }
}

/// A [`Live2dModel`] driven by a [`Live2dPlayer`] implementing [`sylphira::Avatar`].
pub struct Live2dAvatar {
    backend: Box<dyn AvatarBackend>,
    pub player: Live2dPlayer,
    state: AvatarState,
    lip_sync: LipSync,
    width: u32,
    height: u32,
    frame: Frame,
    frame_interval: Duration,
    last_events: Vec<MotionEvent>,
}

impl Live2dAvatar {
    /// Creates a new [`Live2dAvatar`] rendering at `width x height`.
    pub fn new(model: Live2dModel, width: u32, height: u32) -> Result<Self> {
        let player = Live2dPlayer::from_model(&model)?;
        Self::with_player(model, player, width, height)
    }

    /// Creates a [`Live2dAvatar`] with a preconfigured [`Live2dPlayer`].
    pub fn with_player(
        model: Live2dModel,
        player: Live2dPlayer,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        Self::from_backend(Box::new(model), player, width, height)
    }

    fn from_backend(
        mut backend: Box<dyn AvatarBackend>,
        mut player: Live2dPlayer,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(Error::Invalid("output dimensions must be in 1..=4096"));
        }
        let (pose, last_events) = player.step(0.0);
        backend.apply_model_pose(&pose)?;
        let frame = backend.render(width, height)?;
        Ok(Self {
            backend,
            player,
            state: AvatarState::Idle,
            lip_sync: LipSync::default(),
            width,
            height,
            frame,
            frame_interval: DEFAULT_FRAME_INTERVAL,
            last_events,
        })
    }

    pub fn state(&self) -> AvatarState {
        self.state
    }

    pub fn last_events(&self) -> &[MotionEvent] {
        &self.last_events
    }

    pub fn frame_interval(&self) -> Duration {
        self.frame_interval
    }

    pub fn set_frame_interval(&mut self, interval: Duration) {
        if !interval.is_zero() {
            self.frame_interval = interval;
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(Error::Invalid("output dimensions must be in 1..=4096"));
        }
        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.frame = self.backend.render(width, height)?;
        }
        Ok(())
    }

    fn apply_state_preset(&mut self, state: AvatarState) {
        // Match motion group by state name if present on the model.
        let target_group = self
            .player
            .motion
            .motion_groups()
            .into_iter()
            .find(|g| g.eq_ignore_ascii_case(state.name()))
            .map(str::to_owned);
        if let Some(group) = target_group {
            self.player.start_motion(&group, 0, MotionPriority::Normal);
        }

        // Match expression by state name if present, else restore neutral for calm states.
        let target_exp = self
            .player
            .expression
            .expression_names()
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(state.name()))
            .map(str::to_owned);
        if let Some(name) = target_exp {
            self.player.set_expression(&name);
        } else if matches!(
            state,
            AvatarState::Idle | AvatarState::Listening | AvatarState::Waiting
        ) {
            self.player.clear_expression();
        }

        // Tune procedural breath and gaze presets per AvatarState.
        match state {
            AvatarState::Idle => {
                self.player.breath.set_weight(1.0);
                self.player.look_at.set_target(0.0, 0.0);
            }
            AvatarState::Talking | AvatarState::Done => {
                self.player.breath.set_weight(1.0);
                self.player.look_at.set_target(0.0, 0.05);
            }
            AvatarState::Excited => {
                self.player.breath.set_weight(1.25);
                self.player.look_at.set_target(0.0, 0.12);
            }
            AvatarState::Sad => {
                self.player.breath.set_weight(0.75);
                self.player.look_at.set_target(0.0, -0.25);
            }
            AvatarState::Angry | AvatarState::Disgusted => {
                self.player.breath.set_weight(1.1);
                self.player.look_at.set_target(0.0, -0.05);
            }
            AvatarState::Thinking => {
                self.player.breath.set_weight(0.9);
                self.player.look_at.set_target(0.25, 0.25);
            }
            AvatarState::Working => {
                self.player.breath.set_weight(0.9);
                self.player.look_at.set_target(0.0, -0.15);
            }
            AvatarState::Waiting => {
                self.player.breath.set_weight(0.85);
                self.player.look_at.set_target(0.1, 0.0);
            }
            AvatarState::Dreaming => {
                self.player.breath.set_weight(0.6);
                self.player.look_at.set_target(0.0, -0.1);
            }
            AvatarState::Listening => {
                self.player.breath.set_weight(0.95);
                self.player.look_at.set_target(0.0, 0.08);
            }
        }
    }
}

impl Avatar for Live2dAvatar {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            states: true,
            lip_sync: true,
        }
    }

    fn set_state(&mut self, state: AvatarState) -> bool {
        if self.state == state {
            return false;
        }
        self.state = state;
        self.apply_state_preset(state);
        let (pose, events) = self.player.step(0.0);
        self.last_events = events;
        let Ok(changed) = self.backend.apply_model_pose(&pose) else {
            return false;
        };
        if changed && let Ok(frame) = self.backend.render(self.width, self.height) {
            self.frame = frame;
            return true;
        }
        false
    }

    fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        let clean = LipSync::new(lip.open, lip.form);
        if self.lip_sync == clean {
            return false;
        }
        self.lip_sync = clean;
        self.player.set_lip_sync(clean);
        // LipSyncController uses an attack/release envelope advanced in `advance`.
        false
    }

    fn frame(&self) -> &Frame {
        &self.frame
    }

    fn next_frame_due(&self) -> Option<Duration> {
        self.player.is_animating().then_some(self.frame_interval)
    }

    fn advance(&mut self, elapsed: Duration) -> bool {
        let (pose, events) = self.player.step(elapsed.as_secs_f32());
        self.last_events = events;
        let Ok(changed) = self.backend.apply_model_pose(&pose) else {
            return false;
        };
        if changed && let Ok(frame) = self.backend.render(self.width, self.height) {
            self.frame = frame;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn motion_from_json(json: &str) -> Motion {
        Motion::parse(json.as_bytes()).unwrap()
    }

    fn constant_motion(
        param: &str,
        value: f32,
        duration: f32,
        repeating: bool,
        fade_in: f32,
        fade_out: f32,
    ) -> Motion {
        let json = format!(
            r#"{{
                "Version": 3,
                "Meta": {{"Duration": {duration}, "Loop": {repeating}, "FadeInTime": {fade_in}, "FadeOutTime": {fade_out}}},
                "Curves": [
                    {{"Target": "Parameter", "Id": "{param}", "Segments": [0, {value}, 0, {duration}, {value}]}}
                ]
            }}"#
        );
        motion_from_json(&json)
    }

    fn expression_from_json(json: &str) -> Expression {
        Expression::parse(json.as_bytes()).unwrap()
    }

    #[test]
    fn motion_priority_preemption_and_queue_behavior() {
        assert!(MotionPriority::Idle < MotionPriority::Normal);
        assert!(MotionPriority::Normal < MotionPriority::Force);

        let mut player = MotionPlayer::new();
        player.add_clip("Idle", constant_motion("P", 1.0, 2.0, true, 0.0, 0.0));
        player.add_clip("Tap", constant_motion("P", 2.0, 1.0, false, 0.0, 0.0));
        player.add_clip("Special", constant_motion("P", 3.0, 1.0, false, 0.0, 0.0));

        // Start Idle on step.
        let events = player.step(0.1);
        assert!(events.contains(&MotionEvent::Started {
            group: "Idle".into(),
            index: 0
        }));
        assert_eq!(
            player.active_motion(),
            Some(("Idle", 0, MotionPriority::Idle))
        );

        // Normal preempts Idle.
        assert!(player.start_motion("Tap", 0, MotionPriority::Normal));
        assert_eq!(
            player.active_motion(),
            Some(("Tap", 0, MotionPriority::Normal))
        );

        // Idle never preempts Normal.
        assert!(!player.start_motion("Idle", 0, MotionPriority::Idle));
        assert_eq!(
            player.active_motion(),
            Some(("Tap", 0, MotionPriority::Normal))
        );

        // Force preempts Normal.
        assert!(player.start_motion("Special", 0, MotionPriority::Force));
        assert_eq!(
            player.active_motion(),
            Some(("Special", 0, MotionPriority::Force))
        );

        // Normal and Idle cannot preempt Force.
        assert!(!player.start_motion("Tap", 0, MotionPriority::Normal));
        assert!(!player.start_motion("Idle", 0, MotionPriority::Idle));
        assert_eq!(
            player.active_motion(),
            Some(("Special", 0, MotionPriority::Force))
        );

        // Force preempts Force.
        assert!(player.start_motion("Tap", 0, MotionPriority::Force));
        assert_eq!(
            player.active_motion(),
            Some(("Tap", 0, MotionPriority::Force))
        );

        // Queue Normal behind Force, and verify it starts when Force finishes.
        assert!(player.queue_motion("Tap", 0, MotionPriority::Normal));
        let events = player.step(1.1);
        assert!(events.contains(&MotionEvent::Finished {
            group: "Tap".into(),
            index: 0
        }));
        assert_eq!(
            player.active_motion(),
            Some(("Tap", 0, MotionPriority::Normal))
        );
    }

    #[test]
    fn idle_group_cycles_sequentially_and_shuffled_deterministically() {
        let mut seq = MotionPlayer::new();
        seq.add_clip("Idle", constant_motion("P", 1.0, 1.0, false, 0.0, 0.0));
        seq.add_clip("Idle", constant_motion("P", 2.0, 1.0, false, 0.0, 0.0));
        seq.add_clip("Idle", constant_motion("P", 3.0, 1.0, false, 0.0, 0.0));

        seq.step(0.1);
        assert_eq!(seq.active_motion().map(|(_, i, _)| i), Some(0));
        seq.step(1.0);
        assert_eq!(seq.active_motion().map(|(_, i, _)| i), Some(1));
        seq.step(1.0);
        assert_eq!(seq.active_motion().map(|(_, i, _)| i), Some(2));
        seq.step(1.0);
        assert_eq!(seq.active_motion().map(|(_, i, _)| i), Some(0));

        // Deterministic seeded shuffle avoids immediate repeats and reproduces identically.
        let make_shuffled = || {
            let mut p = MotionPlayer::new();
            p.set_idle_order(IdleOrder::Shuffled);
            p.set_seed(42);
            for v in [1.0, 2.0, 3.0, 4.0] {
                p.add_clip("Idle", constant_motion("P", v, 1.0, true, 0.0, 0.0));
            }
            let mut order = Vec::new();
            for _ in 0..8 {
                p.step(1.05);
                order.push(p.active_motion().unwrap().1);
            }
            order
        };
        let run1 = make_shuffled();
        let run2 = make_shuffled();
        assert_eq!(run1, run2);
        assert!(run1.windows(2).all(|w| w[0] != w[1]));
    }

    #[test]
    fn crossfades_smoothly_without_dipping_to_default() {
        let mut player = MotionPlayer::new();
        // Both clips hold Shared=10.0; clip 0 also drives OnlyA=8.0; clip 1 also drives OnlyB=6.0.
        let clip_a = motion_from_json(
            r#"{
            "Version": 3,
            "Meta": {"Duration": 4, "Loop": false, "FadeInTime": 0, "FadeOutTime": 1.0},
            "Curves": [
                {"Target": "Parameter", "Id": "Shared", "Segments": [0, 10, 0, 4, 10]},
                {"Target": "Parameter", "Id": "OnlyA", "Segments": [0, 8, 0, 4, 8]}
            ]
        }"#,
        );
        let clip_b = motion_from_json(
            r#"{
            "Version": 3,
            "Meta": {"Duration": 4, "Loop": false, "FadeInTime": 1.0, "FadeOutTime": 0},
            "Curves": [
                {"Target": "Parameter", "Id": "Shared", "Segments": [0, 10, 0, 4, 10]},
                {"Target": "Parameter", "Id": "OnlyB", "Segments": [0, 6, 0, 4, 6]}
            ]
        }"#,
        );
        player.add_clip("Idle", clip_a);
        player.add_clip("Tap", clip_b);

        let base = ModelPose {
            parameters: [
                ("Shared".into(), 0.0),
                ("OnlyA".into(), 0.0),
                ("OnlyB".into(), 0.0),
            ]
            .into(),
            ..ModelPose::default()
        };

        player.step(0.1);
        assert!(player.start_motion("Tap", 0, MotionPriority::Normal));

        // Halfway through 1.0s crossfade: Shared stays 10.0 (no dip!), OnlyA fades to 4.0, OnlyB fades to 3.0.
        player.step(0.5);
        let mut pose = base.clone();
        player.apply_model(&mut pose);
        assert!((pose.parameters["Shared"] - 10.0).abs() < 1e-4);
        assert!((pose.parameters["OnlyA"] - 4.0).abs() < 1e-4);
        assert!((pose.parameters["OnlyB"] - 3.0).abs() < 1e-4);

        // After crossfade completes: OnlyA returns to 0.0, OnlyB is 6.0, Shared is 10.0.
        player.step(0.6);
        let mut settled = base;
        player.apply_model(&mut settled);
        assert!((settled.parameters["Shared"] - 10.0).abs() < 1e-4);
        assert!(settled.parameters["OnlyA"].abs() < 1e-4);
        assert!((settled.parameters["OnlyB"] - 6.0).abs() < 1e-4);
    }

    #[test]
    fn emits_user_data_events_without_duplicates_and_across_loop_wrap() {
        let mut player = MotionPlayer::new();
        player.set_auto_idle(false);
        let looping = motion_from_json(
            r#"{
            "Version": 3,
            "Meta": {"Duration": 2.0, "Loop": true, "FadeInTime": 0, "FadeOutTime": 0},
            "Curves": [{"Target": "Parameter", "Id": "P", "Segments": [0, 0, 0, 2, 1]}],
            "UserData": [
                {"Time": 0.0, "Value": "start"},
                {"Time": 1.0, "Value": "mid"},
                {"Time": 2.0, "Value": "end"}
            ]
        }"#,
        );
        player.add_clip("Loop", looping);
        player.start_motion("Loop", 0, MotionPriority::Normal);

        // Step right onto boundary 1.0 -> emits Started, start (0.0), mid (1.0).
        let e1 = player.step(1.0);
        assert_eq!(
            e1,
            vec![
                MotionEvent::Started {
                    group: "Loop".into(),
                    index: 0
                },
                MotionEvent::UserData {
                    group: "Loop".into(),
                    index: 0,
                    time: 0.0,
                    value: "start".into()
                },
                MotionEvent::UserData {
                    group: "Loop".into(),
                    index: 0,
                    time: 1.0,
                    value: "mid".into()
                },
            ]
        );

        // Step from 1.0 to 2.0 -> must NOT re-emit mid (1.0); emits end (2.0).
        let e2 = player.step(1.0);
        assert_eq!(
            e2,
            vec![MotionEvent::UserData {
                group: "Loop".into(),
                index: 0,
                time: 2.0,
                value: "end".into()
            }]
        );

        // Step from 2.0 to 2.5 (wrap around into second loop) -> emits start (0.0).
        let e3 = player.step(0.5);
        assert_eq!(
            e3,
            vec![MotionEvent::UserData {
                group: "Loop".into(),
                index: 0,
                time: 0.0,
                value: "start".into()
            }]
        );
    }

    #[test]
    fn expression_crossfades_primary_and_toggles_independent_overlays() {
        let mut exp = ExpressionPlayer::new();
        exp.add_expression(
            "happy",
            expression_from_json(
                r#"{"FadeInTime": 0.4, "FadeOutTime": 0.4, "Parameters": [{"Id": "Smile", "Value": 1.0, "Blend": "Overwrite"}]}"#,
            ),
        );
        exp.add_expression(
            "sad",
            expression_from_json(
                r#"{"FadeInTime": 0.4, "FadeOutTime": 0.4, "Parameters": [{"Id": "Sad", "Value": 1.0, "Blend": "Overwrite"}]}"#,
            ),
        );
        exp.add_expression(
            "glasses",
            expression_from_json(
                r#"{"FadeInTime": 0.2, "FadeOutTime": 0.2, "Parameters": [{"Id": "Glasses", "Value": 1.0, "Blend": "Add"}]}"#,
            ),
        );
        exp.add_expression(
            "tears",
            expression_from_json(
                r#"{"FadeInTime": 0.2, "FadeOutTime": 0.2, "Parameters": [{"Id": "Tears", "Value": 1.0, "Blend": "Add"}]}"#,
            ),
        );

        assert!(exp.set_expression("happy"));
        exp.step(0.4);
        assert!((exp.primary_weight("happy") - 1.0).abs() < 1e-5);

        // Toggle two independent overlays on top of happy.
        assert!(exp.set_overlay("glasses", true));
        assert_eq!(exp.toggle_overlay("tears"), Some(true));
        assert_eq!(exp.active_overlays(), vec!["glasses", "tears"]);
        exp.step(0.1);
        assert!((exp.overlay_weight("glasses") - 0.5).abs() < 1e-5);
        assert!((exp.overlay_weight("tears") - 0.5).abs() < 1e-5);

        // Switch primary happy -> sad while turning off tears overlay.
        assert!(exp.set_expression("sad"));
        assert_eq!(exp.toggle_overlay("tears"), Some(false));
        assert_eq!(exp.active_overlays(), vec!["glasses"]);

        exp.step(0.2);
        assert!((exp.primary_weight("happy") - 0.5).abs() < 1e-5);
        assert!((exp.primary_weight("sad") - 0.5).abs() < 1e-5);
        assert!((exp.overlay_weight("glasses") - 1.0).abs() < 1e-5);
        assert!(exp.overlay_weight("tears") < 1e-5);

        let mut pose = ParameterPose::from([
            ("Smile".into(), 0.0),
            ("Sad".into(), 0.0),
            ("Glasses".into(), 0.0),
            ("Tears".into(), 0.0),
        ]);
        exp.apply(&mut pose);
        assert!((pose["Smile"] - 0.5).abs() < 1e-5);
        assert!((pose["Sad"] - 0.5).abs() < 1e-5);
        assert!((pose["Glasses"] - 1.0).abs() < 1e-5);
        assert!(pose["Tears"].abs() < 1e-5);

        // Complete primary transition and clear primary.
        exp.step(0.2);
        assert_eq!(exp.primary_weight("happy"), 0.0);
        assert!((exp.primary_weight("sad") - 1.0).abs() < 1e-5);
        exp.clear_expression();
        exp.step(0.4);
        assert_eq!(exp.primary_weight("sad"), 0.0);
        // Glasses overlay remains active independently!
        assert!((exp.overlay_weight("glasses") - 1.0).abs() < 1e-5);
    }

    #[test]
    fn eye_blink_cycles_naturally_and_yields_to_motion_curve() {
        let mut blink = EyeBlinkController::with_seed(7);
        blink.set_interval(0.5, 0.5);
        blink.set_timings(0.1, 0.05, 0.1);
        let ids = vec!["ParamEyeLOpen".into(), "ParamEyeROpen".into()];

        // Still open before 0.5s.
        assert!((blink.step(0.4) - 1.0).abs() < 1e-5);
        // Enters closing at 0.5s -> at 0.55s (0.05s into 0.1s closing) openness is 0.5.
        let mid_close = blink.step(0.15);
        assert!((mid_close - 0.5).abs() < 1e-4);
        // Closed at 0.62s.
        let closed = blink.step(0.07);
        assert!(closed.abs() < 1e-5);
        // Reopens cleanly.
        let reopened = blink.step(0.2);
        assert!((reopened - 1.0).abs() < 1e-5);

        // Trigger blink and verify automatic yield when ModelPose.eye_blink is Some.
        blink.trigger();
        blink.step(0.1); // closed (0.0)
        assert!(blink.openness() < 0.1);

        let mut pose_auto = ModelPose {
            parameters: [("ParamEyeLOpen".into(), 1.0), ("ParamEyeROpen".into(), 1.0)].into(),
            eye_blink: None,
            ..ModelPose::default()
        };
        blink.apply(&mut pose_auto, &ids);
        assert!(pose_auto.parameters["ParamEyeLOpen"] < 0.1);

        let mut pose_motion = ModelPose {
            parameters: [("ParamEyeLOpen".into(), 1.0), ("ParamEyeROpen".into(), 1.0)].into(),
            eye_blink: Some(0.8),
            ..ModelPose::default()
        };
        blink.apply(&mut pose_motion, &ids);
        assert!((pose_motion.parameters["ParamEyeLOpen"] - 0.8).abs() < 1e-5);
        assert!((pose_motion.parameters["ParamEyeROpen"] - 0.8).abs() < 1e-5);
    }

    #[test]
    fn breath_and_look_at_and_lip_sync_behave_smoothly() {
        let mut breath = BreathController::new();
        breath.step(0.8);
        let mut pose = ParameterPose::from([
            ("ParamAngleX".into(), 0.0),
            ("ParamAngleY".into(), 0.0),
            ("ParamAngleZ".into(), 0.0),
            ("ParamBodyAngleX".into(), 0.0),
            ("ParamBreath".into(), 0.0),
        ]);
        breath.apply(&mut pose);
        assert!(pose["ParamAngleX"].abs() > 0.1);
        assert!(pose["ParamBreath"] > 0.5);

        breath.set_enabled(false);
        let mut disabled_pose = ParameterPose::from([("ParamBreath".into(), 0.0)]);
        breath.apply(&mut disabled_pose);
        assert_eq!(disabled_pose["ParamBreath"], 0.0);

        let mut look = LookAtController::new();
        look.set_target(1.0, 0.5);
        let (x1, y1) = look.step(0.05);
        assert!(x1 > 0.0 && x1 < 1.0);
        assert!(y1 > 0.0 && y1 < 0.5);
        let (x2, _) = look.step(1.0);
        assert!((x2 - 1.0).abs() < 1e-2);
        let mut look_pose = ParameterPose::from([
            ("ParamAngleX".into(), 0.0),
            ("ParamAngleY".into(), 0.0),
            ("ParamAngleZ".into(), 0.0),
            ("ParamBodyAngleX".into(), 0.0),
            ("ParamEyeBallX".into(), 0.0),
            ("ParamEyeBallY".into(), 0.0),
        ]);
        look.apply(&mut look_pose);
        assert!(look_pose["ParamAngleX"] > 29.0);
        assert!(look_pose["ParamAngleY"] > 14.0);
        assert!(look_pose["ParamAngleZ"] < -7.0);
        assert!(look_pose["ParamBodyAngleX"] > 9.5);
        assert!(look_pose["ParamEyeBallX"] > 0.95);

        // Relax look-at smoothly back to center.
        look.clear_target();
        let (xr, _) = look.step(0.1);
        assert!(xr < x2 && xr > 0.1);

        // LipSync attack (fast) vs release (slower).
        let mut lip = LipSyncController::new();
        lip.set_input(LipSync::new(1.0, 0.6));
        let attack = lip.step(0.04);
        assert!(attack.open > 0.5);
        lip.step(0.5);
        lip.set_input(LipSync::new(0.0, 0.0));
        let release = lip.step(0.04);
        assert!(
            release.open > 0.6,
            "release tau 0.14s decays slower than attack"
        );
        let mut lip_pose = ModelPose {
            parameters: [("MouthA".into(), 0.0), ("ParamMouthForm".into(), 0.0)].into(),
            ..ModelPose::default()
        };
        lip.apply(&mut lip_pose, &["MouthA".into()]);
        assert!((lip_pose.parameters["MouthA"] - release.open).abs() < 1e-5);
        assert!(lip_pose.parameters["ParamMouthForm"] > 0.0);
    }

    #[test]
    fn full_player_pipeline_drives_physics_pose_and_tracking_relaxation() {
        let rig = br#"{
            "Version":3,"Meta":{"Fps":60,"EffectiveForces":{"Gravity":{"X":0,"Y":-1},"Wind":{"X":0,"Y":0}}},
            "PhysicsSettings":[{
                "Input":[{"Source":{"Target":"Parameter","Id":"ParamAngleX"},"Weight":100,"Type":"Angle","Reflect":false}],
                "Output":[{"Destination":{"Target":"Parameter","Id":"ParamHair"},"VertexIndex":1,
                           "Scale":2,"Weight":100,"Type":"Angle","Reflect":false}],
                "Vertices":[
                  {"Position":{"X":0,"Y":0},"Mobility":0,"Delay":0,"Acceleration":0,"Radius":0},
                  {"Position":{"X":0,"Y":2},"Mobility":0.7,"Delay":0.8,"Acceleration":1,"Radius":2}
                ],
                "Normalization":{
                    "Position":{"Minimum":-1,"Default":0,"Maximum":1},
                    "Angle":{"Minimum":-30,"Default":0,"Maximum":30}
                }
            }]
        }"#;
        let pose_json = br#"{
            "Type":"Live2D Pose","FadeInTime":0.2,
            "Groups":[[{"Id":"PartArmA"},{"Id":"PartArmB","Link":["PartArmB_Sub"]}]]
        }"#;
        let ranges = [
            ("ParamAngleX", (-30.0, 0.0, 30.0)),
            ("ParamHair", (-30.0, 0.0, 30.0)),
            ("ParamEyeLOpen", (0.0, 1.0, 1.0)),
            ("ParamEyeROpen", (0.0, 1.0, 1.0)),
            ("ParamMouthOpenY", (0.0, 0.0, 1.0)),
            ("ParamMouthForm", (-1.0, 0.0, 1.0)),
        ]
        .into_iter()
        .map(|(k, (min, def, max))| {
            (
                k.to_owned(),
                ParameterRange {
                    minimum: min,
                    default: def,
                    maximum: max,
                },
            )
        })
        .collect();
        let physics = Physics::parse(rig, &ranges).unwrap();
        let pose_ctrl = PoseController::parse(pose_json).unwrap();
        let defaults = ModelPose {
            parameters: ranges.iter().map(|(k, r)| (k.clone(), r.default)).collect(),
            parts: [
                ("PartArmA".into(), 1.0),
                ("PartArmB".into(), 0.0),
                ("PartArmB_Sub".into(), 0.0),
            ]
            .into(),
            ..ModelPose::default()
        };
        let mut motions = BTreeMap::new();
        motions.insert(
            "HeadTurn".into(),
            vec![Arc::new(motion_from_json(
                r#"{
                "Version": 3,
                "Meta": {"Duration": 2.0, "Loop": false, "FadeInTime": 0, "FadeOutTime": 0},
                "Curves": [
                    {"Target": "Parameter", "Id": "ParamAngleX", "Segments": [0, 25, 0, 2, 25]},
                    {"Target": "PartOpacity", "Id": "PartArmA", "Segments": [0, 0, 0, 2, 0]},
                    {"Target": "PartOpacity", "Id": "PartArmB", "Segments": [0, 1, 0, 2, 1]}
                ]
            }"#,
            ))],
        );

        let mut player = Live2dPlayer::from_parts(
            defaults,
            ranges,
            motions,
            BTreeMap::new(),
            Some(physics),
            Some(pose_ctrl),
            Vec::new(),
            Vec::new(),
        );
        player.breath.set_enabled(false);
        player.eye_blink.set_enabled(false);

        assert!(player.start_motion("HeadTurn", 0, MotionPriority::Normal));
        let mut final_pose = ModelPose::default();
        for _ in 0..12 {
            final_pose = player.step(1.0 / 60.0).0;
        }
        assert!(final_pose.parameters["ParamHair"] > 0.5);
        assert_eq!(final_pose.parts["PartArmB"], 1.0);
        assert_eq!(final_pose.parts["PartArmB_Sub"], 1.0);
        assert_eq!(final_pose.parts["PartArmA"], 0.0);

        // Tracking injection + smooth decay when released.
        player.set_tracking(Some(TrackingInputs::new(
            [("ParamAngleX".into(), -20.0)].into(),
        )));
        for _ in 0..15 {
            player.step(1.0 / 60.0);
        }
        let w_active = player.tracking_weight();
        assert!(w_active > 0.8);
        player.set_tracking(None);
        player.step(0.1);
        assert!(player.tracking_weight() < w_active && player.tracking_weight() > 0.05);
        for _ in 0..60 {
            player.step(0.1);
        }
        assert_eq!(player.tracking_weight(), 0.0);
    }

    #[derive(Default)]
    struct MockTarget {
        last_pose: Rc<RefCell<Option<ModelPose>>>,
        renders: Rc<RefCell<u32>>,
    }

    impl AvatarBackend for MockTarget {
        fn apply_model_pose(&mut self, pose: &ModelPose) -> Result<bool> {
            let mut slot = self.last_pose.borrow_mut();
            let changed = slot.as_ref().is_none_or(|prev| {
                prev.parameters != pose.parameters
                    || prev.parts != pose.parts
                    || prev.model_opacity != pose.model_opacity
            });
            *slot = Some(pose.clone());
            Ok(changed)
        }

        fn render(&self, width: u32, height: u32) -> Result<Frame> {
            *self.renders.borrow_mut() += 1;
            let marker = self
                .last_pose
                .borrow()
                .as_ref()
                .and_then(|p| p.parameters.get("ParamMouthOpenY").copied())
                .unwrap_or(0.0);
            let byte = (marker.clamp(0.0, 1.0) * 255.0).round() as u8;
            Ok(Frame {
                width,
                height,
                pixels: vec![byte; (width * height * 4) as usize],
            })
        }
    }

    #[test]
    fn live2d_avatar_implements_avatar_trait_contract() {
        let ranges = [
            ("ParamAngleX", (-30.0, 0.0, 30.0)),
            ("ParamAngleY", (-30.0, 0.0, 30.0)),
            ("ParamAngleZ", (-30.0, 0.0, 30.0)),
            ("ParamBodyAngleX", (-10.0, 0.0, 10.0)),
            ("ParamEyeBallX", (-1.0, 0.0, 1.0)),
            ("ParamEyeBallY", (-1.0, 0.0, 1.0)),
            ("ParamBreath", (0.0, 0.0, 1.0)),
            ("ParamEyeLOpen", (0.0, 1.0, 1.0)),
            ("ParamEyeROpen", (0.0, 1.0, 1.0)),
            ("ParamMouthOpenY", (0.0, 0.0, 1.0)),
            ("ParamMouthForm", (-1.0, 0.0, 1.0)),
        ]
        .into_iter()
        .map(|(k, (min, def, max))| {
            (
                k.to_owned(),
                ParameterRange {
                    minimum: min,
                    default: def,
                    maximum: max,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
        let defaults = ModelPose {
            parameters: ranges.iter().map(|(k, r)| (k.clone(), r.default)).collect(),
            ..ModelPose::default()
        };
        let mut expressions = BTreeMap::new();
        expressions.insert(
            "thinking".into(),
            Arc::new(expression_from_json(
                r#"{"FadeInTime": 0, "FadeOutTime": 0, "Parameters": [{"Id": "ParamAngleZ", "Value": 10.0, "Blend": "Add"}]}"#,
            )),
        );
        let mut player = Live2dPlayer::from_parts(
            defaults,
            ranges,
            BTreeMap::new(),
            expressions,
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        player.breath.set_enabled(false);
        player.eye_blink.set_enabled(false);

        let last_pose = Rc::new(RefCell::new(None));
        let renders = Rc::new(RefCell::new(0));
        let target = MockTarget {
            last_pose: last_pose.clone(),
            renders: renders.clone(),
        };

        let mut avatar = Live2dAvatar::from_backend(Box::new(target), player, 4, 4).unwrap();
        assert_eq!(
            avatar.capabilities(),
            Capabilities {
                states: true,
                lip_sync: true
            }
        );
        assert_eq!(*renders.borrow(), 1);
        assert_eq!(avatar.next_frame_due(), None);

        // State change updates immediately when expression has 0 fade.
        assert!(avatar.set_state(AvatarState::Thinking));
        assert!(!avatar.set_state(AvatarState::Thinking));
        assert_eq!(avatar.state(), AvatarState::Thinking);
        assert!(avatar.next_frame_due().is_some(), "look_at is settling");
        assert!(avatar.advance(Duration::from_millis(50)));
        assert!(last_pose.borrow().as_ref().unwrap().parameters["ParamAngleZ"] > 5.0);

        // LipSync drives mouth opening via advance().
        avatar.set_lip_sync(LipSync::new(1.0, 0.2));
        assert!(avatar.next_frame_due().is_some());
        assert!(avatar.advance(Duration::from_millis(100)));
        assert!(avatar.frame().pixels[0] > 180);

        avatar.resize(8, 8).unwrap();
        assert_eq!((avatar.frame().width, avatar.frame().height), (8, 8));
    }

    #[test]
    fn vtube_config_loads_idle_hotkeys_and_physics_without_failing_on_missing_files() {
        use crate::vtube::{VtubeConfig, VtubeFileReferences, VtubePhysicsSettings};
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sylphira-playback-vtube-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("motions")).unwrap();
        std::fs::create_dir_all(dir.join("expressions")).unwrap();
        std::fs::write(
            dir.join("motions").join("idle.motion3.json"),
            br#"{"Version":3,"Meta":{"Duration":1.0,"Loop":true},"Curves":[{"Target":"Parameter","Id":"ParamAngleX","Segments":[0,0,0,1,10]}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("motions").join("wave.motion3.json"),
            br#"{"Version":3,"Meta":{"Duration":1.0,"Loop":false},"Curves":[{"Target":"Parameter","Id":"ParamAngleX","Segments":[0,0,0,1,20]}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("expressions").join("blush.exp3.json"),
            br#"{"FadeInTime":0,"FadeOutTime":0,"Parameters":[{"Id":"ParamCheek","Value":1.0,"Blend":"Overwrite"}]}"#,
        )
        .unwrap();

        let ranges = BTreeMap::from([(
            "ParamAngleX".to_owned(),
            ParameterRange {
                minimum: -30.0,
                default: 0.0,
                maximum: 30.0,
            },
        )]);
        let defaults = ModelPose {
            parameters: BTreeMap::from([("ParamAngleX".into(), 0.0), ("ParamCheek".into(), 0.0)]),
            ..ModelPose::default()
        };
        let mut player = Live2dPlayer::from_parts(
            defaults,
            ranges,
            BTreeMap::new(),
            BTreeMap::new(),
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        let cfg = VtubeConfig {
            file_references: VtubeFileReferences {
                idle_animation: "idle.motion3.json".into(),
                ..Default::default()
            },
            physics_settings: VtubePhysicsSettings {
                use_physics: false,
                ..Default::default()
            },
            hotkeys: vec![
                VtubeHotkey {
                    hotkey_id: "hk_blush".into(),
                    name: "Blush".into(),
                    action: VtubeHotkeyAction::ToggleExpression,
                    file: "blush.exp3.json".into(),
                    ..Default::default()
                },
                VtubeHotkey {
                    hotkey_id: "hk_wave".into(),
                    name: "Wave".into(),
                    action: VtubeHotkeyAction::TriggerAnimation,
                    file: "wave.motion3.json".into(),
                    ..Default::default()
                },
                VtubeHotkey {
                    hotkey_id: "hk_missing".into(),
                    name: "Missing".into(),
                    action: VtubeHotkeyAction::ToggleExpression,
                    file: "does_not_exist.exp3.json".into(),
                    ..Default::default()
                },
                VtubeHotkey {
                    hotkey_id: "hk_clear".into(),
                    name: "Clear".into(),
                    action: VtubeHotkeyAction::RemoveAllExpressions,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        player
            .apply_vtube_config_in_folder(&dir, LoadLimits::default(), &cfg)
            .unwrap();
        assert_eq!(player.motion.motion_count("Idle"), 1);
        assert_eq!(player.vtube_hotkeys().len(), 4);
        assert!(player.trigger_vtube_hotkey("Blush"));
        assert!(!player.expression.active_overlays().is_empty());
        assert!(player.trigger_vtube_hotkey("hk_clear"));
        assert!(player.expression.active_overlays().is_empty());
        assert!(player.trigger_vtube_hotkey("hk_wave"));
        assert_eq!(
            player.motion.active_motion().map(|(g, _, _)| g),
            Some("VtubeHotkeys")
        );
        assert!(!player.trigger_vtube_hotkey("hk_missing"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
