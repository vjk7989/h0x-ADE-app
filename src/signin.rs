//! The sign-in screen: shown instead of the main window until this computer has signed in or
//! skipped once (auth.rs keeps the marker). The browser does the signing in; this window only
//! waits for it. Then the main window opens.
//!
//! The look: solid cards on a page, a dot-matrix mark and falling code in the margins.
//! Colors are this screen's own fixed palette, light or dark, read as theme tokens (`settings::color`).

use crate::mods::Request;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The HyperOx mark, the same asset the workspace chrome ships.
const MARK: &[u8] = include_bytes!("../defaults/mods/workspace-chrome/hyperox-mark.svg");
// Lucide, stroke 1.5 (cook/SPEC.md section 9).
// Duotone icons (cook/SPEC-v2.md section 5): a soft fill layer and a line layer, painted in two tints.
const OBSERVE_FILL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000"><rect x="3" y="4.5" width="18" height="15" rx="3.5"/></svg>"##;
const OBSERVE_LINE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4.5" width="18" height="15" rx="3.5"/><path d="M6.5 14h2.5l1.75-4 2.5 7 1.75-3H17.5"/><circle cx="17.5" cy="14" r="1.25" fill="#000" stroke="none"/></svg>"##;
const PII_FILL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000"><path d="M12 3 5 5.8v5.4c0 4.6 2.9 8.1 7 9.8 4.1-1.7 7-5.2 7-9.8V5.8z"/></svg>"##;
const PII_LINE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 5 5.8v5.4c0 4.6 2.9 8.1 7 9.8 4.1-1.7 7-5.2 7-9.8V5.8z"/><path d="M9.5 15.5h5"/><circle cx="9" cy="11.5" r="1.1" fill="#000" stroke="none"/><circle cx="12" cy="11.5" r="1.1" fill="#000" stroke="none"/><circle cx="15" cy="11.5" r="1.1" fill="#000" stroke="none"/></svg>"##;
const GLOBE_FILL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000"><circle cx="12" cy="12" r="9"/></svg>"##;
const GLOBE_LINE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3c2.6 2.5 3.9 5.5 3.9 9s-1.3 6.5-3.9 9c-2.6-2.5-3.9-5.5-3.9-9S9.4 5.5 12 3z"/></svg>"##;
const CHAIN_FILL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000"><path d="M8 3.5 13 6.3v5.6L8 14.7 3 11.9V6.3z"/></svg>"##;
const CHAIN_LINE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3.5 13 6.3v5.6L8 14.7 3 11.9V6.3z"/><path d="M3 6.3 8 9.1l5-2.8M8 9.1v5.6"/><path d="M16 11.2 21 14v5.6l-5 2.8-5-2.8V17"/><path d="M16 16.8l5-2.8M16 16.8v5.6"/></svg>"##;
const OPEN_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>"##;
const ARROW_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M7 7h10v10"/><path d="M7 17 17 7"/></svg>"##;
const ALERT_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 8v4.5"/><circle cx="12" cy="16" r="1" fill="#000" stroke="none"/></svg>"##;
/// An arc of 270 degrees.
const SPIN_ARC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.5" stroke-linecap="round"><path d="M12 3a9 9 0 1 1-9 9"/></svg>"##;

const TAGLINE: &str = "Your one-stop ADE for development, security and observability.";
const SIGN_IN: &str = "Sign in with your browser";
const TRY_AGAIN: &str = "Try again";
const PERKS_LEAD: &str = "Coming soon";
/// The line layer of each perk's icon and its name; `PERK_FILLS` holds the fill layers, `PERK_IDS` the tile ids.
const PERKS: [(&[u8], &str); 2] = [(OBSERVE_LINE, "Observability engine"), (PII_LINE, "Blockchain security for PII masking")];
const PERK_FILLS: [&[u8]; 2] = [OBSERVE_FILL, PII_FILL];
const PERK_IDS: [&str; 2] = ["feat-observe", "feat-pii"];
/// One line under each perk (the owner has seen them), in the same order.
const BENEFITS: [&str; 2] =
    ["For seeing what each agent ran, changed and spent.", "For masking personal data before it leaves this computer."];
const CONTINUE: &str = "Continue";
const SKIP: &str = "Skip sign-in";
const SKIP_NOTE: [&str; 2] = ["You can skip this for now.", "Sign in later in Settings \u{2192} Profile."];
const SIGN_IN_NOTE: &str = "Opens pavii.tech. Use Google, GitHub or email.";
const WAITING_TITLE: &str = "Finish signing in using your browser";
const WAITING_BODY: &str = "Then come back to this window.";
const LINK_HINT: &str = "If the page did not open, use this link.";
const COPY_LINK: &str = "Copy link";
const COPIED: &str = "Copied";
const OPEN_AGAIN: &str = "Open again";
const TERMS_URL: &str = "https://pavii.tech/hyperox/terms";
const PRIVACY_URL: &str = "https://pavii.tech/hyperox/privacy";
/// "I agree to the {Terms} and {Privacy Policy}": the two links' words and where they go.
const LEGAL: [(&str, &str); 2] = [("Terms", TERMS_URL), ("Privacy Policy", PRIVACY_URL)];
const CHECK_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5 10 17.5 19 7"/></svg>"##;
const TEAM_URL: &str = "https://pavii.tech";
const PARTNER_URL: &str = "https://buckleson.com";
const TEAM_DOMAIN: &str = "pavii.tech";
const TEAM_NOTE: &str = "Made by Team Pavii";
const PARTNER_DOMAIN: &str = "buckleson.com";
const PARTNER_NOTE: &str = "Blockchain & security partner";

const CANCELLED: &str = "Sign-in was cancelled.";
const TIMEOUT: &str = "Sign-in took too long. Please try again.";
const REJECTED: &str = "This account can't sign in right now (it may be disabled). Try another account.";
const OTHER: &str = "Something went wrong while signing in. Please try again.";
const UNREACHABLE: &str = "Couldn't reach Pavii. Check your connection and try again.";

/// Whether the sign-in screen comes first: on a computer that has never signed in and never skipped, and (in a
/// consent-only form) for anyone who has not agreed to the current terms. Test and debug builds can also skip it with `H0X_ADE_SKIP_SIGNIN=1`; that
/// bypass is kept by user decision, although the e2e tests now write the marker instead.
pub fn required() -> bool {
    decide(bypass(), || !crate::auth::screen_needed(), || crate::settings::load_person().unwrap_or_default().consent_current())
}

fn bypass() -> bool {
    cfg!(any(test, debug_assertions)) && std::env::var_os("H0X_ADE_SKIP_SIGNIN").is_some_and(|v| v == "1")
}

/// The marker and the settings are only looked up when there is no bypass; `done` is "signed in or skipped",
/// `agreed` is "the stored agreement is to the current terms".
fn decide(bypass: bool, done: impl FnOnce() -> bool, agreed: impl FnOnce() -> bool) -> bool {
    !bypass && !(done() && agreed())
}

/// What to tell the person about a failed sign-in (also on Settings > Profile).
pub(crate) fn friendly(error: &str) -> &'static str {
    if error == "cancelled" {
        CANCELLED
    } else if error == "timeout" {
        TIMEOUT
    } else if error.starts_with("network:") {
        UNREACHABLE
    } else if error.starts_with("rejected:") {
        REJECTED
    } else {
        OTHER
    }
}

#[derive(Clone, Copy)]
enum State {
    Idle,
    Waiting,
    Failed(&'static str),
}

pub struct SignIn {
    state: State,
    /// Bumped by every attempt and by Cancel: a result from an older attempt is ignored.
    attempt: u64,
    /// This attempt's link is on the clipboard.
    copied: bool,
    core: Option<Arc<crate::core_link::Core>>,
    requests: Option<async_channel::Receiver<Request>>,
    focus: FocusHandle,
    /// The main button (Sign in, Try again): it has focus whenever it is shown, so Enter and Tab start from it.
    primary_focus: FocusHandle,
    skip_focus: FocusHandle,
    /// The consent checkbox's focus: Space and Enter tick it.
    consent_focus: FocusHandle,
    /// settings.json's path when it can't be used at all: said on the screen, as agreeing can't be saved.
    damaged: Option<String>,
    /// Whether the checkbox is shown: the stored agreement is not to the current terms.
    ask: bool,
    /// The checkbox is ticked.
    agreed: bool,
    /// Already signed in (or skipped): the screen only asks for the terms, with one Continue button.
    only: bool,
    /// Requests that came in while this screen was up (the main window answers them once it opens).
    held: Vec<Request>,
    /// Code-texture ticks since the window opened (it only moves while `rain_runs`).
    frame: u64,
    rain: Rc<RefCell<RainPaint>>,
}

/// The window height: 684, or less on a short screen (visible height minus 80, never below 460).
fn window_height(visible: Option<f32>) -> f32 {
    visible.filter(|h| !h.is_nan()).map_or(684.0, |h| (h - 80.0).clamp(460.0, 684.0))
}

/// The window width: 842, or less on a narrow screen (visible width minus 80, never below 620).
/// From 840 wide and 680 high the screen shows the regular grid, below that the compact one.
fn window_width(visible: Option<f32>) -> f32 {
    visible.filter(|w| !w.is_nan()).map_or(842.0, |w| (w - 80.0).clamp(620.0, 842.0))
}

/// The window's size on a screen with `visible` room (width, height).
fn window_size(visible: Option<(f32, f32)>) -> Size<Pixels> {
    size(px(window_width(visible.map(|v| v.0))), px(window_height(visible.map(|v| v.1))))
}

/// Not resizable: that also takes away the maximize box, the double-click and Win+Up maximize.
/// The minimum size only matters if that ever changes.
fn window_options(bounds: WindowBounds) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(620.0), px(460.0))),
        is_resizable: false,
        is_minimizable: true,
        titlebar: Some(TitlebarOptions { title: Some("Hyper-0x ADE".into()), ..Default::default() }),
        app_id: Some("h0x-ade".into()),
        ..Default::default()
    }
}

/// This screen's own colors (token, light, dark), laid over the theme so their contrast is known. `blocked` is the value of
/// paper and darkmatter as shipped, so that an edited theme file cannot change it.
const PALETTE: [(&str, &str, &str); 13] = [
    ("raised", "#ededf0", "#0a0a0c"),
    ("popover", "#ffffff", "#16161a"),
    ("background", "#ffffff", "#16161a"),
    ("foreground", "#101114", "#f3f3f5"),
    ("muted", "#52545c", "#aeb0b9"),
    ("dim", "#52545c", "#aeb0b9"),
    ("border", "#d5d5dc", "#2a2a31"),
    ("input", "#c3c3cc", "#3a3a44"),
    ("solid", "#101114", "#f3f3f5"),
    ("solid_foreground", "#ffffff", "#0b0b0d"),
    ("accent", "#6a1ff0", "#b494ff"),
    ("ring", "#6a1ff0", "#b494ff"),
    ("blocked", "#c93c2c", "#ed5350"),
];

/// The settings this screen uses: paper or darkmatter by the appearance setting (`system_dark` is what the system says),
/// with the fixed palette instead of the person's theme and colors. The main window loads its own settings later.
fn theme_settings(person: &crate::settings::Person, system_dark: bool) -> crate::settings::Settings {
    let person = crate::settings::Person { theme: None, colors: Default::default(), ..person.clone() };
    let mut settings = crate::settings::Settings::compose(&person, &crate::layout::Look::default(), system_dark);
    let dark = settings.dark;
    settings.colors = PALETTE.iter().map(|&(token, lite, night)| (token.to_string(), if dark { night } else { lite }.to_string())).collect();
    settings
}

pub fn open(core: Arc<crate::core_link::Core>, requests: async_channel::Receiver<Request>, cx: &mut App) {
    // This screen opens before the main window loads settings and themes: until then the colors are the built-in graphite.
    let loaded = crate::settings::load_person();
    let damaged = loaded.is_err().then(|| crate::settings::path().display().to_string());
    let person = loaded.unwrap_or_default();
    let system_dark = matches!(cx.window_appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
    crate::settings::set(theme_settings(&person, system_dark));
    let visible = cx.primary_display().map(|d| (f32::from(d.visible_bounds().size.width), f32::from(d.visible_bounds().size.height)));
    // The operating system's reduced-motion setting, for the code texture.
    gpui_base::apply_system_reduce_motion(cx);
    let options = window_options(WindowBounds::Windowed(Bounds::centered(None, window_size(visible), cx)));
    cx.open_window(options, |window, cx| {
        let focus = cx.focus_handle();
        let primary_focus = cx.focus_handle().tab_stop(true);
        window.focus(&primary_focus, cx);
        let skip_focus = cx.focus_handle().tab_stop(true);
        let consent_focus = cx.focus_handle().tab_stop(true);
        let ask = !person.consent_current();
        let only = !crate::auth::screen_needed();
        let view = cx.new(|_| SignIn {
            state: State::Idle,
            attempt: 0,
            copied: false,
            core: Some(core),
            requests: Some(requests),
            focus,
            primary_focus,
            skip_focus,
            consent_focus,
            damaged,
            ask,
            agreed: false,
            only,
            held: Vec::new(),
            frame: 0,
            rain: Rc::new(RefCell::new(RainPaint::default())),
        });
        view.update(cx, |_, cx| {
            // One timer for the texture: it only repaints while the window is in front and motion is allowed.
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let open = this.update_in(cx, |this, window, cx| {
                        this.serve_requests(cx);
                        if rain_runs(cx.reduce_motion(), window.is_window_active()) {
                            this.frame += 1;
                            cx.notify();
                        }
                    });
                    if open.is_err() {
                        break;
                    }
                }
            })
            .detach();
        });
        view
    })
    .expect("cannot open the Hyper-0x ADE window");
    cx.activate(true);
}

impl Drop for SignIn {
    /// Closing the window while the browser is still being waited for stops the wait.
    fn drop(&mut self) {
        if matches!(self.state, State::Waiting) {
            crate::auth::cancel_sign_in();
        }
    }
}

