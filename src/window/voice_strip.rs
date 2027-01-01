//! Voice typing in the window: the shortcut, the strip that shows
//! a recording, and where its text goes (VADR-12, 14, 15, 16).
//! Nothing said here is logged or saved.

use super::*;
use super::movable::{VOICE_BAR, remember_voice, voice_place};
use crate::voice::shortcut::{BOUNCE, Do, Input, Mode, Shortcut};
use crate::voice::{self, Phase, Update};

/// The wave's bars (VADR-20), and their smallest and largest height.
const BARS: usize = 5;
const BAR_LOW: f32 = 5.0;
const BAR_HIGH: f32 = 28.0;
/// A level clearly above a quiet room's: something is being said.
const HEARD: f32 = 0.08;
/// How long the microphone may take, and the model load, unremarked; the least time the latter's remark then stays.
const LOADING: Duration = Duration::from_millis(500);
/// Sound that brings no words for this long was not speech: a cough, a knock.
const WORDLESS: Duration = Duration::from_secs(3);
/// The pill's coming and going (VADR-23).
const FADE_IN: Duration = Duration::from_millis(180);
const FADE_OUT: Duration = Duration::from_millis(140);
/// How much of the words' colour the quieter text has: enough to read on the see-through bar.
pub(super) const DIM: f32 = 0.75;
/// The line of keys as it usually is: with words there, it is not shown.
const USUAL_KEYS: &str = "Enter sends · Esc cancels";
const GEAR: &[u8] = include_bytes!("../../defaults/mods/workspace-chrome/settings.svg");

