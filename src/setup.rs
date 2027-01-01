//! The frame's core screens, shown instead of the main window until a core
//! that can serve this app runs:
//! - none found (core_bin.rs): install it for me (the core's own installer),
//!   or point at one;
//! - found but it won't start or answer (its own error, with a retry);
//! - too old (or missing a method the app calls): update it (`h0x-core update`,
//!   terminals kept);
//! - a newer generation than this app speaks: update the app.
//! Then the main window opens.

use crate::core_link::{Core, Mismatch};
use crate::mods::Request;
use crate::settings::{self, color as c};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const ICON: &[u8] = include_bytes!("../assets/icons/h0x-ade-icon.png");
#[cfg(not(windows))]
const APP_INSTALL: &str = "curl -fsSL https://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/install.sh | sh";
#[cfg(windows)]
const APP_INSTALL: &str = "powershell -c \"irm https://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/install.ps1 | iex\"";
const CORE_PLACE: &str = if cfg!(windows) { r"%LOCALAPPDATA%\Programs\h0x-core" } else { "~/.local/bin" };

/// What's missing before the main window can open.
pub enum Need {
    Install,
    /// The core is there but failed to start; carries its own message and hint.
    Connect(String),
    Fix(Mismatch),
}

impl Need {
    /// A core that reports its own startup error gets that error and a retry;
    /// one that can't be run or read at all gets the install screen.
    pub fn connection(error: anyhow::Error) -> Self {
        match error.downcast_ref::<crate::core_link::ConnectError>() {
            Some(error) => Self::Connect(plain_text(&error.to_string())),
            None => Self::Install,
        }
    }
}

/// The core's words as shown to the person: no control characters (new lines
/// stay) and no bidi or zero-width characters that could disguise the text.
fn plain_text(text: &str) -> String {
    let hidden = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}'..='\u{200F}' | '\u{FEFF}');
    text.chars().filter(|&c| c == '\n' || !(c.is_control() || hidden(c))).collect()
}

#[cfg(test)]
mod tests {
    use super::{Need, plain_text};

    #[test]
    fn the_cores_words_are_shown_without_control_or_bidi_characters() {
        assert_eq!(plain_text("a\u{1b}[31mred\u{7}\r\n\tb"), "a[31mred\nb");
        assert_eq!(plain_text("x\u{202E}gpj.exe\u{2066}y\u{200B}z\u{200F}\u{FEFF}"), "xgpj.exeyz");
        assert_eq!(plain_text("line\n\nhint \u{e9} \u{4e2d}"), "line\n\nhint \u{e9} \u{4e2d}");
        assert_eq!(plain_text(""), "");
        let error = anyhow::Error::new(crate::core_link::ConnectError("bad\u{202E}\u{1b}\n\nhint".into()));
        assert!(matches!(Need::connection(error), Need::Connect(text) if text == "bad\n\nhint"));
    }

    #[test]
    fn unreadable_core_connections_offer_installation_instead_of_retry() {
        let error = anyhow::anyhow!("bad hello reply from core: EOF");
        assert!(matches!(Need::connection(error), Need::Install));
    }

    #[test]
    fn structured_core_errors_keep_the_recovery_hint_and_retry() {
        let message = "the core pipe cannot be accessed

try again without elevation";
        let error = anyhow::Error::new(crate::core_link::ConnectError(message.into())).context("connecting");
        assert!(matches!(Need::connection(error), Need::Connect(text) if text == message));
    }

    #[test]
    fn a_missing_binary_or_a_refused_hello_is_not_a_reachable_core_error() {
        let missing = anyhow::anyhow!("no such file").context("cannot run `h0x-core connect`: is h0x-core installed?");
        assert!(matches!(Need::connection(missing), Need::Install));
        let refused = anyhow::anyhow!("core refused hello: {{\"message\":\"nope\"}}");
        assert!(matches!(Need::connection(refused), Need::Install));
    }

    #[test]
    fn an_empty_core_message_still_retries() {
        let error = anyhow::Error::new(crate::core_link::ConnectError(String::new()));
        assert!(matches!(Need::connection(error), Need::Connect(text) if text.is_empty()));
    }

    // ---- the buttons, clicked where they are drawn ----

