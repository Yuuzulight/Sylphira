//! What the avatar is doing, and how it moves its mouth.
//!
//! The twelve state names and the `{ open, form }` lip-sync pair match what
//! Mana's desktop app already sends, so a host can pass them straight through.

/// Everything an avatar can be showing.
///
/// `Talking` and the four moods are *speech* states: they come from the voice
/// and always win. The rest are *activities* that the [`Arbiter`] ranks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AvatarState {
    Idle,
    Talking,
    Excited,
    Sad,
    Angry,
    Disgusted,
    Thinking,
    Working,
    Waiting,
    Done,
    Dreaming,
    Listening,
}

impl AvatarState {
    pub const ALL: [AvatarState; 12] = [
        Self::Idle,
        Self::Talking,
        Self::Excited,
        Self::Sad,
        Self::Angry,
        Self::Disgusted,
        Self::Thinking,
        Self::Working,
        Self::Waiting,
        Self::Done,
        Self::Dreaming,
        Self::Listening,
    ];

    /// The lowercase name used on the wire and in avatar file names.
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Talking => "talking",
            Self::Excited => "excited",
            Self::Sad => "sad",
            Self::Angry => "angry",
            Self::Disgusted => "disgusted",
            Self::Thinking => "thinking",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Dreaming => "dreaming",
            Self::Listening => "listening",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    /// Talking or a mood: driven by the voice, not by activity.
    pub fn is_speech(self) -> bool {
        matches!(
            self,
            Self::Talking | Self::Excited | Self::Sad | Self::Angry | Self::Disgusted
        )
    }

    /// (priority, minimum seconds on screen). Speech outranks everything.
    fn rank(self) -> (u8, f64) {
        match self {
            Self::Idle => (0, 0.0),
            // The mic being on is the backdrop: anything else shows over it.
            Self::Listening => (1, 0.0),
            Self::Dreaming => (2, 2.0),
            Self::Done => (3, Arbiter::DONE_SECONDS),
            Self::Waiting => (4, 1.5),
            Self::Thinking => (5, 0.8),
            Self::Working => (6, 1.0),
            _ => (10, 0.0),
        }
    }
}

/// Mouth shape for one moment of speech.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LipSync {
    /// How open the mouth is, `0.0..=1.0`.
    pub open: f32,
    /// Mouth shape, `-1.0` (sad/narrow) to `1.0` (smile/wide).
    pub form: f32,
}

impl LipSync {
    /// Clamps both values into range; NaN counts as closed and neutral.
    pub fn new(open: f32, form: f32) -> Self {
        let clean = |v: f32, lo: f32| if v.is_nan() { 0.0 } else { v.clamp(lo, 1.0) };
        Self {
            open: clean(open, 0.0),
            form: clean(form, -1.0),
        }
    }
}

/// Picks the one state to show when several are true at once.
///
/// A higher-ranked state shows at once; dropping to a lower one waits until
/// the current state has been up for its minimum time, so a burst of quick
/// tool calls reads as one "working" stretch instead of flickering.
#[derive(Debug, Default)]
pub struct Arbiter {
    active: u16,
    speech: Option<AvatarState>,
    done_until: f64,
    shown_since: f64,
    shown: Option<AvatarState>,
}

impl Arbiter {
    pub const DONE_SECONDS: f64 = 1.2;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn shown(&self) -> AvatarState {
        self.shown.unwrap_or(AvatarState::Idle)
    }

    /// The voice's current state; anything that isn't speech means "not speaking".
    pub fn set_speech(&mut self, state: AvatarState) {
        self.speech = state.is_speech().then_some(state);
    }

    /// Turns an activity on or off. Idle, Done and speech states are ignored.
    pub fn set(&mut self, activity: AvatarState, on: bool) {
        if activity.is_speech() || matches!(activity, AvatarState::Idle | AvatarState::Done) {
            return;
        }
        let bit = 1 << activity as u16;
        if on {
            self.active |= bit;
        } else {
            self.active &= !bit;
        }
    }

    /// A short "done" beat at the end of a turn.
    pub fn pulse_done(&mut self, now: f64) {
        self.done_until = now + Self::DONE_SECONDS;
    }

    /// Returns true when the shown state changed. Call it on every input
    /// change, and again later so held states and the Done beat can expire.
    pub fn resolve(&mut self, now: f64) -> bool {
        let desired = self.desired(now);
        let shown = self.shown();
        if desired == shown {
            return false;
        }
        let (shown_rank, shown_min) = shown.rank();
        if desired.rank().0 < shown_rank && now - self.shown_since < shown_min {
            return false;
        }
        self.shown = Some(desired);
        self.shown_since = now;
        true
    }