/// What the pill says, kept while it fades out.
enum Face {
    Live { address: String, said: String, dim_from: usize, status: &'static str, dots: bool, hint: String, asking: bool, change: bool },
    Kept(String),
}

pub(super) struct Talk {
    /// The face drawn last and since when; then when it started to leave, and the redraws meanwhile.
    shown: Option<(Face, Instant)>,
    leaving: Option<Instant>,
    fade: Option<Task<()>>,
    /// Where the bar was dragged to, as shares of the free room; read from windows.json as a recording begins.
    pub(super) place: Option<Point<f32>>,
    /// The shortcut as last pressed, until its key comes up: its repeats are told by it,
    /// and Enter and Esc with its modifiers still down are voice's too.
    pub(super) held: Option<Held>,
    /// What presses and releases of it do (VADR-34), and when the last key press arrived.
    pub(super) keys: Shortcut,
    struck: Instant,
    /// Asked for while the last words were coming: the terminal the next recording is for.
    next: Option<String>,
    pub(super) strip: Option<Strip>,
    /// The system's microphone question is up: the recording waits for the answer.
    pub(super) asking: bool,
    /// When Enter was pressed: the words are sent once typed.
    submit: Option<Instant>,
    /// What was put in by hand before this is not this recording's.
    hand_since: Instant,
    /// When a phrase or the rest was last typed.
    spoke_at: Option<Instant>,
    /// That Enter is still down.
    enter_down: bool,
    /// Whether the terminal the words are for has the keyboard, as of the last frame of the wave.
    aimed: bool,
    /// Since the recording began: when, whether sound has come and the model is
    /// loaded, since when that is remarked on, and when sound not yet in the words was last heard.
    started: Instant,
    levelled: bool,
    /// The microphone has been remarked on: no sound has come for a while.
    silent: bool,
    ready: bool,
    preparing: Option<Instant>,
    unworded: Option<Instant>,
    /// The bars' heights as drawn, and the frames since the recording began.
    wave: [f32; BARS],
    frames: u32,
    timer: Option<Task<()>>,
    _keys: [Subscription; 3],
}

pub(super) enum Strip {
    /// A recording for the terminal at `address`; `level` is the last one heard.
    /// `typed` is the stretch of `committed` typed last: it ends where typing got to.
    Live { address: String, level: f32, committed: String, tentative: String, typed: (usize, usize) },
    /// Text whose terminal is gone.
    Kept(String),
}

pub(super) struct Held {
    pub(super) key: String,
    pub(super) modifiers: Modifiers,
}

impl Held {
    /// `None`: still down. Else it was let go: by its key (true), or first by one of its modifiers.
    pub(super) fn let_go(&self, key_up: Option<&str>, down: Modifiers) -> Option<bool> {
        let had = self.modifiers;
        let by_key = key_up.is_some_and(|key| key.eq_ignore_ascii_case(&self.key));
        let lifted = (had.control && !down.control) || (had.alt && !down.alt) || (had.shift && !down.shift) || (had.platform && !down.platform);
        (by_key || lifted).then_some(by_key)
    }
}

/// What is typed for `text`: one line with no control characters and a space
/// after it, so nothing said presses Enter and two recordings do not run together.
pub(super) fn clean(text: &str) -> String {
    let line = one_line(text);
    match line.trim() {
        "" => String::new(),
        said => format!("{said} "),
    }
}

fn one_line(text: &str) -> String {
    text.chars().map(|ch| if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') { ' ' } else { ch }).collect()
}

/// The end of the words so far (300 characters) as one line, and the byte where
/// the tentative ones begin in it.
pub(super) fn shown_words(committed: &str, tentative: &str) -> (String, usize) {
    let (committed, tentative) = (one_line(committed), one_line(tentative));
    let (committed, tentative) = (committed.trim(), tentative.trim());
    let gap = if committed.is_empty() || tentative.is_empty() { "" } else { " " };
    let said = format!("{committed}{gap}{tentative}");
    let from = said.char_indices().rev().nth(299).map_or(0, |(at, _)| at);
    (said[from..].to_owned(), committed.len().saturating_sub(from))
}

/// How high `bar` stands `time` seconds in: it follows the sound `heard`, at its
/// own pace; with none, the text is coming and one slow crest travels right to
/// left. `reduced` motion leaves only what the sound does.
pub(super) fn wave_height(heard: Option<f32>, time: f32, bar: usize, reduced: bool) -> f32 {
    // The middle reaches higher than the edges, and no two bars keep step.
    const REACH: [f32; BARS] = [0.6, 0.85, 1.0, 0.85, 0.6];
    const PACE: [f32; BARS] = [9.0, 12.0, 10.0, 14.0, 8.0];
    let bar = bar % BARS;
    let phase = bar as f32 * 1.9;
    let swell = |speed: f32, phase: f32| 0.5 + 0.5 * (time * speed + phase).sin();
    let Some(level) = heard else {
        return BAR_LOW + if reduced { 0.0 } else { 10.0 * swell(6.0, bar as f32 * 1.1) };
    };
    // A power well under 1, so that speech (well under 1) moves the bars; `max` also turns NaN to 0.
    let loud = level.max(0.0).min(1.0).powf(0.35);
    let (swing, ripple) = if reduced { (1.0, 0.0) } else { (0.3 + 0.7 * swell(PACE[bar], phase), 2.0 * (1.0 - loud) * swell(3.0, phase)) };
    (BAR_LOW + (BAR_HIGH - BAR_LOW) * loud * REACH[bar] * swing + ripple).min(BAR_HIGH)
}

/// One frame toward `to`: quickly up, more slowly down, so no bar jumps.
fn ease(from: f32, to: f32) -> f32 {
    if (to - from).abs() < 0.1 {
        return to;
    }
    from + (to - from) * if to > from { 0.5 } else { 0.2 }
}

/// WCAG contrast of two opaque colours.
pub(crate) fn contrast(a: Hsla, b: Hsla) -> f32 {
    let light = |color: Hsla| {
        let color = gpui::Rgba::from(color);
        let ch = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * ch(color.r) + 0.7152 * ch(color.g) + 0.0722 * ch(color.b)
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The alpha of the bar's fill (VADR-28): the lowest, never under 0.90, at which
/// `ink` on `surface` keeps 4.5 : 1 with each of `behind` showing through.
pub(super) fn bar_alpha(surface: Hsla, ink: Hsla, behind: [Hsla; 2]) -> f32 {
    (90..100u8).map(|a| f32::from(a) / 100.0).find(|&a| behind.iter().all(|under| contrast(ink, under.blend(surface.opacity(a))) >= 4.5)).unwrap_or(1.0)
}

/// Where `at` lies in the free room, 0 to 1; with no room, what it `was`.
fn share(at: Pixels, free: Pixels, was: f32) -> f32 {
    if free > Pixels::ZERO { (at / free).clamp(0.0, 1.0) } else { was }
}

/// X11 repeats a held key as presses alone, or as release and press.
const BOUNCES: bool = cfg!(any(target_os = "linux", target_os = "freebsd"));

/// Whether a press of a key that is down already is its repeat. macOS keeps back the
/// key-up of a key let go while Cmd is down, so there a press that is no repeat is a new
/// one. X11 does not tell them apart, but lets every key-up through; Wayland marks them.
fn repeats(window: &Window) -> bool {
    window.key_is_held() || BOUNCES
}

fn runs_voice(action: &dyn Action) -> bool {
    let action = action.as_any();
    action.downcast_ref::<ShellAction>().is_some_and(|a| a.id() == "voice.toggle")
        || action.downcast_ref::<crate::keys::CommandBinding>().is_some_and(|b| b.command().is_ok_and(|(name, _)| name == "voice.toggle"))
}

impl Talk {
    pub(super) fn new(window: &mut Window, cx: &mut Context<AppWindow>) -> Self {
        let here = window.window_handle();
        let me = cx.weak_entity();
        // Before any binding or terminal sees the key.
        let before: &mut App = cx;
        let intercept = before.intercept_keystrokes(move |ev, window, cx| {
            if window.window_handle() == here && me.update(cx, |this, cx| this.voice_takes_key(&ev.keystroke, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        let me = cx.weak_entity();
        let after: &mut App = cx;
        let observe = after.observe_keystrokes(move |ev, window, cx| {
            if window.window_handle() == here && ev.action.as_deref().is_some_and(runs_voice) {
                let _ = me.update(cx, |this, _| {
                    this.talk.held = Some(Held { key: ev.keystroke.key.clone(), modifiers: ev.keystroke.modifiers });
                });
            }
        });
        // It never listens while another program has the keyboard.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.voice_feed(Input::Unfocused, Instant::now());
                (this.talk.held, this.talk.enter_down, this.talk.next) = (None, false, None);
                // The system's question takes the keyboard: hear of it before stopping.
                this.voice_poll(window, cx);
                this.voice_stop(cx);
            }
        });
        Talk { shown: None, leaving: None, fade: None, place: None, held: None, keys: Shortcut::new(BOUNCES), struck: Instant::now(), next: None, silent: false, strip: None, asking: false, submit: None, hand_since: Instant::now(), spoke_at: None, enter_down: false, aimed: false, started: Instant::now(), levelled: false, ready: false, preparing: None, unworded: None, wave: [BAR_LOW; BARS], frames: 0, timer: None, _keys: [intercept, observe, activation] }
    }
}

impl AppWindow {
    /// Whether voice typing uses this key up, so nothing else may get it.
    fn voice_takes_key(&mut self, key: &Keystroke, window: &Window, cx: &mut Context<Self>) -> bool {
        // Before anything else: how long a key was down goes by when it arrived.
        self.talk.struck = Instant::now();
        // A repeat the system marks as one is never a press.
        let marked = window.key_is_held();
        // The held shortcut repeating.
        if let Some(held) = &self.talk.held
            && held.key.eq_ignore_ascii_case(&key.key)
        {
            // X11 marks none, but no key-up is lost there: still down, it is a repeat.
            if marked || BOUNCES || !held.modifiers.platform {
                self.voice_feed(Input::Repeat, self.talk.struck);
                return true;
            }
            self.talk.held = None;
        }
        // Nor after the hold was forgotten, as when the window was left.
        if marked && cx.key_bindings().borrow().bindings_for_input(std::slice::from_ref(key), &window.context_stack()).0.first().is_some_and(|b| runs_voice(b.action())) {
            return true;
        }
        if key.key == "enter" {
            return self.voice_takes_enter(key.modifiers, window, cx);
        }
        // Esc, also with the shortcut's modifiers still down.
        if key.key != "escape" || (key.modifiers.modified() && self.talk.held.is_none()) || voice::phase() == Phase::Idle {
            return false;
        }
        // First the recording asked for next, not the one still finishing.
        if self.voice_feed(Input::Escape, self.talk.struck) == Do::Forget {
            self.talk.next = None;
        } else {
            voice::cancel();
            self.talk.strip = None;
        }
        cx.notify();
        true
    }

    /// Enter while talking stops and sends, if the terminal that will get the words has the keyboard.
    fn voice_takes_enter(&mut self, modifiers: Modifiers, window: &Window, cx: &mut Context<Self>) -> bool {
        // The one already taken, repeating.
        if self.talk.enter_down && repeats(window) {
            return true;
        }
        self.talk.enter_down = false;
        // With the shortcut still down, its modifiers come along.
        let meant = !modifiers.modified() || self.talk.held.as_ref().is_some_and(|held| held.modifiers == modifiers);
        if !meant || self.talk.asking || voice::phase() == Phase::Idle {
            return false;
        }
        // While an input method is composing, Enter is its own.
        if !self.voice_aimed(window).is_some_and(|view| !view.read(cx).composing()) {
            return false;
        }
        (self.talk.submit, self.talk.enter_down) = (Some(Instant::now()), true);
        if self.voice_feed(Input::Enter, self.talk.struck) == Do::Stop {
            self.voice_stop(cx);
        }
        cx.notify();
        true
    }

    /// The terminal the words are for, while it has the keyboard.
    fn voice_aimed(&self, window: &Window) -> Option<&Entity<TerminalView>> {
        let Some(Strip::Live { address, .. }) = &self.talk.strip else { return None };
        self.terms.values().find(|t| t.address == *address && t.focus.is_focused(window)).map(|t| &t.view)
    }

    /// The shortcut's machine, told how the recording stands and then `input`.
    fn voice_feed(&mut self, input: Input, at: Instant) -> Do {
        self.talk.keys.feed(Input::Phase(voice::phase()), at);
        self.talk.keys.feed(input, at)
    }

    /// A key came up, or the modifiers changed to `down`.
    pub(super) fn voice_let_go(&mut self, key_up: Option<&str>, down: Modifiers, cx: &mut Context<Self>) {
        let at = Instant::now();
        if key_up == Some("enter") {
            self.talk.enter_down = false;
        }
        let Some(by_key) = self.talk.held.as_ref().and_then(|held| held.let_go(key_up, down)) else { return };
        self.talk.held = None;
        cx.notify();
        let done = self.voice_feed(if by_key { Input::Release } else { Input::ModifierUp }, at);
        self.voice_released(done, cx);
        if by_key && BOUNCES {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BOUNCE).await;
                let _ = this.update(cx, |this, cx| {
                    let done = this.voice_feed(Input::Tick, at + BOUNCE);
                    this.voice_released(done, cx);
                });
            })
            .detach();
        }
    }

    /// Does what letting go of the shortcut came to.
    fn voice_released(&mut self, done: Do, cx: &mut Context<Self>) {
        match done {
            Do::Stop => self.voice_stop(cx),
            Do::Forget => {
                self.talk.next = None;
                cx.notify();
            }
            _ => {}
        }
    }

    fn voice_stop(&mut self, cx: &mut Context<Self>) {
        if voice::phase() == Phase::Listening && !self.talk.asking {
            voice::stop();
            cx.notify();
        }
    }

    /// The shortcut was pressed, or its command ran.
    pub(super) fn voice_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let at = self.talk.struck;
        // The machine first: a press that is only X11's repeat looks for no terminal.
        match self.voice_feed(Input::Press(settings::get().voice.mode), at) {
            Do::Start => {
                let address = self.voice_target(window)?;
                self.voice_begin(address, window, cx)?;
            }
            // The system's question is up: the press takes the recording back.
            Do::Stop if self.talk.asking => {
                voice::cancel();
                self.talk.strip = None;
            }
            Do::Stop => self.voice_stop(cx),
            Do::Remember => match self.voice_target(window) {
                Ok(address) => self.talk.next = Some(address),
                // Without a terminal nothing is asked for.
                Err(why) => {
                    self.voice_feed(Input::Escape, at);
                    return Err(why);
                }
            },
            Do::Forget => self.talk.next = None,
            Do::Nothing => {}
        }
        cx.notify();
        Ok(())
    }

    /// Says why, in place of a failure still showing: quick presses do not stack them.
    pub(super) fn voice_failed(&mut self, why: &str, window: &mut Window, cx: &mut Context<Self>) {
        const ID: &str = "voice-failed";
        self.remove_overlay(ID, window, cx);
        let spec = serde_json::json!({"kind": "toast", "notification": {"title": "Voice typing", "body": why, "level": "error"}});
        self.open_overlay(ID.into(), spec, window, cx);
    }

    /// The terminal a recording started now would be for, or why none can.
    fn voice_target(&self, window: &Window) -> Result<String, String> {
        if !settings::get().voice.enabled {
            return Err("Voice typing is off: turn it on in Settings > 0x Modes.".into());
        }
        window
            .is_window_active()
            // Not its find field: what is said there is not for the shell.
            .then(|| self.terms.values().find(|t| t.focus.is_focused(window)))
            .flatten()
            .map(|t| t.address.clone())
            .ok_or_else(|| "Click into a terminal first, then start voice typing.".into())
    }

    /// Starts listening for the terminal at `address`.
    fn voice_begin(&mut self, address: String, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        voice::start(settings::get().voice.model.as_deref())?;
        // One asked for is this one, or was cancelled with the recording before.
        self.talk.next = None;
        self.talk.place = voice_place();
        (self.talk.hand_since, self.talk.spoke_at) = (Instant::now(), None);
        self.talk.strip = Some(Strip::Live { address, level: 0.0, committed: String::new(), tentative: String::new(), typed: (0, 0) });
        (self.talk.wave, self.talk.frames, self.talk.asking, self.talk.submit, self.talk.aimed) = ([BAR_LOW; BARS], 0, false, None, true);
        (self.talk.started, self.talk.levelled, self.talk.silent, self.talk.ready, self.talk.preparing, self.talk.unworded) = (cx.background_executor().now(), false, false, false, None, None);
        // It draws the wave too, about 30 times a second, and ends with the recording.
        self.talk.timer = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                if !this.update_in(cx, |this, window, cx| this.voice_poll(window, cx)).unwrap_or(false) {
                    break;
                }
            }
        }));
        cx.notify();
        Ok(())
    }

    /// Begins the recording asked for while the last one was finishing, or says why not.
    fn voice_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.talk.keys.feed(Input::Phase(voice::phase()), Instant::now()) != Do::Start {
            return;
        }
        let Some(address) = self.talk.next.take() else { return };
        let begun = if !self.terms.values().any(|t| t.address == address && t.view.read(cx).takes_input()) {
            Err("Voice typing did not start again: that terminal is gone.".into())
        } else if self.talk.strip.is_some() {
            // Words that still wait to be copied are not written over.
            Err("Voice typing did not start again: copy the words that were not typed first.".into())
        } else {
            self.voice_begin(address, window, cx)
        };
        if let Err(why) = begun {
            self.voice_failed(&why, window, cx);
        }
    }

    /// Takes what the recording has to tell; whether there is more to come.
    fn voice_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        while let Some(update) = voice::poll() {
            self.voice_update(update, window, cx);
        }
        if voice::phase() != Phase::Idle {
            // Its terminal is closed, not merely hidden: nothing more is to be heard for it.
            if let Some(Strip::Live { address, .. }) = &self.talk.strip
                && !self.terms.values().any(|t| t.address == *address)
            {
                self.voice_stop(cx);
            }
            // The hint offers Enter only where it would be taken.
            let aimed = self.voice_aimed(window).is_some();
            if aimed != self.talk.aimed {
                self.talk.aimed = aimed;
                cx.notify();
            }
            let now = cx.background_executor().now();
            if !self.talk.levelled && !self.talk.silent && now.duration_since(self.talk.started) >= LOADING {
                self.talk.silent = true;
                cx.notify();
            }
            let preparing = match self.talk.preparing {
                Some(shown) => (!self.talk.ready || now.duration_since(shown) < LOADING).then_some(shown),
                None => (!self.talk.ready && self.talk.levelled && now.duration_since(self.talk.started) >= LOADING).then_some(now),
            };
            if preparing != self.talk.preparing {
                self.talk.preparing = preparing;
                cx.notify();
            }
            if self.talk.unworded.is_some_and(|heard| now.duration_since(heard) >= WORDLESS) {
                self.talk.unworded = None;
                cx.notify();
            }
            self.voice_wave(cx);
            return true;
        }
        // Cancelled from elsewhere (model deleted, voice turned off).
        self.talk.keys.feed(Input::Escape, Instant::now());
        self.talk.next = None;
        if matches!(self.talk.strip, Some(Strip::Live { .. })) {
            self.talk.strip = None;
            cx.notify();
        }
        false
    }

    /// The wave's next frame; the window is drawn again only if a bar moved.
    fn voice_wave(&mut self, cx: &mut Context<Self>) {
        let Some(Strip::Live { level, .. }) = &self.talk.strip else { return };
        if self.talk.asking {
            return;
        }
        let heard = (voice::phase() != Phase::Finishing).then_some(*level);
        self.talk.frames = self.talk.frames.wrapping_add(1);
        let (time, reduced) = (self.talk.frames as f32 / 30.0, cx.reduce_motion());
        let before = self.talk.wave;
        for (bar, height) in self.talk.wave.iter_mut().enumerate() {
            *height = ease(*height, wave_height(heard, time, bar, reduced));
        }
        // The dots pulse with the same frames.
        if self.talk.wave != before || (!reduced && self.voice_dots()) {
            cx.notify();
        }
    }

    /// Whether what was said is still being worked on.
    fn voice_dots(&self) -> bool {
        !self.talk.asking && (self.talk.unworded.is_some() || voice::phase() == Phase::Finishing)
    }

    /// The bars, each glowing in its own colour: the theme's `wave`, else its accent.
    fn render_wave(&self) -> Div {
        let theme = settings::theme();
        let light = c("popover").l > 0.5;
        div()
            .flex_none()
            .w(settings::z(36.0))
            .h(settings::z(BAR_HIGH))
            .flex()
            .items_center()
            .gap(settings::z(4.0))
            .children(self.talk.wave.iter().enumerate().map(|(bar, &height)| {
                let color = c(theme.get(&format!("wave{}", bar + 1)).map_or("accent", String::as_str));
                let loud = (height - BAR_LOW) / (BAR_HIGH - BAR_LOW);
                let (strength, blur) = if light { (0.25 + 0.3 * loud, 3.0 + 4.0 * loud) } else { (0.3 + 0.5 * loud, 4.0 + 6.0 * loud) };
                let glow = BoxShadow { color: color.opacity(strength), offset: point(px(0.0), px(0.0)), blur_radius: settings::z(blur), spread_radius: px(0.0), inset: false };
                div().flex_none().w(settings::z(4.0)).h(settings::z(height)).rounded_full().bg(color).shadow(vec![glow])
            }))
    }

    pub(super) fn voice_update(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Strip::Live { level, committed, tentative, .. }) = &mut self.talk.strip else { return };
        match update {
            Update::Asking => {
                (self.talk.asking, self.talk.wave) = (true, [BAR_LOW; BARS]);
                cx.notify();
            }
            Update::Allowed => {
                self.talk.strip = None;
                cx.notify();
                let keys = settings::get().voice.shortcut.clone();
                let shortcut = voice::shortcut(&keys).map_or(keys, |stroke| voice::label(&stroke));
                let how = match settings::get().voice.mode {
                    Mode::Toggle => format!("Press {shortcut} to start and again to stop."),
                    Mode::Hold => format!("Hold {shortcut} while you talk."),
                    Mode::Auto => format!("Hold or tap {shortcut} and talk."),
                };
                self.layout_notice("Voice typing", &format!("The microphone is ready. {how}"), window, cx);
            }
            // The wave's next frame shows it.
            Update::Level(heard) => {
                (*level, self.talk.levelled) = (heard, true);
                if heard > HEARD && self.talk.unworded.replace(cx.background_executor().now()).is_none() {
                    cx.notify();
                }
            }
            Update::Ready => self.talk.ready = true,
            Update::Partial { committed: now, tentative: next } => {
                // Words show that the model is loaded, too.
                self.talk.ready = true;
                if (&*committed, &*tentative) != (&now, &next) {
                    self.talk.unworded = None;
                }
                (*committed, *tentative) = (now, next);
                cx.notify();
                self.voice_type_phrase(cx);
            }
            Update::Text(text) => {
                self.voice_deliver(&text, self.talk.submit, cx);
                self.voice_next(window, cx);
            }
            Update::Failed { reason, text } => {
                self.voice_deliver(&text, None, cx);
                self.voice_failed(&reason, window, cx);
                self.voice_next(window, cx);
            }
        }
    }

    /// What the person last put by hand into the terminal at `address`, in any pane that
    /// shows it: when, and whether it ended in a space.
    fn voice_by_hand(&self, address: &str, cx: &App) -> Option<(Instant, bool)> {
        self.terms.values().filter(|t| t.address == address).filter_map(|t| t.view.read(cx).by_hand.get()).max_by_key(|hand| hand.0)
    }

    /// Pastes `text` into the terminal at `address`; false if none takes it.
    fn voice_paste(&mut self, address: &str, text: &str, cx: &mut Context<Self>) -> bool {
        let typed = self.terms.values().filter(|t| t.address == address).any(|t| t.view.update(cx, |v, _| v.type_text(text)));
        if typed {
            self.talk.spoke_at = Some(cx.background_executor().now());
        }
        typed
    }

    /// Types the phrases a pause has finished, unless the person has typed there by hand (VADR-29).
    fn voice_type_phrase(&mut self, cx: &mut Context<Self>) {
        let Some(Strip::Live { address, committed, typed, .. }) = &self.talk.strip else { return };
        let text = clean(committed.get(typed.1..).unwrap_or_default());
        if text.is_empty() {
            return;
        }
        let (address, next) = (address.clone(), (typed.1, committed.len()));
        // Its program has ended, or it is gone: the recording ends, and its end keeps the rest on the bar.
        if !self.terms.values().any(|t| t.address == address && t.view.read(cx).takes_input()) {
            return self.voice_stop(cx);
        }
        if self.voice_by_hand(&address, cx).is_some_and(|(at, _)| at > self.talk.hand_since) {
            return;
        }
        if self.voice_paste(&address, &text, cx)
            && let Some(Strip::Live { typed, .. }) = &mut self.talk.strip
        {
            *typed = next;
        }
    }

    /// Ends the strip: what of the text is not typed yet goes to the terminal the
    /// recording began in, or stays to be copied.
    fn voice_deliver(&mut self, text: &str, submit: Option<Instant>, cx: &mut Context<Self>) {
        let Some(Strip::Live { address, typed: (_, typed), .. }) = self.talk.strip.take() else { return };
        cx.notify();
        let rest = clean(text.get(typed..).unwrap_or_default());
        // Enter also when the pauses took all of it.
        let submit = submit.filter(|_| typed > 0 || !rest.is_empty());
        if !rest.is_empty() {
            // Apart from what was written by hand meanwhile.
            let apart = self.voice_by_hand(&address, cx).is_some_and(|(at, spaced)| at > self.talk.hand_since && !spaced);
            let line = if apart { format!(" {rest}") } else { rest.clone() };
            if !self.voice_paste(&address, &line, cx) {
                self.talk.strip = Some(Strip::Kept(rest.trim_end().to_owned()));
                return;
            }
        }
        if let Some(entered) = submit {
            self.voice_enter(address, entered, cx);
        }
    }

    /// Voice's Enter (VADR-24): 200 ms after its last words, apart from them, or a
    /// program takes it as part of the paste (the core's own gap for agents); and
    /// not at all if anything was put in by hand since Enter was pressed.
    fn voice_enter(&self, address: String, entered: Instant, cx: &mut Context<Self>) {
        let since = self.talk.spoke_at.map_or(Duration::ZERO, |at| cx.background_executor().now().saturating_duration_since(at));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(200).saturating_sub(since)).await;
            let _ = this.update(cx, |this, cx| {
                if this.voice_by_hand(&address, cx).is_none_or(|(at, _)| at <= entered) {
                    this.terms.values().filter(|t| t.address == address).any(|t| t.view.update(cx, |v, cx| {
                        // It belongs to words already put in: hints opened since do not lose it.
                        v.close_hints(cx);
                        v.press_enter()
                    }));
                }
            });
        })
        .detach();
    }

    /// What the strip says now; none without a strip.
    fn voice_face(&self) -> Option<Face> {
        Some(match self.talk.strip.as_ref()? {
            Strip::Live { address, committed, tentative, typed, .. } => {
                let finishing = voice::phase() == Phase::Finishing;
                let asking = self.talk.asking;
                let status = match (asking, finishing) {
                    (true, _) => "Your Mac is asking to use the microphone. Choose Allow.",
                    // The dots stand for "...".
                    (false, true) => "Finishing",
                    (false, false) if self.talk.silent && !self.talk.levelled => "Starting the microphone",
                    (false, false) if self.talk.preparing.is_some() => "Getting ready, keep talking",
                    (false, false) => "Listening",
                };
                // Only the end is shown, so only the end is laid out.
                // What is not typed yet; right after a phrase was typed, that one, dimmed, until new words come.
                let rest = committed.get(typed.1..).unwrap_or_default();
                let (said, dim_from) = if rest.trim().is_empty() && tentative.trim().is_empty() {
                    shown_words("", committed.get(typed.0..typed.1).unwrap_or_default())
                } else {
                    shown_words(rest, tentative)
                };
                // With the shortcut down, Esc comes with its modifiers: Ctrl+Shift+Esc is Windows' Task Manager.
                let held = self.talk.held.is_some();
                let lets_go = held && self.talk.keys.held_in().is_some_and(|mode| mode != Mode::Toggle);
                let hint = match (asking, finishing) {
                    (true, _) => "Esc cancels",
                    _ if self.talk.next.is_some() => "Then listening again · Esc takes that back",
                    _ if self.talk.submit.is_some() && held => "Sending...",
                    _ if self.talk.submit.is_some() => "Sending... · Esc cancels",
                    (false, false) if lets_go && !self.talk.aimed => "Let go to finish",
                    (false, false) if lets_go => "Let go to finish · Enter sends",
                    (false, true) if lets_go && !said.is_empty() => "Finishing... · Let go to finish",
                    (false, true) if lets_go => "Let go to finish",
                    (false, true) if !said.is_empty() && !self.talk.aimed => "Finishing... · Esc cancels",
                    (false, true) if !said.is_empty() => "Finishing... · Enter sends · Esc cancels",
                    _ if !self.talk.aimed => "Esc cancels",
                    _ => USUAL_KEYS,
                };
                let hint = if hint == USUAL_KEYS && !said.is_empty() { "" } else { hint }.to_owned();
                Face::Live { address: address.clone(), said, dim_from, status, dots: self.voice_dots(), hint, asking, change: !finishing && !asking }
            }
            Strip::Kept(text) => Face::Kept(text.clone()),
        })
    }

    /// The pane, or agent block, that shows the terminal at `address` in this frame.
    fn voice_slot(&self, address: &str, cx: &App) -> Option<String> {
        let (slot, _) = self.terms.iter().find(|(_, t)| t.address == address && t.view.read(cx).on_screen_this_frame())?;
        let agent = self.agent_block().filter(|_| self.shown_agent().as_deref() == Some(address));
        Some(agent.unwrap_or_else(|| slot.strip_suffix(SWAP).unwrap_or(slot).to_owned()))
    }

    /// Draws the window again every frame for `time`, from `start`.
    fn voice_animate(&mut self, start: Instant, time: Duration, cx: &mut Context<Self>) {
        self.talk.fade = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() || cx.background_executor().now().duration_since(start) >= time {
                    break;
                }
            }
        }));
    }

    /// The bar was let go at `at`: that is its place from now on.
    pub(super) fn voice_bar_dropped(&mut self, at: Point<Pixels>, viewport: Size<Pixels>) {
        let Some(bar) = self.bounds.borrow().get(VOICE_BAR).map(|b| b.size) else { return };
        let was = self.talk.place.unwrap_or(point(0.5, 0.5));
        let place = point(share(at.x, viewport.width - bar.width, was.x), share(at.y, viewport.height - bar.height, was.y));
        self.talk.place = Some(place);
        remember_voice(Some(place));
    }

    /// The bar, over the terminal it is for or where it was dragged to: it rises in, and fades once the strip is gone.
    pub(super) fn render_voice_strip(&mut self, viewport: Size<Pixels>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = cx.background_executor().now();
        let reduced = cx.reduce_motion();
        let face = self.voice_face();
        // The recording ended under a drag: nothing stays grabbed, and the bar stays where it is.
        let same = matches!((&face, &self.talk.shown), (Some(Face::Live { .. }), Some((Face::Live { .. }, _))) | (Some(Face::Kept(_)), Some((Face::Kept(_), _))));
        if !same && self.voice_bar_drag().is_some() {
            self.window_release(viewport, cx);
        }
        let live = match face {
            Some(face) => {
                let since = match &self.talk.shown {
                    Some((_, since)) if self.talk.leaving.is_none() => *since,
                    _ => {
                        self.talk.leaving = None;
                        if !reduced {
                            self.voice_animate(now, FADE_IN, cx);
                        }
                        now
                    }
                };
                self.talk.shown = Some((face, since));
                true
            }
            None => {
                self.talk.shown.as_ref()?;
                let since = match self.talk.leaving {
                    Some(since) => since,
                    None => {
                        self.voice_animate(now, FADE_OUT, cx);
                        *self.talk.leaving.insert(now)
                    }
                };
                // Gone, and its words with it.
                if reduced || now.duration_since(since) >= FADE_OUT {
                    (self.talk.shown, self.talk.leaving, self.talk.fade) = (None, None, None);
                    return None;
                }
                false
            }
        };
        let (face, since) = self.talk.shown.as_ref()?;
        let part = |from: Instant, time: Duration| if reduced { 1.0 } else { (now.duration_since(from).as_secs_f32() / time.as_secs_f32()).min(1.0) };
        let eased = |share: f32| 1.0 - (1.0 - share).powi(3);
        let risen = eased(part(*since, FADE_IN));
        let opacity = match self.talk.leaving {
            // From what it had: it may have left before it was fully there.
            Some(left) => (0.2 + 0.8 * eased(if reduced { 1.0 } else { (left.duration_since(*since).as_secs_f32() / FADE_IN.as_secs_f32()).min(1.0) })) * (1.0 - part(left, FADE_OUT)),
            // Never from nothing: the first frame already shows it.
            None => 0.2 + 0.8 * risen,
        };

        let light = c("popover").l > 0.5;
        // A wide soft shadow and a close one, of the theme's darker colour. They lie
        // under the whole bar, so strong ones would leave nothing to see through it.
        let shade = if light { c("foreground") } else { c("canvas") };
        let shadow = |strength: f32, down: f32, blur: f32, spread: f32| BoxShadow {
            color: shade.opacity(strength),
            offset: point(px(0.0), settings::z(down)),
            blur_radius: settings::z(blur),
            spread_radius: settings::z(spread),
            inset: false,
        };
        let shadows = if light {
            vec![shadow(0.18, 12.0, 32.0, -4.0), shadow(0.12, 3.0, 8.0, 0.0)]
        } else {
            vec![shadow(0.3, 12.0, 32.0, -4.0), shadow(0.2, 3.0, 8.0, 0.0)]
        };
        let surface = bar_surface();
        // Quieter words. Opaque: a see-through highlight would blend back to the full colour.
        let faint = |strength: f32| surface.blend(c("foreground").opacity(strength));
        let see_through = surface.opacity(bar_alpha(surface, c("foreground"), [c("terminal_background"), c("terminal_foreground")]));
        let pill = div()
            .flex()
            .items_center()
            .gap(settings::z(12.0))
            .bg(see_through)
            .rounded(settings::z(14.0))
            .border_1()
            .border_color(if light { c("border") } else { c("foreground").opacity(0.16) })
            .shadow(shadows)
            .opacity(opacity)
            .text_size(settings::z(13.0))
            .line_height(settings::z(18.0))
            .text_color(c("foreground"));

        // The gear at the right end. While a recording's bar has none to press, its room stays, so the words stay put.
        let mut gear = None;
        let (address, pill) = match face {
            Face::Live { address, said, dim_from, status, dots, hint, asking, change: may_change } => {
                // 28 to press; the negative margin puts it 13 from the bar's edge.
                let room = div().flex_none().size(settings::z(28.0)).mr(settings::z(-7.0));
                gear = Some(if live && *may_change {
                    room.id("voice-settings")
                        .debug_selector(|| "voice-settings".to_owned())
                        .group("voice-settings")
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .hover(|s| s.bg(bar_surface().blend(c("foreground").opacity(0.1))))
                        .child(svg().data(GEAR).size(settings::z(16.0)).text_color(faint(DIM)).group_hover("voice-settings", |s| s.text_color(c("foreground"))))
                        .tooltip(|_, cx| cx.new(|_| GearTip).into())
                        // No drag of the bar, and the keyboard stays where it is.
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            // As a second press: the words are still typed.
                            this.voice_stop(cx);
                            this.run("app.settings", json!({ "section": "voice" }), window, cx);
                        }))
                        .into_any_element()
                } else {
                    room.into_any_element()
                });
                let words = if said.is_empty() {
                    div().text_color(faint(DIM)).child(*status)
                } else {
                    let dim = HighlightStyle { color: Some(faint(DIM)), ..Default::default() };
                    let end = said.len();
                    div().child(StyledText::new(said.clone()).with_highlights((*dim_from < end).then_some((*dim_from..end, dim))))
                };
                let line = if *asking {
                    // The question is read in full.
                    words
                } else {
                    // One line, held to the right once it is full: older words are cut off at the left.
                    // One after the other, softly; their room stays while they are away.
                    let pulse = |dot: usize| if reduced { 1.0 } else { 0.65 + 0.35 * (self.talk.frames as f32 * 0.2 - dot as f32 * 1.4).sin() };
                    let waiting = div()
                        .flex_none()
                        .flex()
                        .items_end()
                        .h(settings::z(18.0))
                        .pb(settings::z(5.0))
                        .pl(settings::z(3.0))
                        .gap(settings::z(2.0))
                        .children((0..3).map(|dot| div().size(settings::z(3.0)).rounded_full().bg(faint(DIM).opacity(pulse(dot)))));
                    let words = div()
                        .flex()
                        .child(words.flex_none())
                        .child(if *dots { waiting } else { waiting.invisible() })
                        .flex_none()
                        .min_w_full()
                        .whitespace_nowrap();
                    div().flex().justify_end().overflow_hidden().child(words)
                };
                let pill = pill
                    .px(settings::z(20.0))
                    .py(settings::z(8.0))
                    .map(|p| if *asking { p.min_h(settings::z(52.0)) } else { p.h(settings::z(52.0)) })
                    .child(self.render_wave())
                    .child(
                        div().flex_1().min_w_0()
                            .child(line)
                            .when(!hint.is_empty(), |d| d.child(div().text_size(settings::z(11.0)).line_height(settings::z(14.0)).text_color(faint(DIM)).child(hint.clone()))),
                    );
                (Some(address), pill)
            }
            Face::Kept(text) => {
                let buttons = if live {
                    let full = text.clone();
                    [
                        strip_button("voice-copy", "Copy").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))).into_any_element(),
                        strip_button("voice-dismiss", "Dismiss")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.talk.strip = None;
                                cx.notify();
                            }))
                            .into_any_element(),
                    ]
                } else {
                    [quiet_pill("Copy").into_any_element(), quiet_pill("Dismiss").into_any_element()]
                };
                let pill = pill
                    .pl(settings::z(20.0))
                    .pr(settings::z(13.0))
                    .py(settings::z(10.0))
                    .min_h(settings::z(52.0))
                    .child(
                        div().flex_1().min_w_0()
                            .child(div().text_size(settings::z(11.0)).text_color(faint(DIM)).child("Not typed: that terminal is gone."))
                            .child(div().line_clamp(3).text_ellipsis().child(text.chars().take(400).collect::<String>())),
                    )
                    .children(buttons);
                (None, pill)
            }
        };

        // Taken by the pointer only while it is more than a picture: nothing under it
        // gets a press, and the keyboard stays where it is.
        let held = self.voice_bar_drag().is_some();
        let pill = pill.when(live, |d| {
            d.block_mouse_except_scroll()
                .cursor(if held { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                .on_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    if ev.button != MouseButton::Left {
                        return;
                    }
                    if ev.click_count == 2 {
                        this.talk.place = None;
                        remember_voice(None);
                        cx.notify();
                    } else {
                        this.voice_bar_press(ev.position, cx);
                    }
                }))
        });

        let slot = address.and_then(|address| self.voice_slot(address, cx));
        let panes = self.bounds.clone();
        let drop = settings::z(8.0 * (1.0 - risen));
        let (dragged, place) = (self.voice_bar_drag().flatten(), self.talk.place);
        // Placed while painting, when this frame's panes are measured.
        let placed = canvas(
            move |_, window, cx| {
                let pane = slot.and_then(|slot| panes.borrow().get(&slot).copied()).filter(|p| p.size.width >= settings::z(280.0) && p.size.height >= settings::z(140.0));
                let area = pane.unwrap_or(Bounds::new(Point::default(), viewport));
                // The window's bottom is further from the terminal's last row than a pane's.
                let bottom = if pane.is_some() { 72.0 } else { 109.0 };
                // A place of its own is in the window, and so is its width: the same over any pane.
                let within = if dragged.is_some() || place.is_some() { viewport.width } else { area.size.width };
                let width = settings::z(460.0).min(within - settings::z(32.0));
                // Narrower, less than 120 would be left for the words.
                let gear = gear.filter(|_| width >= settings::z(243.0));
                let mut over = pill.w(width).children(gear).into_any_element();
                let bar = over.layout_as_root(size(AvailableSpace::Definite(viewport.width), AvailableSpace::MinContent), window, cx);
                let free = size(viewport.width - bar.width, viewport.height - bar.height);
                let at = dragged.or_else(|| place.map(|share| point(free.width * share.x, free.height * share.y)));
                let at = at.unwrap_or_else(|| point(area.origin.x + (area.size.width - bar.width) / 2.0, area.bottom() - settings::z(bottom) - bar.height));
                // Wholly inside, also while it rises; a window smaller than the bar shows its left and top.
                let inside = |at: Pixels, free: Pixels| at.min(free).max(Pixels::ZERO);
                let origin = point(inside(at.x, free.width), inside(inside(at.y, free.height) + drop, free.height));
                panes.borrow_mut().insert(VOICE_BAR.to_owned(), Bounds::new(origin, bar));
                over.prepaint_at(origin, window, cx);
                over
            },
            |_, mut over, window, cx| over.paint(window, cx),
        );
        Some(placed.absolute().size_full().into_any_element())
    }
}

