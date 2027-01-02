/// `id` as a model of `body`, fetched from a loopback site that sends `send` bytes of it, then holds
/// the connection open until curl is gone (30 s at most).
fn local_voice_model(id: &'static str, body: &'static [u8], send: usize) -> &'static crate::voice::models::Model {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/{id}-test.gguf", listener.local_addr().unwrap()).leak();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                request.push(byte[0]);
            }
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&body[..send]);
            if send < body.len() {
                let _ = stream.read(&mut [0]);
            }
        }
    });
    Box::leak(Box::new(crate::voice::models::Model {
        id, name: "Test", languages: "English", size: body.len() as u64, sha256: crate::update::sha256(body).leak(),
        licence: "MIT", attribution: None, recommended: false, url,
    }))
}

/// Waits (20 s at most) until `done`.
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "never happened: {what}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The chosen voice model as settings.json has it.
fn saved_voice_model() -> Option<String> {
    crate::settings::load_person().unwrap().voice.model
}

#[test]
fn voice_commands_refuse_an_unknown_model_and_deleting_the_chosen_one_clears_the_choice() {
    in_own_process("voice_model_commands");
}

#[gpui::test]
fn voice_model_commands(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("voice_model_commands") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.write_person(|p| p.voice.model = Some("whisper-base".into()), window, cx);
        let before = std::fs::read_to_string(crate::settings::path()).unwrap();
        for name in ["voice.download", "voice.cancel-download", "voice.delete-model"] {
            for args in [json!({}), json!(null), json!({"model": null}), json!({"model": ""}), json!({"model": " "}), json!({"model": 3}), json!({"model": ["whisper-base"]}),
                json!({"model": "gpt"}), json!({"model": "Whisper-Base"}), json!({"model": " whisper-base "}), json!({"model": "../whisper-base"}), json!({"id": "whisper-base"})] {
                for person in [true, false] {
                    let reply = this.run_as(name, args.clone(), person, window, cx);
                    assert!(reply["error"].as_str().is_some_and(|e| !e.is_empty()), "{name} {args}: {reply}");
                }
            }
        }
        assert_eq!(std::fs::read_to_string(crate::settings::path()).unwrap(), before);
        assert!(crate::voice::states().iter().all(|s| *s == crate::voice::download::State::NotDownloaded));
        assert!(!crate::voice::download::dir().exists());

        // Another model, then a download that isn't running: the choice stays.
        for (name, id) in [("voice.delete-model", "moonshine-streaming-tiny"), ("voice.cancel-download", "whisper-base")] {
            let reply = this.run_as(name, json!({"model": id}), false, window, cx);
            assert!(reply.get("error").is_none(), "{reply}");
            assert_eq!(saved_voice_model().as_deref(), Some("whisper-base"), "{name}");
        }
        for again in [false, true] {
            let reply = this.run_as("voice.delete-model", json!({"model": "whisper-base"}), false, window, cx);
            assert!(reply.get("error").is_none(), "again: {again}: {reply}");
            assert_eq!((this.person.voice.model.as_deref(), saved_voice_model()), (None, None));
        }
    }));
}

#[test]
fn the_first_voice_model_downloaded_is_chosen_unless_one_already_is() {
    in_own_process("voice_first_download");
}

#[gpui::test]
fn voice_first_download(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_first_download") { return; }
    let (view, cx) = open_window(cx, "unused", "", serde_json::json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    let poll = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.update(cx, |this, cx| this.poll(window, cx)));
    poll(cx);
    assert_eq!(saved_voice_model(), None);
    let body = b"not really a speech model";
    let first = local_voice_model("whisper-base", body, body.len());
    cx.update(|_, cx| crate::voice::start_download(first, cx));
    wait_until("the first model is chosen", || {
        poll(cx);
        saved_voice_model().is_some()
    });
    assert_eq!(saved_voice_model().as_deref(), Some("whisper-base"));
    // A second one leaves the choice alone, whenever the window looks.
    let second = local_voice_model("moonshine-streaming-tiny", body, body.len());
    cx.update(|_, cx| crate::voice::start_download(second, cx));
    wait_until("the second model is there", || crate::voice::download::state(second) == crate::voice::download::State::Ready);
    for _ in 0..50 {
        poll(cx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(saved_voice_model().as_deref(), Some("whisper-base"));
}

#[test]
fn a_voice_model_deleted_before_the_window_saw_its_download_end_is_not_chosen() {
    in_own_process("voice_deleted_download");
}

#[gpui::test]
fn voice_deleted_download(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_deleted_download") { return; }
    let (view, cx) = open_window(cx, "unused", "", serde_json::json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    let body = b"not really a speech model";
    let model = local_voice_model("whisper-base", body, body.len());
    cx.update(|_, cx| crate::voice::start_download(model, cx));
    wait_until("the model is there", || crate::voice::download::state(model) == crate::voice::download::State::Ready);
    // The download's thread notes its end just after.
    std::thread::sleep(std::time::Duration::from_millis(500));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        crate::voice::download::delete(model).unwrap();
        let reply = this.run_as("voice.delete-model", serde_json::json!({"model": "whisper-base"}), false, window, cx);
        assert!(reply.get("error").is_none(), "{reply}");
        this.poll(window, cx);
        assert_eq!(this.person.voice.model, None, "the model is gone");
    }));
}

#[test]
fn quitting_stops_a_voice_download_soon_and_keeps_what_arrived() {
    in_own_process("voice_quit_download");
}

#[gpui::test]
fn voice_quit_download(cx: &mut gpui::TestAppContext) {
    use crate::voice::download::State;
    if !running_alone("voice_quit_download") { return; }
    // Long enough that curl writes it out as it arrives.
    let body: &'static [u8] = vec![7; 300_000].leak();
    let model = local_voice_model("whisper-base", body, 150_000);
    cx.update(|cx| crate::voice::start_download(model, cx));
    wait_until("some of it arrived", || matches!(crate::voice::download::state(model), State::Downloading { done: 1.., .. }));
    let start = std::time::Instant::now();
    cx.quit();
    // The site holds on for 30 s; the app gives up within about one.
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    wait_until("the download ended", || crate::voice::download::state(model) == State::NotDownloaded);
    assert!(std::fs::metadata(crate::voice::download::dir().join("whisper-base-test.gguf.part")).unwrap().len() > 0);
}

