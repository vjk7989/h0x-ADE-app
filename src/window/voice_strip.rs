//! Voice typing in the window: the shortcut's hold and tap, the strip that shows
//! a recording, and where its text goes (VADR-12, 14, 15, 16).
//! Nothing said here is logged or saved.

use super::*;
use crate::voice::{self, Phase, Update};

/// A shortcut held this long ends the recording when let go; sooner, it was a tap.
const HOLD: Duration = Duration::from_millis(400);
const LEVEL_BARS: u8 = 5;

pub(super) struct Talk {
    /// The shortcut, while it is still down.
    pub(super) held: Option<Held>,
    pub(super) strip: Option<Strip>,
    timer: Option<Task<()>>,
    _keys: [Subscription; 3],
}

pub(super) enum Strip {
    /// A recording for the terminal at `address`; `level` is how many bars are lit.
    Live { address: String, level: u8, committed: String, tentative: String },
    /// Text whose terminal is gone.
    Kept(String),
}

pub(super) struct Held {
    pub(super) key: String,
    pub(super) modifiers: Modifiers,
    pub(super) since: Instant,
}

impl Held {
    /// `None`: still down. Else it was let go (its key up, or one of its
    /// modifiers gone), and whether it was held long enough to end the recording.
    pub(super) fn let_go(&self, key_up: Option<&str>, down: Modifiers, now: Instant) -> Option<bool> {
        let had = self.modifiers;
        let let_go = key_up.is_some_and(|key| key.eq_ignore_ascii_case(&self.key))
            || (had.control && !down.control)
            || (had.alt && !down.alt)
            || (had.shift && !down.shift)
            || (had.platform && !down.platform);
        let_go.then(|| now.duration_since(self.since) >= HOLD)
    }
}

/// What is typed for `text`: one line with no control characters and a space
/// after it, so Enter is never sent and two recordings do not run together.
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
            if window.window_handle() == here && me.update(cx, |this, cx| this.voice_takes_key(&ev.keystroke, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        let me = cx.weak_entity();
        let after: &mut App = cx;
        let observe = after.observe_keystrokes(move |ev, window, cx| {
            if window.window_handle() == here && ev.action.as_deref().is_some_and(runs_voice) {
                let _ = me.update(cx, |this, _| {
                    this.talk.held.get_or_insert_with(|| Held { key: ev.keystroke.key.clone(), modifiers: ev.keystroke.modifiers, since: Instant::now() });
                });
            }
        });
        // It never listens while another program has the keyboard.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.talk.held = None;
                this.voice_stop(cx);
            }
        });
        Talk { held: None, strip: None, timer: None, _keys: [intercept, observe, activation] }
    }
}