impl SignIn {
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Enter and a click can arrive together: one attempt at a time.
        if matches!(self.state, State::Waiting) || self.core.is_none() || blocked(self.ask, self.agreed) {
            return;
        }
        if self.only {
            self.finish_consent_only(window, cx);
            return;
        }
        self.record_consent();
        self.attempt += 1;
        let attempt = self.attempt;
        self.copied = false;
        self.state = State::Waiting;
        // The button that was clicked is gone now: the keys (Esc, Tab) go to the screen again.
        self.focus_main(window, cx);
        cx.notify();
        // Numbered here: a Cancel, Skip or close right after this finds it, however late its thread starts.
        let browser = crate::auth::begin_sign_in();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { browser.run(crate::links::open_private) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.attempt != attempt {
                    return;
                }
                match result {
                    Ok(account) => {
                        crate::analytics::identify(Some(&account));
                        let (Some(core), Some(requests)) = (this.core.take(), this.requests.take()) else { return };
                        this.hand_over();
                        // Done: closing the window must not cancel anything.
                        this.state = State::Idle;
                        window.remove_window();
                        crate::open_main(core, requests, cx);
                    }
                    Err(e) => {
                        this.state = State::Failed(friendly(&e));
                        this.focus_main(window, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Consent-only form: stores the agreement and opens the main window (nothing else to decide).
    fn finish_consent_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(core), Some(requests)) = (self.core.take(), self.requests.take()) else { return };
        self.record_consent();
        self.hand_over();
        window.remove_window();
        crate::open_main(core, requests, cx);
    }

    /// Opens the main window signed out, the way a successful sign-in does (minus `identify`).
    fn skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if blocked(self.ask, self.agreed) {
            return;
        }
        let (Some(core), Some(requests)) = (self.core.take(), self.requests.take()) else { return };
        // A browser sign-in in flight is given up, as Cancel does.
        if matches!(self.state, State::Waiting) {
            crate::auth::cancel_sign_in();
            self.attempt += 1;
            self.state = State::Idle;
        }
        self.record_consent();
        self.hand_over();
        if let Err(e) = crate::auth::skip_screen() {
            tracing::warn!("sign-in skip not remembered: {e}");
        }
        crate::analytics::event("signin_skipped", serde_json::json!({}));
        window.remove_window();
        crate::open_main(core, requests, cx);
    }

    fn toggle_consent(&mut self, cx: &mut Context<Self>) {
        if self.ask && !matches!(self.state, State::Waiting) {
            self.agreed = !self.agreed;
            cx.notify();
        }
    }

    /// Stores the agreement to the current terms and queues `consent_set`, once: a retry after a failed sign-in does neither.
    fn record_consent(&self) {
        if !self.ask {
            return;
        }
        let tell = |e: &dyn std::fmt::Display| {
            crate::mods::trouble("Your agreement is not saved", format!("{}: {e}. The terms will be asked again. Correct the file or free some disk space.", crate::settings::path().display()));
        };
        let mut person = match crate::settings::load_person() {
            Ok(person) => person,
            Err(e) => {
                tell(&e);
                return tracing::warn!("consent not remembered: {e}");
            }
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if person.accept_terms(now) {
            match crate::settings::write_person(&person).inspect_err(|e| tell(e)) {
                Ok(()) => {
                    crate::analytics::set_consent(true);
                    crate::analytics::event("consent_set", consent_event(crate::settings::TERMS_VERSION));
                }
                Err(e) => tracing::warn!("consent not remembered: {e}"),
            }
        }
    }

    /// Gives the keys to what the state shows: the main button, or the bare screen while it is not shown.
    fn focus_main(&self, window: &mut Window, cx: &mut Context<Self>) {
        match focus_target(self.state) {
            FocusTarget::Primary => window.focus(&self.primary_focus, cx),
            FocusTarget::Root => window.focus(&self.focus, cx),
        }
    }

    /// `h0x-ade do app.quit` and the like reach the window that owns the request channel: this one,
    /// until the main window opens. Quit quits; anything else waits for the main window.
    fn serve_requests(&mut self, cx: &mut Context<Self>) {
        let Some(requests) = &self.requests else { return };
        while let Ok(request) = requests.try_recv() {
            if is_quit(&request) {
                if let Request::Control { reply, .. } = request {
                    let _ = reply.send(serde_json::json!({ "ok": true }));
                }
                cx.quit();
                return;
            }
            self.held.push(request);
        }
    }

    /// What came in meanwhile goes back on the channel, for the main window.
    fn hand_over(&mut self) {
        for request in self.held.drain(..) {
            crate::mods::request(request);
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Only a wait can be cancelled (Esc is also pressed in the other states).
        if !matches!(self.state, State::Waiting) {
            return;
        }
        crate::auth::cancel_sign_in();
        self.attempt += 1;
        self.state = State::Failed(CANCELLED);
        self.focus_main(window, cx);
        cx.notify();
    }

    fn copy_link(&mut self, cx: &mut Context<Self>) {
        let Some(url) = crate::auth::sign_in_link() else { return };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(url));
        self.copied = true;
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "enter" => match enter_action(self.state, self.skip_focus.is_focused(window), blocked(self.ask, self.agreed)) {
                Action::Skip => self.skip(window, cx),
                // A focused link activates itself; the bare screen and the main button sign in (a second start is ignored).
                Action::Start if self.focus.is_focused(window) || self.primary_focus.is_focused(window) => self.start(window, cx),
                Action::Start | Action::None => {}
            },
            "escape" => self.cancel(window, cx),
            "tab" if ev.keystroke.modifiers.shift => window.focus_prev(cx),
            "tab" => window.focus_next(cx),
            _ => {}
        }
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Start,
    Skip,
    None,
}

/// Whether sign-in and Skip are held back: the checkbox is shown and not ticked.
fn blocked(ask: bool, agreed: bool) -> bool {
    ask && !agreed
}

/// The `consent_set` event: the terms version, also kept on the person.
fn consent_event(version: &str) -> serde_json::Value {
    serde_json::json!({ "version": version, "$set": { "consent_version": version } })
}

/// What Enter does: nothing until the terms are ticked, Skip when Skip has focus, else sign in (not while waiting).
fn enter_action(state: State, skip_focused: bool, blocked: bool) -> Action {
    match state {
        _ if blocked => Action::None,
        _ if skip_focused => Action::Skip,
        State::Waiting => Action::None,
        _ => Action::Start,
    }
}

/// Where the keys go when the screen opens and after a state change: the main button when one is shown.
#[derive(Debug, PartialEq)]
enum FocusTarget {
    Primary,
    Root,
}

fn focus_target(state: State) -> FocusTarget {
    if content(state).primary.is_some() { FocusTarget::Primary } else { FocusTarget::Root }
}

/// Whether a request is asking the app to quit (`h0x-ade do app.quit`, or a mod running it).
fn is_quit(request: &Request) -> bool {
    match request {
        Request::Run { name, .. } => name == "app.quit",
        Request::Control { cmd, .. } => cmd.get("do").and_then(serde_json::Value::as_str) == Some("app.quit"),
        _ => false,
    }
}

/// What the card shows for a state: which status line, buttons and note.
#[derive(Debug, PartialEq)]
struct Content {
    status: Option<Status>,
    primary: Option<&'static str>,
    secondary: Option<&'static str>,
    note: Option<&'static str>,
    skip: bool,
}

#[derive(Debug, PartialEq)]
enum Status {
    Waiting,
    Error(&'static str),
}

fn content(state: State) -> Content {
    match state {
        State::Idle => Content { status: None, primary: Some(SIGN_IN), secondary: None, note: Some(SIGN_IN_NOTE), skip: true },
        State::Waiting => Content { status: Some(Status::Waiting), primary: None, secondary: Some("Cancel"), note: None, skip: true },
        State::Failed(e) => Content { status: Some(Status::Error(e)), primary: Some(TRY_AGAIN), secondary: None, note: None, skip: true },
    }
}

/// What the consent-only form shows: one Continue button.
fn content_only() -> Content {
    Content { status: None, primary: Some(CONTINUE), secondary: None, note: None, skip: false }
}

/// The footer's key hints for a state: (key, what it does); Tab always moves focus.
fn hints(state: State) -> [(&'static str, &'static str); 2] {
    let first = match state {
        State::Idle => ("Enter", "sign in"),
        State::Waiting => ("Esc", "cancel"),
        State::Failed(_) => ("Enter", "try again"),
    };
    [first, ("Tab", "focus")]
}

// ---- layout ---------------------------------------------------------------------------------

/// The grid of tiles at a window size (cook/SPEC-v2.md section 1).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// 3 columns of 256, the hero over two of them.
    Regular,
    /// One narrow column of tiles, no mark.
    Compact,
}

#[derive(Debug, PartialEq)]
struct Layout {
    mode: Mode,
    /// Every size, radius, font size and gap is multiplied by this (1.12 from 1600 x 950).
    scale: f32,
    /// Height of the code band: all of the room above the footer, so the code reaches the top.
    band: f32,
}

fn layout(width: f32, height: f32) -> Layout {
    let mode = if width >= GRID_W + 48.0 && height >= 680.0 { Mode::Regular } else { Mode::Compact };
    Layout {
        mode,
        scale: if mode == Mode::Regular && width >= 1600.0 && height >= 950.0 { 1.12 } else { 1.0 },
        band: (height - 44.0).round().max(0.0),
    }
}

/// The regular grid, in px at scale 1: three columns, the hero 312 high, the lead line, the feature row (two tiles).
const COL: f32 = 256.0;
const GAP: f32 = 12.0;
const HERO_H: f32 = 312.0;
const LEAD_H: f32 = 16.0;
const FEATURE_H: f32 = 148.0;
/// The two feature tiles share the grid width.
const FEATURE_W: f32 = (3.0 * COL + 2.0 * GAP - GAP) / 2.0;
const GRID_W: f32 = 3.0 * COL + 2.0 * GAP;
const GRID_H: f32 = HERO_H + GAP + LEAD_H + GAP + FEATURE_H;

/// The four tiles of the regular grid in window coordinates as (left, top, right, bottom): hero, mark,
/// then the two features. The grid is centred.
fn tile_rects(width: f32, height: f32, scale: f32) -> [(f32, f32, f32, f32); 4] {
    let (x0, y0) = ((width - GRID_W * scale) / 2.0, height / 2.0 - GRID_H * scale / 2.0);
    let rect = |col: f32, row_top: f32, cols: f32, h: f32| {
        let (left, top) = (x0 + col * (COL + GAP) * scale, y0 + row_top * scale);
        (left, top, left + (cols * COL + (cols - 1.0) * GAP) * scale, top + h * scale)
    };
    let features = HERO_H + GAP + LEAD_H + GAP;
    [rect(0.0, 0.0, 2.0, HERO_H), rect(2.0, 0.0, 1.0, HERO_H), rect(0.0, features, 1.5, FEATURE_H), rect(1.5, features, 1.5, FEATURE_H)]
}

/// The compact grid's width: 712, or the window less 16 on each side.
fn compact_width(window_width: f32) -> f32 {
    712.0_f32.min(window_width - 32.0)
}

// ---- the code texture ------------------------------------------------------------------------

/// One step of the texture, in time (about 5 frames a second).
const TICK: Duration = Duration::from_millis(200);
const GLYPHS: &[u8] = b"0123456789abcdef{}[]<>()=+-*/;:$#&|_.";
const RAIN_SEED: u32 = 0x48304f58;
const CELL_H: f32 = 14.0;
const GLYPH_SIZE: f32 = 11.0;

/// Whether the texture moves: motion is allowed and the window is in front.
/// Otherwise it stays on its first frame (the spinner still turns: it shows progress).
fn rain_runs(reduce_motion: bool, window_active: bool) -> bool {
    window_active && !reduce_motion
}

/// The frame to draw: the ticked one while the texture runs, else the first.
fn shown_frame(frame: u64, animating: bool) -> u64 {
    if animating { frame } else { 0 }
}

/// mulberry32, as the mock-up's `rnd`.
struct Mulberry(u32);

impl Mulberry {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(0x6D2B79F5);
        let s = self.0;
        let mut t = (s ^ (s >> 15)).wrapping_mul(1 | s);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        t ^ (t >> 14)
    }

    fn next(&mut self) -> f64 {
        self.next_u32() as f64 / 4294967296.0
    }
}

/// A falling column: where its two heads start, how long a trail is, how often it steps.
#[derive(Debug, PartialEq)]
struct Column {
    h1: i64,
    h2: i64,
    len: i64,
    every: i64,
    glyph: Vec<u8>,
    noise: Vec<bool>,
}

/// The texture's state: built once from a fixed seed, so every start looks the same.
#[derive(Debug, PartialEq)]
struct Rain {
    cols: Vec<Column>,
    rows: usize,
}

impl Rain {
    fn new(cols: usize, rows: usize) -> Rain {
        let mut r = Mulberry(RAIN_SEED);
        let cols = (0..cols)
            .map(|_| {
                let h1 = (r.next() * rows as f64 * 1.3).floor() as i64;
                let h2 = (r.next() * rows as f64 * 1.3).floor() as i64 - rows as i64;
                let len = 10 + (r.next() * 8.0).floor() as i64;
                let every = 1 + (r.next() * 3.0).floor() as i64;
                let glyph = (0..rows).map(|_| (r.next() * GLYPHS.len() as f64).floor() as u8).collect();
                let noise = (0..rows).map(|_| r.next() < 0.06).collect();
                Column { h1, h2, len, every, glyph, noise }
            })
            .collect();
        Rain { cols, rows }
    }

    /// The glyph (index into `GLYPHS`) and its strength at a cell on a frame, None when it is blank.
    /// Rows count down from the top of the band; a head shows a new glyph each step, a trail keeps its own.
    fn cell(&self, col: usize, row: usize, frame: u64) -> Option<(usize, f32)> {
        let c = self.cols.get(col)?;
        let step = (frame / c.every as u64) as i64;
        let cycle = self.rows as i64 + 18;
        let mut strength = 0.0_f32;
        let mut head = false;
        for h in [(c.h1 + step).rem_euclid(cycle), (c.h2 + step).rem_euclid(cycle)] {
            let d = h - row as i64;
            if d == 0 {
                strength = strength.max(0.80);
                head = true;
            } else if d > 0 && d < c.len {
                strength = strength.max(0.48 * (1.0 - d as f32 / c.len as f32) + 0.10);
            }
        }
        if strength == 0.0 && *c.noise.get(row)? {
            strength = 0.16;
        }
        if strength == 0.0 {
            return None;
        }
        let glyph = *c.glyph.get(row)? as i64;
        Some((if head { (glyph + step) as usize % GLYPHS.len() } else { glyph as usize }, strength))
    }
}

/// How much of a glyph shows: faded over the top 56 px of the band, quiet, and nothing behind a card or within 6 px of one.
/// `y` is the cell's top in the band, `distance` the gap from its box to the card.
fn cell_weight(y: f32, band: f32, distance: f32, light: bool) -> f32 {
    if band <= 0.0 {
        return 0.0;
    }
    let t = (y / 56.0).min(1.0);
    let fade = t * t * (3.0 - 2.0 * t);
    fade * if light { 1.15 } else { 1.0 } * 0.5 * ((distance - 6.0) / 28.0).clamp(0.0, 1.0)
}

/// The distance between a cell's box and the card's box (0 when they overlap).
fn card_distance(cell: (f32, f32, f32, f32), card: (f32, f32, f32, f32)) -> f32 {
    let (x, y, w, h) = cell;
    let (left, top, right, bottom) = card;
    let dx = (left - (x + w)).max(0.0).max(x - right);
    let dy = (top - (y + h)).max(0.0).max(y - bottom);
    dx.hypot(dy)
}

/// Shaped glyphs, kept between frames: a glyph at a strength rounded to a hundredth.
#[derive(Default)]
struct RainPaint {
    rain: Option<((usize, usize), Rain)>,
    lines: HashMap<(u8, u8), ShapedLine>,
    cell_w: Option<f32>,
}

fn paint_rain(state: &Rc<RefCell<RainPaint>>, tiles: &[(f32, f32, f32, f32)], light: bool, frame: u64, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let mut guard = state.borrow_mut();
    let s = &mut *guard;
    let size_px = px(GLYPH_SIZE);
    let font = font(crate::settings::DEFAULT_FONT);
    let color = crate::settings::color("muted");
    let run = |color: Hsla| TextRun { len: 1, font: font.clone(), color, background_color: None, underline: None, strikethrough: None };
    let cell_w = *s.cell_w.get_or_insert_with(|| f32::from(window.text_system().shape_line("0".into(), size_px, &[run(color)], None).width).ceil() + 2.0);
    let (width, band) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (cols, rows) = ((width / cell_w).ceil() as usize, (band / CELL_H).ceil() as usize);
    if s.rain.as_ref().is_none_or(|(k, _)| *k != (cols, rows)) {
        s.rain = Some(((cols, rows), Rain::new(cols, rows)));
    }
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    for c in 0..cols {
        for r in 0..rows {
            let Some((glyph, strength)) = s.rain.as_ref().and_then(|(_, rain)| rain.cell(c, r, frame)) else { continue };
            let (x, y) = (c as f32 * cell_w + 1.0, r as f32 * CELL_H);
            let distance = tiles.iter().map(|tile| card_distance((left + x, top + y, cell_w, CELL_H), *tile)).fold(f32::MAX, f32::min);
            let alpha = (strength * cell_weight(y, band, distance, light)).min(1.0);
            let level = (alpha * 100.0).round() as u8;
            if level == 0 {
                continue;
            }
            let line = s.lines.entry((glyph as u8, level)).or_insert_with(|| {
                let text = (GLYPHS[glyph] as char).to_string();
                window.text_system().shape_line(text.into(), size_px, &[run(color.opacity(level as f32 / 100.0))], None)
            });
            let _ = line.paint(point(bounds.origin.x + px(x), bounds.origin.y + px(y)), px(CELL_H), TextAlign::Left, None, window, cx);
        }
    }
}

// ---- the dot-matrix mark ---------------------------------------------------------------------

const DOT_BOX: (f32, f32) = (120.0, 141.0);
const DOT_STEP: f32 = 5.0;
const DOT_RADIUS: f32 = 1.6;

/// The centres of the dots that draw the mark: its outline (read from the shipped SVG, straight
/// lines only) sampled on a 5 px grid in a 120 x 141 box, every point inside it (even-odd).
fn mark_dots() -> &'static [(f32, f32)] {
    static DOTS: std::sync::OnceLock<Vec<(f32, f32)>> = std::sync::OnceLock::new();
    DOTS.get_or_init(|| dots_in(std::str::from_utf8(MARK).unwrap_or_default()))
}

fn dots_in(svg: &str) -> Vec<(f32, f32)> {
    let Some(d) = svg.split_once(" d=\"").and_then(|(_, rest)| rest.split_once('"')).map(|(d, _)| d) else { return Vec::new() };
    // The mark's own coordinate box (its viewBox).
    let (vw, vh) = (715.0_f32, 842.0_f32);
    let mut shapes: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut numbers: Vec<f32> = Vec::new();
    let mut current: Vec<(f32, f32)> = Vec::new();
    let flush = |numbers: &mut Vec<f32>, current: &mut Vec<(f32, f32)>| {
        current.extend(numbers.chunks_exact(2).map(|p| (p[0] * DOT_BOX.0 / vw, p[1] * DOT_BOX.1 / vh)));
        numbers.clear();
    };
    let mut token = String::new();
    for ch in d.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() || ch == '.' || ch == '-' {
            token.push(ch);
            continue;
        }
        if let Ok(n) = token.parse::<f32>() {
            numbers.push(n);
        }
        token.clear();
        match ch {
            'M' | 'Z' | 'z' => {
                flush(&mut numbers, &mut current);
                if !current.is_empty() {
                    shapes.push(std::mem::take(&mut current));
                }
            }
            _ => {}
        }
    }
    let inside = |x: f32, y: f32| {
        let mut crossings = 0;
        for shape in &shapes {
            for (i, a) in shape.iter().enumerate() {
                let b = shape[(i + 1) % shape.len()];
                if (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1) {
                    crossings += 1;
                }
            }
        }
        crossings % 2 == 1
    };
    let mut dots = Vec::new();
    let mut y = DOT_STEP / 2.0;
    while y < DOT_BOX.1 {
        let mut x = DOT_STEP / 2.0;
        while x < DOT_BOX.0 {
            // As the mock-up reads its raster: the pixel holding the point must be over a third covered.
            let (px0, py0) = (x.floor(), y.floor());
            let covered = (0..16).filter(|k| inside(px0 + ((k % 4) as f32 + 0.5) / 4.0, py0 + ((k / 4) as f32 + 0.5) / 4.0)).count();
            if covered as f32 / 16.0 > 0.35 {
                dots.push((x, y));
            }
            x += DOT_STEP;
        }
        y += DOT_STEP;
    }
    dots
}

// ---- elements --------------------------------------------------------------------------------

fn c(name: &str) -> Hsla {
    crate::settings::color(name)
}

fn light() -> bool {
    !crate::settings::get().dark
}

/// The dot mark's color.
fn tint() -> Hsla {
    c("foreground")
}

/// The face and the text of a button that cannot be used yet.
fn off_colors() -> (Hsla, Hsla) {
    let (face, ink) = if light() { (0xdedee4, 0x4d4f57) } else { (0x2a2a31, 0xb0b2bb) };
    (rgb(face).into(), rgb(ink).into())
}

/// Outer 2px `ring` band (4px out) with a 2px `background` gap against the element; later shadows paint on top.
fn ring() -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.0), px(0.0), c("ring")).spread_radius(px(4.0)), BoxShadow::new(px(0.0), px(0.0), c("background")).spread_radius(px(2.0))]
}

/// A size at the layout's scale.
fn z(v: f32, s: f32) -> Pixels {
    px(v * s)
}

/// A veil over a card: white at `dark` on dark themes, black at `lite` on light ones.
fn veil(light: bool, dark: f32, lite: f32) -> Hsla {
    if light { black().opacity(lite) } else { white().opacity(dark) }
}

/// A card: a solid face, a 1 px edge and a soft shadow, which the face hides where it lies under it.
fn card(id: &'static str, radius: f32, s: f32, light: bool) -> Stateful<Div> {
    let mut card = div().id(id).relative().rounded(z(radius, s)).border_1().border_color(c("border")).bg(c("popover"));
    card.style().box_shadow = Some(if light {
        vec![
            BoxShadow::new(px(0.0), z(14.0, s), black().opacity(0.20)).blur_radius(z(32.0, s)).spread_radius(z(-10.0, s)),
            BoxShadow::new(px(0.0), z(1.0, s), black().opacity(0.08)).blur_radius(z(2.0, s)),
        ]
    } else {
        vec![BoxShadow::new(px(0.0), z(18.0, s), black().opacity(0.80)).blur_radius(z(40.0, s)).spread_radius(z(-12.0, s))]
    });
    card
}

/// A duotone icon: its soft fill layer under its line layer, one tint at two strengths.
fn duo(fill: &'static [u8], line: &'static [u8], size: Pixels, color: Hsla) -> Div {
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(svg().data(fill).absolute().size_full().text_color(color.opacity(0.18)))
        .child(svg().data(line).absolute().size_full().text_color(color))
}

fn open_url(url: &'static str) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, _, _| open_with(url, crate::links::open)
}

/// Hands `url` to the opener (a parameter so a test can watch it).
fn open_with(url: &str, open: impl FnOnce(&crate::links::Target)) {
    open(&crate::links::Target::Url(url.to_string()))
}

/// The consent line: a box that ticks, "I agree to the", then the Terms and Privacy Policy links.
fn consent_row(agreed: bool, focus: &FocusHandle, s: f32, light: bool, toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Div {
    let text = move || div().text_size(z(12.5, s)).line_height(z(18.0, s)).text_color(c("muted"));
    let link = |id: &'static str, (label, url): (&'static str, &'static str)| {
        div()
            .id(id)
            .tab_index(0)
            .rounded(z(4.0, s))
            .cursor_pointer()
            .text_size(z(12.5, s))
            .line_height(z(18.0, s))
            .text_color(c("foreground"))
            .underline()
            .text_decoration_color(c("accent"))
            .focus(|mut d| {
                d.box_shadow = Some(ring());
                d
            })
            .on_click(open_url(url))
            .child(label)
    };
    let tick = div()
        .size(z(16.0, s))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(z(5.0, s))
        .border_1()
        .border_color(if agreed { c("solid") } else { veil(light, 0.35, 0.30) })
        .bg(if agreed { c("solid") } else { veil(light, 0.06, 0.04) })
        .when(agreed, |d| d.child(svg().data(CHECK_ICON).size(z(11.0, s)).text_color(c("solid_foreground"))));
    div()
        .flex()
        .items_center()
        .gap(z(8.0, s))
        .child(
            div()
                .id("signin-consent")
                .track_focus(focus)
                .rounded(z(4.0, s))
                .flex()
                .items_center()
                .gap(z(8.0, s))
                .cursor_pointer()
                .focus(|mut d| {
                    d.box_shadow = Some(ring());
                    d
                })
                .on_click(toggle)
                .child(tick)
                .child(text().child("I agree to the")),
        )
        .child(link("signin-terms", LEGAL[0]))
        .child(text().child("and"))
        .child(link("signin-privacy", LEGAL[1]))
}

/// The main action: a solid button with a lit top edge and a soft lift, and the focus ring while it has focus
/// (not `focus_visible`: the ring must not hide after a mouse move).
/// `off`: it cannot be used yet (its own quiet colors, no lift, no hover). `external`: it opens the browser, so it shows the link glyph.
fn primary_button(id: &'static str, label: &'static str, s: f32, off: bool, external: bool) -> Stateful<Div> {
    let lift = BoxShadow::new(px(0.0), z(8.0, s), c("solid").opacity(0.7)).blur_radius(z(20.0, s)).spread_radius(z(-10.0, s));
    let (face, ink) = if off { off_colors() } else { (c("solid"), c("solid_foreground")) };
    let mut focused = ring();
    if !off {
        focused.push(lift.clone());
    }
    let mut button = div()
        .id(id)
        .tab_index(0)
        .relative()
        .h(z(40.0, s))
        .px(z(18.0, s))
        .flex()
        .flex_none()
        .items_center()
        .gap(z(7.0, s))
        .rounded(z(12.0, s))
        .border_1()
        .border_color(face)
        .bg(face)
        .text_color(ink)
        .cursor_pointer()
        .text_size(z(14.0, s))
        .font_weight(FontWeight::MEDIUM)
        .when(off, |d| d.cursor_default())
        .when(!off, |d| d.hover(|d| d.opacity(0.92)))
        .focus(move |mut d| {
            d.box_shadow = Some(focused);
            d
        });
    button.style().box_shadow = (!off).then(|| vec![lift]);
    button
        .when(!off, |d| d.child(div().absolute().top(px(0.0)).left(z(12.0, s)).right(z(12.0, s)).h(px(1.0)).bg(white().opacity(0.25))))
        .child(label)
        .when(external, |d| d.child(svg().data(OPEN_ICON).size(z(15.0, s)).flex_none().text_color(ink)))
}