#[test]
fn voice_settings_bind_and_unbind_its_key_in_the_open_window() {
    in_own_process("voice_live_key");
}

#[gpui::test]
fn voice_live_key(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("voice_live_key") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    let key = crate::voice::DEFAULT_SHORTCUT;
    /// What `keys` runs in a terminal.
    fn runs(keys: &str, cx: &gpui::App) -> Option<String> {
        let at = ["HyperOx layout=test", "Terminal"].map(|c| gpui::KeyContext::parse(c).unwrap());
        let keymap = cx.key_bindings();
        let (found, _) = keymap.borrow().bindings_for_input(&[gpui::Keystroke::parse(keys).unwrap()], &at);
        found.first().map(|b| b.action().as_any().downcast_ref::<gpui_shell::action::ShellAction>().unwrap().id().to_owned())
    }
    let toggle = Some("voice.toggle".to_owned());
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.watched.keys = None;
        this.reload_config(window, cx);
        assert!(runs("ctrl-shift-tab", cx).is_some(), "keys.json is installed");
        assert_eq!(runs(key, cx), None);

        // As Settings does it.
        this.write_person(|p| p.voice.enabled = true, window, cx);
        assert_eq!(runs(key, cx), toggle);
        // Its key runs it: with no terminal in use it says so.
        assert_eq!(this.run_as("voice.toggle", json!({}), false, window, cx)["error"], "Click into a terminal first, then start voice typing.");
        this.write_person(|p| p.voice.shortcut = "alt-f8".into(), window, cx);
        assert_eq!((runs(key, cx), runs("alt-f8", cx)), (None, toggle.clone()));

        // As an editor does it: each file alone.
        let keys_file = crate::keys::path();
        std::fs::write(&keys_file, r#"{"global":{"alt-f9":"tab.new"}}"#).unwrap();
        this.watched.keys = None;
        this.reload_config(window, cx);
        assert_eq!((runs("alt-f8", cx), runs("alt-f9", cx).as_deref()), (toggle.clone(), Some("tab.new")));
        std::fs::write(&keys_file, r#"{"global":{"alt-f8":"tab.new"}}"#).unwrap();
        this.watched.keys = None;
        this.reload_config(window, cx);
        assert_eq!(runs("alt-f8", cx).as_deref(), Some("tab.new"));
        assert!(crate::keys::shortcut_problem("alt-f8", cx).is_err());
        this.write_person(|p| p.voice.shortcut = "alt-f10".into(), window, cx);
        assert_eq!((runs("alt-f8", cx).as_deref(), runs("alt-f10", cx)), (Some("tab.new"), toggle));

        let mut saved = crate::settings::load_person().unwrap();
        saved.voice.enabled = false;
        crate::settings::write_person(&saved).unwrap();
        this.watched.settings = None;
        this.reload_config(window, cx);
        assert_eq!((runs("alt-f8", cx).as_deref(), runs("alt-f10", cx)), (Some("tab.new"), None));
    }));
}

#[test]
fn a_voice_row_that_records_keys_gets_a_bound_key_instead_of_its_command() {
    in_own_process("voice_key_capture");
}

#[gpui::test]
fn voice_key_capture(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("voice_key_capture") { return; }
    // Records keys until F12.
    let main_js = r#"
import { View, div } from "gpui-kit";
import { setShared } from "h0x";
export default class Row extends View {
  init(_props, cx) { this.recording = true; this.handle = cx.focus_handle(); }
  render() {
    return div().size_full().track_focus(this.handle)
      .when(this.recording, (el) => el.key_context("KeyCapture"))
      .on_key_down((e, cx) => {
        if (e.key === "f12") { this.recording = false; return cx.notify(); }
        setShared("got", e.keystroke);
      });
  }
}
"#;
    let (view, cx) = open_window(cx, "row", main_js, json!({"id": "root", "type": "block", "content": {"mod": "row"}}));
    std::fs::write(crate::keys::path(), r#"{"global":{"alt-f9":"app.palette","alt-f10":{"command":"app.palette"}}}"#).unwrap();
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.watched.keys = None;
        this.reload_config(window, cx);
    }));
    cx.run_until_parked();
    let palette = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == "palette"));
    // A click gives the row the keyboard: it fills the window.
    cx.simulate_resize(gpui::size(gpui::px(800.0), gpui::px(600.0)));
    cx.run_until_parked();
    cx.simulate_click(gpui::point(gpui::px(400.0), gpui::px(300.0)), gpui::Modifiers::default());
    cx.run_until_parked();
    for keys in ["alt-f9", "alt-f10"] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert_eq!(crate::mods::shared("got"), Some(json!(keys)));
        assert!(!palette(cx), "{keys}");
    }
    cx.simulate_keystrokes("f12");
    cx.run_until_parked();
    cx.simulate_keystrokes("alt-f9");
    cx.run_until_parked();
    assert!(palette(cx));
    assert_eq!(crate::mods::shared("got"), Some(json!("alt-f10")));
}