    /// Runs `setup::tests::<name>` alone in a test process of its own, on a fresh app home,
    /// with `env`: the core the app runs and the install folder are process-wide.
    fn in_own_process(name: &str, env: &[(&str, &str)]) {
        let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let home = temp.join(format!("h0x-setup-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("setup::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env("H0X_ADE_HOME", &home)
            .env("H0X_ADE_TEST_WINDOW", name)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    fn running_alone(name: &str) -> bool {
        std::env::var("H0X_ADE_TEST_WINDOW").as_deref() == Ok(name)
    }

    /// The setup window at its 620 x 460 size, built the way `open` builds it.
    fn open(cx: &mut gpui::TestAppContext, need: Need, state: super::State) -> (gpui::Entity<super::Setup>, &mut gpui::VisualTestContext) {
        let (_, requests) = async_channel::unbounded();
        let icon = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, super::ICON.to_vec()));
        let (view, cx) = cx.add_window_view(|_, _| super::Setup { need, state, requests: Some(requests), icon });
        cx.simulate_resize(gpui::size(gpui::px(620.0), gpui::px(460.0)));
        (view, cx)
    }

    /// The centers of the drawn buttons (38 px high, 9 px corners), left to right. One button is
    /// several quads with the same bounds (its background and the strips of its border): it counts once.
    fn buttons(cx: &mut gpui::VisualTestContext) -> Vec<gpui::Point<gpui::Pixels>> {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            let mut kept: Vec<[f32; 4]> = Vec::new();
            for q in window.painted_quads() {
                let b = [q.bounds.origin.x.0, q.bounds.origin.y.0, q.bounds.size.width.0, q.bounds.size.height.0].map(|v| v / scale);
                let button = (b[3] - 38.0).abs() < 0.5 && (q.corner_radii.top_left.0 / scale - 9.0).abs() < 0.5;
                if button && !kept.iter().any(|k| k.iter().zip(&b).all(|(k, b)| (k - b).abs() < 0.5)) {
                    kept.push(b);
                }
            }
            let mut found: Vec<_> = kept.into_iter().map(|[x, y, w, h]| gpui::point(gpui::px(x + w / 2.0), gpui::px(y + h / 2.0))).collect();
            found.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
            found
        })
    }

    fn click(cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>) {
        cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
        cx.simulate_click(at, gpui::Modifiers::default());
        cx.run_until_parked();
    }

    /// The error line under the buttons, if any.
    fn failed(view: &gpui::Entity<super::Setup>, cx: &mut gpui::VisualTestContext) -> Option<String> {
        view.update(cx, |this, _| match &this.state {
            super::State::Failed(e) => Some(e.clone()),
            _ => None,
        })
    }

    #[test]
    fn install_is_pressed_once_ready_and_its_failure_is_shown() {
        // A relative install folder fails the installer before it downloads anything.
        in_own_process("install_click", &[("H0X_CORE_INSTALL_DIR", "relative core dir")]);
    }

    /// `install`: nothing happens while busy; once ready it runs the installer and shows its error.
    #[gpui::test]
    fn install_click(cx: &mut gpui::TestAppContext) {
        if !running_alone("install_click") {
            return;
        }
        let (view, cx) = open(cx, Need::Install, super::State::Busy("Installing h0x-core…"));
        let shown = buttons(cx);
        assert_eq!(shown.len(), 2, "Install it for me and I have it somewhere…");
        click(cx, shown[0]);
        click(cx, shown[1]);
        assert!(view.update(cx, |this, _| matches!(this.state, super::State::Busy(_))), "a busy screen ignores its buttons");
        assert!(!cx.did_prompt_for_paths(), "a busy screen doesn't ask for a core");

        view.update(cx, |this, cx| {
            this.state = super::State::Ready;
            cx.notify();
        });
        let shown = buttons(cx);
        click(cx, shown[0]);
        let error = failed(&view, cx).expect("the failed install is shown");
        assert!(error.contains("H0X_CORE_INSTALL_DIR must be an absolute folder") && error.contains("relative core dir"), "{error}");
        assert_eq!(buttons(cx).len(), 2, "after a failure both buttons are there to try again");
    }

    /// `choose`: it asks for a file; a cancelled pick changes nothing; a file that isn't h0x-core
    /// (here a missing one in a folder with a space) is named in the error and not used.
    #[gpui::test]
    fn choose_click(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open(cx, Need::Install, super::State::Ready);
        let shown = buttons(cx);
        assert_eq!(shown.len(), 2);
        click(cx, shown[1]);
        assert!(cx.did_prompt_for_paths(), "I have it somewhere… asks for the file");
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        assert!(view.update(cx, |this, _| matches!(this.state, super::State::Ready) && matches!(this.need, Need::Install)), "a cancelled pick changes nothing");

        let missing = std::env::temp_dir().join("h0x setup test, no core").join(if cfg!(windows) { "h0x-core.exe" } else { "h0x-core" });
        let choose = buttons(cx)[1];
        click(cx, choose);
        assert!(cx.did_prompt_for_paths());
        let pick = missing.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![pick]));
        cx.run_until_parked();
        let error = failed(&view, cx).expect("a file that isn't h0x-core is refused");
        assert!(error.contains("isn't h0x-core") && error.contains(&missing.display().to_string()), "{error}");
        assert!(view.update(cx, |this, _| matches!(this.need, Need::Install)), "the screen still asks for a core");
    }

    #[test]
    fn retry_update_and_quit_are_pressed_on_their_screens() {
        in_own_process("retry_update_quit_click", &[]);
    }

    /// `retry` connects again (a core that can't run turns the screen into the install one);
    /// `update` runs `h0x-core update` and shows why it failed, for a too-old core and for one
    /// missing methods (none named, too); `quit` is the only button for a newer core.
    #[gpui::test]
    fn retry_update_quit_click(cx: &mut gpui::TestAppContext) {
        use crate::core_link::Mismatch;
        if !running_alone("retry_update_quit_click") {
            return;
        }
        crate::core_bin::use_core(crate::mods::app_dir().join("no core here").join("h0x-core"));
        let (view, cx) = open(cx, Need::Connect("the core pipe cannot be accessed".into()), super::State::Ready);
        let shown = buttons(cx);
        assert_eq!(shown.len(), 1, "Retry");
        click(cx, shown[0]);
        assert!(view.update(cx, |this, _| matches!(this.need, Need::Install)), "a core that can't run needs installing");
        assert_eq!(buttons(cx).len(), 2);

        for mismatch in [Mismatch::TooOld { have: "0.0.1".into(), need: "0.1.0".into() }, Mismatch::Missing(Vec::new())] {
            view.update(cx, |this, cx| {
                this.need = Need::Fix(mismatch);
                this.state = super::State::Ready;
                cx.notify();
            });
            let shown = buttons(cx);
            assert_eq!(shown.len(), 1, "Update h0x-core");
            click(cx, shown[0]);
            let error = failed(&view, cx).expect("the failed update is shown");
            assert!(error.starts_with("cannot run h0x-core update"), "{error}");
        }

        view.update(cx, |this, cx| {
            this.need = Need::Fix(Mismatch::Newer { generation: u64::MAX });
            this.state = super::State::Ready;
            cx.notify();
        });
        let shown = buttons(cx);
        assert_eq!(shown.len(), 1, "Quit is the only button");
        // The test platform's quit does nothing; the press must not change the screen.
        click(cx, shown[0]);
        click(cx, shown[0]);
        assert!(view.update(cx, |this, _| matches!(this.need, Need::Fix(Mismatch::Newer { generation: u64::MAX })) && matches!(this.state, super::State::Ready)));
    }

    // ---- a core of ours that is too old is updated at the start ----

    #[cfg(unix)]
    fn core_dir() -> std::path::PathBuf {
        crate::mods::app_dir().join("fake core")
    }

    #[cfg(unix)]
    fn hello(version: &str, methods: &[&str]) -> serde_json::Value {
        serde_json::json!({ "generation": crate::core_link::GENERATION, "version": version, "methods": methods })
    }

    /// The core the app uses from now on: a script that says `hello`, answers the first call with `status`
    /// (None: it goes away instead) and does `update` for `h0x-core update`. `updates` and `connects` in
    /// `core_dir` get a line for each. Returns what the setup screen opens with.
    #[cfg(unix)]
    fn fake_core(hello: &serde_json::Value, status: Option<serde_json::Value>, update: &str) -> Need {
        let dir = core_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let line = |hello: &serde_json::Value| format!("{}\n", serde_json::json!({ "id": 0, "result": hello }));
        std::fs::write(dir.join("hello"), line(hello)).unwrap();
        std::fs::write(dir.join("good"), line(&self::hello(crate::core_link::core_min(), crate::core_link::USES))).unwrap();
        let answer = if status.is_some() { "dd bs=1 count=9 >/dev/null 2>&1; cat \"$d/status\"; cat >/dev/null" } else { "exit 0" };
        // One frame: channel 0, data, the length, the reply to call 1.
        let reply = serde_json::json!({ "id": 1, "result": status }).to_string();
        let frame = [&[0; 5][..], &(reply.len() as u32).to_le_bytes(), reply.as_bytes()].concat();
        std::fs::write(dir.join("status"), frame).unwrap();
        let script = format!(
            "#!/bin/sh\nd='{}'\ncase \"$1\" in\n--version) echo 'h0x-core 0.0.1';;\nupdate)\necho \"$*\" >> \"$d/updates\"\n{update}\n;;\nconnect)\necho x >> \"$d/connects\"\nread -r _\ncat \"$d/hello\"\n{answer}\n;;\nesac\n",
            dir.display()
        );
        let bin = dir.join("h0x-core");
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        crate::core_bin::use_core(bin);
        Need::Fix(crate::core_link::check(hello).unwrap_err())
    }

    #[cfg(unix)]
    fn ours() -> Option<serde_json::Value> {
        Some(serde_json::json!({ "version": "h0x-core 0.0.1", "installed_by": null }))
    }

    /// What `h0x-core update` does when it works, when it fails, and to wait for the file `go` first.
    #[cfg(unix)]
    const WORKS: &str = "cp \"$d/good\" \"$d/hello\"; echo '{\"now\":\"h0x-core 9.9.9\"}'";
    #[cfg(unix)]
    const FAILS: &str = "echo '{\"error\":{\"message\":\"no space left\",\"hint\":\"free some\"}}' >&2; exit 1";
    #[cfg(unix)]
    const WAITS: &str = "n=0; while [ ! -e \"$d/go\" ] && [ $n -lt 300 ]; do sleep 0.1; n=$((n + 1)); done; ";

    /// How often the core was told `what` ("updates" or "connects").
    #[cfg(unix)]
    fn times(what: &str) -> usize {
        std::fs::read_to_string(core_dir().join(what)).map_or(0, |text| text.lines().count())
    }

    /// The setup window as `open` leaves it, once nothing moves any more.
    #[cfg(unix)]
    fn opened(cx: &mut gpui::TestAppContext, need: Need) -> (gpui::Entity<super::Setup>, &mut gpui::VisualTestContext) {
        let (view, cx) = open(cx, need, super::State::Ready);
        cx.update(|window, app| view.update(app, |this, cx| this.update_ours(window, cx)));
        cx.run_until_parked();
        (view, cx)
    }

    /// Runs `then` in a thread once the core update has begun, then lets that update end.
    #[cfg(unix)]
    fn while_updating<T: Send + 'static>(then: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
        std::thread::spawn(move || {
            let began = std::time::Instant::now();
            while times("updates") == 0 {
                assert!(began.elapsed() < std::time::Duration::from_secs(25), "the core update never began");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let out = then();
            std::fs::write(core_dir().join("go"), "").unwrap();
            out
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_core_of_ours_that_is_too_old_is_updated_at_the_start_without_a_click() {
        in_own_process("old_core_start", &[]);
    }

    /// Too old, and without the methods the app calls: busy from the first moment, one update, then the next window.
    #[cfg(unix)]
    #[gpui::test]
    fn old_core_start(cx: &mut gpui::TestAppContext) {
        if !running_alone("old_core_start") {
            return;
        }
        let (_keep, requests) = async_channel::unbounded();
        for (n, old) in [hello("0.0.1", crate::core_link::USES), hello(crate::core_link::core_min(), &[])].iter().enumerate() {
            let need = fake_core(old, ours(), WORKS);
            // Left by an app update; the second start had none before it.
            let updated = crate::mods::app_dir().join(".updated");
            if n == 0 {
                std::fs::write(&updated, "").unwrap();
            }
            cx.update(|app| super::open(need, requests.clone(), app));
            let setup = cx.windows().into_iter().find_map(|w| w.downcast::<super::Setup>()).expect("the setup window");
            let view = setup.entity(&*cx).unwrap();
            assert!(view.read_with(cx, |this, _| matches!(this.state, super::State::Busy(super::UPDATING))), "no button works before the core is asked");
            drop(view);
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(core_dir().join("updates")).unwrap(), "update --json\n", "{old}");
            assert!(!cx.windows().iter().any(|w| w.downcast::<super::Setup>().is_some()), "the setup window is gone: {old}");
            assert_eq!(cx.windows().len(), n + 1, "the next window is open: {old}");
            assert!(!updated.exists(), "`after_update` has nothing left to do");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_core_update_that_fails_or_changes_nothing_is_tried_once_and_leaves_the_button() {
        in_own_process("old_core_stays", &[]);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn old_core_stays(cx: &mut gpui::TestAppContext) {
        use crate::core_link::Mismatch;
        if !running_alone("old_core_stays") {
            return;
        }
        let old = hello("0.0.1", crate::core_link::USES);
        let updated = crate::mods::app_dir().join(".updated");
        // The core says it went well and is as old as before: never accepted, and not tried again on its own.
        for (update, error) in [("echo '{\"now\":\"h0x-core 0.0.1\"}'", None), (FAILS, Some("no space left (free some)"))] {
            let need = fake_core(&old, ours(), update);
            std::fs::write(&updated, "").unwrap();
            let (view, cx) = opened(cx, need);
            assert_eq!(times("updates"), 1, "{update}");
            assert_eq!(failed(&view, cx).as_deref(), error);
            assert!(view.update(cx, |this, _| matches!(&this.need, Need::Fix(Mismatch::TooOld { have, .. }) if have == "0.0.1")), "{update}");
            assert!(view.update(cx, |this, _| !matches!(this.state, super::State::Busy(_))), "{update}");
            assert_eq!(updated.exists(), error.is_some(), "a failed one is still to be made up for");
            let shown = buttons(cx);
            assert_eq!(shown.len(), 1, "Update h0x-core");
            assert_eq!(times("updates"), 1, "{update}");
            click(cx, shown[0]);
            assert_eq!(times("updates"), 2, "the button tries again: {update}");
        }
        // While it is busy the button does nothing.
        let need = fake_core(&old, ours(), WORKS);
        let (_, cx) = open(cx, need, super::State::Busy(super::UPDATING));
        let shown = buttons(cx);
        click(cx, shown[0]);
        assert_eq!((times("connects"), times("updates")), (0, 0));
    }

    #[cfg(unix)]
    #[test]
    fn a_core_that_is_not_ours_to_update_and_the_other_screens_wait_for_the_person() {
        in_own_process("other_cores_wait", &[]);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn other_cores_wait(cx: &mut gpui::TestAppContext) {
        use crate::core_link::Mismatch;
        if !running_alone("other_cores_wait") {
            return;
        }
        let old = hello("0.0.1", crate::core_link::USES);
        for owner in ["nix", "homebrew"] {
            let need = fake_core(&old, Some(serde_json::json!({ "version": "h0x-core 0.0.1", "installed_by": owner })), WORKS);
            let (view, cx) = opened(cx, need);
            assert!(view.update(cx, |this, _| matches!((&this.need, &this.state), (Need::Fix(Mismatch::TooOld { .. }), super::State::Ready))), "{owner}");
            assert_eq!(buttons(cx).len(), 1, "{owner}: the button, as before");
            assert_eq!(times("updates"), 0, "{owner}");
        }
        // These screens do not even ask the core.
        fake_core(&old, ours(), WORKS);
        for (need, count) in [(Need::Install, 2), (Need::Connect("no answer".into()), 1), (Need::Fix(Mismatch::Newer { generation: 2 }), 1)] {
            let (view, cx) = opened(cx, need);
            assert!(view.update(cx, |this, _| matches!(this.state, super::State::Ready)));
            assert_eq!(buttons(cx).len(), count);
        }
        assert_eq!((times("connects"), times("updates")), (0, 0));
        // It cannot be started any more.
        let need = fake_core(&old, ours(), WORKS);
        crate::core_bin::use_core(core_dir().join("gone"));
        let (view, cx) = opened(cx, need);
        assert!(view.update(cx, |this, _| matches!(this.state, super::State::Ready)));
        assert_eq!((buttons(cx).len(), times("updates")), (1, 0));
    }

    #[cfg(unix)]
    #[test]
    fn a_core_that_does_not_say_whose_it_is_waits_for_the_person() {
        in_own_process("silent_core_waits", &[]);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn silent_core_waits(cx: &mut gpui::TestAppContext) {
        if !running_alone("silent_core_waits") {
            return;
        }
        let need = fake_core(&hello("0.0.1", crate::core_link::USES), None, WORKS);
        let (view, cx) = opened(cx, need);
        assert_eq!(times("updates"), 0);
        assert!(view.update(cx, |this, _| matches!(this.state, super::State::Ready)));
        assert_eq!(buttons(cx).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_updater_starts_no_second_core_update_during_the_first() {
        in_own_process("one_core_update", &[]);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn one_core_update(cx: &mut gpui::TestAppContext) {
        if !running_alone("one_core_update") {
            return;
        }
        let need = fake_core(&hello("0.0.1", crate::core_link::USES), ours(), &format!("{WAITS}{FAILS}"));
        let other = while_updating(|| {
            // What the background updater does once it has found a newer core and no agent works.
            crate::update::update_core();
            std::thread::sleep(std::time::Duration::from_secs(1));
        });
        opened(cx, need);
        other.join().unwrap();
        assert_eq!(times("updates"), 1);
    }

    /// `in_own_process` from an installed copy: the test program in a folder like a release's, with an older
    /// version beside it. The updater's state counts only for an installed app.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_start_that_updates_the_core_is_neither_a_crash_nor_yet_a_good_start() {
        const NAME: &str = "installed_core_start";
        let exe = std::env::current_exe().unwrap();
        let folder = exe.with_file_name(format!("setup-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let root = folder.join("h0x-ade");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(folder.join("h0x-ade.previous")).unwrap();
        std::fs::write(root.join("h0x-ade.svg"), "<svg/>").unwrap();
        let here = root.join("h0x-ade");
        if std::fs::hard_link(&exe, &here).is_err() {
            std::fs::copy(&exe, &here).unwrap();
        }
        let home = std::path::PathBuf::from(format!("/var/tmp/h0x-setup-test-{NAME}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let out = std::process::Command::new(&here)
            .args(["--exact", &format!("setup::tests::{NAME}"), "--nocapture", "--test-threads=1"])
            .env("H0X_ADE_HOME", &home)
            .env("H0X_ADE_TEST_WINDOW", NAME)
            .output()
            .unwrap();
        let kept = here.is_file() && folder.join("h0x-ade.previous").is_dir();
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&folder);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        assert!(kept, "both versions are where they were");
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn installed_core_start(cx: &mut gpui::TestAppContext) {
        if !running_alone("installed_core_start") {
            return;
        }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        let version = env!("CARGO_PKG_VERSION");
        let (started, quit) = (home.join(format!("started-{version}")), home.join(format!("quit-{version}")));
        let state = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(crate::mods::app_dir().join("update-state.json")).unwrap()).unwrap();
        // As the update to this version left it.
        std::fs::write(home.join("update-state.json"), serde_json::json!({ "current": version, "ok": 0, "trying": version }).to_string()).unwrap();
        std::fs::write(home.join("last-good.json"), r#"{"version":"0.0.9"}"#).unwrap();
        let old = hello("0.0.1", crate::core_link::USES);

        // Not ours: the screen waits for a click, so this start counts as before.
        assert!(!crate::update::begin_start());
        let need = fake_core(&old, Some(serde_json::json!({ "version": "h0x-core 0.0.1", "installed_by": "nix" })), WORKS);
        opened(cx, need);
        assert!(!started.exists());
        assert_eq!(state()["launching"], version);
        crate::update::clean_exit();
        std::fs::remove_file(&quit).unwrap();

        for update in [FAILS, WORKS] {
            let _ = std::fs::remove_file(&started);
            assert!(!crate::update::begin_start(), "the start before this one was no crash");
            assert_eq!(state()["launching"], version);
            let need = fake_core(&old, ours(), &format!("{WAITS}{update}"));
            let marker = started.clone();
            let during = while_updating(move || (state(), marker.is_file()));
            opened(cx, need);
            let (during, told) = during.join().unwrap();
            assert!(told, "the helper of the version before is told while the core updates");
            for (when, state) in [("during", &during), ("after", &state())] {
                assert_eq!((state["launching"].as_str(), state["trying"].as_str(), state["ok"].as_u64()), (None, Some(version), Some(0)), "{when}: {update}");
            }
            assert_eq!(std::fs::read_to_string(home.join("last-good.json")).unwrap(), r#"{"version":"0.0.9"}"#, "{update}");
            assert!(!quit.exists(), "{update}");
            assert_eq!(times("updates"), 1, "{update}");
            // Killed during the update, the next start finds this state.
            std::fs::write(home.join("update-state.json"), during.to_string()).unwrap();
        }
        assert!(!crate::update::begin_start());
        assert!(!home.join("pending-rollback.json").exists());
    }

    #[test]
    fn retry_leaves_the_window_free_while_a_core_says_nothing() {
        in_own_process("retry_slow_core", &[]);
    }

    #[gpui::test]
    fn retry_slow_core(cx: &mut gpui::TestAppContext) {
        if !running_alone("retry_slow_core") {
            return;
        }
        let bin = crate::core_bin::tests::stub(&crate::mods::app_dir().join("slow core"), "h0x-core", "sleep 5; exit 1", "ping -n 6 127.0.0.1 >nul\r\nexit /b 1");
        crate::core_bin::use_core(bin);
        let (view, cx) = open(cx, Need::Connect("no answer".into()), super::State::Ready);
        let start = std::time::Instant::now();
        view.update_in(cx, |this, window, cx| this.start(window, cx));
        let took = start.elapsed();
        assert!(took < std::time::Duration::from_secs(2), "the window stood still for {took:?}");
        assert!(view.update(cx, |this, _| matches!(this.state, super::State::Busy(_))), "the screen says that it is connecting");
    }

    #[test]
    fn a_chosen_core_that_cannot_be_remembered_is_used_and_told_once() {
        in_own_process("choose_unsaved", &[]);
    }

    #[gpui::test]
    fn choose_unsaved(cx: &mut gpui::TestAppContext) {
        if !running_alone("choose_unsaved") {
            return;
        }
        let bin = crate::core_bin::tests::stub(
            &crate::mods::app_dir().join("my core"),
            "h0x-core",
            "[ \"$1\" = --version ] || exit 1\necho h0x-core 0.0.1",
            "if not \"%1\"==\"--version\" exit /b 1\r\necho h0x-core 0.0.1",
        );
        let file = crate::settings::path();
        std::fs::write(&file, "{}").unwrap();
        let (_view, cx) = open(cx, Need::Install, super::State::Ready);
        let choose = buttons(cx)[1];
        let held = crate::persist::Held::irreplaceable(&file);
        click(cx, choose);
        let pick = bin.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![pick]));
        cx.run_until_parked();
        drop(held);
        let told = crate::mods::take_troubles();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].1.contains(&file.display().to_string()), "{told:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
        assert_eq!(crate::core_bin::path(), bin, "it is used until the app closes");
    }
}

const UPDATING: &str = "Updating h0x-core… your terminals keep running.";
const CONNECTING: &str = "Connecting to h0x-core…";
/// How long a start waits for the core before a window says so.
const SOON: Duration = Duration::from_secs(1);

type Answer = Result<Arc<Core>, Need>;

enum State {
    Ready,
    Busy(&'static str),
    Failed(String),
}

pub struct Setup {
    need: Need,
    state: State,
    requests: Option<async_channel::Receiver<Request>>,
    icon: Arc<Image>,
}

/// The first window of a start, once the core's `answer` is in. While it takes long, the setup
/// screen says that it is connecting.
pub fn first(answer: async_channel::Receiver<Answer>, requests: async_channel::Receiver<Request>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let since = Instant::now();
        while answer.is_empty() && since.elapsed() < SOON {
            cx.background_executor().timer(Duration::from_millis(10)).await;
        }
        let _ = cx.update(move |cx| match answer.try_recv() {
            Ok(Ok(core)) => crate::open_gated(core, requests, cx),
            Ok(Err(need)) => open(need, requests, cx),
            Err(_) => show(Need::Connect(String::new()), requests, cx, |setup, window, cx| {
                setup.state = State::Busy(CONNECTING);
                cx.spawn_in(window, async move |this, cx| {
                    let answer = answer.recv().await.unwrap_or(Err(Need::Install));
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.connected(answer, window, cx);
                        this.update_ours(window, cx);
                    });
                })
                .detach();
            }),
        });
    })
    .detach();
}

pub fn open(need: Need, requests: async_channel::Receiver<Request>, cx: &mut App) {
    show(need, requests, cx, Setup::update_ours);
}

/// The setup window; `then` starts what it waits for.
fn show(need: Need, requests: async_channel::Receiver<Request>, cx: &mut App, then: impl FnOnce(&mut Setup, &mut Window, &mut Context<Setup>) + 'static) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(620.0), px(460.0)), cx))),
        titlebar: Some(TitlebarOptions { title: Some("Hyper-0x ADE".into()), ..Default::default() }),
        app_id: Some("h0x-ade".into()),
        ..Default::default()
    };
    let icon = Arc::new(Image::from_bytes(ImageFormat::Png, ICON.to_vec()));
    cx.open_window(options, |window, cx| {
        // macOS does not quit with the last window, and nothing else would end the app.
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            true
        });
        cx.new(|cx| {
            let mut setup = Setup { need, state: State::Ready, requests: Some(requests), icon };
            then(&mut setup, window, cx);
            setup
        })
    })
    .expect("cannot open the Hyper-0x ADE window");
    cx.activate(true);
}

impl Setup {
    /// Connects to the core, off the window's thread.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::Busy(CONNECTING);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let answer = cx.background_executor().spawn(async {
                Core::connect().map_err(Need::connection).and_then(|core| crate::core_link::check(&core.hello).map(|()| core).map_err(Need::Fix))
            });
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| this.connected(answer, window, cx));
        })
        .detach();
    }

    /// If the core serves this app, closes this window and opens the main one, else says what's
    /// still needed.
    fn connected(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        match answer {
            Ok(core) => {
                let Some(requests) = self.requests.take() else { return };
                window.remove_window();
                crate::open_gated(core, requests, cx);
                return;
            }
            Err(need) => {
                self.need = need;
                self.state = State::Ready;
            }
        }
        cx.notify();
    }

    /// Runs `work` off the UI thread, then `start` again (or shows the error).
    fn run(&mut self, label: &'static str, work: fn() -> Result<Option<PathBuf>, String>, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::Busy(label);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(bin) => {
                    if let Some(bin) = bin {
                        crate::core_bin::use_core(bin);
                    }
                    this.start(window, cx);
                }
                Err(e) => {
                    this.state = State::Failed(e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run("Installing h0x-core…", || crate::core_bin::install().map(Some).inspect_err(|e| crate::analytics::report("core_install_failed", "install", e)), window, cx);
    }

    fn update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(UPDATING, || crate::update::update_core_now().map(|()| None), window, cx);
    }

    /// A core of ours that is too old for this app is updated without waiting for the click: right after an
    /// app update nobody may click before the old version's helper puts it back. Called once per start.
    fn update_ours(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.need, Need::Fix(Mismatch::TooOld { .. } | Mismatch::Missing(_))) {
            return;
        }
        // No button works while the core is asked whose it is.
        self.state = State::Busy(UPDATING);
        cx.spawn_in(window, async move |this, cx| {
            let ours = cx.background_executor().spawn(async { crate::update::core_is_ours() }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if ours {
                    crate::update::core_update_began();
                    this.update(window, cx);
                } else {
                    this.state = State::Ready;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Use this h0x-core".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(bin) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if crate::core_bin::version(&bin).is_none() {
                    this.state = State::Failed(format!("{} isn't h0x-core (it should answer `--version` with `h0x-core …`)", bin.display()));
                    cx.notify();
                    return;
                }
                // Remembered: next time HyperOx looks there first.
                // A damaged settings.json is left as it is: the pick then counts for this run only.
                let saved = settings::load_person().and_then(|mut person| {
                    person.core = Some(bin.to_string_lossy().into_owned());
                    settings::write_person(&person).map_err(|e| e.to_string())
                });
                if let Err(e) = saved {
                    crate::mods::trouble("The h0x-core you chose is not remembered", format!("{}: {e}. It is used until Hyper-0x closes. Correct the file or free some disk space, then choose it again.", settings::path().display()));
                }
                crate::core_bin::use_core(bin);
                this.start(window, cx);
            });
        })
        .detach();
    }

    /// The first connect of a start is slow: nothing is wrong yet.
    fn starting(&self) -> bool {
        matches!(&self.need, Need::Connect(error) if error.is_empty()) && matches!(self.state, State::Busy(CONNECTING))
    }

    /// Title, what's going on, and the line under the buttons.
    fn words(&self) -> (String, String, String) {
        if self.starting() {
            return ("Hyper-0x ADE is starting".into(), "h0x-core has not answered yet.".into(), String::new());
        }
        match &self.need {
            Need::Install => (
                "Hyper-0x ADE needs h0x-core".into(),
                "h0x-core runs your terminals and agents, apart from this window. Hyper-0x couldn't find it on this computer.".into(),
                format!("Install it for me puts it in {CORE_PLACE}, like its own installer, after checking the release's signature."),
            ),
            Need::Connect(error) => (
                "Hyper-0x ADE can't connect to h0x-core".into(),
                error.clone(),
                "Once you've resolved this, try again.".into(),
            ),
            Need::Fix(Mismatch::TooOld { have, need }) => (
                "Hyper-0x ADE needs a newer h0x-core".into(),
                format!("Yours is {have}; this Hyper-0x needs {need} or newer. Updating keeps your terminals running."),
                "Or update it yourself: h0x-core update".into(),
            ),
            Need::Fix(Mismatch::Missing(methods)) => (
                "Hyper-0x ADE needs a newer h0x-core".into(),
                format!("Your h0x-core can't do everything this Hyper-0x needs ({}). Updating keeps your terminals running.", methods.join(", ")),
                "Or update it yourself: h0x-core update".into(),
            ),
            Need::Fix(Mismatch::Newer { generation }) => (
                "This Hyper-0x is older than your h0x-core".into(),
                format!("Your h0x-core speaks a newer protocol (generation {generation}) than this Hyper-0x understands. Update Hyper-0x; your terminals keep running."),
                format!("Update Hyper-0x: {APP_INSTALL}"),
            ),
        }
    }
}