impl AppWindow {
    /// Whether voice typing uses this key up, so nothing else may get it.
    fn voice_takes_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        // The held shortcut repeating.
        if self.talk.held.as_ref().is_some_and(|held| held.key.eq_ignore_ascii_case(&key.key)) {
            return true;
        }
        // Esc, also with the shortcut's modifiers still down.
        if key.key != "escape" || (key.modifiers.modified() && self.talk.held.is_none()) || voice::phase() == Phase::Idle {
            return false;
        }
        voice::cancel();
        self.talk.strip = None;
        cx.notify();
        true
    }

    /// A key came up, or the modifiers changed to `down`.
    pub(super) fn voice_let_go(&mut self, key_up: Option<&str>, down: Modifiers, cx: &mut Context<Self>) {
        let Some(ends) = self.talk.held.as_ref().and_then(|held| held.let_go(key_up, down, Instant::now())) else { return };
        self.talk.held = None;
        cx.notify();
        if ends {
            self.voice_stop(cx);
        }
    }

    fn voice_stop(&mut self, cx: &mut Context<Self>) {
        if voice::phase() == Phase::Listening {
            voice::stop();
            cx.notify();
        }
    }

    pub(super) fn voice_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        match voice::phase() {
            Phase::Listening => self.voice_stop(cx),
            Phase::Finishing => {}
            Phase::Idle => {
                let settings = settings::get();
                if !settings.voice.enabled {
                    return Err("Voice typing is off: turn it on in Settings > Voice.".into());
                }
                let address = window
                    .is_window_active()
                    // Not its find field: what is said there is not for the shell.
                    .then(|| self.terms.values().find(|t| t.focus.is_focused(window)))
                    .flatten()
                    .map(|t| t.address.clone())
                    .ok_or("Click into a terminal first, then start voice typing.")?;
                voice::start(settings.voice.model.as_deref())?;
                self.talk.strip = Some(Strip::Live { address, level: 0, committed: String::new(), tentative: String::new() });
                self.talk.timer = Some(cx.spawn_in(window, async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(50)).await;
                        if !this.update_in(cx, |this, window, cx| this.voice_poll(window, cx)).unwrap_or(false) {
                            break;
                        }
                    }
                }));
                cx.notify();
            }
        }
        Ok(())
    }

    /// Takes what the recording has to tell; whether there is more to come.
    fn voice_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        while let Some(update) = voice::poll() {
            self.voice_update(update, window, cx);
        }
        if voice::phase() != Phase::Idle {
            return true;
        }
        // Cancelled from elsewhere (model deleted, voice turned off).
        if matches!(self.talk.strip, Some(Strip::Live { .. })) {
            self.talk.strip = None;
            cx.notify();
        }
        false
    }

    pub(super) fn voice_update(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Strip::Live { level, committed, tentative, .. }) = &mut self.talk.strip else { return };
        match update {
            Update::Level(heard) => {
                // The square root, so that speech (well under 1) moves the bars.
                let lit = (heard.sqrt() * f32::from(LEVEL_BARS)).round() as u8;
                if std::mem::replace(level, lit) != lit {
                    cx.notify();
                }
            }
            Update::Partial { committed: now, tentative: next } => {
                (*committed, *tentative) = (now, next);
                cx.notify();
            }
            Update::Text(text) => self.voice_deliver(&text, cx),
            Update::Failed { reason, text } => {
                self.voice_deliver(&text, cx);
                self.error_toast("Voice typing", &reason, window, cx);
            }
        }
    }

    /// Ends the strip: the text goes to the terminal the recording began in, or stays to be copied.
    fn voice_deliver(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(Strip::Live { address, .. }) = self.talk.strip.take() else { return };
        cx.notify();
        let text = clean(text);
        if !text.is_empty() && !self.terms.values().filter(|t| t.address == address).any(|t| t.view.read(cx).type_text(&text)) {
            self.talk.strip = Some(Strip::Kept(text.trim_end().to_owned()));
        }
    }

    pub(super) fn render_voice_strip(&self, viewport: Size<Pixels>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let strip = self.talk.strip.as_ref()?;
        let card = div()
            .w(settings::z(480.0).min(viewport.width - settings::z(24.0)))
            .p(settings::z(10.0))
            .flex()
            .items_center()
            .gap(settings::z(10.0))
            .bg(c("popover"))
            .border_1()
            .border_color(c("border"))
            .rounded_lg()
            .shadow_lg()
            .text_size(settings::z(13.0))
            .line_height(settings::z(18.0))
            .text_color(c("foreground"));
        let card = match strip {
            Strip::Live { level, committed, tentative, .. } => {
                let finishing = voice::phase() == Phase::Finishing;
                let status = if finishing { "Finishing..." } else { "Listening..." };
                // Only the end is shown, so only the end is laid out.
                let (said, dim_from) = shown_words(committed, tentative);
                // With the shortcut down, Esc comes with its modifiers: Ctrl+Shift+Esc is Windows' Task Manager.
                let cancel = if self.talk.held.is_some() { "Let go to finish" } else { "Esc cancels" };
                let hint = if finishing && !said.is_empty() { format!("Finishing... · {cancel}") } else { cancel.to_owned() };
                let words = if said.is_empty() {
                    div().text_color(c("dim")).child(status)
                } else {
                    let dim = HighlightStyle { color: Some(c("dim")), ..Default::default() };
                    let end = said.len();
                    div().child(StyledText::new(said).with_highlights((dim_from < end).then_some((dim_from..end, dim))))
                };
                card.child(microphone())
                    .child(div().flex_none().flex().items_end().gap(settings::z(2.0)).children((1..=LEVEL_BARS).map(|bar| {
                        div()
                            .w(settings::z(3.0))
                            .h(settings::z(3.0 + 3.0 * f32::from(bar)))
                            .rounded_full()
                            .bg(c(if bar <= *level { "foreground" } else { "border" }))
                    })))
                    .child(
                        div().flex_1().min_w_0()
                            // Two lines, held to the bottom: older words leave at the top.
                            .child(div().max_h(settings::z(36.0)).overflow_hidden().flex().flex_col().justify_end().child(words.flex_none().w_full()))
                            .child(div().text_size(settings::z(11.0)).text_color(c("dim")).child(hint)),
                    )
            }
            Strip::Kept(text) => {
                let full = text.clone();
                card.child(
                    div().flex_1().min_w_0()
                        .child(div().text_size(settings::z(11.0)).text_color(c("dim")).child("Not typed: that terminal is gone."))
                        .child(div().line_clamp(3).child(text.chars().take(400).collect::<String>())),
                )
                .child(strip_button("voice-copy", "Copy").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))))
                .child(strip_button("voice-dismiss", "Dismiss").on_click(cx.listener(|this, _, _, cx| {
                    this.talk.strip = None;
                    cx.notify();
                })))
            }
        };
        // No hitbox but the buttons': other clicks reach what is underneath.
        Some(div().absolute().left_0().right_0().bottom(settings::z(32.0)).flex().justify_center().child(card).into_any_element())
    }
}

fn microphone() -> Div {
    let part = |w: f32, h: f32| div().w(settings::z(w)).h(settings::z(h)).rounded_full().bg(c("foreground"));
    div().flex_none().flex().flex_col().items_center().gap(settings::z(1.0))
        .child(part(8.0, 12.0))
        .child(part(2.0, 3.0))
        .child(part(10.0, 2.0))
}

fn strip_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(settings::z(10.0))
        .py(settings::z(3.0))
        .rounded_md()
        .border_1()
        .border_color(c("border"))
        .cursor_pointer()
        .hover(|s| s.bg(c("raised")))
        .occlude()
        // The keyboard stays where it is.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .child(label)
}