/// Added to Settings' voice.js: what the Voice page draws goes to the shared `test.page`, the control
/// under the pointer to `test.at`, and each control pressed to `test.pressed`; while `test.hold` is
/// true a press does nothing else. `test.voice`, when set, is what `voice()` answers.
const WATCHED_VOICE_PAGE: &str = r#"
import { shared, setShared } from "h0x";
const voice = () => shared("test.voice") ?? realVoice();
let drawn = null;
const proto = Object.getPrototypeOf(div());
const { id, child, on_click } = proto;
proto.id = function (name, ...rest) {
  this.__watched = name;
  drawn?.ids.push(name);
  return id.call(this, name, ...rest);
};
proto.child = function (c, ...rest) {
  if (typeof c === "string") drawn?.texts.push(c);
  return child.call(this, c, ...rest);
};
proto.on_click = function (f, ...rest) {
  const name = this.__watched;
  if (name) this.on_hover((on) => on && setShared("test.at", name));
  return on_click.call(this, (e, cx) => {
    setShared("test.pressed", [...(shared("test.pressed") ?? []), name]);
    if (!shared("test.hold")) f(e, cx);
  }, ...rest);
};
const { init, render } = VoicePage.prototype;
let page = null;
VoicePage.prototype.init = function (props, cx) {
  init.call(this, props, cx);
  // Not while drawing, where nothing may change.
  cx.timer.every(50, () => { if (page) setShared("test.page", page); page = null; });
};
VoicePage.prototype.render = function (...args) {
  drawn = { ids: [], texts: [], editing: this.editing };
  try { return render.apply(this, args); }
  finally { page = drawn; drawn = null; }
};
"#;

/// The key bindings of Tab, Shift+Tab and the copy key.
fn shell_keys(cx: &gpui::App) -> Vec<gpui::KeyBinding> {
    let keymap = cx.key_bindings();
    keymap.borrow().bindings().filter(|b| matches!(b.keystrokes(), [k] if matches!(k.key(), "tab" | "c"))).cloned().collect()
}

#[test]
fn turning_voice_on_keeps_the_tab_key_of_every_mod() {
    in_own_process("voice_keeps_shell_keys");
}

#[gpui::test]
fn voice_keeps_shell_keys(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_keeps_shell_keys") { return; }
    let (view, cx) = open_window(cx, "unused", UNUSED_MOD, serde_json::json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    cx.run_until_parked();
    let keys = |cx: &mut gpui::VisualTestContext| {
        let mut keys: Vec<String> = cx.update(|_, cx| shell_keys(cx).iter().map(|b| format!("{} {}", b.keystrokes()[0].unparse(), b.action().name())).collect());
        keys.sort();
        keys
    };
    let before = keys(cx);
    assert!(before.iter().any(|k| k.starts_with("tab ")), "{before:?}");
    for enabled in [true, false] {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.enabled = enabled, window, cx)));
        assert_eq!(keys(cx), before, "voice on: {enabled}");
    }
}

const UNUSED_MOD: &str = r#"import { View, div } from "gpui-kit";
export default class Unused extends View { render() { return div(); } }
"#;

/// Settings, as shipped but for `WATCHED_VOICE_PAGE`, open on `section` in a window that has the keyboard.
fn open_voice_settings<'a>(cx: &'a mut gpui::TestAppContext, section: &str, person: impl FnOnce(&mut crate::settings::Person)) -> (gpui::Entity<super::AppWindow>, &'a mut gpui::VisualTestContext) {
    use serde_json::json;
    let (view, cx) = open_window(cx, "unused", UNUSED_MOD, json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    let file = crate::mods::frame_dir().join("settings/voice.js");
    let shipped = std::fs::read_to_string(&file).unwrap();
    let watched = shipped.replace("theme, voice, voiceShortcutProblem", "theme, voice as realVoice, voiceShortcutProblem");
    assert_ne!(shipped, watched);
    std::fs::write(&file, watched + WATCHED_VOICE_PAGE + WATCHED_VOICE_MODES).unwrap();
    cx.executor().allow_parking();
    // Changed, so it runs once allowed.
    let hash = crate::mods::content_hash(&crate::mods::frame_dir().join("settings"));
    cx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(900.0)));
    cx.update(|window, cx| {
        let kit = shell_keys(cx);
        window.activate_window();
        view.update(cx, |this, cx| {
            this.write_person(|p| {
                p.mods.insert("frame-settings".into(), crate::settings::ModChoice { hash, allow: true });
                person(p);
            }, window, cx);
            // As if voice was on since the start: turning it on now takes these away, which
            // `turning_voice_on_keeps_the_tab_key_of_every_mod` is about.
            cx.bind_keys(kit);
            let reply = this.run_as("app.settings", json!({"section": section}), true, window, cx);
            assert!(reply.get("error").is_none(), "{reply}");
        });
    });
    voice_page_settles(cx);
    voice_page_draws(None, cx);
    let errors = view.update(cx, |this, _| this.copies.values().filter_map(|c| c.error.clone()).collect::<Vec<_>>());
    assert!(errors.is_empty(), "{errors:?}");
    (view, cx)
}

/// Longer than the page's 300 ms look, with the window's own looks and frames; settings.json is read
/// and written on threads of their own, so some real time passes too.
fn voice_page_settles(cx: &mut gpui::VisualTestContext) {
    for _ in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let view = window.root::<super::AppWindow>().flatten().unwrap();
            view.update(cx, |this, cx| this.poll(window, cx));
            // No file events in a test.
            view.update(cx, |this, cx| this.reload_config(window, cx));
            window.draw(cx).clear(cx);
        });
    }
}

/// Settles until the page is drawn with `id` on it: a slow machine needs more than one settling.
fn voice_page_draws(id: Option<&str>, cx: &mut gpui::VisualTestContext) {
    for _ in 0..50 {
        let page = crate::mods::shared("test.page");
        if page.is_some_and(|p| id.is_none_or(|id| p["ids"].as_array().is_some_and(|ids| ids.iter().any(|i| i == id)))) {
            return;
        }
        voice_page_settles(cx);
    }
}

/// What the Voice page last drew: `ids`, `texts` and `editing`.
fn voice_page() -> serde_json::Value {
    crate::mods::shared("test.page").expect("the Voice page was drawn")
}

fn voice_page_has(field: &str, what: &str) -> bool {
    voice_page()[field].as_array().unwrap().iter().any(|v| v == what)
}

