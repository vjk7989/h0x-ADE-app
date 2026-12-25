//! What the voice shortcut does (VADR-34): one state machine with no window in it.
//! It is told of presses, releases and how the recording stands, each at the time
//! it arrived, and says what to do. The window only feeds it and does that.

use std::time::{Duration, Instant};

use serde::Serialize;

use super::Phase;

/// In `Mode::Auto`, a key down this long ends the recording when let go; sooner, it was a tap.
const HOLD: Duration = Duration::from_millis(400);
/// Where a held key repeats as release and press (X11), a release is one only if no
/// press follows within this.
pub const BOUNCE: Duration = Duration::from_millis(50);

/// `voice.mode` in settings.json.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// A press starts, the next one stops; letting go does nothing.
    #[default]
    Toggle,
    /// Records while the key is down.
    Hold,
    /// Hold and let go, or tap to start and tap to stop.
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// The shortcut went down (or its command ran), with the mode set then.
    Press(Mode),
    /// The key, still down, repeating.
    Repeat,
    /// Its key came up.
    Release,
    /// One of its modifiers went up first. On macOS that is all that is heard: the letter's
    /// own key-up never comes while Cmd is down, so a Cmd held on after a tap counts as holding.
    ModifierUp,
    /// Time passed: a release that waited may count now.
    Tick,
    /// Esc: takes back a recording asked for; else it is the window's to act on.
    Escape,
    /// Enter, which stops a recording and sends.
    Enter,
    /// The window lost the keyboard: nothing stays held.
    Unfocused,
    /// How the recording stands now.
    Phase(Phase),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Do {
    Nothing,
    Start,
    Stop,
    /// A recording is wanted once this one's words are in.
    Remember,
    Forget,
}

pub struct Shortcut {
    /// Whether a held key repeats as release and press.
    bounces: bool,
    phase: Phase,
    /// The mode the recording began with.
    mode: Mode,
    /// Since when the key is down.
    down: Option<Instant>,
    /// Asked for while the last words were coming.
    next: Option<Mode>,
    /// A release that still waits to be one.
    let_go: Option<Instant>,
}

impl Shortcut {
    pub fn new(bounces: bool) -> Self {
        Shortcut { bounces, phase: Phase::Idle, mode: Mode::Toggle, down: None, next: None, let_go: None }
    }

    /// The mode to tell the person about, while the key is down.
    pub fn held_in(&self) -> Option<Mode> {
        self.down.map(|_| self.next.unwrap_or(self.mode))
    }

    /// Whether a recording is asked for.
    #[cfg(test)]
    pub fn remembers(&self) -> bool {
        self.next.is_some()
    }

    #[cfg(test)]
    pub fn down_since(&mut self, since: Instant) {
        self.down = Some(since);
    }

    pub fn feed(&mut self, input: Input, at: Instant) -> Do {
        match input {
            Input::Press(mode) => self.press(mode, at),
            Input::Repeat => Do::Nothing,
            Input::Release if self.bounces => {
                self.let_go = Some(at);
                Do::Nothing
            }
            Input::Release | Input::ModifierUp => self.release(at),
            Input::Tick => match self.let_go {
                Some(then) if at.saturating_duration_since(then) >= BOUNCE => {
                    self.let_go = None;
                    self.release(then)
                }
                _ => Do::Nothing,
            },
            Input::Escape => self.forget(),
            Input::Enter if self.phase == Phase::Listening => Do::Stop,
            Input::Enter => Do::Nothing,
            Input::Unfocused => {
                (self.down, self.let_go) = (None, None);
                match self.forget() {
                    Do::Nothing if self.phase == Phase::Listening => Do::Stop,
                    done => done,
                }
            }
            Input::Phase(phase) => {
                self.phase = phase;
                match self.next {
                    Some(mode) if phase == Phase::Idle => {
                        (self.mode, self.next) = (mode, None);
                        Do::Start
                    }
                    _ => Do::Nothing,
                }
            }
        }
    }