/// Every primary label opens the browser except Continue, which only records the agreement.
fn opens_browser(label: &str) -> bool {
    label != CONTINUE
}

/// Cancel and Skip: a quiet button. `off`: it cannot be used yet (quiet text, no hover).
fn quiet_button(id: &'static str, label: &'static str, s: f32, off: bool) -> Stateful<Div> {
    let ring = ring();
    div()
        .id(id)
        .tab_index(0)
        .h(z(34.0, s))
        .px(z(14.0, s))
        .flex()
        .flex_none()
        .items_center()
        .rounded(z(10.0, s))
        .border_1()
        .border_color(c("input"))
        .bg(c("popover"))
        .text_color(if off { off_colors().1 } else { c("foreground") })
        .cursor_pointer()
        .text_size(z(13.0, s))
        .font_weight(FontWeight::MEDIUM)
        .when(off, |d| d.cursor_default())
        .when(!off, |d| d.hover(|d| d.bg(c("raised"))))
        .focus(move |mut d| {
            d.box_shadow = Some(ring);
            d
        })
        .child(label)
}

/// A link of the mark tile: an icon box, the domain over what it is, an arrow.
#[allow(clippy::too_many_arguments)]
fn link_row(id: &'static str, fill: &'static [u8], line: &'static [u8], domain: &'static str, note: &'static str, url: &'static str, s: f32, light: bool) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .h(z(52.0, s))
        .px(z(8.0, s))
        .flex()
        .items_center()
        .gap(z(10.0, s))
        .rounded(z(14.0, s))
        .cursor_pointer()
        .hover(move |d| d.bg(veil(light, 0.05, 0.04)))
        .focus(|mut d| {
            d.box_shadow = Some(ring());
            d
        })
        .on_click(open_url(url))
        .child(
            div()
                .size(z(34.0, s))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(z(10.0, s))
                .border_1()
                .border_color(veil(light, 0.08, 0.07))
                .bg(veil(light, 0.05, 0.03))
                .child(duo(fill, line, z(18.0, s), c("muted"))),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(div().font_family(crate::settings::DEFAULT_FONT).text_size(z(12.5, s)).line_height(z(16.0, s)).text_color(c("foreground")).child(domain))
                .child(div().text_size(z(11.5, s)).line_height(z(15.0, s)).text_color(c("muted")).child(note)),
        )
        .child(svg().data(ARROW_ICON).size(z(14.0, s)).flex_none().text_color(c("dim")))
}

fn spinner() -> Div {
    div().flex_none().size(px(14.0)).mt(px(3.0)).child(svg().data(SPIN_ARC).size_full().text_color(c("accent")).with_animation(
        "spin",
        Animation::new(Duration::from_millis(900)).repeat(),
        |s, delta| s.with_transformation(Transformation::rotate(percentage(delta))),
    ))
}