/// Where `id` is drawn: the pointer goes over every filled or bordered box of the last frame.
/// A frame older than the page the script last built has the boxes elsewhere: then it looks again.
fn voice_control_at(id: &str, cx: &mut gpui::VisualTestContext) -> gpui::Point<gpui::Pixels> {
    voice_page_draws(Some(id), cx);
    for _ in 0..4 {
        let boxes = cx.update(|window, _| {
            let scale = window.scale_factor();
            window.painted_quads().into_iter().map(|q| {
                let at = |origin: f32, size: f32| gpui::px((origin + size / 2.0) / scale);
                gpui::point(at(q.bounds.origin.x.0, q.bounds.size.width.0), at(q.bounds.origin.y.0, q.bounds.size.height.0))
            }).collect::<Vec<_>>()
        });
        for at in boxes {
            crate::mods::set_shared("test.at".into(), serde_json::Value::Null);
            cx.simulate_mouse_move(gpui::point(gpui::px(1.0), gpui::px(1.0)), None, gpui::Modifiers::default());
            cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
            if crate::mods::shared("test.at") == Some(id.into()) {
                return at;
            }
        }
        voice_page_settles(cx);
    }
    panic!("{id} is not on screen: {}", voice_page());
}

fn click_voice_control(id: &str, cx: &mut gpui::VisualTestContext) {
    let at = voice_control_at(id, cx);
    cx.simulate_click(at, gpui::Modifiers::default());
    voice_page_settles(cx);
}

/// `voice` in settings.json.
fn saved_voice() -> serde_json::Value {
    let text = std::fs::read_to_string(crate::settings::path()).unwrap();
    serde_json::from_str::<serde_json::Value>(&text).unwrap()["voice"].take()
}

#[test]
fn the_voice_page_records_a_free_shortcut_and_refuses_the_others_with_a_reason() {
    in_own_process("voice_page_shortcut");
}

#[gpui::test]
fn voice_page_shortcut(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_page_shortcut") { return; }
    let (view, cx) = open_voice_settings(cx, "voice", |p| p.voice.enabled = true);
    let default = crate::voice::DEFAULT_SHORTCUT;
    assert!(voice_page_has("ids", "st-voice-edit") && !voice_page_has("ids", "st-voice-reset"), "{}", voice_page());
    let before = std::fs::read_to_string(crate::settings::path()).unwrap();
    click_voice_control("st-voice-edit", cx);
    assert!(voice_page()["editing"] == true && voice_page_has("ids", "st-voice-cancel-edit") && !voice_page_has("ids", "st-voice-edit"), "{}", voice_page());

    // Refused keys say why and keep waiting; the bound one does not open the palette.
    let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    let taken = format!("{main}-shift-p");
    for (keys, why) in [(taken.as_str(), "already used by \"Palette\""), ("m", "in the way of typing"), ("ctrl-c", "add Shift"), ("shift-enter", "in the way of typing")] {
        cx.simulate_keystrokes(keys);
        voice_page_settles(cx);
        let page = voice_page();
        assert!(page["editing"] == true && page["texts"].as_array().unwrap().iter().any(|t| t.as_str().unwrap().contains(why)), "{keys}: {page}");
        assert!(view.update(cx, |this, _| !this.overlays.iter().any(|o| o.id == "palette")), "{keys}");
    }
    // Holding modifiers on the way to a key changes nothing.
    cx.simulate_modifiers_change(gpui::Modifiers { control: true, shift: true, ..Default::default() });
    cx.simulate_modifiers_change(gpui::Modifiers::default());
    voice_page_settles(cx);
    assert_eq!(voice_page()["editing"], true);
    assert_eq!(std::fs::read_to_string(crate::settings::path()).unwrap(), before, "nothing saved");

    cx.simulate_keystrokes("alt-f8");
    voice_page_settles(cx);
    voice_page_settles(cx);
    let page = voice_page();
    assert_eq!(saved_voice()["shortcut"], "alt-f8");
    assert!(page["editing"] == false && !page.to_string().contains("in the way of typing"), "{page}");
    let shown = crate::voice::label(&gpui::Keystroke::parse("alt-f8").unwrap());
    assert!(voice_page_has("texts", &shown) && voice_page_has("ids", "st-voice-reset"), "the page moves by itself: {page}");

    // Right after, a bound key runs again.
    cx.simulate_keystrokes(&taken);
    cx.run_until_parked();
    assert!(view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == "palette")));
    cx.update(|window, cx| view.update(cx, |this, cx| this.close_overlay("palette", window, cx)));
    voice_page_settles(cx);

    // Editing again, Reset goes back to the default and ends editing.
    click_voice_control("st-voice-edit", cx);
    click_voice_control("st-voice-reset", cx);
    voice_page_settles(cx);
    let page = voice_page();
    assert_eq!(saved_voice().get("shortcut").and_then(|s| s.as_str()).unwrap_or(default), default);
    assert!(page["editing"] == false && !voice_page_has("ids", "st-voice-reset") && voice_page_has("ids", "st-voice-edit"), "{page}");
    assert_eq!(crate::settings::load_person().unwrap().voice.shortcut, default);
}

#[test]
fn the_voice_page_stops_recording_a_shortcut_without_saving_when_the_person_leaves_it() {
    in_own_process("voice_page_leaves_editing");
}