fn button(id: &'static str, label: &'static str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(38.0))
        .px(px(18.0))
        .flex()
        .items_center()
        .rounded(px(9.0))
        .cursor_pointer()
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .when(primary, |d| d.bg(c("accent")).text_color(c("accent_foreground")).hover(|s| s.opacity(0.9)))
        .when(!primary, |d| d.border_1().border_color(c("border")).text_color(c("foreground")).hover(|s| s.bg(c("raised"))))
        .child(label)
}

impl Render for Setup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = matches!(self.state, State::Busy(_));
        let (title, body, foot) = self.words();
        let actions = match &self.need {
            Need::Install => div()
                .flex()
                .gap(px(10.0))
                .child(button("install", "Install it for me", true).when(!busy, |d| d.on_click(cx.listener(|this, _, w, cx| this.install(w, cx)))))
                .child(button("choose", "I have it somewhere…", false).when(!busy, |d| d.on_click(cx.listener(|this, _, w, cx| this.choose(w, cx))))),
            _ if self.starting() => div(),
            Need::Connect(_) => div().child(button("retry", "Retry", true).when(!busy, |d| d.on_click(cx.listener(|this, _, w, cx| this.start(w, cx))))),
            Need::Fix(Mismatch::Newer { .. }) => div()
                .flex()
                .gap(px(10.0))
                .child(button("quit", "Quit", false).on_click(cx.listener(|_, _, _, cx| cx.quit()))),
            Need::Fix(_) => div()
                .flex()
                .gap(px(10.0))
                .child(button("update", "Update h0x-core", true).when(!busy, |d| d.on_click(cx.listener(|this, _, w, cx| this.update(w, cx))))),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(c("background"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(
                div()
                    .w(px(520.0))
                    .flex()
                    .flex_col()
                    .gap(px(18.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .child(img(self.icon.clone()).w(px(48.0)).h(px(48.0)))
                            .child(div().text_size(px(22.0)).font_weight(FontWeight::SEMIBOLD).child(title)),
                    )
                    .child(div().text_size(px(14.0)).line_height(px(21.0)).text_color(c("muted")).child(body))
                    .child(actions)
                    .child(div().text_size(px(12.5)).line_height(px(19.0)).text_color(c("dim")).child(foot))
                    .child(match &self.state {
                        State::Ready => div(),
                        State::Busy(what) => div().text_size(px(13.0)).text_color(c("accent")).child(*what),
                        State::Failed(e) => div().text_size(px(13.0)).text_color(c("blocked")).child(e.clone()),
                    }),
            )
    }
}