/// The bar's fill when nothing shows through it.
fn bar_surface() -> Hsla {
    // Some dark themes draw popovers in the terminal's own colour: lift the bar off it.
    if c("popover").l > 0.5 { c("popover") } else { c("popover").blend(c("foreground").opacity(0.1)) }
}

/// What the gear is for, shown when the pointer rests on it.
struct GearTip;

impl Render for GearTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .m(settings::z(4.0))
            .px(settings::z(8.0))
            .py(settings::z(2.0))
            .bg(bar_surface())
            .text_color(c("foreground"))
            .text_size(settings::z(12.0))
            .border_1()
            .border_color(c("border"))
            .rounded(settings::z(6.0))
            .child("Voice typing settings")
    }
}

/// A button's look, without a hard border: on the bar's surface, one step off it again.
fn quiet_pill(label: &'static str) -> Div {
    div()
        .flex_none()
        .px(settings::z(10.0))
        .py(settings::z(3.0))
        .rounded_full()
        .bg(bar_surface().blend(c("foreground").opacity(0.1)))
        .text_size(settings::z(11.0))
        .text_color(c("foreground").opacity(0.65))
        .child(label)
}

fn strip_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    quiet_pill(label)
        .id(id)
        .cursor_pointer()
        .hover(|s| s.bg(bar_surface().blend(c("foreground").opacity(0.18))).text_color(c("foreground")))
        // The keyboard stays where it is.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
}

#[cfg(test)]
impl Talk {
    /// Whether nothing that was said is still held, to be drawn or typed.
    pub(super) fn holds_no_words(&self) -> bool {
        self.strip.is_none() && self.shown.is_none()
    }
}

#[cfg(test)]
impl AppWindow {
    /// The words' place while there are none, and whether the dots show.
    pub(super) fn voice_status(&self) -> Option<(&'static str, bool)> {
        match self.voice_face()? {
            Face::Live { status, dots, .. } => Some((status, dots)),
            Face::Kept(_) => None,
        }
    }

    /// The line of keys under the words.
    pub(super) fn voice_hint(&self) -> Option<String> {
        match self.voice_face()? {
            Face::Live { hint, .. } => Some(hint),
            Face::Kept(_) => None,
        }
    }
}