#[gpui::test]
fn voice_page_leaves_editing(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_page_leaves_editing") { return; }
    let (view, cx) = open_voice_settings(cx, "voice", |p| p.voice.enabled = true);
    let before = std::fs::read_to_string(crate::settings::path()).unwrap();
    for way in ["escape", "cancel", "click elsewhere", "another section", "window loses the keyboard"] {
        click_voice_control("st-voice-edit", cx);
        cx.simulate_keystrokes("m");
        voice_page_settles(cx);
        assert!(voice_page()["editing"] == true && voice_page().to_string().contains("in the way of typing"), "{way}: {}", voice_page());
        match way {
            "escape" => cx.simulate_keystrokes("escape"),
            "cancel" => click_voice_control("st-voice-cancel-edit", cx),
            "click elsewhere" => {
                // Between the heading and the window's edge: no control.
                let at = voice_control_at("st-voice-cancel-edit", cx);
                cx.simulate_click(at - gpui::point(gpui::px(300.0), gpui::px(-300.0)), gpui::Modifiers::default());
            }
            "another section" => {
                // The section above it in the list, then back.
                let voice = voice_control_at("st-s-voice", cx);
                let above = voice - gpui::point(gpui::px(0.0), gpui::px(34.0));
                cx.simulate_click(above, gpui::Modifiers::default());
                voice_page_settles(cx);
                assert_eq!(crate::mods::shared("test.at"), Some("st-s-alerts".into()));
                cx.simulate_click(voice, gpui::Modifiers::default());
            }
            _ => {
                cx.deactivate_window();
                voice_page_settles(cx);
                assert_eq!(voice_page()["editing"], false, "ended while away");
                cx.update(|window, _| window.activate_window());
            }
        }
        voice_page_settles(cx);
        let page = voice_page();
        assert!(page["editing"] == false && !page.to_string().contains("in the way of typing"), "{way}: {page}");
        assert!(view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == "settings")), "{way}: Settings stays open");
        // The key that would have been free is not taken any more.
        cx.simulate_keystrokes("alt-f8");
        voice_page_settles(cx);
        assert_eq!(std::fs::read_to_string(crate::settings::path()).unwrap(), before, "{way}");
    }
    // The escape hatch works while recording, and is not taken as the shortcut.
    view.update(cx, |this, _| this.layout_name = "my.copy".into());
    click_voice_control("st-voice-edit", cx);
    cx.simulate_keystrokes(crate::keys::ESCAPE_HATCH);
    voice_page_settles(cx);
    assert_ne!(view.update(cx, |this, _| this.layout_name.clone()), "my.copy", "app.reset ran");
    assert_eq!(crate::settings::load_person().unwrap().voice.shortcut, crate::voice::DEFAULT_SHORTCUT);
}

#[test]
fn tab_while_recording_a_voice_shortcut_keeps_the_keyboard_in_the_row() {
    in_own_process("voice_page_tab_editing");
}

#[gpui::test]
fn voice_page_tab_editing(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_page_tab_editing") { return; }
    let (_view, cx) = open_voice_settings(cx, "voice", |p| p.voice.enabled = true);
    click_voice_control("st-voice-edit", cx);
    for _ in 0..3 {
        cx.simulate_keystrokes("tab");
        voice_page_settles(cx);
    }
    let tabbed = voice_page();
    cx.simulate_keystrokes("alt-f8");
    voice_page_settles(cx);
    assert!(tabbed["editing"] == false || saved_voice()["shortcut"] == "alt-f8", "it says it waits for keys, and does not get them: {tabbed}");
}

#[test]
fn the_voice_page_shows_a_model_arriving_and_its_progress_without_a_click() {
    in_own_process("voice_page_progress");
}

#[gpui::test]
fn voice_page_progress(cx: &mut gpui::TestAppContext) {
    use crate::voice::download::{State, state};
    if !running_alone("voice_page_progress") { return; }
    let (_view, cx) = open_voice_settings(cx, "voice", |p| p.voice.enabled = true);
    assert!(voice_page_has("ids", "st-voice-download-moonshine-streaming-tiny") && voice_page().to_string().contains("Download a model first"), "{}", voice_page());
    // The listed model, half sent by a loopback site.
    let body: &'static [u8] = vec![7; 300_000].leak();
    let site = local_voice_model("moonshine-streaming-tiny", body, 150_000);
    let listed = crate::voice::model("moonshine-streaming-tiny").unwrap();
    let model = Box::leak(Box::new(crate::voice::models::Model { size: listed.size, url: site.url.replace("moonshine-streaming-tiny-test.gguf", listed.file()).leak(), ..*site }));
    cx.update(|_, cx| crate::voice::start_download(model, cx));
    wait_until("some of it arrived", || matches!(state(listed), State::Downloading { done: 1.., .. }));
    voice_page_settles(cx);
    assert!(voice_page_has("ids", "st-voice-cancel-moonshine-streaming-tiny") && voice_page_has("texts", "Downloading: 0% \u{b7} 0 of 50 MB"), "{}", voice_page());
    // More of it arrives.
    let part = crate::voice::download::dir().join(format!("{}.part", listed.file()));
    std::fs::OpenOptions::new().write(true).open(part).unwrap().set_len(listed.size / 2).unwrap();
    voice_page_settles(cx);
    assert!(voice_page_has("texts", "Downloading: 50% \u{b7} 25 of 50 MB"), "{}", voice_page());

    // Cancel is the real button, and stops it.
    click_voice_control("st-voice-cancel-moonshine-streaming-tiny", cx);
    wait_until("the download stopped", || state(listed) == State::NotDownloaded);
    voice_page_settles(cx);
    assert!(voice_page_has("ids", "st-voice-download-moonshine-streaming-tiny"), "{}", voice_page());

    // One that is there: chosen with Use, then deleted after the question.
    let tiny = listed;
    let file = crate::voice::download::dir().join(tiny.file());
    std::fs::File::create(&file).unwrap().set_len(tiny.size).unwrap();
    voice_page_settles(cx);
    assert!(!voice_page().to_string().contains("Download a model first"), "{}", voice_page());
    click_voice_control("st-voice-use-moonshine-streaming-tiny", cx);
    voice_page_settles(cx);
    assert_eq!(saved_voice()["model"], tiny.id);
    assert!(voice_page_has("texts", "In use") && !voice_page_has("ids", "st-voice-use-moonshine-streaming-tiny"), "{}", voice_page());
    click_voice_control("st-voice-delete-moonshine-streaming-tiny", cx);
    click_voice_control("st-voice-delete-no-moonshine-streaming-tiny", cx);
    assert!(file.exists());
    click_voice_control("st-voice-delete-moonshine-streaming-tiny", cx);
    assert!(file.exists(), "asking deletes nothing");
    click_voice_control("st-voice-delete-yes-moonshine-streaming-tiny", cx);
    voice_page_settles(cx);
    assert!(!file.exists() && saved_voice().get("model").is_none(), "{}", saved_voice());
    assert!(voice_page_has("ids", "st-voice-download-moonshine-streaming-tiny"), "{}", voice_page());
}