    fn press(&mut self, mode: Mode, at: Instant) -> Do {
        // Let go and at once pressed: the key repeating.
        if self.let_go.take().is_some_and(|then| at.saturating_duration_since(then) < BOUNCE) {
            return Do::Nothing;
        }
        self.down = Some(at);
        match self.phase {
            Phase::Idle => {
                self.mode = mode;
                Do::Start
            }
            Phase::Listening => Do::Stop,
            // Once more takes it back.
            Phase::Finishing if self.next.is_some() => self.forget(),
            Phase::Finishing => {
                self.next = Some(mode);
                Do::Remember
            }
        }
    }

    fn release(&mut self, at: Instant) -> Do {
        let Some(since) = self.down.take() else { return Do::Nothing };
        let held = at.saturating_duration_since(since) >= HOLD;
        let ends = |mode| mode == Mode::Hold || (mode == Mode::Auto && held);
        match self.next {
            // Held to talk, and let go before it could start.
            Some(mode) if ends(mode) => self.forget(),
            Some(_) => Do::Nothing,
            None if self.phase == Phase::Listening && ends(self.mode) => Do::Stop,
            None => Do::Nothing,
        }
    }

    fn forget(&mut self) -> Do {
        if self.next.take().is_some() { Do::Forget } else { Do::Nothing }
    }
}

#[cfg(test)]
mod tests {
    use super::{Do, Input, Mode, Phase, Shortcut};
    use std::time::{Duration, Instant};

    /// Feeds the steps (milliseconds, input, what it must say) to a fresh machine.
    fn play(name: &str, bounces: bool, steps: &[(u64, Input, Do)]) {
        let start = Instant::now();
        let mut machine = Shortcut::new(bounces);
        for (n, &(ms, input, done)) in steps.iter().enumerate() {
            assert_eq!(machine.feed(input, start + Duration::from_millis(ms)), done, "{name}, step {n}: {input:?} at {ms}");
        }
    }