    /// The earliest time a `resolve` call could change the shown state with no
    /// other input, or `None` when nothing is pending. The time is absolute and
    /// may already be past, which means `resolve` would change now. Call
    /// `resolve` after each input change first, so the shown state is current.
    pub fn next_deadline(&self) -> Option<f64> {
        if self.speech.is_some() {
            return None;
        }
        let shown = self.shown();
        let hold_end = self.shown_since + shown.rank().1;
        if shown == AvatarState::Done {
            // The beat ends at done_until, but Done also has to be held.
            return Some(self.done_until.max(hold_end));
        }
        // What would show once any Done beat has ended.
        let after = self.desired(f64::INFINITY);
        (after != shown && after.rank().0 < shown.rank().0).then_some(hold_end)
    }

    fn desired(&self, now: f64) -> AvatarState {
        if let Some(speech) = self.speech {
            return speech;
        }
        let base = if now < self.done_until {
            AvatarState::Done
        } else {
            AvatarState::Idle
        };
        AvatarState::ALL
            .into_iter()
            .filter(|s| self.active & (1 << *s as u16) != 0)
            .fold(
                base,
                |best, s| if s.rank().0 > best.rank().0 { s } else { best },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::AvatarState::*;
    use super::*;

    #[test]
    fn names_round_trip() {
        for s in AvatarState::ALL {
            assert_eq!(AvatarState::from_name(s.name()), Some(s));
        }
        assert_eq!(AvatarState::from_name("Idle"), None);
    }

    #[test]
    fn lip_sync_is_clamped() {
        assert_eq!(
            LipSync::new(2.0, -3.0),
            LipSync {
                open: 1.0,
                form: -1.0
            }
        );
        assert_eq!(LipSync::new(f32::NAN, f32::NAN), LipSync::default());
    }

    #[test]
    fn higher_rank_shows_at_once() {
        let mut a = Arbiter::new();
        a.set(Thinking, true);
        assert!(a.resolve(0.0));
        assert_eq!(a.shown(), Thinking);
        a.set(Working, true);
        assert!(a.resolve(0.1));
        assert_eq!(a.shown(), Working);
    }

    #[test]
    fn dropping_waits_for_the_minimum_hold() {
        let mut a = Arbiter::new();
        a.set(Working, true);
        a.resolve(0.0);
        a.set(Working, false);
        assert!(!a.resolve(0.5), "Working holds for 1.0s");
        assert_eq!(a.shown(), Working);
        assert!(a.resolve(1.0));
        assert_eq!(a.shown(), Idle);
    }

    #[test]
    fn speech_always_wins_and_ends_cleanly() {
        let mut a = Arbiter::new();
        a.set(Working, true);
        a.resolve(0.0);
        a.set_speech(Sad);
        assert!(a.resolve(0.1));
        assert_eq!(a.shown(), Sad);
        a.set_speech(Idle);
        assert!(a.resolve(0.2), "speech has no minimum hold");
        assert_eq!(a.shown(), Working);
    }

    #[test]
    fn done_beat_expires() {
        let mut a = Arbiter::new();
        a.pulse_done(0.0);
        assert!(a.resolve(0.0));
        assert_eq!(a.shown(), Done);
        assert!(!a.resolve(1.0));
        assert!(a.resolve(1.2));
        assert_eq!(a.shown(), Idle);
    }

    #[test]
    fn non_activities_are_ignored_by_set() {
        let mut a = Arbiter::new();
        a.set(Talking, true);
        a.set(Done, true);
        assert!(!a.resolve(0.0));
        assert_eq!(a.shown(), Idle);
    }

    #[test]
    fn held_state_deadline_is_the_end_of_its_hold() {
        let mut a = Arbiter::new();
        a.set(Working, true);
        a.resolve(0.0);
        assert_eq!(a.next_deadline(), None, "Working is still on");
        a.set(Working, false);
        assert_eq!(a.next_deadline(), Some(1.0));
        assert!(!a.resolve(0.5));
        assert!(a.resolve(1.0), "resolve at the deadline drops the hold");
        assert_eq!(a.shown(), Idle);
        assert_eq!(a.next_deadline(), None);
    }

    #[test]
    fn done_beat_deadline_is_the_end_of_the_beat() {
        let mut a = Arbiter::new();
        a.pulse_done(0.0);
        a.resolve(0.0);
        assert_eq!(a.next_deadline(), Some(1.2));
        assert!(!a.resolve(1.19));
        assert!(a.resolve(1.2));
        assert_eq!(a.next_deadline(), None);
    }

    #[test]
    fn no_deadline_when_nothing_is_pending() {
        let mut a = Arbiter::new();
        assert_eq!(a.next_deadline(), None, "idle");
        a.set(Working, true);
        a.set_speech(Sad);
        a.resolve(0.0);
        assert_eq!(
            a.next_deadline(),
            None,
            "speech has no hold, even with Working behind"
        );
    }
}