#[test]
fn tab_reaches_every_control_of_the_voice_page_and_enter_or_space_presses_it() {
    in_own_process("voice_page_keyboard");
}

#[gpui::test]
fn voice_page_keyboard(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("voice_page_keyboard") { return; }
    let (_view, cx) = open_voice_settings(cx, "voice", |p| {
        p.voice.enabled = true;
        p.voice.shortcut = "alt-f8".into();
        p.voice.model = Some("whisper-base".into());
    });
    let model = |id: &str, state: &str| json!({"id": id, "name": id, "size": 29_000_000, "languages": "English", "licence": "MIT", "attribution": null,
        "recommended": false, "state": state, "done": 1, "total": 2, "reason": "No space left."});
    let models = [model("new", "none"), model("busy", "downloading"), model("there", "ready"), model("whisper-base", "ready"), model("broken", "failed")];
    crate::mods::set_shared("test.voice".into(), json!({"models": models, "shortcut": "Alt+F8", "problem": null}));
    crate::mods::set_shared("test.hold".into(), json!(true));
    voice_page_settles(cx);
    let expected = ["st-voice-modes", "st-voice-reset", "st-voice-edit", "st-voice-mode-toggle", "st-voice-mode-hold", "st-voice-mode-auto", "st-voice-download-new", "st-voice-cancel-busy", "st-voice-use-there", "st-voice-delete-there", "st-voice-delete-whisper-base", "st-voice-retry-broken"];
    for id in expected {
        assert!(voice_page_has("ids", id), "{id}: {}", voice_page());
    }
    for key in ["enter", "space"] {
        crate::mods::set_shared("test.pressed".into(), json!([]));
        // Twice round: focus starts in the middle of the page and there are controls beyond it.
        for _ in 0..2 * expected.len() + 4 {
            cx.simulate_keystrokes("tab");
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            cx.simulate_event(gpui::KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false });
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let pressed = crate::mods::shared("test.pressed").unwrap();
        let mut order: Vec<&str> = pressed.as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        let start = order.iter().position(|id| *id == "st-voice-modes").unwrap_or_else(|| panic!("{key}: {pressed}"));
        order.drain(..start);
        order.truncate(expected.len());
        assert_eq!(order, expected, "{key}, in the order they are drawn: {pressed}");
    }
}

#[test]
fn the_macs_microphone_question_does_not_end_the_recording_and_a_yes_says_how_to_talk() {
    in_own_process_with_a_silent_voice("voice_asking");
}

#[gpui::test]
fn voice_asking(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    if !running_alone("voice_asking") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let ask = |long: bool, cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        talk_feed(&view, Update::Asking, cx);
        talk_held(&view, long, cx);
    };
    // Let go of after a long hold, then the question takes the keyboard.
    ask(true, cx);
    talk_key_up("m", cx);
    assert!(view.read_with(cx, |this, _| this.talk.held.is_none()));
    cx.deactivate_window();
    cx.run_until_parked();
    talk_tick(cx);
    assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    // A tap cancels, and so does Esc.
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None));
    talk_key_up("m", cx);
    ask(false, cx);
    talk_key_up("m", cx);
    cx.simulate_keystrokes("escape");
    assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None));
    // Allowed: the strip goes, one toast, and nothing starts by itself.
    ask(false, cx);
    talk_toasts(&view, cx);
    talk_feed(&view, Update::Allowed, cx);
    assert_eq!((talk_strip(&view, cx), talk_toasts(&view, cx)), (None, 1));
    crate::voice::cancel();
    // The next recording is an ordinary one.
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    talk_key_up("m", cx);
    crate::voice::cancel();
}

/// Added to Settings' voice.js after `WATCHED_VOICE_PAGE`: what 0x Modes' voice part draws goes to `test.page` too.
const WATCHED_VOICE_MODES: &str = r#"
const modes = voiceModes;
voiceModes = (p, t) => {
  drawn = { ids: [], texts: [] };
  try { return modes(p, t); }
  finally { page = drawn; drawn = null; }
};
"#;

/// `id` as a whole file of the right size: what the app takes for a downloaded model.
fn put_voice_model(id: &str) {
    let model = crate::voice::model(id).unwrap();
    std::fs::create_dir_all(crate::voice::download::dir()).unwrap();
    std::fs::File::create(crate::voice::download::dir().join(model.file())).unwrap().set_len(model.size).unwrap();
}

/// Starts `id` downloading from a loopback site that stops half way, under the listed file name. A
/// `voice.download` command for it meanwhile finds it running, so no test asks the real site.
fn hold_voice_download(id: &'static str, cx: &mut gpui::VisualTestContext) -> &'static crate::voice::models::Model {
    use crate::voice::download::{State, state};
    let listed = crate::voice::model(id).unwrap();
    let site = local_voice_model(id, vec![7; 300_000].leak(), 150_000);
    let url = site.url.replace(&format!("{id}-test.gguf"), listed.file()).leak();
    let model = Box::leak(Box::new(crate::voice::models::Model { size: listed.size, url, ..*site }));
    cx.update(|_, cx| crate::voice::start_download(model, cx));
    wait_until("some of it arrived", || matches!(state(listed), State::Downloading { done: 1.., .. }));
    listed
}

fn voice_command(view: &gpui::Entity<super::AppWindow>, name: &str, args: serde_json::Value, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |this, cx| {
        let reply = this.run_as(name, args, true, window, cx);
        assert!(reply.get("error").is_none(), "{reply}");
    }));
    voice_page_settles(cx);
}

fn chosen_voice_model(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    voice_page_settles(cx);
    view.update(cx, |this, _| this.person.voice.model.clone())
}

#[test]
fn a_voice_model_asked_for_with_choose_is_used_once_it_arrives_with_settings_closed() {
    in_own_process("voice_choose_when_done");
}