/// A feature tile: an icon on a soft fill, then the name and what it does at the bottom.
fn feature(i: usize, s: f32, compact: bool, light: bool) -> Stateful<Div> {
    let (pad, icon_box, icon, name, name_lh, benefit, benefit_lh) = if compact { (14.0, 32.0, 20.0, 13.0, 17.0, 11.5, 15.0) } else { (18.0, 44.0, 24.0, 14.0, 19.0, 12.5, 17.0) };
    card(PERK_IDS[i], 22.0, s, light)
        .flex()
        .flex_col()
        .px(z(pad, s))
        .pt(z(pad, s))
        .pb(z(pad - 2.0, s))
        .child(
            div()
                .size(z(icon_box, s))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(z(if compact { 10.0 } else { 12.0 }, s))
                .bg(rgb(if light { 0xf4f1fd } else { 0x1c1728 }))
                .child(duo(PERK_FILLS[i], PERKS[i].0, z(icon, s), c("accent"))),
        )
        .child(div().flex_1())
        .child(div().text_size(z(name, s)).line_height(z(name_lh, s)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(PERKS[i].1))
        .child(div().mt(z(3.0, s)).text_size(z(benefit, s)).line_height(z(benefit_lh, s)).text_color(c("muted")).child(BENEFITS[i]))
}

impl Render for SignIn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (width, height) = (f32::from(window.viewport_size().width), f32::from(window.viewport_size().height));
        let lay = layout(width, height);
        let (s, compact) = (lay.scale, lay.mode == Mode::Compact);
        let (light, tint) = (light(), tint());
        let view = if self.only { content_only() } else { content(self.state) };
        let idle = matches!(self.state, State::Idle);
        // The link and its buttons need room: the gaps above and below them are smaller while waiting.
        let waiting = matches!(self.state, State::Waiting);
        // A short window has no room for a Skip section under the link: Skip joins the buttons, without its note.
        let skip_in_row = waiting && compact;
        let off = blocked(self.ask, self.agreed);
        let status = view.status.map(|status| {
            let (title, body, tone) = match &status {
                Status::Waiting => (WAITING_TITLE, Some(WAITING_BODY), c("accent")),
                Status::Error(e) => (*e, None, c("blocked")),
            };
            let lead = match status {
                Status::Waiting => spinner().into_any_element(),
                Status::Error(_) => svg().data(ALERT_ICON).flex_none().size(px(15.0)).mt(px(2.0)).text_color(c("blocked")).into_any_element(),
            };
            div()
                .self_stretch()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(12.0))
                .flex()
                .gap(px(10.0))
                .items_start()
                .bg(tone.opacity(0.10))
                .border_1()
                .border_color(tone.opacity(if body.is_some() { 0.22 } else { 0.25 }))
                .child(lead)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(match body {
                            Some(_) => div().text_size(px(13.5)).line_height(px(20.0)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(title),
                            None => div().text_size(px(12.5)).line_height(px(20.0)).text_color(c("foreground")).child(title),
                        })
                        .when_some(body, |d, body| {
                            let line = |text: &'static str| div().text_size(px(13.0)).line_height(px(20.0)).text_color(c("muted")).child(text);
                            d.child(line(body)).child(line(LINK_HINT))
                        }),
                )
        });

        // The hero: title, what the app is, the sign-in action and Skip.
        let (pad_x, pad_top, pad_bottom, title, title_lh) = if compact { (26.0, 24.0, 20.0, 26.0, 32.0) } else { (32.0, 30.0, 26.0, 32.0, 38.0) };
        let skip = view.skip.then(|| quiet_button("signin-skip", SKIP, s, off).track_focus(&self.skip_focus).on_click(cx.listener(|this, _, w, cx| this.skip(w, cx))));
        let (row_skip, section_skip) = if skip_in_row { (skip, None) } else { (None, skip) };
        let hero = card("signin-card", if compact { 22.0 } else { 26.0 }, s, light)
            .flex()
            .flex_col()
            .px(z(pad_x, s))
            .pt(z(pad_top, s))
            .pb(z(if skip_in_row { 16.0 } else { pad_bottom }, s))
            .when(compact, |d| d.w_full())
            .when(!compact, |d| d.flex_none().w(z(2.0 * COL + GAP, s)).h(z(HERO_H, s)))
            // 650: GPUI has no letter spacing, and a touch more weight keeps the large title as dense as the mock-up's.
            .child(div().text_size(z(title, s)).line_height(z(title_lh, s)).font_weight(FontWeight(650.0)).text_color(c("foreground")).child("Welcome to Hyper-0x ADE"))
            .child(div().mt(z(8.0, s)).max_w(z(470.0, s)).text_size(z(14.5, s)).line_height(z(22.0, s)).text_color(c("muted")).child(TAGLINE))
            .child(
                div()
                    .mt(z(if skip_in_row { 10.0 } else if waiting { 12.0 } else { 26.0 }, s))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(z(10.0, s))
                    .when_some(status, |d, st| d.child(st))
                    .when(self.ask && view.secondary.is_none(), |d| d.child(consent_row(self.agreed, &self.consent_focus, s, light, cx.listener(|this, _, _, cx| this.toggle_consent(cx)))))
                    .when_some(view.primary, |d, label| {
                        let id = if idle { "signin" } else { "retry" };
                        d.child(primary_button(id, label, s, off, opens_browser(label)).track_focus(&self.primary_focus).on_click(cx.listener(|this, _, w, cx| this.start(w, cx))))
                    })
                    .when_some(view.secondary, |d, label| {
                        let copy = if self.copied { COPIED } else { COPY_LINK };
                        d.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(z(10.0, s))
                                .child(quiet_button("copy-link", copy, s, false).on_click(cx.listener(|this, _, _, cx| this.copy_link(cx))))
                                .child(quiet_button("open-again", OPEN_AGAIN, s, false).on_click(|_, _, _| {
                                    if let Some(url) = crate::auth::sign_in_link() {
                                        crate::links::open_private(&url);
                                    }
                                }))
                                .child(quiet_button("cancel", label, s, false).on_click(cx.listener(|this, _, w, cx| this.cancel(w, cx))))
                                .children(row_skip),
                        )
                    })
                    .when_some(view.note, |d, note| {
                        let row = div().flex().text_size(z(12.5, s)).line_height(z(18.0, s)).text_color(c("muted"));
                        d.child(match note.split_once(TEAM_DOMAIN) {
                            Some((before, after)) => row
                                .child(before)
                                .child(div().font_family(crate::settings::DEFAULT_FONT).text_size(z(11.5, s)).child(TEAM_DOMAIN))
                                .child(after),
                            None => row.child(note),
                        })
                    }),
            )
            .when(view.skip && !compact, |d| d.child(div().flex_1()))
            .when_some(section_skip, |d, skip| {
                d.child(
                    div()
                        .self_stretch()
                        .when(compact, |d| d.mt(px(16.0)))
                        .flex()
                        .flex_col()
                        .child(div().h(px(1.0)).self_stretch().bg(veil(light, 0.08, 0.07)))
                        .child(
                            div()
                                .pt(z(if waiting { 10.0 } else { 16.0 }, s))
                                .flex()
                                .items_center()
                                .gap(z(14.0, s))
                                .child(skip)
                                .child(div().id("signin-skip-note").text_size(z(12.5, s)).line_height(z(18.0, s)).text_color(c("muted")).children(SKIP_NOTE.map(|line| div().child(line)))),
                        ),
                )
            });

        // The mark and the two links. Compact: only the links, side by side, in a row.
        let team = link_row("team", GLOBE_FILL, GLOBE_LINE, TEAM_DOMAIN, TEAM_NOTE, TEAM_URL, s, light);
        let partner = link_row("partner", CHAIN_FILL, CHAIN_LINE, PARTNER_DOMAIN, PARTNER_NOTE, PARTNER_URL, s, light);
        let mark = if compact {
            card("signin-mark", 22.0, s, light)
                .w_full()
                .h(px(56.0))
                .flex()
                .items_center()
                .child(team.flex_1().min_w(px(0.0)))
                .child(div().w(px(1.0)).h(px(32.0)).flex_none().bg(veil(light, 0.07, 0.06)))
                .child(partner.flex_1().min_w(px(0.0)))
        } else {
            card("signin-mark", 22.0, s, light)
                .flex_none()
                .w(z(COL, s))
                .h(z(HERO_H, s))
                .flex()
                .flex_col()
                .items_center()
                .pt(z(26.0, s))
                .px(z(12.0, s))
                .pb(z(10.0, s))
                .child(
                    canvas(
                        |bounds, _, _| bounds,
                        move |_, bounds, window, _| {
                            for (x, y) in mark_dots() {
                                let at = bounds.origin + point(px((x - DOT_RADIUS) * s), px((y - DOT_RADIUS) * s));
                                let d = px(DOT_RADIUS * 2.0 * s);
                                window.paint_quad(fill(Bounds::new(at, size(d, d)), tint.opacity(0.95)).corner_radii(px(DOT_RADIUS * s)));
                            }
                        },
                    )
                    .w(z(DOT_BOX.0, s))
                    .h(z(DOT_BOX.1, s))
                    .flex_none(),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .self_stretch()
                        .flex()
                        .flex_col()
                        .child(team.self_stretch())
                        .child(div().h(px(1.0)).self_stretch().bg(veil(light, 0.07, 0.06)))
                        .child(partner.self_stretch()),
                )
        };

        // "Coming soon" and the two features.
        let features = (0..2).map(|i| {
            let tile = feature(i, s, compact, light);
            if compact { tile.flex_1().min_w(px(0.0)).h(px(122.0)) } else { tile.flex_none().w(z(FEATURE_W, s)).h(z(FEATURE_H, s)) }
        });
        let gap = if compact { 10.0 } else { GAP };
        let perks = div()
            .id("signin-perks")
            .flex()
            .flex_col()
            .gap(z(gap, s))
            .child(div().h(z(LEAD_H, s)).self_start().px(z(8.0, s)).rounded(z(4.0, s)).bg(c("raised")).text_size(z(12.0, s)).line_height(z(LEAD_H, s)).text_color(c("muted")).child(PERKS_LEAD))
            .child(div().flex().gap(z(gap, s)).children(features));

        // The grid, centred as one piece (8 above the middle when compact).
        let grid = if compact {
            let w = compact_width(width);
            div()
                .relative()
                .w(px(w))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(hero)
                .child(perks)
                .child(mark)
        } else {
            div()
                .relative()
                .w(z(GRID_W, s))
                .flex()
                .flex_col()
                .gap(z(GAP, s))
                .child(div().flex().gap(z(GAP, s)).child(hero).child(mark))
                .child(perks)
        };

        let hint_line = div().flex().items_center().gap(px(8.0)).font_family(crate::settings::DEFAULT_FONT).text_size(px(11.5)).children(if self.only { [("Enter", "continue"), ("Tab", "focus")] } else { hints(self.state) }.into_iter().enumerate().flat_map(
            |(i, (key, verb))| {
                let sep = (i > 0).then(|| div().text_color(c("dim")).child("\u{b7}").into_any_element());
                let item = div().flex().gap(px(6.0)).child(div().font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(key)).child(div().text_color(c("muted")).child(verb));
                sep.into_iter().chain(std::iter::once(item.into_any_element()))
            },
        ));
        // A damaged settings.json takes the key hints' place.
        let below = match &self.damaged {
            Some(path) => div().id("signin-damaged").min_w(px(0.0)).px(px(16.0)).text_size(px(11.5)).line_height(px(16.0)).text_color(c("blocked")).child(format!("settings.json is damaged, so your answer can't be saved. Fix or delete it: {path}")).into_any_element(),
            None => hint_line.into_any_element(),
        };
        let footer = div().absolute().bottom(px(0.0)).left(px(0.0)).right(px(0.0)).h(px(36.0)).flex().items_center().justify_center().child(below);

        let animating = rain_runs(cx.reduce_motion(), window.is_window_active());
        let frame = shown_frame(self.frame, animating);
        let rain_state = self.rain.clone();
        // The compact cards stack at heights that depend on their content: the code shows only beside their column.
        let side = (width - compact_width(width)) / 2.0;
        let tiles = if compact { vec![(side, 0.0, width - side, height)] } else { tile_rects(width, height, s).to_vec() };
        let band = lay.band;

        div()
            .id("signin-root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev, window, cx| this.key_down(ev, window, cx)))
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family(crate::settings::get().ui_font_family.clone())
            .text_color(c("foreground"))
            .bg(c("raised"))
            .child(
                div().id("signin-rain").absolute().left(px(0.0)).right(px(0.0)).bottom(px(44.0)).h(px(band)).child(
                    canvas(
                        |bounds, _, _| bounds,
                        move |_, bounds, window, cx| paint_rain(&rain_state, &tiles, light, frame, bounds, window, cx),
                    )
                    .size_full(),
                ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(compact, |d| d.pb(px(16.0)))
                    .child(grid),
            )
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in `gpui::test`, which `#[test]` would then expand forever.
    use super::{
        Action, BENEFITS, CANCELLED, OTHER, PERKS, PERKS_LEAD, REJECTED, SIGN_IN, SIGN_IN_NOTE, SKIP_NOTE, State, Status, TIMEOUT, TRY_AGAIN, UNREACHABLE, content, decide,
        enter_action, friendly, ring, window_height, window_width,
    };

    #[test]
    fn the_focus_ring_is_a_2px_ring_band_outside_a_2px_background_gap() {
        let ring = ring();
        let widths: Vec<f32> = ring.iter().map(|s| f32::from(s.spread_radius)).collect();
        assert_eq!(widths, [4.0, 2.0], "the wide ring shadow paints first, the background gap over its inner half");
        assert_eq!(ring[0].color, crate::settings::color("ring"));
        assert_eq!(ring[1].color, crate::settings::color("background"));
    }

    #[test]
    fn the_window_cannot_be_maximized_and_keeps_its_size_limits() {
        use gpui::{Bounds, WindowBounds, point, px, size};
        let bounds = WindowBounds::Windowed(Bounds::new(point(px(0.0), px(0.0)), super::window_size(None)));
        let options = super::window_options(bounds);
        assert!(!options.is_resizable, "no maximize box, no double-click or Win+Up maximize");
        assert!(options.is_minimizable);
        assert_eq!(options.window_min_size, Some(size(px(620.0), px(460.0))));
        assert!(options.window_bounds.is_some());
        assert_eq!(options.titlebar.and_then(|t| t.title).as_deref(), Some("Hyper-0x ADE"));
        let dims = |visible| {
            let s = super::window_size(visible);
            (f32::from(s.width), f32::from(s.height))
        };
        assert_eq!(dims(None), (842.0, 684.0));
        assert_eq!(dims(Some((1920.0, 1040.0))), (842.0, 684.0));
        assert_eq!(dims(Some((1366.0, 728.0))), (842.0, 648.0), "a short laptop screen");
        assert_eq!(dims(Some((500.0, 500.0))), (620.0, 460.0));
        // The 842 wide window holds the regular grid (792 plus 25 px a side) when it is 680 high; a short or narrow screen gets the compact one.
        for (visible, regular) in [(None, true), (Some((1920.0, 1080.0)), true), (Some((1366.0, 768.0)), true), (Some((1024.0, 700.0)), false), (Some((919.0, 1000.0)), false), (Some((920.0, 1000.0)), true)] {
            let (w, h) = dims(visible);
            assert_eq!(super::layout(w, h).mode == super::Mode::Regular, regular, "{visible:?} gives {w}x{h}");
        }
    }

    #[test]
    fn the_layout_follows_the_window_size() {
        use super::{Layout, Mode, layout};
        // A small window (760 x 640) is the compact grid: tiles in one column, the code band behind them.
        assert_eq!(layout(760.0, 640.0), Layout { mode: Mode::Compact, scale: 1.0, band: 596.0 });
        assert_eq!(layout(620.0, 460.0), Layout { mode: Mode::Compact, scale: 1.0, band: 416.0 });
        assert_eq!(layout(1280.0, 800.0).mode, Mode::Regular);
        // The band: all of the room above the footer.
        assert_eq!(layout(1280.0, 800.0).band, 756.0_f32);
        assert_eq!(layout(1280.0, 700.0).band, 656.0_f32);
        assert_eq!(layout(1920.0, 1080.0).band, 1036.0_f32);
        assert_eq!(layout(840.0, 680.0).band, 636.0_f32);
    }

    #[test]
    fn the_compact_grid_replaces_the_regular_one_below_840_by_680() {
        use super::{Mode, compact_width, layout};
        assert_eq!(layout(840.0, 680.0).mode, Mode::Regular, "both limits met");
        assert_eq!(layout(839.0, 680.0).mode, Mode::Compact, "too narrow");
        assert_eq!(layout(840.0, 679.0).mode, Mode::Compact, "too short");
        assert_eq!(layout(760.0, 640.0).mode, Mode::Compact);
        assert_eq!(layout(2560.0, 1440.0).mode, Mode::Regular);
        // 712 wide, or the window less 16 each side.
        assert_eq!(compact_width(760.0), 712.0);
        assert_eq!(compact_width(740.0), 708.0);
        assert_eq!(compact_width(620.0), 588.0);
        assert_eq!(compact_width(839.0), 712.0);
    }

    #[test]
    fn the_whole_grid_grows_by_112_percent_from_1600_by_950() {
        use super::layout;
        assert_eq!(layout(1600.0, 950.0).scale, 1.12);
        assert_eq!(layout(1920.0, 1080.0).scale, 1.12);
        assert_eq!(layout(1599.0, 1080.0).scale, 1.0);
        assert_eq!(layout(1920.0, 949.0).scale, 1.0);
        assert_eq!(layout(1280.0, 800.0).scale, 1.0);
        assert_eq!(layout(760.0, 640.0).scale, 1.0, "compact never scales");
    }

    #[test]
    fn the_tiles_sit_in_a_grid_centred_in_the_window() {
        use super::{COL, FEATURE_H, FEATURE_W, GAP, GRID_H, GRID_W, HERO_H, LEAD_H, tile_rects};
        let [hero, mark, a, b] = tile_rects(1280.0, 800.0, 1.0);
        // The 1280 x 800 window: the hero is two columns and a gap, the mark tile the third column, the features sit below.
        let (x0, y0, step) = ((1280.0 - GRID_W) / 2.0, (800.0 - GRID_H) / 2.0, COL + GAP);
        let hero_w = 2.0 * COL + GAP;
        assert_eq!(hero, (x0, y0, x0 + hero_w, y0 + HERO_H));
        assert_eq!(mark, (x0 + 2.0 * step, y0, x0 + 2.0 * step + COL, y0 + HERO_H));
        let row = y0 + HERO_H + GAP + LEAD_H + GAP;
        assert_eq!((a, b), ((x0, row, x0 + FEATURE_W, row + FEATURE_H), (x0 + FEATURE_W + GAP, row, x0 + GRID_W, row + FEATURE_H)));
        assert_eq!(FEATURE_W * 2.0 + GAP, GRID_W, "two tiles span the grid");
        assert_eq!((GRID_W, GRID_H), (3.0 * COL + 2.0 * GAP, HERO_H + GAP + LEAD_H + GAP + FEATURE_H));
        // Centred as a unit at any size and scale.
        for (w, h, s) in [(1280.0, 800.0, 1.0), (1920.0, 1080.0, 1.12), (840.0, 680.0, 1.0)] {
            let rects = tile_rects(w, h, s);
            let (left, top) = (rects[0].0, rects[0].1);
            let (right, bottom) = (rects[1].2, rects[3].3);
            assert!(((left + right) / 2.0 - w / 2.0).abs() < 0.01, "{w}x{h}");
            assert!(((top + bottom) / 2.0 - h / 2.0).abs() < 0.01, "{w}x{h}");
            assert!((right - left - GRID_W * s).abs() < 0.01 && (bottom - top - GRID_H * s).abs() < 0.01);
        }
    }

    #[test]
    fn the_icons_are_duotone_pairs_a_soft_fill_and_a_line() {
        use super::{ALERT_ICON, ARROW_ICON, CHAIN_FILL, CHAIN_LINE, GLOBE_FILL, GLOBE_LINE, OBSERVE_FILL, OBSERVE_LINE, OPEN_ICON, PERK_FILLS, PERKS, PII_FILL, PII_LINE};
        let text = |b: &[u8]| std::str::from_utf8(b).unwrap().to_owned();
        for (fill, line) in [(OBSERVE_FILL, OBSERVE_LINE), (PII_FILL, PII_LINE), (GLOBE_FILL, GLOBE_LINE), (CHAIN_FILL, CHAIN_LINE)] {
            let (fill, line) = (text(fill), text(line));
            assert!(fill.contains("viewBox=\"0 0 24 24\"") && fill.contains("fill=\"#000\"") && !fill.contains("stroke"), "{fill}");
            assert!(line.contains("viewBox=\"0 0 24 24\"") && line.contains("stroke-width=\"1.5\"") && line.contains("fill=\"none\""), "{line}");
            // Both layers draw the same shape.
            let shape = fill.split_once('>').unwrap().1.trim_end_matches("</svg>").to_owned();
            assert!(line.contains(&shape), "the line layer holds the fill layer's shape: {shape}");
        }
        for single in [OPEN_ICON, ARROW_ICON, ALERT_ICON] {
            assert!(text(single).contains("stroke-width=\"1.5\""));
        }
        assert_eq!(PERK_FILLS.len(), PERKS.len());
        assert_eq!(PERK_FILLS[0], OBSERVE_FILL);
        assert_eq!(PERKS[0].0, OBSERVE_LINE);
        assert_eq!(PERKS[1].0, PII_LINE);
    }

    #[test]
    fn the_screen_follows_the_appearance_setting() {
        use crate::settings::{Appearance, Person, color, parse_hex, set};
        for (appearance, system_dark, dark) in [
            (Appearance::Light, false, false),
            (Appearance::Light, true, false),
            (Appearance::Dark, false, true),
            (Appearance::Dark, true, true),
            (Appearance::System, false, false),
            (Appearance::System, true, true),
        ] {
            set(super::theme_settings(&Person { appearance, ..Default::default() }, system_dark));
            let (card, page) = if dark { ("#16161a", "#0a0a0c") } else { ("#ffffff", "#ededf0") };
            assert_eq!(color("background"), parse_hex(card).unwrap(), "{appearance:?} {system_dark}");
            assert_eq!(color("raised"), parse_hex(page).unwrap(), "{appearance:?} {system_dark}");
            assert_eq!(super::light(), !dark, "{appearance:?} {system_dark}");
        }
        assert_eq!(super::theme_settings(&Person::default(), false).theme, "paper");
        assert_eq!(super::theme_settings(&Person::default(), true).theme, "darkmatter");
    }

    #[test]
    fn mulberry32_matches_the_mockup() {
        let mut r = super::Mulberry(super::RAIN_SEED);
        assert_eq!([r.next_u32(), r.next_u32(), r.next_u32()], [1487234826, 2853541191, 1518954671]);
    }

    #[test]
    fn the_code_texture_is_the_same_for_the_same_seed_and_size() {
        use super::Rain;
        assert_eq!(Rain::new(30, 12), Rain::new(30, 12));
        let (a, b) = (Rain::new(30, 12), Rain::new(30, 12));
        for frame in [0, 1, 7, 100, 4_000] {
            for c in 0..30 {
                for r in 0..12 {
                    assert_eq!(a.cell(c, r, frame), b.cell(c, r, frame), "{c},{r}@{frame}");
                }
            }
        }
        assert_ne!(Rain::new(30, 12), Rain::new(31, 12));
        // The first column's draws, in the mock-up's order (rows 10: heads 4 and -2, trail 12).
        let first = &Rain::new(5, 10).cols[0];
        assert_eq!((first.h1, first.h2, first.len), (4, -2, 12));
        assert!((1..=3).contains(&first.every));
        assert_eq!((first.glyph.len(), first.noise.len()), (10, 10));
    }

    #[test]
    fn a_head_is_bright_with_a_fading_trail_above_it_and_glyphs_stay_ascii() {
        use super::{GLYPHS, Rain};
        let rain = Rain::new(5, 10);
        let (glyph, strength) = rain.cell(0, 4, 0).expect("column 0's first head");
        assert_eq!(strength, 0.80);
        assert!(glyph < GLYPHS.len());
        let (_, trail) = rain.cell(0, 3, 0).expect("the trail above the head");
        assert!(trail < 0.80 && trail > 0.10);
        assert!(rain.cell(0, 3, 0).unwrap().1 > rain.cell(0, 1, 0).map_or(0.0, |c| c.1) || rain.cell(0, 1, 0).is_none());
        assert!(GLYPHS.iter().all(u8::is_ascii) && GLYPHS.len() == 37);
        assert_eq!(rain.cell(9, 0, 0), None, "past the last column");
        for frame in 0..200 {
            for r in 0..10 {
                if let Some((g, s)) = rain.cell(1, r, frame) {
                    assert!(g < GLYPHS.len() && (0.10..=0.80).contains(&s), "{r}@{frame}: {g} {s}");
                }
            }
        }
    }

    #[test]
    fn a_head_shows_a_new_glyph_every_step_and_a_trail_keeps_its_glyph() {
        use super::Rain;
        let rain = Rain::new(1, 30);
        let c = &rain.cols[0];
        let step = c.every as u64;
        let head = |frame| (0..30).find_map(|r| rain.cell(0, r, frame).filter(|(_, s)| *s == 0.80).map(|(g, _)| (r, g)));
        let (r0, g0) = head(0).unwrap();
        let (r1, g1) = head(step).unwrap();
        assert_eq!(r1, r0 + 1, "the head moves a row each step");
        assert_eq!(g0, c.glyph[r0] as usize, "the first step shows the cell's own glyph");
        assert_eq!(g1, (c.glyph[r1] as usize + 1) % super::GLYPHS.len(), "the next step moves the glyph on by one");
    }

    #[test]
    fn the_texture_fades_toward_the_top_and_away_from_the_card() {
        use super::{card_distance, cell_weight};
        assert_eq!(cell_weight(0.0, 200.0, 1000.0, false), 0.0, "invisible at the top of the band");
        assert_eq!(cell_weight(0.0, 0.0, 1000.0, false), 0.0, "an empty band shows nothing");
        assert!((cell_weight(150.0, 200.0, 1000.0, false) - 0.5).abs() < 1e-6, "full (half strength) from 56 px below the top");
        assert!((cell_weight(190.0, 200.0, 1000.0, false) - 0.5).abs() < 1e-6);
        assert!(cell_weight(28.0, 200.0, 1000.0, false) > 0.0 && cell_weight(28.0, 200.0, 1000.0, false) < 0.5);
        assert!((cell_weight(150.0, 200.0, 1000.0, true) - 0.575).abs() < 1e-6, "light themes are boosted to match dark");
        assert_eq!(cell_weight(150.0, 200.0, 6.0, false), 0.0, "within 6 px of the card: nothing");
        assert!((cell_weight(150.0, 200.0, 20.0, false) - 0.25).abs() < 1e-6);
        assert!((cell_weight(150.0, 200.0, 34.0, false) - 0.5).abs() < 1e-6);
        let card = (100.0, 100.0, 500.0, 400.0);
        assert_eq!(card_distance((200.0, 200.0, 9.0, 14.0), card), 0.0, "inside");
        assert_eq!(card_distance((520.0, 200.0, 9.0, 14.0), card), 20.0, "right of it");
        assert_eq!(card_distance((200.0, 420.0, 9.0, 14.0), card), 20.0, "below it");
        assert_eq!(card_distance((60.0, 60.0, 10.0, 10.0), card), (30.0_f32).hypot(30.0), "diagonal");
    }

    // Nothing shows behind a card or within 6 px of one; outside it rises to half strength.
    #[test]
    fn the_rain_is_gone_inside_and_at_the_card_and_quiet_away_from_it() {
        use super::{card_distance, cell_weight};
        let card = (100.0, 100.0, 500.0, 400.0);
        let weight = |cell: (f32, f32, f32, f32)| cell_weight(150.0, 200.0, card_distance(cell, card), false);
        assert_eq!(weight((200.0, 200.0, 9.0, 14.0)), 0.0, "inside the card");
        assert_eq!(weight((491.0, 200.0, 9.0, 14.0)), 0.0, "flush with the right edge, inside");
        assert_eq!(weight((500.0, 200.0, 9.0, 14.0)), 0.0, "starting on the right edge");
        assert_eq!(weight((95.0, 200.0, 9.0, 14.0)), 0.0, "overlapping the left edge");
        assert_eq!(weight((506.0, 200.0, 9.0, 14.0)), 0.0, "6 px out: still nothing");
        let just_past = weight((507.0, 200.0, 9.0, 14.0));
        assert!(just_past > 0.0 && just_past < 0.5, "7 px out: rising, {just_past}");
        assert!((weight((534.0, 200.0, 9.0, 14.0)) - 0.5).abs() < 1e-6, "34 px out: full");
        assert!((weight((535.0, 200.0, 9.0, 14.0)) - 0.5).abs() < 1e-6, "35 px out: full, never more");
        assert!((weight((5000.0, 5000.0, 9.0, 14.0)) - 0.5).abs() < 1e-6, "far away: full");
        // Both sides of each limit on the distance itself.
        for (d, want) in [(-5.0, 0.0), (0.0, 0.0), (5.999, 0.0), (6.0, 0.0), (34.0, 0.5), (34.001, 0.5), (1e9, 0.5)] {
            assert!((cell_weight(150.0, 200.0, d, false) - want).abs() < 1e-4, "distance {d}");
        }
        assert!(cell_weight(150.0, 200.0, 6.5, false) > 0.0 && cell_weight(150.0, 200.0, 33.5, false) < 0.5);
        for light in [false, true] {
            assert_eq!(cell_weight(150.0, 200.0, 0.0, light), 0.0, "light {light}: nothing behind a card");
        }
        // A zero-size card is a point: a cell over it is dimmed, one away from it is not, and nothing is NaN.
        let point = (300.0, 300.0, 300.0, 300.0);
        assert_eq!(card_distance((295.0, 295.0, 10.0, 10.0), point), 0.0);
        assert_eq!(card_distance((400.0, 300.0, 9.0, 14.0), point), 100.0);
        assert_eq!(card_distance((300.0, 300.0, 0.0, 0.0), point), 0.0, "a zero-size cell on a zero-size card");
        for cell in [(295.0, 295.0, 10.0, 10.0), (400.0, 300.0, 9.0, 14.0), (300.0, 300.0, 0.0, 0.0)] {
            let w = cell_weight(150.0, 200.0, card_distance(cell, point), false);
            assert!(w.is_finite() && (0.0..=0.5 + 1e-6).contains(&w), "{cell:?}: {w}");
        }
        // No band, or a negative one, shows nothing even far from the card.
        assert_eq!(cell_weight(150.0, 0.0, 1000.0, true), 0.0);
        assert_eq!(cell_weight(150.0, -1.0, 1000.0, false), 0.0);
        assert!(cell_weight(150.0, 0.001, 1000.0, false) > 0.0, "the smallest band still shows");
    }

    // VQA-POLISH-1 D1/D2: the lead label has its own backing, and the consent tick's ring keeps clear of the Terms link.
    #[test]
    fn the_perks_lead_has_a_backing_and_the_consent_ring_has_a_gap() {
        let source = include_str!("signin.rs").replace("\r\n", "\n");
        let source = source.split("#[cfg(test)]").next().unwrap();
        let lead = source.find(".child(PERKS_LEAD)").expect("the lead label");
        let line = &source[source[..lead].rfind('\n').unwrap()..lead];
        assert!(line.contains(".bg(c(\"raised\"))"), "the lead has a backing: {line}");
        assert!(line.contains(".self_start()") && line.contains(".px(z(8.0, s))"), "a pill sized to its text, padded both sides: {line}");
        assert!(!line.contains(".pl("), "no one-sided nudge out of the card column: {line}");
        // The ring's outer spread, and the gap between the consent toggle and the Terms link.
        let ring = &source[source.find("fn ring()").expect("ring")..];
        let spread = ring.find(".spread_radius(px(").expect("a spread") + ".spread_radius(px(".len();
        let spread: f32 = ring[spread..spread + ring[spread..].find(')').unwrap()].parse().unwrap();
        let row = &source[source.find("fn consent_row(").expect("consent_row")..];
        let row = &row[..row.find(".id(\"signin-consent\")").expect("the toggle")];
        let gap = row.rfind(".gap(z(").expect("the row gap") + ".gap(z(".len();
        let gap: f32 = row[gap..gap + row[gap..].find(',').unwrap()].parse().unwrap();
        assert!(gap > spread, "the ring ({spread} px) must not reach the Terms link ({gap} px away)");
        assert!(gap >= 8.0, "{gap}");
    }

    #[test]
    fn reduced_motion_gives_a_static_first_frame() {
        use super::{rain_runs, shown_frame};
        assert!(rain_runs(false, true));
        assert!(!rain_runs(true, true), "the system asks for reduced motion");
        assert!(!rain_runs(false, false), "a window behind others does not repaint");
        assert_eq!(shown_frame(57, true), 57);
        assert_eq!(shown_frame(57, false), 0, "static: the first frame, whatever the tick");
        assert_eq!(super::TICK.as_millis(), 200);
    }

    // IDLE-VIS: the screen `open` shows, on the test clock: the rain steps one frame per 200 ms tick (5 a second) while
    // the window is in front, holds its frame while it is behind others or motion is reduced, and goes on from there.
    // In a child process with its own app home: `open` reads the person's settings and sets the theme for the process.
    #[test]
    fn the_rain_steps_once_per_200_ms_only_in_front_and_with_motion() {
        const NAME: &str = "signin::tests::rain_ticks_window";
        let home = std::env::temp_dir().join(format!("h0x-signin-rain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env("H0X_TEST_SIGNIN_RAIN", "1")
            .env("H0X_ADE_HOME", &home)
            .env_remove("H0X_ADE_SKIP_SIGNIN")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    #[gpui::test]
    fn rain_ticks_window(cx: &mut gpui::TestAppContext) {
        use gpui::VisualTestContext;
        use std::time::Duration;
        if std::env::var_os("H0X_TEST_SIGNIN_RAIN").is_none() {
            return;
        }
        let (_keep, requests) = async_channel::unbounded::<crate::mods::Request>();
        cx.update(|app| super::open(crate::core_link::offline(), requests, app));
        let handle = cx.windows().into_iter().find_map(|w| w.downcast::<super::SignIn>()).expect("the sign-in window");
        // The root entity, taken outside any window update (inside one the window is leased out: "window not found").
        let sign_in = handle.entity(&*cx).expect("the sign-in view");
        let cx = &mut VisualTestContext::from_window(handle.into(), cx);
        cx.run_until_parked();
        let frame = |cx: &mut VisualTestContext| sign_in.read_with(cx, |s, _| s.frame);
        let advance = |cx: &mut VisualTestContext, ms: u64| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        cx.update(|_, app| app.set_reduce_motion(false));
        cx.update(|window, _| window.activate_window());
        assert_eq!(frame(cx), 0, "nothing before the first tick");
        // The timer started with the window: the first tick is at 200 ms, not 110 and not 199.
        advance(cx, 110);
        assert_eq!(frame(cx), 0, "no tick at the old 110 ms");
        advance(cx, 89);
        assert_eq!(frame(cx), 0, "no tick at 199 ms");
        advance(cx, 1);
        assert_eq!(frame(cx), 1, "one frame at 200 ms");
        // About 5 frames a second, one frame per tick (none skipped, none doubled).
        for n in 2..=6 {
            advance(cx, 199);
            assert_eq!(frame(cx), n - 1, "199 ms into tick {n}");
            advance(cx, 1);
            assert_eq!(frame(cx), n, "tick {n}");
        }
        advance(cx, 1000);
        assert_eq!(frame(cx), 11, "5 frames in one second");

        // Behind other windows: the frame holds, however long.
        cx.deactivate_window();
        advance(cx, 1000);
        assert_eq!(frame(cx), 11, "inactive: no frames");
        // Back in front mid-tick: the next tick (on the same 200 ms grid) steps again.
        advance(cx, 100);
        cx.update(|window, _| window.activate_window());
        advance(cx, 99);
        assert_eq!(frame(cx), 11);
        advance(cx, 1);
        assert_eq!(frame(cx), 12, "in front again: the next tick steps");
        // Toggled within one tick, ending in front: the tick steps once; ending behind: it holds.
        advance(cx, 50);
        cx.deactivate_window();
        advance(cx, 50);
        cx.update(|window, _| window.activate_window());
        advance(cx, 100);
        assert_eq!(frame(cx), 13);
        advance(cx, 50);
        cx.update(|window, _| window.activate_window());
        advance(cx, 50);
        cx.deactivate_window();
        advance(cx, 100);
        assert_eq!(frame(cx), 13, "behind at the tick: held");

        // Reduced motion: the frame holds even in front, and the rain goes on once it is allowed again.
        cx.update(|window, _| window.activate_window());
        cx.update(|_, app| app.set_reduce_motion(true));
        advance(cx, 1000);
        assert_eq!(frame(cx), 13, "reduced motion: no frames");
        cx.update(|_, app| app.set_reduce_motion(false));
        advance(cx, 200);
        assert_eq!(frame(cx), 14, "motion allowed again: one frame per tick");
        // Both at once: still nothing.
        cx.update(|_, app| app.set_reduce_motion(true));
        cx.deactivate_window();
        advance(cx, 600);
        assert_eq!(frame(cx), 14, "reduced and behind");
    }

    #[test]
    fn the_mark_is_drawn_as_a_few_hundred_dots_inside_its_box() {
        let dots = super::mark_dots();
        assert!((200..=700).contains(&dots.len()), "{}", dots.len());
        assert!(dots.iter().all(|(x, y)| (0.0..120.0).contains(x) && (0.0..141.0).contains(y)));
        assert_eq!(super::dots_in(std::str::from_utf8(super::MARK).unwrap()), dots, "the same every time");
        assert!(super::dots_in("<svg/>").is_empty());
        // A square outline with a square hole (even-odd) leaves a ring.
        let ring = super::dots_in(r#"<svg viewBox="0 0 715 842"><path d="M0 0 715 0 715 842 0 842ZM170 200 545 200 545 640 170 640Z"/></svg>"#);
        let full = super::dots_in(r#"<svg viewBox="0 0 715 842"><path d="M0 0 715 0 715 842 0 842Z"/></svg>"#);
        assert!(ring.len() < full.len() && !ring.is_empty());
        assert!(!ring.contains(&(47.5, 57.5)), "the hole is empty");
    }

    #[test]
    fn the_keys_start_on_the_main_button_whenever_one_is_shown() {
        use super::{FocusTarget, focus_target};
        assert_eq!(focus_target(State::Idle), FocusTarget::Primary, "on open: Sign in has focus");
        assert_eq!(focus_target(State::Failed(CANCELLED)), FocusTarget::Primary, "Try again after a failure or a cancel");
        assert_eq!(focus_target(State::Failed(UNREACHABLE)), FocusTarget::Primary);
        assert_eq!(focus_target(State::Waiting), FocusTarget::Root, "no main button while waiting: Esc and Tab go to the screen");
        for state in [State::Idle, State::Waiting, State::Failed(OTHER)] {
            assert_eq!(focus_target(state) == FocusTarget::Primary, content(state).primary.is_some());
        }
    }

    #[test]
    fn only_a_quit_request_is_served_by_the_sign_in_window() {
        use super::is_quit;
        use crate::mods::Request;
        use serde_json::json;
        let (reply, _) = std::sync::mpsc::channel();
        assert!(is_quit(&Request::Control { cmd: json!({ "do": "app.quit" }), reply: reply.clone() }));
        assert!(is_quit(&Request::Run { name: "app.quit".into(), args: json!({}) }));
        assert!(!is_quit(&Request::Control { cmd: json!({ "do": "tab.new" }), reply: reply.clone() }));
        assert!(!is_quit(&Request::Control { cmd: json!({ "shot": "x.png" }), reply }));
        assert!(!is_quit(&Request::Run { name: "app.quit_all".into(), args: json!({}) }));
        assert!(!is_quit(&Request::Refresh));
        assert!(!is_quit(&Request::CloseOverlay { id: "app.quit".into() }));
    }

    #[test]
    fn the_footer_hints_name_the_keys_each_state_answers() {
        use super::hints;
        assert_eq!(hints(State::Idle), [("Enter", "sign in"), ("Tab", "focus")]);
        assert_eq!(hints(State::Waiting), [("Esc", "cancel"), ("Tab", "focus")]);
        assert_eq!(hints(State::Failed(OTHER)), [("Enter", "try again"), ("Tab", "focus")]);
    }

    #[test]
    fn the_links_ids_and_copy_are_there() {
        assert_eq!((super::TEAM_URL, super::TEAM_DOMAIN, super::TEAM_NOTE), ("https://pavii.tech", "pavii.tech", "Made by Team Pavii"));
        assert_eq!((super::PARTNER_URL, super::PARTNER_DOMAIN, super::PARTNER_NOTE), ("https://buckleson.com", "buckleson.com", "Blockchain & security partner"));
        // Only the screen's own code counts, not this list.
        let source = include_str!("signin.rs").split("#[cfg(test)]").next().unwrap();
        for id in ["signin-root", "signin-card", "signin-perks", "\"signin\"", "\"retry\"", "\"cancel\"", "\"signin-skip\"", "signin-skip-note", "\"team\"", "\"partner\"", "signin-rain", "signin-mark", "feat-observe", "feat-pii"] {
            assert!(source.contains(id), "{id}");
        }
        assert_eq!(BENEFITS.len(), PERKS.len());
        assert_eq!(BENEFITS[0], "For seeing what each agent ran, changed and spent.");
        assert_eq!(BENEFITS[1], "For masking personal data before it leaves this computer.");
    }

    #[test]
    fn idle_offers_sign_in_with_a_note_and_nothing_else() {
        let c = content(State::Idle);
        assert_eq!((c.primary, c.secondary, c.note), (Some(SIGN_IN), None, Some(SIGN_IN_NOTE)));
        assert_eq!(c.status, None);
        assert!(c.skip);
    }

    #[test]
    fn waiting_shows_the_spinner_with_cancel_and_skip() {
        let c = content(State::Waiting);
        assert_eq!((c.primary, c.secondary, c.note), (None, Some("Cancel"), None));
        assert_eq!(c.status, Some(Status::Waiting));
        assert!(c.skip, "Skip gives up the wait");
    }

    #[test]
    fn a_failure_shows_the_friendly_message_and_try_again() {
        for error in ["timeout", "cancelled", "network: x", "rejected: x", "other"] {
            let c = content(State::Failed(friendly(error)));
            assert_eq!(c.status, Some(Status::Error(friendly(error))));
            assert_eq!((c.primary, c.secondary), (Some(TRY_AGAIN), None));
            assert!(c.skip);
        }
    }

    #[test]
    fn the_perks_come_in_the_owners_words_and_order() {
        assert_eq!(PERKS_LEAD, "Coming soon", "neither feature is built yet, so the screen must not say signing in turns them on");
        let labels: Vec<&str> = PERKS.iter().map(|(_, l)| *l).collect();
        assert_eq!(labels, ["Observability engine", "Blockchain security for PII masking"], "Token saving is on by default, so it is not a sign-in perk");
    }

    #[test]
    fn the_skip_note_points_to_settings_profile() {
        assert_eq!(SKIP_NOTE[0], "You can skip this for now.");
        assert!(SKIP_NOTE[1].starts_with("Sign in later in Settings") && SKIP_NOTE[1].ends_with("Profile."));
    }

    #[test]
    fn no_em_dash_on_the_screen() {
        let mut texts = vec![PERKS_LEAD, SIGN_IN, SIGN_IN_NOTE, TRY_AGAIN, CANCELLED, TIMEOUT, REJECTED, OTHER, UNREACHABLE, SKIP_NOTE[0], SKIP_NOTE[1]];
        texts.extend(PERKS.iter().map(|(_, l)| *l));
        texts.extend(BENEFITS);
        for t in texts {
            assert!(!t.contains('\u{2014}'), "{t}");
        }
        assert_eq!(UNREACHABLE, "Couldn't reach Pavii. Check your connection and try again.");
    }

    #[test]
    fn enter_signs_in_at_the_root_and_skips_on_skip_even_while_waiting() {
        assert_eq!(enter_action(State::Waiting, false, false), Action::None);
        assert_eq!(enter_action(State::Waiting, true, false), Action::Skip);
        assert_eq!(enter_action(State::Idle, false, false), Action::Start);
        assert_eq!(enter_action(State::Idle, true, false), Action::Skip);
        assert_eq!(enter_action(State::Failed(CANCELLED), false, false), Action::Start);
        assert_eq!(enter_action(State::Failed(CANCELLED), true, false), Action::Skip);
    }

    #[test]
    fn the_window_is_684_high_and_shrinks_on_a_short_screen_but_never_below_460() {
        assert_eq!(window_height(None), 684.0);
        assert_eq!(window_height(Some(1040.0)), 684.0);
        assert_eq!(window_height(Some(840.0)), 684.0);
        assert_eq!(window_height(Some(768.0)), 684.0);
        assert_eq!(window_height(Some(760.0)), 680.0);
        assert_eq!(window_height(Some(700.0)), 620.0);
        assert_eq!(window_height(Some(500.0)), 460.0);
        assert_eq!(window_height(Some(0.0)), 460.0);
    }

    #[test]
    fn the_window_is_842_wide_and_shrinks_on_a_narrow_screen_but_never_below_620() {
        assert_eq!(window_width(None), 842.0);
        assert_eq!(window_width(Some(1920.0)), 842.0);
        assert_eq!(window_width(Some(1120.0)), 842.0);
        assert_eq!(window_width(Some(1366.0)), 842.0);
        assert_eq!(window_width(Some(1024.0)), 842.0);
        assert_eq!(window_width(Some(900.0)), 820.0);
        assert_eq!(window_width(Some(700.0)), 620.0);
        assert_eq!(window_width(Some(0.0)), 620.0);
        for (visible, want) in [(699.0, 620.0), (700.0, 620.0), (701.0, 621.0), (921.0, 841.0), (922.0, 842.0), (923.0, 842.0), (1121.0, 842.0), (f32::MAX, 842.0), (f32::INFINITY, 842.0), (f32::NEG_INFINITY, 620.0), (f32::MIN, 620.0)] {
            assert_eq!(window_width(Some(visible)), want, "{visible}");
        }
        let w = window_width(Some(f32::NAN));
        assert!(w.is_finite() && (620.0..=842.0).contains(&w), "{w}");
    }

    #[test]
    fn the_regular_grid_fits_the_window_with_margins_and_stays_centred() {
        use super::{GRID_H, GRID_W, layout, tile_rects};
        let (w, h) = (842.0, 684.0);
        assert_eq!(layout(w, h).mode, super::Mode::Regular);
        let [hero, mark, a, c] = tile_rects(w, h, 1.0);
        let left = (w - GRID_W) / 2.0;
        assert_eq!(hero, (left, (h - GRID_H) / 2.0, left + 2.0 * super::COL + super::GAP, (h - GRID_H) / 2.0 + 312.0));
        assert!((hero.0 - (w - mark.2)).abs() < 0.5, "centred: the left margin {} equals the right margin {}", hero.0, w - mark.2);
        assert!((hero.1 - (h - c.3)).abs() < 0.5, "centred: the top margin {} equals the bottom margin {}", hero.1, h - c.3);
        assert!((24.0..=32.0).contains(&hero.0) && (24.0..=32.0).contains(&(w - mark.2)), "margins of 24 to 32 px at the sides: {} / {}", hero.0, w - mark.2);
        assert!(a.1 > hero.3 && c.3 + 36.0 <= h, "the grid sits above the footer line");
        assert!(hero.1 >= 0.0, "and below the top edge");
    }

    #[test]
    fn signed_out_shows_the_screen_signed_in_opens_main() {
        assert!(decide(false, || false, || true));
        assert!(!decide(false, || true, || true));
    }

    #[test]
    fn signed_in_people_are_asked_again_until_they_agree_to_the_current_terms() {
        use crate::settings::{Consent, Person};
        let agreed = |p: &Person| p.consent_current();
        let none = Person::default();
        let mut old = Person::default();
        old.consent = Some(Consent { version: "alpha-0".into(), at: 1 });
        let mut current = Person::default();
        assert!(current.accept_terms(1));
        // Signed in (or skipped before) with no agreement, or an older one: the screen shows.
        assert!(decide(false, || true, || agreed(&none)), "signed in, no consent");
        assert!(decide(false, || true, || agreed(&old)), "an older version asks again");
        // Signed in with the current version: no screen.
        assert!(!decide(false, || true, || agreed(&current)));
        // Never signed in: the screen shows whatever is stored (the full form).
        assert!(decide(false, || false, || agreed(&current)));
        assert!(decide(false, || false, || agreed(&none)));
    }

    #[test]
    fn the_consent_only_form_has_one_continue_button_and_nothing_else_to_choose() {
        use super::{CONTINUE, SIGN_IN, TRY_AGAIN, blocked, content_only, opens_browser};
        let c = content_only();
        assert_eq!((c.primary, c.secondary, c.note, c.skip, c.status), (Some(CONTINUE), None, None, false, None));
        assert_eq!(CONTINUE, "Continue");
        // Continue is local: no external-link glyph. The browser buttons keep theirs.
        assert!(!opens_browser(CONTINUE));
        for label in [SIGN_IN, TRY_AGAIN] {
            assert!(opens_browser(label), "{label}");
        }
        // Blocked until ticked: Enter (and a click, which `start` guards the same way) does nothing, then continues.
        assert!(blocked(true, false) && !blocked(true, true));
        assert_eq!(enter_action(State::Idle, false, blocked(true, false)), Action::None);
        assert_eq!(enter_action(State::Idle, false, blocked(true, true)), Action::Start);
    }

    #[test]
    fn only_the_consent_only_continue_drops_the_link_glyph_in_every_state_and_layout() {
        use super::{CONTINUE, content_only, opens_browser};
        // Every primary label the screen can show: each failure offers Try again, which opens the browser; waiting has none.
        for state in [State::Idle, State::Waiting, State::Failed(CANCELLED), State::Failed(OTHER), State::Failed(REJECTED), State::Failed(TIMEOUT), State::Failed(UNREACHABLE)] {
            if let Some(label) = content(state).primary {
                assert!(opens_browser(label), "{label}");
            }
        }
        assert_eq!(content_only().primary.map(opens_browser), Some(false));
        assert!(opens_browser(SIGN_IN) && opens_browser(TRY_AGAIN) && !opens_browser(CONTINUE));
        // One code path for both layouts: the glyph only under `external`, and the only primary button decides it from the label.
        let source = include_str!("signin.rs").split("#[cfg(test)]").next().unwrap();
        assert_eq!(source.matches("data(OPEN_ICON)").count(), 1, "one link glyph");
        assert!(source.contains(".when(external, |d| d.child(svg().data(OPEN_ICON)"), "the glyph is drawn only for a browser button");
        let calls: Vec<&str> = source.match_indices("primary_button(").map(|(i, _)| &source[i..i + source[i..].find('\n').unwrap()]).collect();
        assert_eq!(calls.len(), 2, "the definition and one call: {calls:?}");
        assert!(calls[1].contains("primary_button(id, label, s, off, opens_browser(label))") && !calls[1].contains("compact"), "{calls:?}");
    }

    #[test]
    fn the_two_feature_tiles_fill_the_row_without_overlap_at_every_regular_size() {
        use super::{FEATURE_H, FEATURE_W, GAP, GRID_W, HERO_H, LEAD_H, Mode, layout, tile_rects};
        assert_eq!(FEATURE_W, 390.0);
        // The smallest regular windows (840 x 680), the default (842 x 684), both sides of the 1.12 scale step, a large screen.
        for (w, h) in [(840.0, 680.0), (842.0, 684.0), (1599.0, 949.0), (1600.0, 950.0), (2560.0, 1440.0)] {
            let lay = layout(w, h);
            assert_eq!(lay.mode, Mode::Regular, "{w}x{h}");
            let s = lay.scale;
            let [hero, mark, a, b] = tile_rects(w, h, s);
            let close = |x: f32, y: f32| (x - y).abs() < 0.01;
            // The rendered width (z(FEATURE_W, s)) is the rect's width, and both tiles are the same size.
            assert!(close(a.2 - a.0, FEATURE_W * s) && close(b.2 - b.0, FEATURE_W * s), "{w}x{h}: {a:?} {b:?}");
            assert!(close(a.3 - a.1, FEATURE_H * s) && close(b.3 - b.1, FEATURE_H * s) && a.1 == b.1, "{w}x{h}: one row");
            // Edge to edge under the hero and the mark tile, one gap between them.
            assert!(close(a.0, hero.0) && close(b.2, mark.2) && close(b.2 - a.0, GRID_W * s), "{w}x{h}: the row is filled");
            assert!(close(b.0 - a.2, GAP * s), "{w}x{h}: no overlap, one gap: {a:?} {b:?}");
            // Below the hero, the mark and the lead line; inside the window and above the 36 px footer.
            assert!(close(a.1, hero.3 + (GAP + LEAD_H + GAP) * s) && close(hero.3, hero.1 + HERO_H * s) && a.1 > mark.3, "{w}x{h}");
            assert!(a.0 >= 0.0 && hero.1 >= 0.0 && b.2 <= w && b.3 + 36.0 <= h, "{w}x{h}: inside the window: {hero:?} {b:?}");
        }
    }

    #[test]
    fn the_compact_feature_row_splits_its_width_in_two_down_to_the_620_minimum() {
        use super::{Mode, compact_width, layout};
        // The narrowest and shortest windows the screen opens at, and just inside the compact layout.
        let (min_w, min_h) = (window_width(Some(0.0)), window_height(Some(0.0)));
        assert_eq!((min_w, min_h), (620.0, 460.0));
        for (w, h) in [(min_w, min_h), (min_w, 684.0), (839.0, 684.0), (842.0, 679.0), (842.0, min_h)] {
            assert_eq!(layout(w, h).mode, Mode::Compact, "{w}x{h}");
            let row = compact_width(w);
            // Two flex_1 tiles and one 10 px gap: each gets half of the rest, and neither is squeezed to nothing.
            let tile = (row - 10.0) / 2.0;
            assert!(tile * 2.0 + 10.0 == row && tile >= 289.0, "{w}x{h}: {tile}");
            assert!(row <= w - 32.0 && (w - row) / 2.0 >= 16.0, "{w}x{h}: 16 px or more each side: {row}");
        }
    }

    // The full form (not the consent-only one) with two feature tiles, at the regular size, just inside compact and at the
    // smallest window: Tab and Shift-Tab reach the box, the main button and Skip, in that order from the box, whether
    // ticked or not and after a failure. Then the consent-only form at the smallest window: Tab reaches the box and Continue.
    #[gpui::test]
    fn tab_reaches_every_control_of_the_sign_in_screen_at_every_window_size(cx: &mut gpui::TestAppContext) {
        use super::{Mode, SignIn, layout};
        use gpui::{FocusHandle, InputEvent as _, KeyUpEvent, Keystroke, VisualTestContext, px, size};
        use std::{cell::RefCell, rc::Rc};
        fn press(cx: &mut VisualTestContext, key: &str) {
            cx.simulate_keystrokes(key);
            let keystroke = Keystroke::parse(key).unwrap();
            cx.update(|window, cx| {
                window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        // The Tab presses until `target` has focus, or None; `seen` gets every other handle met on the way.
        fn presses_to(cx: &mut VisualTestContext, key: &str, target: &FocusHandle, others: &[&FocusHandle], seen: &mut Vec<usize>) -> Option<usize> {
            for n in 0..24 {
                if cx.update(|window, _| target.is_focused(window)) {
                    return Some(n);
                }
                for (i, other) in others.iter().enumerate() {
                    if cx.update(|window, _| other.is_focused(window)) && !seen.contains(&i) {
                        seen.push(i);
                    }
                }
                press(cx, key);
            }
            None
        }
        let (view, cx) = cx.add_window_view(|window, cx| {
            let primary_focus = cx.focus_handle().tab_stop(true);
            window.focus(&primary_focus, cx);
            SignIn {
                state: State::Idle,
                attempt: 0,
                copied: false,
                core: None,
                requests: None,
                focus: cx.focus_handle(),
                primary_focus,
                skip_focus: cx.focus_handle().tab_stop(true),
                consent_focus: cx.focus_handle().tab_stop(true),
                damaged: None,
                ask: true,
                agreed: false,
                only: false,
                held: Vec::new(),
                frame: 0,
                rain: Rc::new(RefCell::new(super::RainPaint::default())),
            }
        });
        let (primary, skip, consent) = cx.update(|_, app| {
            let v = view.read(app);
            (v.primary_focus.clone(), v.skip_focus.clone(), v.consent_focus.clone())
        });
        for (w, h, mode) in [(842.0, 684.0, Mode::Regular), (839.0, 684.0, Mode::Compact), (620.0, 460.0, Mode::Compact)] {
            cx.simulate_resize(size(px(w), px(h)));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(cx.update(|window, _| window.viewport_size()), size(px(w), px(h)));
            assert_eq!(layout(w, h).mode, mode, "{w}x{h}");
            for (state, agreed) in [(State::Idle, false), (State::Idle, true), (State::Failed(CANCELLED), true)] {
                cx.update(|_, app| {
                    view.update(app, |v, _| {
                        v.state = state;
                        v.agreed = agreed;
                    })
                });
                let what = format!("{w}x{h} {:?} agreed {agreed}", content(state).primary);
                cx.update(|window, app| window.focus(&consent, app));
                cx.update(|window, cx| window.draw(cx).clear(cx));
                // Forward from the box: the main button, then Skip, then round to the box again.
                let mut seen = Vec::new();
                assert!(presses_to(cx, "tab", &primary, &[&skip], &mut seen).is_some(), "{what}: Tab reaches the main button");
                assert!(seen.is_empty(), "{what}: the main button comes before Skip");
                assert!(presses_to(cx, "tab", &skip, &[&consent], &mut seen).is_some(), "{what}: Tab reaches Skip");
                assert!(seen.is_empty(), "{what}: Skip comes before the box again");
                assert!(presses_to(cx, "tab", &consent, &[], &mut seen).is_some(), "{what}: Tab comes round to the box");
                // Backward from the box: Skip first (round the end), then the main button.
                assert!(presses_to(cx, "shift-tab", &skip, &[&primary], &mut seen).is_some(), "{what}: Shift-Tab reaches Skip");
                assert!(seen.is_empty(), "{what}: Shift-Tab meets Skip before the main button");
                assert!(presses_to(cx, "shift-tab", &primary, &[], &mut seen).is_some(), "{what}: Shift-Tab reaches the main button");
                // Tab never ticks the box nor starts a sign-in.
                let (now_agreed, idle_or_failed) = cx.update(|_, app| {
                    let v = view.read(app);
                    (v.agreed, !matches!(v.state, State::Waiting))
                });
                assert!(now_agreed == agreed && idle_or_failed, "{what}");
            }
        }
        // The consent-only form at the smallest window: no Skip, and Tab still reaches the box and Continue.
        cx.update(|_, app| {
            view.update(app, |v, _| {
                v.only = true;
                v.state = State::Idle;
                v.agreed = false;
            })
        });
        cx.update(|window, app| window.focus(&primary, app));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let mut seen = Vec::new();
        assert!(presses_to(cx, "tab", &consent, &[&skip], &mut seen).is_some(), "620x460 consent-only: Tab reaches the box");
        assert!(presses_to(cx, "tab", &primary, &[&skip], &mut seen).is_some(), "620x460 consent-only: Tab reaches Continue");
        assert!(seen.is_empty(), "620x460 consent-only: no Skip to reach");
        cx.update(|_, app| view.update(app, |v, _| v.state = State::Idle));
    }

    #[test]
    fn the_bypass_skips_the_screen_without_asking_the_account() {
        assert!(!decide(true, || panic!("must not be asked"), || panic!("must not be asked")));
    }

    #[test]
    fn each_stable_sign_in_error_gets_its_own_plain_words_never_the_raw_error() {
        assert_eq!(friendly("cancelled"), CANCELLED);
        assert_eq!(friendly("timeout"), TIMEOUT);
        assert_eq!(friendly("network: curl: (6) Could not resolve host: securetoken.googleapis.com"), UNREACHABLE);
        assert_eq!(friendly("network: HTTP 503"), UNREACHABLE);
        assert_eq!(friendly("rejected: USER_DISABLED"), REJECTED);
        assert_eq!(friendly("rejected: account mismatch"), REJECTED);
        for error in ["listener: unusable port", "secret: access denied", "", "Sign-in was cancelled", "CANCELLED by user", "cancelled later", "connection refused", "timeout again"] {
            assert_eq!(friendly(error), OTHER, "{error}");
        }
    }

    #[test]
    fn a_cancelled_sign_in_offers_skip_again_next_to_try_again() {
        let c = content(State::Failed(friendly("cancelled")));
        assert!(c.skip, "Skip is back after Cancel");
        assert_eq!(c.status, Some(Status::Error(CANCELLED)));
        assert_eq!((c.primary, c.secondary, c.note), (Some(TRY_AGAIN), None, None));
    }

    #[test]
    fn enter_follows_the_skip_focus_after_every_failure_and_only_skips_while_waiting() {
        for error in [CANCELLED, TIMEOUT, REJECTED, OTHER, UNREACHABLE] {
            assert_eq!(enter_action(State::Failed(error), false, false), Action::Start, "{error}");
            assert_eq!(enter_action(State::Failed(error), true, false), Action::Skip, "{error}");
        }
        assert_eq!(enter_action(State::Waiting, false, false), Action::None);
        assert_eq!(enter_action(State::Waiting, true, false), Action::Skip);
    }

    #[test]
    fn sign_in_and_skip_are_held_back_until_the_box_is_ticked() {
        use super::blocked;
        assert!(blocked(true, false), "asked and not ticked");
        assert!(!blocked(true, true), "ticked");
        assert!(!blocked(false, false), "already agreed to this version: no box, no block");
        assert!(!blocked(false, true));
        // Enter does nothing, on the main button and on Skip, in every state, while blocked.
        for state in [State::Idle, State::Waiting, State::Failed(CANCELLED), State::Failed(UNREACHABLE)] {
            for skip_focused in [false, true] {
                assert_eq!(enter_action(state, skip_focused, true), Action::None, "{:?} skip {skip_focused}", content(state).status);
            }
        }
        assert_eq!(enter_action(State::Idle, false, false), Action::Start);
        assert_eq!(enter_action(State::Idle, true, false), Action::Skip);
    }

    #[test]
    fn the_terms_and_privacy_links_open_their_pages() {
        use super::{LEGAL, PRIVACY_URL, TERMS_URL, open_with};
        use crate::links::Target;
        assert_eq!(LEGAL, [("Terms", "https://pavii.tech/hyperox/terms"), ("Privacy Policy", "https://pavii.tech/hyperox/privacy")]);
        for (url, want) in [(TERMS_URL, "https://pavii.tech/hyperox/terms"), (PRIVACY_URL, "https://pavii.tech/hyperox/privacy")] {
            let mut opened = Vec::new();
            open_with(url, |t| opened.push(t.clone()));
            assert_eq!(opened, [Target::Url(want.to_string())]);
        }
    }

    #[test]
    fn consent_set_carries_the_version_and_sets_it_on_the_person() {
        let event = super::consent_event("beta-1");
        assert_eq!(event, serde_json::json!({ "version": "beta-1", "$set": { "consent_version": "beta-1" } }));
        assert_eq!(super::consent_event(crate::settings::TERMS_VERSION)["version"], crate::settings::TERMS_VERSION);
    }

    #[test]
    fn the_event_is_for_the_first_agreement_only_and_an_old_version_asks_again() {
        use crate::settings::{Consent, Person, TERMS_VERSION};
        // What `record_consent` does: the event goes out only when `accept_terms` changed something.
        let mut person = Person::default();
        assert!(!person.consent_current(), "nothing stored: the box shows");
        assert!(person.accept_terms(1), "ticked and continued: stored, event queued");
        assert!(!person.accept_terms(2), "a retry after a failed sign-in: no second event");
        assert!(person.consent_current(), "a current version: the box is skipped");
        person.consent = Some(Consent { version: "alpha-0".into(), at: 1 });
        assert!(!person.consent_current(), "an older version: the box shows again");
        assert!(person.accept_terms(3) && person.consent.as_ref().unwrap().version == TERMS_VERSION);
    }

    #[test]
    fn enter_can_skip_exactly_when_the_skip_button_is_shown() {
        let states = [State::Idle, State::Waiting, State::Failed(CANCELLED), State::Failed(TIMEOUT), State::Failed(UNREACHABLE)];
        for state in states {
            let shown = content(state).skip;
            assert_eq!(enter_action(state, true, false) == Action::Skip, shown, "{:?}", content(state).status);
            // While waiting, a sign-in is in flight: Enter away from Skip does nothing.
            if matches!(state, State::Waiting) {
                assert_eq!(enter_action(state, false, false), Action::None);
            }
        }
    }

    #[test]
    fn the_window_height_at_and_around_each_limit() {
        // 460 + 80 = 540 and 684 + 80 = 764 are the two corners.
        for (visible, want) in [
            (539.0, 460.0),
            (540.0, 460.0),
            (541.0, 461.0),
            (763.0, 683.0),
            (764.0, 684.0),
            (765.0, 684.0),
            (80.0, 460.0),
            (-0.0, 460.0),
            (-500.0, 460.0),
            (f32::MIN, 460.0),
            (f32::NEG_INFINITY, 460.0),
            (f32::MAX, 684.0),
            (f32::INFINITY, 684.0),
            (f32::MIN_POSITIVE, 460.0),
        ] {
            assert_eq!(window_height(Some(visible)), want, "{visible}");
        }
        assert_eq!(window_height(None), 684.0);
    }

    #[test]
    fn a_display_that_reports_no_usable_height_still_gets_a_window_between_460_and_684() {
        let h = window_height(Some(f32::NAN));
        assert!(h.is_finite() && (460.0..=684.0).contains(&h), "{h}");
    }

    #[test]
    fn the_band_stays_inside_the_room_above_the_footer_from_tiny_to_4k_windows() {
        use super::{Layout, Mode, layout};
        // Below the 620 x 460 minimum (never shown, but no panic, no negative or NaN band).
        assert_eq!(layout(320.0, 240.0), Layout { mode: Mode::Compact, scale: 1.0, band: 196.0 });
        assert_eq!(layout(620.0, 44.0).band, 0.0, "no room above the footer: an empty band");
        assert_eq!(layout(620.0, 30.0).band, 0.0, "shorter than the footer: still an empty band, never negative");
        // A 4K window: the band still rises to the whole room, with the grid scaled up.
        assert_eq!(layout(3840.0, 2160.0), Layout { mode: Mode::Regular, scale: 1.12, band: 2116.0 });
        // Around the old 700 px threshold the band now grows smoothly: no jump between 700 and 701.
        assert_eq!(layout(1280.0, 700.0).band, 656.0);
        assert_eq!(layout(1280.0, 701.0).band, 657.0);
        assert_eq!((layout(839.0, 700.0).mode, layout(839.0, 701.0).mode), (Mode::Compact, Mode::Compact));
        let mut last = 0.0;
        for h in (44..=4000).map(|h| h as f32) {
            let band = layout(1280.0, h).band;
            assert!(band.is_finite() && (0.0..=h - 44.0).contains(&band), "{h}: {band}");
            assert!(band >= last && band - last <= 1.0, "{h}: grows by at most a pixel per pixel ({last} -> {band})");
            if h >= 460.0 {
                assert!((band / (h - 44.0) - 1.0).abs() < 0.005, "{h}: the whole room ({band})");
            }
            last = band;
        }
    }

    #[test]
    fn the_fade_rises_monotonically_from_nothing_at_the_band_top() {
        use super::{CELL_H, cell_weight, layout};
        for (w, h) in [(320.0, 240.0), (620.0, 460.0), (1280.0, 700.0), (1280.0, 701.0), (1920.0, 1080.0), (3840.0, 2160.0)] {
            let band = layout(w, h).band;
            assert_eq!(cell_weight(0.0, band, 1000.0, false), 0.0, "{w}x{h}: nothing at the very top");
            assert!(cell_weight(CELL_H, band, 1000.0, false) < 0.2, "{w}x{h}: the first row below the top is close to nothing");
            let mut last = 0.0;
            // Every row the paint can reach, including the partly cut-off last one.
            for y in (0..=(band + CELL_H) as usize).map(|y| y as f32) {
                let weight = cell_weight(y, band, 1000.0, false);
                assert!(weight >= last - 1e-6, "{w}x{h}: weaker at y {y} ({weight}) than above it ({last})");
                last = weight;
            }
            assert!((last - 0.5).abs() < 1e-6, "{w}x{h}: full strength at the bottom");
        }
    }

    #[test]
    fn the_cell_weight_stays_between_0_and_1_for_any_distance_and_theme() {
        use super::cell_weight;
        for light in [false, true] {
            for band in [0.0, 1.0, 137.0, 459.0, 1481.0] {
                for distance in [0.0, 0.5, 5.999, 6.0, 6.001, 20.0, 33.999, 34.0, 34.001, 1000.0, f32::MAX] {
                    for y in [0.0, 1.0, 14.0, band * 0.5, band * 0.75, band, band + 13.0] {
                        let weight = cell_weight(y, band, distance, light);
                        assert!(weight.is_finite() && (0.0..=if light { 0.575 } else { 0.5 }).contains(&weight), "y {y} band {band} distance {distance} light {light}: {weight}");
                        assert!(band > 0.0 || weight == 0.0, "an empty band shows nothing: {weight}");
                    }
                }
            }
        }
        // Inside a card (distance 0) the texture does not show.
        assert_eq!(cell_weight(300.0, 400.0, 0.0, false), 0.0);
        assert_eq!(cell_weight(300.0, 400.0, 0.0, true), 0.0);
        // Closer to the card never shows more.
        let mut last = 0.0;
        for d in 0..=60 {
            let weight = cell_weight(300.0, 400.0, d as f32, false);
            assert!(weight >= last - 1e-6, "distance {d}");
            last = weight;
        }
    }

    #[test]
    fn light_themes_show_1_15_times_the_dark_texture_everywhere() {
        use super::{Rain, cell_weight};
        for (y, distance) in [(10.0, 1000.0), (100.0, 0.0), (150.0, 20.0), (190.0, 34.0), (300.0, 6.0)] {
            let (dark, light) = (cell_weight(y, 200.0, distance, false), cell_weight(y, 200.0, distance, true));
            assert!((light - 1.15 * dark).abs() < 1e-6, "y {y} distance {distance}: {light} vs {dark}");
        }
        // A head at full strength: 40 alpha levels in dark, 46 in light; behind a card none.
        let (_, head) = Rain::new(5, 10).cell(0, 4, 0).expect("column 0's first head");
        let level = |w: f32| (head * w * 100.0).round() as u8;
        assert_eq!((level(cell_weight(190.0, 200.0, 1000.0, false)), level(cell_weight(190.0, 200.0, 1000.0, true))), (40, 46));
        assert_eq!((level(cell_weight(190.0, 200.0, 0.0, false)), level(cell_weight(190.0, 200.0, 0.0, true))), (0, 0));
        // The faintest glyph (a trail's end or noise, 0.10) still paints in the open in both themes.
        for light in [false, true] {
            assert!(((0.10_f32 * cell_weight(190.0, 200.0, 1000.0, light) * 100.0).round() as u8) > 0, "light {light}");
        }
    }

    #[test]
    fn the_glow_is_gone_the_page_is_raised_and_the_cards_are_solid() {
        // Only the screen's own code counts, not these tests.
        let source = include_str!("signin.rs").split("#[cfg(test)]").next().unwrap();
        assert!(!source.contains("fn wash(") && !source.contains("wash("), "no glow behind the grid");
        assert!(!source.contains("0.06 * height"), "the regular grid is not pushed below the middle");
        assert!(source.contains(".when(compact, |d| d.pb(px(16.0)))"), "the compact grid keeps its 8 px lift");
        // The page itself is the slightly gray raised token.
        let root = &source[source.find("\"signin-root\"").expect("the root")..];
        let first_bg = root.find(".bg(c(\"").expect("a page fill");
        assert!(root[first_bg..].starts_with(".bg(c(\"raised\"))"), "{}", &root[first_bg..first_bg + 40]);
        // A card's face is opaque: its shadow and the code do not show through it.
        let card = &source[source.find("fn card(").expect("card")..];
        let card = &card[..card[1..].find("\nfn ").expect("the next fn") + 1];
        assert!(card.contains(".bg(c(\"popover\"))") && !card.contains(".bg(c(\"popover\").opacity("), "a solid face");
        assert!(!card.contains("linear_gradient") && !card.contains("white()"), "no sheen, no top line");
    }

    // Runs itself again in a child process with its own app home (`H0X_ADE_HOME`, a folder name with a space and a
    // non-ASCII letter, as a Windows profile folder can have) and no bypass: `required()` reads the real marker and
    // settings.json there.
    #[test]
    fn the_screen_asks_once_for_the_current_terms_whatever_settings_json_holds() {
        use crate::settings::{Consent, Person, TERMS_VERSION, load_person, path, write_person};
        const CHILD: &str = "H0X_TEST_SIGNIN_OWN_HOME";
        const NAME: &str = "signin::tests::the_screen_asks_once_for_the_current_terms_whatever_settings_json_holds";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x ade signin \u{e9}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(home.join("empty-path")).unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", NAME, "--nocapture", "--test-threads=1"]).env(CHILD, "1").env("H0X_ADE_HOME", &home).env_remove("H0X_ADE_SKIP_SIGNIN");
            if cfg!(not(windows)) {
                // No browser opener can be found (Windows opens links through the shell: not run from a test).
                child.env("PATH", home.join("empty-path"));
            }
            let out = child.output().unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        assert!(crate::mods::app_dir().to_string_lossy().contains("h0x ade signin \u{e9}"), "the child's own home");
        // A new computer: the full screen, even with the current terms already stored.
        assert!(crate::auth::screen_needed() && super::required(), "never signed in, nothing stored");
        let mut current = Person::default();
        assert!(current.accept_terms(1));
        write_person(&current).unwrap();
        assert!(super::required(), "agreed but never signed in or skipped: still the full screen");
        // Skipped (or signed in) once: from now on only the consent-only form can show.
        std::fs::remove_file(path()).unwrap();
        crate::auth::skip_screen().unwrap();
        assert!(!crate::auth::screen_needed(), "the consent-only form");
        assert!(super::required(), "skipped before, no settings.json at all");
        let v = TERMS_VERSION;
        for (stored, why) in [
            (r#"{"consent":{"version":"alpha-0","at":1}}"#.to_string(), "an older version"),
            (format!(r#"{{"consent":{{"version":"{v} ","at":1}}}}"#), "the version with a trailing space"),
            (r#"{"consent":{"version":"","at":0}}"#.to_string(), "an empty version"),
            (format!(r#"{{"consent":"{v}"}}"#), "malformed: the version alone"),
            (format!(r#"{{"consent":{{"version":"{v}"}}}}"#), "malformed: no time"),
            (format!(r#"{{"consent":{{"version":"{v}","at":-1}}}}"#), "malformed: a negative time"),
            (r#"{"consent":null}"#.to_string(), "null"),
            (format!(r#"{{"consent":{{"version":"alpha-0","at":1}},"zoom":99}}"#), "an older version beside a wrong value"),
            ("{not json".to_string(), "settings.json that is not JSON"),
            (String::new(), "an empty settings.json"),
        ] {
            std::fs::write(path(), &stored).unwrap();
            assert!(super::required(), "{why}: the consent-only form");
            assert_eq!(std::fs::read_to_string(path()).unwrap(), stored, "{why}: the person's file is left as it was");
        }
        // The current terms stored: no screen at all.
        write_person(&current).unwrap();
        assert!(!super::required(), "skipped before and agreed to the current terms");
        std::fs::write(path(), format!("\u{feff}{{\"consent\":{{\"version\":\"{v}\",\"at\":1}}}}")).unwrap();
        assert!(!super::required(), "a BOM some editors add does not hide the agreement");
        // TERMS_VERSION raised after the agreement (simulated: the stored version is the previous one): asked again
        // once, and the new agreement replaces the old one.
        let mut bumped = load_person().unwrap();
        bumped.consent = Some(Consent { version: format!("{v}-previous"), at: 1 });
        write_person(&bumped).unwrap();
        assert!(super::required(), "a raised version asks again");
        assert!(bumped.accept_terms(2));
        write_person(&bumped).unwrap();
        assert!(!super::required(), "agreed again: no screen");
        assert_eq!(load_person().unwrap().consent, Some(Consent { version: v.into(), at: 2 }));
        // settings.json that cannot be read at all (a folder in its place): the screen shows, nothing panics.
        std::fs::remove_file(path()).unwrap();
        std::fs::create_dir_all(path()).unwrap();
        assert!(load_person().is_err(), "unreadable");
        assert!(super::required(), "unreadable settings.json: the consent-only form");
        // The Terms and Privacy links with no browser opener to run: nothing panics.
        if cfg!(not(windows)) {
            for (_, url) in super::LEGAL {
                crate::links::open(&crate::links::Target::Url(url.to_string()));
            }
        }
    }

    // The consent-only form in a real (test) window, at 842 x 684 and just inside the compact layout: Tab reaches the
    // box and Continue, Space and Enter tick the focused box, and neither Enter on an unticked Continue nor Escape
    // ticks it or leaves the screen. No core is attached, so nothing can open the main window from here.
    #[gpui::test]
    fn the_consent_only_form_answers_tab_space_enter_and_escape_in_both_layouts(cx: &mut gpui::TestAppContext) {
        use super::{Mode, SignIn, layout};
        use gpui::{FocusHandle, InputEvent as _, KeyUpEvent, Keystroke, VisualTestContext, px, size};
        use std::{cell::RefCell, rc::Rc};
        fn press(cx: &mut VisualTestContext, key: &str) {
            cx.simulate_keystrokes(key);
            let keystroke = Keystroke::parse(key).unwrap();
            cx.update(|window, cx| {
                window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        fn tab_to(cx: &mut VisualTestContext, target: &FocusHandle) -> bool {
            for _ in 0..24 {
                if cx.update(|window, _| target.is_focused(window)) {
                    return true;
                }
                press(cx, "tab");
            }
            false
        }
        let (view, cx) = cx.add_window_view(|window, cx| {
            let primary_focus = cx.focus_handle().tab_stop(true);
            window.focus(&primary_focus, cx);
            SignIn {
                state: State::Idle,
                attempt: 0,
                copied: false,
                core: None,
                requests: None,
                focus: cx.focus_handle(),
                primary_focus,
                skip_focus: cx.focus_handle().tab_stop(true),
                consent_focus: cx.focus_handle().tab_stop(true),
                damaged: None,
                ask: true,
                agreed: false,
                only: true,
                held: Vec::new(),
                frame: 0,
                rain: Rc::new(RefCell::new(super::RainPaint::default())),
            }
        });
        let (primary, consent) = cx.update(|_, app| {
            let v = view.read(app);
            (v.primary_focus.clone(), v.consent_focus.clone())
        });
        let agreed = |cx: &mut VisualTestContext| cx.update(|_, app| view.read(app).agreed);
        let idle = |cx: &mut VisualTestContext| cx.update(|_, app| matches!(view.read(app).state, State::Idle));
        for (w, h, mode) in [(842.0, 684.0, Mode::Regular), (839.0, 684.0, Mode::Compact)] {
            cx.simulate_resize(size(px(w), px(h)));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(cx.update(|window, _| window.viewport_size()), size(px(w), px(h)));
            assert_eq!(layout(w, h).mode, mode, "{w}x{h}");
            cx.update(|_, app| view.update(app, |v, _| v.agreed = false));
            cx.update(|window, app| window.focus(&primary, app));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            // Continue has the keys; unticked, Enter does nothing, and Escape neither ticks the box nor moves on.
            press(cx, "enter");
            assert!(!agreed(cx) && idle(cx), "{w}x{h}: Enter on an unticked Continue");
            press(cx, "escape");
            assert!(!agreed(cx) && idle(cx), "{w}x{h}: Escape");
            // Tab reaches the box, which Space ticks and unticks and Enter ticks (Enter on the box never continues).
            assert!(tab_to(cx, &consent), "{w}x{h}: Tab reaches the checkbox");
            press(cx, "space");
            assert!(agreed(cx), "{w}x{h}: Space ticks");
            press(cx, "space");
            assert!(!agreed(cx), "{w}x{h}: Space unticks");
            press(cx, "enter");
            assert!(agreed(cx) && idle(cx), "{w}x{h}: Enter on the box ticks it");
            assert!(tab_to(cx, &primary), "{w}x{h}: Tab reaches Continue again");
            press(cx, "escape");
            assert!(agreed(cx) && idle(cx), "{w}x{h}: Escape keeps the tick");
        }
        // The full form while a sign-in is under way: no checkbox to reach (it is hidden while waiting).
        cx.update(|_, app| {
            view.update(app, |v, _| {
                v.only = false;
                v.agreed = true;
                v.state = State::Waiting;
            })
        });
        let root = cx.update(|_, app| view.read(app).focus.clone());
        cx.update(|window, app| window.focus(&root, app));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for _ in 0..24 {
            press(cx, "tab");
            assert!(!cx.update(|window, _| consent.is_focused(window)), "the checkbox is not shown while waiting");
        }
        // Back to idle so closing the test window does not cancel a sign-in.
        cx.update(|_, app| view.update(app, |v, _| v.state = State::Idle));
    }

    #[test]
    fn agreeing_to_the_terms_opens_the_analytics_gate_only_once_they_are_saved() {
        // `record_consent` needs the real home and a window, so its order is read here.
        // A Windows checkout may have CRLF line endings.
        let full = include_str!("signin.rs").replace("\r\n", "\n");
        let source = full.split("#[cfg(test)]").next().unwrap();
        let body = &source[source.find("fn record_consent(").expect("record_consent")..];
        let body = &body[..body.find("\n    }\n").expect("its end")];
        assert_eq!(body.matches("set_consent(").count(), 1, "{body}");
        let saved = body.find("Ok(()) =>").expect("the saved arm");
        let open = body.find("crate::analytics::set_consent(true);").expect("consent switched on");
        let event = body.find("crate::analytics::event(\"consent_set\"").expect("the consent event");
        assert!(saved < open && open < event, "switched on after the save and before its own event: {body}");
        let failed = body.find("Err(e) => tracing::warn!(\"consent not remembered").expect("the failed save");
        assert!(open < failed && !body[failed..].contains("set_consent"), "a failed save keeps consent off: {body}");
        assert!(!source.contains("set_consent(false)"), "the sign-in screen never revokes");
    }

    // ---- the controls, clicked where they are drawn ----
    // Not clicked here: the main button with the terms agreed (a real browser sign-in that waits
    // up to 15 minutes), and the Terms,
    // Privacy and link-row links (`crate::links::open` starts the system browser; `open_with`
    // is checked above).

    /// Runs `signin::tests::<name>` alone in a test process of its own, on a fresh app home: a
    /// cancel reaches every sign-in in the process (`auth::cancel_sign_in`).
    fn in_own_process(name: &str) {
        own_process(name, |_, _| {});
    }

    /// `in_own_process`, after `prepare` changed the command (it also gets the app home).
    fn own_process(name: &str, prepare: impl FnOnce(&mut std::process::Command, &std::path::Path)) {
        let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let home = temp.join(format!("h0x-signin-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", &format!("signin::tests::{name}"), "--nocapture", "--test-threads=1"]).env("H0X_ADE_HOME", &home).env("H0X_ADE_TEST_WINDOW", name);
        prepare(&mut child, &home);
        let out = child.output().unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    fn running_alone(name: &str) -> bool {
        std::env::var("H0X_ADE_TEST_WINDOW").as_deref() == Ok(name)
    }

    fn sign_in_view(window: &mut gpui::Window, cx: &mut gpui::Context<super::SignIn>, state: State, ask: bool, core: Option<std::sync::Arc<crate::core_link::Core>>) -> super::SignIn {
        use std::{cell::RefCell, rc::Rc};
        let requests = core.as_ref().map(|_| async_channel::unbounded().1);
        let primary_focus = cx.focus_handle().tab_stop(true);
        window.focus(&primary_focus, cx);
        super::SignIn {
            state,
            attempt: 0,
            copied: false,
            core,
            requests,
            focus: cx.focus_handle(),
            primary_focus,
            skip_focus: cx.focus_handle().tab_stop(true),
            consent_focus: cx.focus_handle().tab_stop(true),
            damaged: None,
            ask,
            agreed: false,
            only: false,
            held: Vec::new(),
            frame: 0,
            rain: Rc::new(RefCell::new(super::RainPaint::default())),
        }
    }

    /// The full sign-in screen at its regular 842 x 684 size (scale 1).
    fn screen(cx: &mut gpui::TestAppContext, state: State, ask: bool, core: Option<std::sync::Arc<crate::core_link::Core>>) -> (gpui::Entity<super::SignIn>, &mut gpui::VisualTestContext) {
        let (view, cx) = cx.add_window_view(|window, cx| sign_in_view(window, cx, state, ask, core));
        cx.simulate_resize(gpui::size(gpui::px(842.0), gpui::px(684.0)));
        (view, cx)
    }

    /// The drawn controls by their shape at scale 1 (each has a 1 px border): the main buttons
    /// (40 high, 12 corners), the quiet buttons (34 high, 10 corners, wider than tall) and the
    /// consent boxes (16 square, 5 corners), as centers. One border is painted as several quads
    /// with the same bounds: it counts once.
    #[allow(clippy::type_complexity)]
    fn controls(cx: &mut gpui::VisualTestContext) -> (Vec<gpui::Point<gpui::Pixels>>, Vec<gpui::Point<gpui::Pixels>>, Vec<gpui::Point<gpui::Pixels>>) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            let (mut main, mut quiet, mut boxes) = (Vec::new(), Vec::new(), Vec::new());
            let mut kept: Vec<[f32; 5]> = Vec::new();
            for q in window.painted_quads() {
                let (w, h, r) = (q.bounds.size.width.0 / scale, q.bounds.size.height.0 / scale, q.corner_radii.top_left.0 / scale);
                if (q.border_widths.top.0 / scale - 1.0).abs() > 0.1 {
                    continue;
                }
                let (x, y) = (q.bounds.origin.x.0 / scale, q.bounds.origin.y.0 / scale);
                let near = |a: f32, b: f32| (a - b).abs() < 0.5;
                if kept.iter().any(|k| k.iter().zip([x, y, w, h, r]).all(|(k, b)| near(*k, b))) {
                    continue;
                }
                kept.push([x, y, w, h, r]);
                let center = gpui::point(gpui::px(x + w / 2.0), gpui::px(y + h / 2.0));
                if near(h, 40.0) && near(r, 12.0) && w > h && w < 400.0 {
                    main.push(center);
                } else if near(h, 34.0) && near(r, 10.0) && w > h + 1.0 {
                    quiet.push(center);
                } else if near(w, 16.0) && near(h, 16.0) && near(r, 5.0) {
                    boxes.push(center);
                }
            }
            // In reading order: a focused button is painted last.
            quiet.sort_by(|a: &gpui::Point<gpui::Pixels>, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap());
            (main, quiet, boxes)
        })
    }

    fn click(cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>) {
        cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
        cx.simulate_click(at, gpui::Modifiers::default());
        cx.run_until_parked();
    }

    /// `signin-consent`: a click ticks the box and a second click unticks it; with nothing to
    /// agree to there is no box.
    #[gpui::test]
    fn the_consent_box_ticks_and_unticks_on_click_and_is_absent_without_terms_to_agree(cx: &mut gpui::TestAppContext) {
        let (view, cx) = screen(cx, State::Idle, true, None);
        let (_, _, boxes) = controls(cx);
        assert_eq!(boxes.len(), 1, "one consent box");
        click(cx, boxes[0]);
        assert!(view.read_with(cx, |v, _| v.agreed), "a click ticks it");
        let (_, _, boxes) = controls(cx);
        click(cx, boxes[0]);
        assert!(!view.read_with(cx, |v, _| v.agreed), "a second click unticks it");
        // After a failed sign-in the box is still there and still ticks.
        view.update(cx, |v, cx| {
            v.state = State::Failed(CANCELLED);
            cx.notify();
        });
        let (_, _, boxes) = controls(cx);
        assert_eq!(boxes.len(), 1);
        click(cx, boxes[0]);
        assert!(view.read_with(cx, |v, _| v.agreed));
        view.update(cx, |v, cx| {
            v.ask = false;
            v.agreed = false;
            v.state = State::Idle;
            cx.notify();
        });
        let (main, _, boxes) = controls(cx);
        assert!(boxes.is_empty(), "no box when the terms are already agreed");
        assert_eq!(main.len(), 1, "the main button is still drawn");
    }

    #[test]
    fn cancel_stops_the_wait_and_a_second_press_starts_nothing() {
        in_own_process("cancel_click");
    }

    /// `cancel`: while the browser is awaited, a click cancels (the attempt
    /// moves on, the screen says cancelled and offers Try again and Skip); a second press at the
    /// same place starts nothing.
    #[gpui::test]
    fn cancel_click(cx: &mut gpui::TestAppContext) {
        if !running_alone("cancel_click") {
            return;
        }
        let (view, cx) = screen(cx, State::Waiting, false, None);
        let (main, quiet, boxes) = controls(cx);
        assert!(main.is_empty() && boxes.is_empty(), "no main button and no box while waiting");
        assert_eq!(quiet.len(), 4, "Copy link, Open again, Cancel and Skip");
        let cancel = quiet[2];
        click(cx, cancel);
        let (state, attempt) = view.read_with(cx, |v, _| (v.state, v.attempt));
        assert!(matches!(state, State::Failed(m) if m == CANCELLED), "the wait is cancelled");
        assert_eq!(attempt, 1, "a late result of the cancelled attempt is ignored");
        let (main, quiet, _) = controls(cx);
        assert_eq!((main.len(), quiet.len()), (1, 1), "Try again and Skip");
        // This screen has no core to sign in with or hand on: these presses must change nothing.
        click(cx, cancel);
        click(cx, quiet[0]);
        let (state, attempt) = view.read_with(cx, |v, _| (v.state, v.attempt));
        assert!(matches!(state, State::Failed(m) if m == CANCELLED) && attempt == 1, "pressing again starts nothing");
    }

    #[test]
    fn skip_does_nothing_until_the_terms_are_agreed() {
        in_own_process("blocked_skip_click");
    }

    /// `signin-skip` with the terms not yet agreed: it is drawn but a click keeps the screen (the
    /// core is not handed on and the skip is not remembered); ticking the box is what unlocks it.
    #[gpui::test]
    fn blocked_skip_click(cx: &mut gpui::TestAppContext) {
        if !running_alone("blocked_skip_click") {
            return;
        }
        let (view, cx) = screen(cx, State::Idle, true, Some(crate::core_link::offline()));
        let (main, quiet, boxes) = controls(cx);
        assert_eq!((main.len(), quiet.len(), boxes.len()), (1, 1, 1), "Sign in, Skip and the box");
        click(cx, quiet[0]);
        click(cx, quiet[0]);
        assert!(view.read_with(cx, |v, _| v.core.is_some() && v.requests.is_some()), "the core stays with this screen");
        assert!(crate::auth::screen_needed(), "the skip is not remembered");
        click(cx, boxes[0]);
        assert!(view.read_with(cx, |v, _| v.agreed && !super::blocked(v.ask, v.agreed)), "the box unlocks Sign in and Skip");
    }

    /// A PATH that holds only an `open`, `xdg-open` and `osascript` that write the link they get to `<home>/opened`.
    #[cfg(unix)]
    fn fake_openers(child: &mut std::process::Command, home: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let argument = "#!/bin/sh\necho \"$1\" >> \"$H0X_ADE_HOME/opened\"\n";
        let input = "#!/bin/sh\nread -r line\nline=${line#'open location \"'}\necho \"${line%?}\" >> \"$H0X_ADE_HOME/opened\"\n";
        for (opener, script) in [("open", argument), ("xdg-open", argument), ("osascript", input)] {
            std::fs::write(bin.join(opener), script).unwrap();
            std::fs::set_permissions(bin.join(opener), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        child.env("PATH", bin);
    }

    /// A real sign-in, waiting for a browser that never comes: its thread and its link.
    #[cfg(unix)]
    fn waiting_attempt() -> (std::thread::JoinHandle<Result<crate::auth::Account, String>>, String) {
        let (tx, opened) = std::sync::mpsc::channel();
        let attempt = std::thread::spawn(move || crate::auth::sign_in(|url| tx.send(url.to_owned()).unwrap()));
        (attempt, opened.recv_timeout(std::time::Duration::from_secs(10)).unwrap())
    }

    #[cfg(unix)]
    #[test]
    fn copy_link_and_open_again_use_the_link_of_the_waiting_attempt() {
        own_process("waiting_link_clicks", fake_openers);
    }

    /// `copy-link` and `open-again`: exactly the waiting attempt's link, and no new attempt; with nothing waiting
    /// they do nothing.
    #[cfg(unix)]
    #[gpui::test]
    fn waiting_link_clicks(cx: &mut gpui::TestAppContext) {
        if !running_alone("waiting_link_clicks") {
            return;
        }
        let opened = || std::fs::read_to_string(crate::mods::app_dir().join("opened")).unwrap_or_default();
        let (view, cx) = screen(cx, State::Waiting, false, None);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        let clipboard = |cx: &gpui::VisualTestContext| cx.read_from_clipboard().and_then(|c| c.text());
        let (_, idle, _) = controls(cx);
        click(cx, idle[0]);
        click(cx, idle[1]);
        assert_eq!((clipboard(cx).as_deref(), view.read_with(cx, |v, _| v.copied)), (Some("before"), false), "no link, nothing copied");

        let (attempt, url) = waiting_attempt();
        let (_, quiet, _) = controls(cx);
        click(cx, quiet[0]);
        assert_eq!(clipboard(cx), Some(url.clone()), "exactly the link");
        assert!(view.read_with(cx, |v, _| v.copied));
        let (_, quiet, _) = controls(cx);
        assert!(quiet[1].x < idle[1].x, "the shorter Copied is drawn in place of Copy link");
        click(cx, quiet[1]);
        click(cx, quiet[1]);
        for _ in 0..1000 {
            if opened().lines().count() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(opened(), format!("{url}\n{url}\n"), "the same link each time, and none before there was one");
        assert_eq!(crate::auth::sign_in_link(), Some(url), "still the same attempt");
        assert!(view.read_with(cx, |v, _| matches!(v.state, State::Waiting) && v.attempt == 0));

        click(cx, quiet[2]);
        assert_eq!(attempt.join().unwrap(), Err("cancelled".to_string()));
        assert_eq!(crate::auth::sign_in_link(), None);
    }

    #[cfg(unix)]
    #[test]
    fn skip_while_waiting_gives_up_the_wait_and_opens_the_main_window_once() {
        own_process("skip_while_waiting", fake_openers);
    }

    /// `signin-skip` while the browser is awaited: held back until the terms are agreed; then Enter on it and a click
    /// (twice) in the same moment open one main window, and the browser finishing late signs nobody in.
    #[cfg(unix)]
    #[gpui::test]
    fn skip_while_waiting(cx: &mut gpui::TestAppContext) {
        use std::io::{Read, Write};
        if !running_alone("skip_while_waiting") {
            return;
        }
        // An empty layout: the shipped mods run programs, which the test executor refuses.
        let home = crate::mods::app_dir();
        crate::mods::write_workspace().unwrap();
        std::fs::create_dir_all(home.join("layouts")).unwrap();
        std::fs::write(home.join("layouts/test.json"), r#"{ "id": "root", "type": "split", "children": [] }"#).unwrap();
        cx.update(crate::mods::init);
        let _requests = crate::mods::install_policy();
        crate::mods::set_shared("layout".into(), serde_json::json!("test"));
        crate::mods::set_shared("frame.welcomed".into(), serde_json::json!("test"));

        let (attempt, url) = waiting_attempt();
        let (view, cx) = screen(cx, State::Waiting, true, Some(crate::core_link::offline()));
        let (_, quiet, _) = controls(cx);
        click(cx, quiet[3]);
        assert!(view.read_with(cx, |v, _| v.core.is_some() && matches!(v.state, State::Waiting)), "the terms are not agreed");
        assert_eq!(crate::auth::sign_in_link().as_ref(), Some(&url), "still waiting");
        assert!(crate::auth::screen_needed());

        let enter = gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("enter").unwrap(), is_held: false, prefer_character_input: false };
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.agreed = true;
                window.focus(&v.skip_focus, cx);
                v.key_down(&enter, window, cx);
                v.skip(window, cx);
                v.skip(window, cx);
                v.start(window, cx);
                assert_eq!(v.attempt, 1, "a late result of the given-up attempt is ignored, and none was started");
            });
        });
        assert_eq!(attempt.join().unwrap(), Err("cancelled".to_string()));
        assert_eq!(crate::auth::sign_in_link(), None);
        cx.run_until_parked();
        let windows = cx.windows();
        assert_eq!(windows.len(), 1, "the sign-in window is gone and one window opened");
        assert!(windows[0].downcast::<crate::window::AppWindow>().is_some(), "the main window");
        assert!(!crate::auth::screen_needed(), "the skip is remembered");
        assert!(crate::settings::load_person().unwrap().consent_current(), "the agreement is saved");

        // The browser finishes late, with the right state.
        let part = |key: &str| url.split(['?', '&']).find_map(|p| p.strip_prefix(key)).unwrap();
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", part("port=").parse::<u16>().unwrap())) {
            let body = format!("state={}&refresh_token=late", part("state="));
            let _ = write!(s, "POST /callback HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let mut page = String::new();
            let _ = s.read_to_string(&mut page);
            assert!(!page.contains("result=ok"), "{page}");
        }
        assert!(crate::auth::accounts().is_empty() && !home.join("accounts.json").exists(), "nobody is signed in");
        assert!(!home.join("opened").exists(), "no browser");
    }

    #[test]
    fn a_wait_that_ran_out_says_so_with_skip_and_try_again() {
        let c = content(State::Failed(friendly("timeout")));
        assert_eq!((c.status, c.primary, c.skip), (Some(Status::Error(TIMEOUT)), Some(TRY_AGAIN), true));
        assert_eq!(enter_action(State::Failed(TIMEOUT), false, false), Action::Start);
    }

    #[test]
    fn everything_on_the_waiting_screen_is_inside_the_window_at_every_size() {
        own_process("waiting_layout", |_, _| {});
    }

    /// The test text system with letters about as wide as Geist's (0.51 em; Geist's are 0.42 to 0.54 em here): with its
    /// own 0.6 em the line under the title takes two lines, which it does not on a screen.
    struct GeistWide(gpui::NoopTextSystem);

    impl gpui::PlatformTextSystem for GeistWide {
        fn add_fonts(&self, fonts: Vec<std::borrow::Cow<'static, [u8]>>) -> anyhow::Result<()> {
            self.0.add_fonts(fonts)
        }
        fn all_font_names(&self) -> Vec<String> {
            self.0.all_font_names()
        }
        fn font_id(&self, font: &gpui::Font) -> anyhow::Result<gpui::FontId> {
            self.0.font_id(font)
        }
        fn font_metrics(&self, font: gpui::FontId) -> gpui::FontMetrics {
            self.0.font_metrics(font)
        }
        fn typographic_bounds(&self, font: gpui::FontId, glyph: gpui::GlyphId) -> anyhow::Result<gpui::Bounds<f32>> {
            self.0.typographic_bounds(font, glyph)
        }
        fn advance(&self, font: gpui::FontId, glyph: gpui::GlyphId) -> anyhow::Result<gpui::Size<f32>> {
            self.0.advance(font, glyph)
        }
        fn glyph_for_char(&self, font: gpui::FontId, c: char) -> Option<gpui::GlyphId> {
            self.0.glyph_for_char(font, c)
        }
        fn glyph_raster_bounds(&self, params: &gpui::RenderGlyphParams) -> anyhow::Result<gpui::Bounds<gpui::DevicePixels>> {
            self.0.glyph_raster_bounds(params)
        }
        fn rasterize_glyph(&self, params: &gpui::RenderGlyphParams, bounds: gpui::Bounds<gpui::DevicePixels>) -> anyhow::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
            self.0.rasterize_glyph(params, bounds)
        }
        fn layout_line(&self, text: &str, font_size: gpui::Pixels, runs: &[gpui::FontRun]) -> gpui::LineLayout {
            self.0.layout_line(text, font_size * 0.85, runs)
        }
        fn recommended_rendering_mode(&self, font: gpui::FontId, size: gpui::Pixels) -> gpui::TextRenderingMode {
            self.0.recommended_rendering_mode(font, size)
        }
    }

    /// The waiting screen: the title, the status, the link row, Cancel and Skip are inside the window and do not touch.
    /// The screen does not scroll, so what is outside the window cannot be reached.
    #[test]
    fn waiting_layout() {
        use super::{Mode, layout};
        use gpui::{AppContext as _, px, size};
        if !running_alone("waiting_layout") {
            return;
        }
        let mut cx = gpui::HeadlessAppContext::new(std::sync::Arc::new(GeistWide(gpui::NoopTextSystem)));
        let mut problems = Vec::new();
        // The smallest window (620 x 460), a short and a narrow one, either side of the regular layout, the default and a large one.
        for (w, h) in [(620.0, 460.0), (842.0, 460.0), (620.0, 684.0), (839.0, 679.0), (840.0, 680.0), (842.0, 684.0), (1600.0, 950.0)] {
            let lay = layout(w, h);
            let (s, compact) = (lay.scale, lay.mode == Mode::Compact);
            let window = cx.open_window(size(px(w), px(h)), |window, cx| cx.new(|cx| sign_in_view(window, cx, State::Waiting, false, None))).unwrap();
            // Every bordered box: (corner, left, top, right, bottom).
            let boxes = cx
                .update_window(window.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    let mut boxes: Vec<[f32; 5]> = Vec::new();
                    for q in window.painted_quads() {
                        let (x, y) = (q.bounds.origin.x.0 / scale, q.bounds.origin.y.0 / scale);
                        let found = [q.corner_radii.top_left.0 / scale, x, y, x + q.bounds.size.width.0 / scale, y + q.bounds.size.height.0 / scale];
                        if q.border_widths.top.0 > 0.0 && !boxes.iter().any(|b| b.iter().zip(&found).all(|(a, b)| (a - b).abs() < 0.6)) {
                            boxes.push(found);
                        }
                    }
                    boxes
                })
                .unwrap();
            let near = |a: f32, b: f32| (a - b).abs() < 0.6;
            let mut buttons: Vec<[f32; 5]> = boxes.iter().filter(|b| near(b[0], 10.0 * s) && near(b[4] - b[2], 34.0 * s) && b[3] - b[1] > 35.0 * s).copied().collect();
            buttons.sort_by(|a, b| (a[2], a[1]).partial_cmp(&(b[2], b[1])).unwrap());
            let status = boxes.iter().find(|b| near(b[0], 12.0) && b[3] - b[1] > 200.0).copied().expect("the status");
            let hero = boxes.iter().find(|b| b[0] > 21.0 && b[1] < status[1] && b[2] < status[2] && b[4] > status[4]).copied().expect("the hero card");
            let (pad, line) = if compact { (24.0, 32.0) } else { (30.0, 38.0 * s) };
            let title = [0.0, hero[1], hero[2] + 1.0 + pad * s, hero[3], hero[2] + 1.0 + pad * s + line];
            let numbers = format!("{w}x{h}: hero {:.1}..{:.1}, title {:.1}..{:.1}, status {:.1}..{:.1}, buttons {:?}", hero[2], hero[4], title[2], title[4], status[2], status[4], buttons.iter().map(|b| format!("x {:.0}..{:.0} y {:.1}..{:.1}", b[1], b[3], b[2], b[4])).collect::<Vec<_>>());
            println!("{numbers}");
            let mut wrong = Vec::new();
            if buttons.len() != 4 {
                wrong.push("not 4 buttons (Copy link, Open again, Cancel, Skip)");
            }
            let parts: Vec<[f32; 5]> = [title, status].into_iter().chain(buttons).collect();
            if parts.iter().any(|p| p[1] < 0.0 || p[2] < 0.0 || p[3] > w || p[4] > h - 36.0) {
                wrong.push("a part is outside the window or under the footer");
            }
            if parts.iter().any(|p| p[4] > hero[4] || p[3] > hero[3]) {
                wrong.push("a part sticks out of the card");
            }
            if parts.iter().enumerate().any(|(i, a)| parts[..i].iter().any(|b| a[1] < b[3] && b[1] < a[3] && a[2] < b[4] && b[2] < a[4])) {
                wrong.push("two parts overlap");
            }
            if !wrong.is_empty() {
                problems.push(format!("{}: {numbers}", wrong.join(", ")));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn agreeing_is_saved_beside_a_wrong_value_and_a_damaged_file_is_named_and_kept() {
        in_own_process("agree_with_odd_settings");
    }

    /// The screen `open` shows, and what agreeing on it does to settings.json.
    #[gpui::test]
    fn agree_with_odd_settings(cx: &mut gpui::TestAppContext) {
        use crate::settings::{load_person, path};
        if !running_alone("agree_with_odd_settings") {
            return;
        }
        std::fs::create_dir_all(crate::mods::app_dir()).unwrap();
        for (text, damaged) in [("\u{feff}{\"zoom\":\"big\",\"share_analytics\":false}", false), ("{not json", true), ("", true)] {
            std::fs::write(path(), text).unwrap();
            let (_keep, requests) = async_channel::unbounded::<crate::mods::Request>();
            cx.update(|app| super::open(crate::core_link::offline(), requests, app));
            let handle = cx.windows().into_iter().find_map(|w| w.downcast::<super::SignIn>()).expect("the sign-in window");
            cx.run_until_parked();
            handle
                .update(cx, |v, window, _| {
                    assert!(v.ask, "{text:?}: the terms are asked");
                    assert_eq!(v.damaged, damaged.then(|| path().display().to_string()), "{text:?}");
                    v.record_consent();
                    window.remove_window();
                })
                .unwrap();
            cx.run_until_parked();
            let after = std::fs::read_to_string(path()).unwrap();
            if damaged {
                assert_eq!(after, text, "a damaged file is left as it is");
                continue;
            }
            let person = load_person().unwrap();
            assert!(person.consent_current() && !person.share_analytics, "the agreement is saved: {after}");
            assert!(after.contains("\"big\""), "the wrong value stays: {after}");
        }
    }

    /// WCAG contrast of two opaque colors.
    fn contrast(a: gpui::Hsla, b: gpui::Hsla) -> f32 {
        let light = |color: gpui::Hsla| {
            let color = gpui::Rgba::from(color);
            let ch = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * ch(color.r) + 0.7152 * ch(color.g) + 0.0722 * ch(color.b)
        };
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_text_color_is_readable_on_its_face_in_light_and_dark() {
        use super::{c, off_colors, veil};
        for dark in [false, true] {
            crate::settings::set(super::theme_settings(&crate::settings::Person::default(), dark));
            let light = super::light();
            assert_eq!(light, !dark);
            let (card, page) = (c("popover"), c("raised"));
            let (off_face, off_ink) = off_colors();
            let mut pairs = vec![
                ("the main button", c("solid_foreground"), c("solid"), 4.5),
                ("the main button, off", off_ink, off_face, 4.5),
                ("Skip, off", off_ink, card, 4.5),
                ("blocked on the card", c("blocked"), card, 4.5),
                ("the spinner and the link underline", c("accent"), card, 3.0),
            ];
            // The hint line stands on the page, a hovered quiet button has the page's color, a hovered link row a veil.
            for (face, name) in [(card, "card"), (page, "page"), (card.blend(veil(light, 0.05, 0.04)), "link row")] {
                pairs.extend(["foreground", "muted", "dim"].map(|ink| (name, c(ink), face, 4.5)));
            }
            // The status box is its tone at 10% over the card; the icon in it has that tone.
            for tone in [c("accent"), c("blocked")] {
                let face = card.blend(tone.opacity(0.10));
                pairs.extend([("status text", c("foreground"), face, 4.5), ("status body", c("muted"), face, 4.5), ("status icon", tone, face, 3.0)]);
            }
            for (what, ink, face, least) in pairs {
                assert!(ink.a == 1.0 && face.a == 1.0, "dark {dark}, {what}: opaque");
                assert!(contrast(ink, face) >= least, "dark {dark}, {what}: {:.2} is under {least}", contrast(ink, face));
            }
        }
    }

    #[test]
    fn a_persons_theme_and_colors_never_reach_this_screen_and_come_back_after_it() {
        use crate::layout::{Look, ThemeChoice};
        use crate::settings::{Appearance, Person, Settings, set, theme};
        let colors = [("popover", "#ff00ff80"), ("foreground", "#ff0000"), ("blocked", "#111111"), ("raised", " 00ff00 "), ("accent", "#ffffff"), ("solid", "nonsense")];
        let person = |appearance, choice| Person { appearance, theme: Some(choice), colors: colors.map(|(k, v)| (k.to_string(), v.to_string())).into(), ..Default::default() };
        for choice in [
            ThemeChoice::One("win98".into()),
            ThemeChoice::Pair { light: "neo-brutalism".into(), dark: "voltage".into() },
            ThemeChoice::One("no-such-theme".into()),
            ThemeChoice::One(String::new()),
        ] {
            for (appearance, system_dark) in [(Appearance::Light, true), (Appearance::Dark, false), (Appearance::System, false), (Appearance::System, true)] {
                let what = format!("{choice:?} {appearance:?} {system_dark}");
                set(super::theme_settings(&Person { appearance, ..Default::default() }, system_dark));
                let (plain, light) = (theme(), super::light());
                let own = person(appearance, choice.clone());
                set(super::theme_settings(&own, system_dark));
                assert_eq!(theme(), plain, "{what}: the same colors as for a new person");
                assert_eq!(super::light(), light, "{what}");
                // The main window's own settings afterwards: the person's colors, nothing of this screen's.
                set(Settings::compose(&own, &Look::default(), system_dark));
                for (token, value) in colors {
                    assert_eq!(theme()[token], value, "{what}: {token}");
                }
                assert_eq!(crate::settings::get().colors, own.colors, "{what}");
            }
        }
    }

    #[test]
    fn an_edited_or_broken_dark_theme_file_changes_nothing_here() {
        in_own_process("own_dark_theme_file");
    }

    // In a process with an app home of its own: the person's themes/darkmatter.json, first light with its own `blocked`, then no theme at all.
    #[test]
    fn own_dark_theme_file() {
        use crate::settings::{Person, Settings, color, set, theme_is_light};
        if !running_alone("own_dark_theme_file") {
            return;
        }
        // Every color this screen asks for is one of its own.
        let source = include_str!("signin.rs").split("#[cfg(test)]").next().unwrap();
        let asked: Vec<&str> = [" c(\"", "(c(\"", "color(\""].iter().flat_map(|call| source.split(call).skip(1)).map(|rest| &rest[..rest.find('"').unwrap()]).collect();
        assert!(asked.len() > 30, "{asked:?}");
        for name in &asked {
            assert!(super::PALETTE.iter().any(|(token, ..)| token == name), "{name} comes from the theme file");
        }
        let look = || {
            set(super::theme_settings(&Person::default(), true));
            let (face, ink) = super::off_colors();
            (super::PALETTE.map(|(token, ..)| color(token)), super::light(), face, ink)
        };
        let shipped = look();
        assert!(!shipped.1);
        let text = include_str!("../defaults/themes/darkmatter.json");
        let edited = text.replace("\"background\": \"#121113\"", "\"background\": \"#ffffff\"").replace("\"blocked\": \"#ed5350\"", "\"blocked\": \"#fefefe\"");
        let themes = crate::mods::app_dir().join("themes");
        std::fs::create_dir_all(&themes).unwrap();
        std::fs::write(themes.join("darkmatter.json"), edited).unwrap();
        set(Settings { theme: "darkmatter".into(), ..Default::default() });
        assert!(theme_is_light("darkmatter") && color("blocked") == crate::settings::parse_hex("#fefefe").unwrap(), "the edited file is the one in use");
        assert_eq!(look(), shipped, "an edited file");
        std::fs::write(themes.join("darkmatter.json"), "{").unwrap();
        assert_eq!(look(), shipped, "a broken file");
    }

    // What the window really draws: solid cards where the code expects them, and code no stronger than its place allows.
    #[gpui::test]
    fn the_drawn_cards_are_solid_and_the_code_stays_quiet_and_off_them_at_every_size(cx: &mut gpui::TestAppContext) {
        use super::{CELL_H, Mode, c, card_distance, cell_weight, layout, tile_rects};
        use gpui::{px, size};
        let (view, cx) = screen(cx, State::Idle, true, None);
        for dark in [false, true] {
            crate::settings::set(super::theme_settings(&crate::settings::Person::default(), dark));
            for (w, h) in [(842.0, 684.0), (840.0, 680.0), (1280.0, 800.0), (1600.0, 950.0), (620.0, 460.0), (760.0, 640.0), (839.0, 1200.0)] {
                let what = format!("{w}x{h} dark {dark}");
                cx.simulate_resize(size(px(w), px(h)));
                view.update(cx, |v, cx| {
                    v.rain.borrow_mut().lines.clear();
                    cx.notify();
                });
                cx.run_until_parked();
                let lay = layout(w, h);
                // Every solid rounded box: (left, top, right, bottom, corner, face).
                let boxes = cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    let mut boxes: Vec<(f32, f32, f32, f32, f32, gpui::Hsla)> = Vec::new();
                    for q in window.painted_quads() {
                        let Some(face) = q.background.as_solid().filter(|face| face.a > 0.0) else { continue };
                        let (x, y) = (q.bounds.origin.x.0 / scale, q.bounds.origin.y.0 / scale);
                        let found = (x, y, x + q.bounds.size.width.0 / scale, y + q.bounds.size.height.0 / scale, q.corner_radii.top_left.0 / scale, face);
                        if !boxes.contains(&found) {
                            boxes.push(found);
                        }
                    }
                    boxes
                });
                let cards: Vec<_> = boxes.iter().filter(|b| b.4 > 21.0 && b.2 - b.0 > 200.0).collect();
                let rects: Vec<(f32, f32, f32, f32)> = cards.iter().map(|b| (b.0, b.1, b.2, b.3)).collect();
                assert!(cards.iter().all(|b| b.5 == c("popover") && b.5.a == 1.0), "{what}: solid faces: {cards:?}");
                let near = |a: f32, b: f32| (a - b).abs() <= 1.0;
                let keep_off = if lay.mode == Mode::Regular {
                    assert_eq!(rects.len(), 4, "{what}: {rects:?}");
                    for t in tile_rects(w, h, lay.scale) {
                        assert!(rects.iter().any(|r| near(r.0, t.0) && near(r.1, t.1) && near(r.2, t.2) && near(r.3, t.3)), "{what}: a card at {t:?}: {rects:?}");
                    }
                    rects
                } else {
                    // The smallest window cuts the last card off.
                    assert!((3..=4).contains(&rects.len()), "{what}: {rects:?}");
                    // The whole column the cards stand in is kept free.
                    let (left, right) = rects.iter().fold((f32::MAX, 0.0_f32), |(l, r), b| (l.min(b.0), r.max(b.2)));
                    vec![(left, 0.0, right, h)]
                };
                // The strongest glyph (0.8) in the most open cell; half a px for cards drawn on whole pixels.
                let (cell_w, strongest) = view.read_with(cx, |v, _| {
                    let rain = v.rain.borrow();
                    (rain.cell_w.expect("the code was drawn"), rain.lines.keys().map(|(_, level)| *level).max())
                });
                let mut open = 0.0_f32;
                for col in 0..(w / cell_w).ceil() as usize {
                    for row in 0..(lay.band / CELL_H).ceil() as usize {
                        let (x, y) = (col as f32 * cell_w + 1.0, row as f32 * CELL_H);
                        let distance = keep_off.iter().map(|r| card_distance((x, y, cell_w, CELL_H), *r)).fold(f32::MAX, f32::min);
                        open = open.max(cell_weight(y, lay.band, distance + 0.5, !dark));
                    }
                }
                let strongest = strongest.unwrap_or(0);
                assert!(f32::from(strongest) <= (open * 80.0).ceil(), "{what}: level {strongest}, the most open cell allows {}", open * 80.0);
                assert!(strongest <= if dark { 40 } else { 46 }, "{what}: over half of the old strength: {strongest}");
                assert!(strongest > 0 || w < 700.0, "{what}: the code still shows in the margins");
                // The feature icons on their soft fill, at the default size.
                if (w, h) == (842.0, 684.0) {
                    let fills: Vec<_> = boxes.iter().filter(|b| near(b.2 - b.0, 44.0) && near(b.3 - b.1, 44.0) && near(b.4, 12.0)).collect();
                    assert_eq!(fills.len(), 2, "{what}: {fills:?}");
                    assert!(fills.iter().all(|b| b.5.a == 1.0 && contrast(c("accent"), b.5) >= 3.0), "{what}: {fills:?}");
                }
            }
        }
    }

    #[test]
    fn an_agreement_that_cannot_be_saved_is_told_once() {
        in_own_process("agree_unsaved");
    }

    #[gpui::test]
    fn agree_unsaved(cx: &mut gpui::TestAppContext) {
        if !running_alone("agree_unsaved") {
            return;
        }
        let file = crate::settings::path();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{}").unwrap();
        let (view, cx) = screen(cx, State::Idle, true, None);
        let held = crate::persist::Held::irreplaceable(&file);
        view.update(cx, |this, _| this.record_consent());
        drop(held);
        let told = crate::mods::take_troubles();
        assert_eq!(told.len(), 1, "the terms would be asked again without a word: {told:?}");
        assert!(told[0].1.contains(&file.display().to_string()), "{told:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
        // Saved: nothing to tell.
        view.update(cx, |this, _| this.record_consent());
        assert!(crate::settings::load_person().unwrap().consent_current());
        assert!(crate::mods::take_troubles().is_empty());
    }
}