    #[test]
    fn each_mode_ends_a_recording_its_own_way() {
        use Do::{Forget, Nothing, Remember, Start, Stop};
        use Input::{Enter, Escape, ModifierUp, Release, Repeat, Unfocused};
        let listening = Input::Phase(Phase::Listening);
        let finishing = Input::Phase(Phase::Finishing);
        let idle = Input::Phase(Phase::Idle);
        for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
            let press = Input::Press(mode);
            let toggle = mode == Mode::Toggle;
            // What a release says after a short and a long time down.
            let short = if mode == Mode::Hold { Stop } else { Nothing };
            let long = if toggle { Nothing } else { Stop };
            let name = |what: &str| format!("{mode:?}, {what}");
            play(&name("short tap"), false, &[(0, press, Start), (0, listening, Nothing), (399, Release, short), (400, Release, Nothing)]);
            play(&name("long hold"), false, &[(0, press, Start), (0, listening, Nothing), (100, Repeat, Nothing), (200, Repeat, Nothing), (400, Release, long), (500, Release, Nothing)]);
            play(&name("half a minute"), false, &[(0, press, Start), (0, listening, Nothing), (30_000, Release, long)]);
            // Starting and retrying the microphone are listening too.
            play(&name("press while starting"), false, &[(0, press, Start), (0, listening, Nothing), (1, Release, short), (2, press, Stop)]);
            play(&name("failing"), false, &[(0, press, Start), (0, listening, Nothing), (500, idle, Nothing), (900, Release, Nothing), (901, press, Start)]);
            play(&name("finishing"), false, &[
                (0, finishing, Nothing),
                (0, press, Remember),
                (10, Release, if mode == Mode::Hold { Forget } else { Nothing }),
                (20, idle, if mode == Mode::Hold { Nothing } else { Start }),
            ]);
            play(&name("asked for and held on"), false, &[(0, finishing, Nothing), (0, press, Remember), (100, idle, Start), (100, listening, Nothing), (500, Release, long)]);
            play(&name("asked for and held long"), false, &[(0, finishing, Nothing), (0, press, Remember), (500, Release, if toggle { Nothing } else { Forget })]);
            play(&name("two presses while finishing"), false, &[(0, finishing, Nothing), (0, press, Remember), (1, press, Forget), (2, idle, Nothing)]);
            play(&name("escape"), false, &[(0, finishing, Nothing), (0, press, Remember), (1, Escape, Forget), (2, Escape, Nothing), (3, idle, Nothing)]);
            play(&name("enter"), false, &[(0, press, Start), (0, listening, Nothing), (1, Enter, Stop), (2, finishing, Nothing), (3, Enter, Nothing)]);
            play(&name("focus lost"), false, &[(0, press, Start), (0, listening, Nothing), (1, Unfocused, Stop), (500, Release, Nothing)]);
            play(&name("focus lost while asked for"), false, &[(0, finishing, Nothing), (0, press, Remember), (1, Unfocused, Forget), (2, idle, Nothing)]);
            // macOS, either order of letting go: the first to come counts, the second is nothing.
            for (first, second) in [(Release, ModifierUp), (ModifierUp, Release)] {
                play(&name("both let go"), false, &[(0, press, Start), (0, listening, Nothing), (400, first, long), (401, finishing, Nothing), (402, second, Nothing)]);
            }
            // A modifier never bounces.
            play(&name("modifier up on X11"), true, &[(0, press, Start), (0, listening, Nothing), (400, ModifierUp, long)]);
            // The mode it began with ends it, whatever is set by then.
            for other in [Mode::Toggle, Mode::Hold, Mode::Auto] {
                play(&name("changed, held"), false, &[(0, press, Start), (0, listening, Nothing), (500, Release, long)]);
                play(&name("changed, pressed again"), false, &[(0, press, Start), (0, listening, Nothing), (100, Release, short), (500, Input::Press(other), Stop), (1000, Release, long)]);
            }
        }
    }

    #[test]
    fn a_release_followed_at_once_by_a_press_is_a_repeat_where_keys_repeat_so() {
        use Do::{Nothing, Start, Stop};
        use Input::{Release, Tick};
        let listening = Input::Phase(Phase::Listening);
        for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
            let press = Input::Press(mode);
            let long = if mode == Mode::Toggle { Nothing } else { Stop };
            play("repeats", true, &[(0, press, Start), (0, listening, Nothing), (500, Release, Nothing), (501, press, Nothing), (550, Tick, Nothing), (600, Release, Nothing), (649, press, Nothing)]);
            play("let go", true, &[(0, press, Start), (0, listening, Nothing), (500, Release, Nothing), (549, Tick, Nothing), (550, Tick, long), (551, Tick, Nothing)]);
            // Let go and pressed again, not at once: a new press.
            play("again", true, &[(0, press, Start), (0, listening, Nothing), (10, Release, Nothing), (60, press, Stop)]);
        }
        // A tap is judged by when it was let go, not by when the wait was over.
        play("tap", true, &[(0, Input::Press(Mode::Auto), Start), (0, listening, Nothing), (399, Release, Nothing), (900, Tick, Nothing)]);
    }

    #[test]
    fn a_press_while_finishing_is_wanted_after_every_odd_one_and_starts_once() {
        use Do::{Forget, Nothing, Remember, Start};
        use Input::{Release, Unfocused};
        let (finishing, listening, idle) = (Input::Phase(Phase::Finishing), Input::Phase(Phase::Listening), Input::Phase(Phase::Idle));
        for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
            let press = Input::Press(mode);
            // Let go only where that takes nothing back.
            play(&format!("{mode:?}, three presses"), false, &[
                (0, finishing, Nothing), (0, press, Remember), (10, press, Forget), (20, press, Remember),
                (30, idle, Start), (31, listening, Nothing), (32, finishing, Nothing), (33, idle, Nothing), (34, idle, Nothing),
            ]);
            // The failure takes its place at once, and it was the only one asked for.
            play(&format!("{mode:?}, the next one fails"), false, &[(0, finishing, Nothing), (0, press, Remember), (30, idle, Start), (31, idle, Nothing), (900, Release, Nothing), (901, press, Start)]);
            play(&format!("{mode:?}, left and back"), false, &[(0, finishing, Nothing), (0, press, Remember), (5, Unfocused, Forget), (6, Release, Nothing), (7, press, Remember), (8, idle, Start)]);
        }
        // The mode of the press that asked, not of the recording before it or of one taken back.
        let (toggle, hold) = (Input::Press(Mode::Toggle), Input::Press(Mode::Hold));
        play("the mode of the press", false, &[(0, toggle, Start), (0, listening, Nothing), (10, Release, Nothing), (20, toggle, Do::Stop), (21, finishing, Nothing), (22, Release, Nothing), (30, hold, Remember), (40, hold, Forget), (50, toggle, Remember), (60, idle, Start), (61, listening, Nothing), (900, Release, Nothing)]);
    }

    #[test]
    fn enter_escape_and_the_window_left_end_the_hold_so_a_late_release_does_nothing() {
        use Do::{Nothing, Start, Stop};
        use Input::{Enter, Escape, ModifierUp, Release, Repeat, Tick, Unfocused};
        let (listening, finishing, idle) = (Input::Phase(Phase::Listening), Input::Phase(Phase::Finishing), Input::Phase(Phase::Idle));
        for bounces in [false, true] {
            for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
                let press = Input::Press(mode);
                let name = |what: &str| format!("{mode:?}, bounces: {bounces}, {what}");
                for late in [Release, ModifierUp] {
                    let last = [(30_000, Repeat, Nothing), (30_001, late, Nothing), (30_051, Tick, Nothing), (30_052, Tick, Nothing)];
                    // Esc drops the recording: it is idle at once.
                    play(&name("escape"), bounces, &[&[(0, press, Start), (0, listening, Nothing), (600, Escape, Nothing), (600, idle, Nothing)][..], &last, &[(30_100, press, Start)]].concat());
                    play(&name("enter"), bounces, &[&[(0, press, Start), (0, listening, Nothing), (600, Enter, Stop), (600, finishing, Nothing), (601, Enter, Nothing)][..], &last].concat());
                    // Voice turned off, or its model deleted.
                    play(&name("ended elsewhere"), bounces, &[&[(0, press, Start), (0, listening, Nothing), (600, idle, Nothing), (601, Enter, Nothing), (602, Escape, Nothing)][..], &last].concat());
                    for (phase, done) in [(listening, Stop), (finishing, Nothing), (idle, Nothing)] {
                        play(&name("window left"), bounces, &[&[(0, press, Start), (0, phase, Nothing), (600, Unfocused, done), (601, finishing, Nothing)][..], &last].concat());
                    }
                }
            }
        }
        // Left between a release and the end of its wait: that release is nothing any more.
        play("waiting release", true, &[(0, Input::Press(Mode::Hold), Start), (0, listening, Nothing), (100, Release, Nothing), (120, Unfocused, Stop), (150, Tick, Nothing), (160, idle, Nothing), (161, Input::Press(Mode::Hold), Start), (200, Tick, Nothing)]);
    }

    #[test]
    fn how_long_the_key_was_down_goes_by_the_events_times_only() {
        use Do::{Nothing, Remember, Start, Stop};
        use Input::{ModifierUp, Release};
        let (listening, finishing, idle) = (Input::Phase(Phase::Listening), Input::Phase(Phase::Finishing), Input::Phase(Phase::Idle));
        let auto = Input::Press(Mode::Auto);
        for up in [Release, ModifierUp] {
            // The microphone took seconds to open; the tap was short all the same.
            play("a late microphone", false, &[(0, auto, Start), (5000, listening, Nothing), (120, up, Nothing), (5001, listening, Nothing), (6000, auto, Stop)]);
            // Held through a slow start.
            play("held through it", false, &[(0, auto, Start), (399, listening, Nothing), (400, up, Stop)]);
            // Asked for long before it could begin.
            play("held while finishing", false, &[(0, finishing, Nothing), (0, auto, Remember), (399, idle, Start), (399, listening, Nothing), (400, up, Stop)]);
            play("tapped while finishing", false, &[(0, finishing, Nothing), (0, auto, Remember), (399, up, Nothing), (9000, idle, Start), (9000, listening, Nothing), (9001, up, Nothing)]);
        }
        // Times that run backwards are a tap, not a panic.
        play("backwards", false, &[(1000, auto, Start), (1000, listening, Nothing), (0, Release, Nothing)]);
        play("backwards on X11", true, &[(1000, auto, Start), (1000, listening, Nothing), (900, Release, Nothing), (100, Input::Tick, Nothing), (950, Input::Tick, Nothing)]);
    }

    #[test]
    fn a_release_and_a_press_at_once_are_two_where_keys_do_not_bounce_and_one_where_they_do() {
        use Do::{Nothing, Remember, Start, Stop};
        use Input::{Release, Tick};
        let (listening, finishing) = (Input::Phase(Phase::Listening), Input::Phase(Phase::Finishing));
        for gap in [0, 49, 50, 51] {
            for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
                let press = Input::Press(mode);
                let toggle = mode == Mode::Toggle;
                let name = |what: &str| format!("{mode:?}, {gap} ms, {what}");
                // Held long, then let go and pressed again.
                let began = [(0, press, Start), (0, listening, Nothing)];
                if toggle {
                    play(&name("plain"), false, &[&began[..], &[(1000, Release, Nothing), (1000 + gap, press, Stop)]].concat());
                } else {
                    play(&name("plain"), false, &[&began[..], &[(1000, Release, Stop), (1000, finishing, Nothing), (1000 + gap, press, Remember)]].concat());
                }
                if gap < 50 {
                    play(&name("bouncing"), true, &[&began[..], &[(1000, Release, Nothing), (1000 + gap, press, Nothing), (1050, Tick, Nothing), (9000, Tick, Nothing)]].concat());
                } else if toggle {
                    play(&name("bouncing"), true, &[&began[..], &[(1000, Release, Nothing), (1050, Tick, Nothing), (1000 + gap, press, Stop)]].concat());
                } else {
                    play(&name("bouncing"), true, &[&began[..], &[(1000, Release, Nothing), (1050, Tick, Stop), (1050, finishing, Nothing), (1000 + gap, press, Remember)]].concat());
                }
            }
        }
        // Half a minute of X11 repeats is one hold.
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut machine = Shortcut::new(true);
        assert_eq!(machine.feed(Input::Press(Mode::Hold), at(0)), Start);
        machine.feed(listening, at(0));
        for n in 1..=1000 {
            assert_eq!(machine.feed(Release, at(30 * n)), Nothing);
            assert_eq!(machine.feed(Input::Press(Mode::Hold), at(30 * n + n % 3)), Nothing);
            assert_eq!(machine.feed(Tick, at(30 * n + 20)), Nothing);
        }
        assert_eq!(machine.feed(Release, at(30_100)), Nothing);
        assert_eq!(machine.feed(Tick, at(30_150)), Stop);
    }

    /// The keys, the window and the recorder around the machine, driven by `voice_strip`'s rules.
    #[test]
    fn a_long_random_walk_never_records_twice_or_by_itself() {
        for (seed, bounces, macos) in (1..=60u64).flat_map(|seed| [(seed, false, false), (seed, false, true), (seed, true, false)]) {
            let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut pick = |n: u64| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                random % n
            };
            let start = Instant::now();
            let mut machine = Shortcut::new(bounces);
            let mut ms = 0u64;
            // What is truly down, and whether the window still takes the shortcut for held.
            let (mut key, mut modifiers, mut held) = (false, false, false);
            let (mut phase, mut set, mut recording) = (Phase::Idle, Mode::Toggle, Mode::Toggle);
            let mut asked: Option<Mode> = None;
            let mut waits: Option<u64> = None;
            let (mut presses, mut starts) = (0, 0);
            for step in 0..5000 {
                ms += [0, 1, 20, 49, 50, 51, 399, 400, 30_000][pick(9) as usize];
                let modes = [Mode::Toggle, Mode::Hold, Mode::Auto];
                let mut input = None;
                let mut repeats = false;
                let what = pick(12);
                match what {
                    0..=2 if !key => {
                        (key, modifiers, held) = (true, true, true);
                        presses += 1;
                        // So soon after a release that X11 cannot tell it from a repeat.
                        repeats = waits.take().is_some_and(|then| ms - then < 50);
                        input = Some(Input::Press(set));
                    }
                    0..=2 if held && bounces => {
                        // A repeat: up and at once down.
                        machine.feed(Input::Phase(phase), start + Duration::from_millis(ms));
                        assert_eq!(machine.feed(Input::Release, start + Duration::from_millis(ms)), Do::Nothing);
                        ms += pick(50);
                        waits = None;
                        machine.feed(Input::Phase(phase), start + Duration::from_millis(ms));
                        assert_eq!(machine.feed(Input::Press(set), start + Duration::from_millis(ms)), Do::Nothing, "a repeat");
                    }
                    0..=2 if held => input = Some(Input::Repeat),
                    3 | 4 if key => {
                        key = false;
                        // macOS keeps this one back while Cmd is down.
                        if held && !(macos && modifiers) {
                            held = false;
                            waits = bounces.then_some(ms);
                            input = Some(Input::Release);
                        }
                    }
                    5 if modifiers => {
                        modifiers = false;
                        if std::mem::take(&mut held) {
                            input = Some(Input::ModifierUp);
                        }
                    }
                    6 => input = Some(Input::Tick),
                    7 if phase != Phase::Idle => input = Some(Input::Escape),
                    8 if phase != Phase::Idle => input = Some(Input::Enter),
                    9 if pick(4) == 0 => {
                        held = false;
                        waits = None;
                        input = Some(Input::Unfocused);
                    }
                    10 => set = modes[pick(3) as usize],
                    // The words come, or the microphone fails.
                    11 if phase != Phase::Idle => {
                        phase = Phase::Idle;
                        input = Some(Input::Phase(phase));
                    }
                    _ => {}
                }
                let Some(input) = input else { continue };
                let why = format!("seed {seed}, bounces {bounces}, macos {macos}, step {step}: {input:?} while {phase:?}");
                let at = start + Duration::from_millis(ms);
                if !matches!(input, Input::Phase(_)) {
                    assert_eq!(machine.feed(Input::Phase(phase), at), Do::Nothing, "{why}");
                }
                let done = machine.feed(input, at);
                let letting_go = matches!(input, Input::Release | Input::ModifierUp | Input::Tick);
                if matches!(input, Input::Tick) && waits.is_some_and(|then| ms - then >= 50) {
                    waits = None;
                }
                match done {
                    Do::Start => {
                        assert_eq!(phase, Phase::Idle, "{why}: a second recording");
                        recording = match input {
                            Input::Press(mode) => mode,
                            Input::Phase(_) => asked.take().unwrap_or_else(|| panic!("{why}: nobody asked")),
                            _ => panic!("{why}: starts by itself"),
                        };
                        starts += 1;
                        // Some do not even begin.
                        if pick(8) != 0 {
                            phase = Phase::Listening;
                        }
                    }
                    Do::Stop => {
                        assert_eq!(phase, Phase::Listening, "{why}");
                        assert!(!letting_go || recording != Mode::Toggle, "{why}: letting go stopped a toggle");
                        phase = Phase::Finishing;
                    }
                    Do::Remember => {
                        assert_eq!((phase, asked), (Phase::Finishing, None), "{why}");
                        assert!(matches!(input, Input::Press(_)), "{why}");
                        asked = Some(set);
                    }
                    Do::Forget => {
                        let mode = asked.take().unwrap_or_else(|| panic!("{why}: nothing to forget"));
                        assert!(!letting_go || mode != Mode::Toggle, "{why}: letting go took a toggle back");
                    }
                    Do::Nothing => {
                        if matches!(input, Input::Escape) {
                            phase = Phase::Idle;
                        }
                    }
                }
                assert!(!matches!(input, Input::Press(_)) || repeats == (done == Do::Nothing), "{why}: a press was lost");
                assert!(!matches!(input, Input::Unfocused) || (phase != Phase::Listening && asked.is_none()), "{why}: goes on without the window");
                assert!(starts <= presses, "{why}: {starts} starts of {presses} presses");
                if phase == Phase::Idle && !matches!(input, Input::Escape) {
                    assert_eq!(asked, None, "{why}");
                }
                assert_eq!(machine.remembers(), asked.is_some(), "{why}");
                if !key && !modifiers && waits.is_none() {
                    assert_eq!(machine.held_in(), None, "{why}: held for ever");
                    assert!(phase != Phase::Listening || recording != Mode::Hold, "{why}: records with the keys up");
                    assert_ne!(asked, Some(Mode::Hold), "{why}: wanted with the keys up");
                }
            }
            assert!(starts > 100, "seed {seed}: the walk went nowhere");
        }
    }
}