#[gpui::test]
fn voice_choose_when_done(cx: &mut gpui::TestAppContext) {
    use crate::voice::download::{State, state};
    use serde_json::json;
    if !running_alone("voice_choose_when_done") { return; }
    let (view, cx) = open_window(cx, "unused", UNUSED_MOD, json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    cx.executor().allow_parking();
    let earlier = "whisper-base";
    put_voice_model(earlier);
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.model = Some(earlier.into()), window, cx)));
    let get = |id: &str| json!({"model": id, "choose": true});

    // Arrived while no Settings is open.
    let tiny = hold_voice_download("moonshine-streaming-tiny", cx);
    voice_command(&view, "voice.download", get(tiny.id), cx);
    assert_eq!(chosen_voice_model(&view, cx).as_deref(), Some(earlier), "not there yet");
    put_voice_model(tiny.id);
    assert_eq!(chosen_voice_model(&view, cx).as_deref(), Some(tiny.id));
    assert_eq!(saved_voice()["model"], tiny.id);

    // Cancelled: the earlier one stays, also when it arrives by another way later.
    let small = hold_voice_download("moonshine-streaming-small", cx);
    voice_command(&view, "voice.download", get(small.id), cx);
    voice_command(&view, "voice.cancel-download", json!({"model": small.id}), cx);
    wait_until("the download stopped", || state(small) == State::NotDownloaded);
    put_voice_model(small.id);
    assert_eq!(chosen_voice_model(&view, cx).as_deref(), Some(tiny.id), "cancelled");

    // Failed (more arrives than its size): the earlier one stays.
    let medium = hold_voice_download("moonshine-streaming-medium", cx);
    voice_command(&view, "voice.download", get(medium.id), cx);
    let part = crate::voice::download::dir().join(format!("{}.part", medium.file()));
    std::fs::OpenOptions::new().write(true).open(part).unwrap().set_len(medium.size + 1).unwrap();
    wait_until("the download failed", || matches!(state(medium), State::Failed(_)));
    assert_eq!(chosen_voice_model(&view, cx).as_deref(), Some(tiny.id), "failed");
    // Asked for again the Voice page's way, without `choose`: the rule of before.
    let medium = hold_voice_download("moonshine-streaming-medium", cx);
    voice_command(&view, "voice.download", json!({"model": medium.id}), cx);
    put_voice_model(medium.id);
    assert_eq!(chosen_voice_model(&view, cx).as_deref(), Some(tiny.id), "no choose");

    // Another one chosen meanwhile wins.
    let big = hold_voice_download("parakeet-tdt-0.6b-v3", cx);
    voice_command(&view, "voice.download", get(big.id), cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.model = Some(earlier.into()), window, cx)));
    voice_page_settles(cx);
    put_voice_model(big.id);
    assert_eq!(chosen_voice_model(&view, cx).as_deref(), Some(earlier));
}

#[test]
fn the_voice_model_row_on_0x_modes_follows_its_download_without_input() {
    in_own_process("voice_modes_progress");
}

#[gpui::test]
fn voice_modes_progress(cx: &mut gpui::TestAppContext) {
    use crate::voice::download::{State, state};
    if !running_alone("voice_modes_progress") { return; }
    let (view, cx) = open_voice_settings(cx, "modes", |p| p.voice.enabled = true);
    // The recommended one, as the row offers it.
    assert!(voice_page_has("ids", "st-voice-download-moonshine-streaming-small"), "{}", voice_page());
    let small = hold_voice_download("moonshine-streaming-small", cx);
    voice_page_settles(cx);
    let part = crate::voice::download::dir().join(format!("{}.part", small.file()));
    let grow = |length| std::fs::OpenOptions::new().write(true).open(&part).unwrap().set_len(length).unwrap();
    let shows = |text: &str| voice_page()["texts"].as_array().unwrap().iter().any(|t| t.as_str().unwrap().contains(text));
    assert!(shows("Downloading: 0% \u{b7} 0 of 199 MB"), "{}", voice_page());
    grow(small.size / 2);
    voice_page_settles(cx);
    assert!(shows("Downloading: 50% \u{b7} 99 of 199 MB"), "{}", voice_page());
    // Failed.
    grow(small.size + 1);
    wait_until("the download failed", || matches!(state(small), State::Failed(_)));
    voice_page_settles(cx);
    assert!(shows("sent more than expected") && voice_page_has("ids", "st-voice-retry-moonshine-streaming-small"), "{}", voice_page());
    // Ended well.
    let small = hold_voice_download("moonshine-streaming-small", cx);
    voice_command(&view, "voice.download", serde_json::json!({"model": small.id, "choose": true}), cx);
    assert!(shows("Downloading: "), "{}", voice_page());
    put_voice_model(small.id);
    voice_page_settles(cx);
    voice_page_settles(cx);
    assert!(!shows("Downloading: ") && !shows("No speech model") && shows("Moonshine Small") && shows("The model that turns your speech into words."), "{}", voice_page());
}

/// The drop-down's list as drawn: the only box 320 wide.
fn voice_list_box(cx: &mut gpui::VisualTestContext) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.update(|window, _| {
        let scale = window.scale_factor();
        window.painted_quads().into_iter().find(|q| (q.bounds.size.width.0 / scale - 320.0).abs() < 1.0).map(|q| {
            let px = |v: f32| gpui::px(v / scale);
            gpui::Bounds::new(gpui::point(px(q.bounds.origin.x.0), px(q.bounds.origin.y.0)), gpui::size(px(q.bounds.size.width.0), px(q.bounds.size.height.0)))
        })
    })
}

#[test]
fn the_voice_model_drop_down_closes_by_esc_and_a_click_outside_takes_the_keyboard_and_stays_in_the_window() {
    in_own_process("voice_modes_drop_down");
}

#[gpui::test]
fn voice_modes_drop_down(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_modes_drop_down") { return; }
    let (view, cx) = open_voice_settings(cx, "modes", |p| {
        p.voice.enabled = true;
        p.voice.model = Some("whisper-base".into());
    });
    put_voice_model("whisper-base");
    put_voice_model("moonshine-streaming-tiny");
    let settings_open = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == "settings"));

    click_voice_control("st-voice-pick", cx);
    assert!(voice_list_box(cx).is_some());
    cx.simulate_keystrokes("escape");
    voice_page_settles(cx);
    assert!(voice_list_box(cx).is_none() && settings_open(cx), "Esc closes the list, not Settings");

    click_voice_control("st-voice-pick", cx);
    let list = voice_list_box(cx).unwrap();
    // Left of the list, in the page.
    cx.simulate_click(gpui::point(list.left() - gpui::px(20.0), list.center().y), gpui::Modifiers::default());
    voice_page_settles(cx);
    assert!(voice_list_box(cx).is_none() && settings_open(cx), "a click outside closes it");

    // Tab goes from the trigger into the list, Enter chooses (the font list has no arrows either).
    click_voice_control("st-voice-pick", cx);
    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    cx.simulate_event(gpui::KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    voice_page_settles(cx);
    voice_page_settles(cx);
    assert_eq!(chosen_voice_model(&view, cx).as_deref(), Some("moonshine-streaming-tiny"), "the first in the list");
    assert!(voice_list_box(cx).is_none() && settings_open(cx));

    for (width, height) in [(875.0, 700.0), (620.0, 460.0)] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height)));
        voice_page_settles(cx);
        // The row is further down than a small window shows.
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(gpui::px(width / 2.0), gpui::px(height / 2.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-2000.0))),
            ..Default::default()
        });
        voice_page_settles(cx);
        click_voice_control("st-voice-pick", cx);
        voice_page_settles(cx);
        let list = voice_list_box(cx).unwrap();
        assert!(list.left() >= gpui::px(0.0) && list.top() >= gpui::px(0.0) && list.right() <= gpui::px(width) && list.bottom() <= gpui::px(height), "{width}x{height}: {list:?}");
        cx.simulate_keystrokes("escape");
        voice_page_settles(cx);
    }
}

#[test]
fn the_voice_shortcut_row_fits_the_smallest_window() {
    in_own_process("voice_page_small_window");
}

#[gpui::test]
fn voice_page_small_window(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_page_small_window") { return; }
    let (_view, cx) = open_voice_settings(cx, "voice", |p| p.voice.enabled = true);
    cx.simulate_resize(gpui::size(gpui::px(620.0), gpui::px(460.0)));
    voice_page_settles(cx);
    // Found by the pointer, so it is on screen; and its whole width is in the window.
    let edit = voice_control_at("st-voice-edit", cx);
    assert!(edit.x < gpui::px(620.0 - 20.0) && edit.y < gpui::px(460.0), "{edit:?}");
}

#[test]
fn choosing_a_voice_mode_writes_that_key_only_and_a_bad_one_is_toggle() {
    in_own_process("voice_page_mode");
}

#[gpui::test]
fn voice_page_mode(cx: &mut gpui::TestAppContext) {
    use crate::voice::shortcut::Mode;
    use serde_json::json;
    if !running_alone("voice_page_mode") { return; }
    let (_view, cx) = open_voice_settings(cx, "voice", |p| {
        p.zoom = 1.25;
        p.voice.enabled = true;
        p.voice.shortcut = "alt-f8".into();
        p.voice.model = Some("whisper-base".into());
    });
    let read = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(crate::settings::path()).unwrap()).unwrap();
    let mode = |mode: serde_json::Value| {
        let mut all = read();
        all["voice"]["mode"] = mode;
        all
    };
    // Written by hand: unusable, and nothing else is lost by it, nor is the file touched for it.
    for bad in [json!("HOLD"), json!("Auto"), json!(" hold"), json!("hold\n"), json!("push to talk"), json!(1.5), json!(true), json!({"hold": true}), json!([]), json!(null)] {
        let all = mode(bad.clone());
        std::fs::write(crate::settings::path(), all.to_string()).unwrap();
        let voice = crate::settings::load_person().unwrap().voice;
        assert_eq!((voice.mode, voice.enabled, voice.shortcut.as_str(), voice.model.as_deref()), (Mode::Toggle, true, "alt-f8", Some("whisper-base")), "{bad}");
        assert_eq!(read(), all, "{bad}");
    }
    // From an unusable one, and with a key that this version does not know.
    let mut all = mode(json!("HOLD"));
    all["voice"]["later"] = json!({"kept": [1, null]});
    // The page writes 1.0 as 1.
    all["minimum_contrast"] = json!(1);
    std::fs::write(crate::settings::path(), all.to_string()).unwrap();
    voice_page_settles(cx);
    // Unpicked, a choice has no box to be found by: the pointer goes up and down the list.
    let middle = voice_control_at("st-voice-mode-hold", cx);
    let at = |id: &str, cx: &mut gpui::VisualTestContext| {
        (-20..=20)
            .map(|step| gpui::point(middle.x, middle.y + gpui::px(step as f32 * 4.0)))
            .find(|at| {
                crate::mods::set_shared("test.at".into(), json!(null));
                cx.simulate_mouse_move(gpui::point(gpui::px(1.0), gpui::px(1.0)), None, gpui::Modifiers::default());
                cx.simulate_mouse_move(*at, None, gpui::Modifiers::default());
                crate::mods::shared("test.at") == Some(id.into())
            })
            .unwrap_or_else(|| panic!("{id} is not on screen"))
    };
    for (id, now) in [("hold", Mode::Hold), ("auto", Mode::Auto), ("auto", Mode::Auto), ("toggle", Mode::Toggle)] {
        let expected = mode(json!(id));
        let at = at(&format!("st-voice-mode-{id}"), cx);
        cx.simulate_click(at, gpui::Modifiers::default());
        voice_page_settles(cx);
        assert_eq!(read(), expected, "{id}");
        assert_eq!(crate::settings::load_person().unwrap().voice.mode, now);
        cx.update(|_, _| assert_eq!(crate::settings::get().voice.mode, now, "{id} counts at once"));
    }
}
