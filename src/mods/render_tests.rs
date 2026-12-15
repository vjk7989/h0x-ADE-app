//! Shipped JS descriptions and native rendering regressions.
use super::*;
use gpui::TestAppContext;
use gpui_shell::{ShellRuntime, plugin::DescriptionSession, policy::Policy};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};


#[gpui::test]
fn mod_text_selection_stays_in_its_shell_root(cx: &mut TestAppContext) {
    use gpui::*;
    use gpui_base::{SelectableText, TextSelection, TextView, TextViewState};
    use gpui_shell::ShellRoot;

    struct Column {
        texts: Vec<Entity<TextViewState>>,
        label: &'static str,
    }
    impl Render for Column {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().flex_col().size_full().gap(px(20.))
                .children(self.texts.iter().map(|text| TextView::new(text).scrollable(false).selectable(true)))
                .child(SelectableText::new("plain", format!("{} plain text", self.label)).document_order(u64::MAX))
        }
    }
    struct Columns {
        roots: Vec<Entity<ShellRoot>>,
    }
    impl Render for Columns {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().size_full().children(self.roots.iter().map(|root| {
                div().w(px(240.)).h_full().child(root.clone())
            }))
        }
    }
    cx.update(gpui_shell::init);
    let mut texts = Vec::new();
    let (_, cx) = cx.add_window_view(|window, cx| {
        let roots = ["LEFT", "CENTER", "RIGHT"].into_iter().map(|label| {
            let blocks = ["first", "middle", "second"].into_iter().map(|block| {
                cx.new(|cx| TextViewState::markdown(&format!("{label} {block} block"), cx))
            }).collect::<Vec<_>>();
            texts.push(blocks.clone());
            let content = cx.new(|_| Column { texts: blocks, label }).into();
            cx.new(|cx| ShellRoot::new(content, window, cx))
        }).collect();
        Columns { roots }
    });
    cx.run_until_parked();
    let bounds = |column: usize, block: usize, cx: &mut VisualTestContext| {
        texts[column][block].read_with(cx, |text, _| text.bounds())
    };
    let start = bounds(1, 0, cx).origin + point(px(1.), px(10.));
    let inside = bounds(1, 2, cx);
    let neighbor = bounds(2, 2, cx);
    for end in [
        point(inside.right() - px(1.), inside.top() + px(10.)),
        point(neighbor.right() - px(1.), neighbor.top() + px(10.)),
        point(px(900.), px(400.)),
        point(px(-20.), px(400.)),
    ] {
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let copied = cx.update(|window, cx| TextSelection::selected_text(window, cx));
        assert!(copied.contains("CENTER first block"), "{copied:?}");
        assert!(copied.contains("CENTER middle block"), "end {end:?}: {copied:?}");
        assert!(copied.contains("CENTER second block"), "end {end:?}: {copied:?}");
        assert!(!copied.contains("LEFT") && !copied.contains("RIGHT"), "{copied:?}");
        if end.y == px(400.) {
            assert!(copied.contains("CENTER plain text"), "{copied:?}");
        }
        cx.simulate_mouse_move(neighbor.center(), None, Modifiers::default());
        assert_eq!(cx.update(|window, cx| TextSelection::selected_text(window, cx)), copied);
    }
}

struct Staged(PathBuf);
impl Staged {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = PathBuf::from(format!(
            "/var/tmp/h0x-render-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        let staged = Self(path);
        for (folder, files) in [("mods", DEFAULT_MODS), ("frame", FRAME_MODS)] {
            for (name, bytes) in files {
                let path = staged.0.join(folder).join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, bytes).unwrap();
            }
        }
        staged
    }
    fn entries(&self) -> Vec<String> {
        let mut entries = Vec::new();
        for folder in ["mods", "frame"] {
            for entry in std::fs::read_dir(self.0.join(folder)).unwrap() {
                let entry = entry.unwrap();
                assert!(entry.path().join("main.js").is_file(), "missing main.js: {:?}", entry.path());
                entries.push(format!("{folder}/{}", entry.file_name().to_str().unwrap()));
            }
        }
        entries.sort();
        entries
    }
    fn wrapper(&self, entry: &str, setup: &str) -> PathBuf {
        let dir = self.0.clone();
        std::fs::write(dir.join("main.js"), format!(
            "import Real from './{entry}/main.js'; export default class Scenario extends Real {{ init(props, cx) {{ super.init(props, cx); {setup} }} }}"
        )).unwrap();
        dir
    }
}
impl Drop for Staged {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[derive(Default)]
struct Calls {
    unexpected: Vec<String>,
    effects: Vec<(String, Vec<Value>)>,
    shared: BTreeMap<String, Value>,
    /// Scripted `core` answers by the start of the joined arguments; with none, nothing is scripted.
    replies: BTreeMap<String, Value>,
    cores: Vec<Vec<String>>,
    /// `exec` calls (program, then its arguments) while replies are scripted; they answer like `core`.
    execs: Vec<Vec<String>>,
    writes: Vec<(String, String)>,
    /// Paths passed to `removeAppFile`, and the files a script of writes and removes leaves behind.
    removes: Vec<String>,
    files: BTreeMap<String, String>,
    /// Scripted read and write outcomes by "<host function> <path>", taken in order (the last repeats):
    /// None lets the call through, Some(message) rejects it.
    refusals: BTreeMap<String, Vec<Option<String>>>,
    /// With `cas`, a `writeTextFile` whose `expected` is not what `files` holds rejects, as the host's does.
    cas: bool,
    /// Every `writeTextFile` call as (path, text, expected), rejected ones included.
    attempts: Vec<(String, String, Value)>,
}

fn updates(app: &str, core: &str) -> Value {
    json!({
        "app": {"version":"0.1.0", "updates":app != "source", "ready": (app == "ready").then_some("0.1.1")},
        "core": {"version":"0.1.5", "ready":(core == "ready").then_some("0.1.6"), "managed":(core == "managed").then_some("homebrew"), "error":(core == "error").then_some("offline"), "updating":core == "updating"},
        "checked":1700000000, "checks":app != "source", "checking":false
    })
}

fn account_value(accounts: &[(&str, &str, &str)], current: Option<&str>) -> Value {
    let list: Vec<Value> = accounts
        .iter()
        .map(|(uid, provider, name)| json!({"uid":uid,"provider":provider,"name":name,"email":format!("{name}@example.com"),"picture":null}))
        .collect();
    json!({"current": list.iter().find(|a| Some(a["uid"].as_str().unwrap()) == current).cloned(), "accounts": list})
}

fn fixture(populated: bool, props: Value, update: Value) -> BTreeMap<String, Value> {
    let program =
        json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = BTreeMap::from([
        ("props".into(), props),
        ("machines".into(), json!([{ "name": null, "layout": "ready" }])),
        ("spaces".into(), json!([])), ("agents".into(), json!([])), ("terminals".into(), json!([])), ("panes".into(), json!([])), ("tree".into(), Value::Null), ("trees".into(), Value::Null), ("focused".into(), Value::Null),
        ("layout".into(), serde_json::from_str(include_str!("../../defaults/layouts/main.json")).unwrap()),
        ("layouts".into(), json!(crate::window::shipped_layouts())),
        ("theme".into(), serde_json::to_value(&*crate::settings::theme()).unwrap()),
        ("settings".into(), serde_json::to_value(crate::settings::Settings::default()).unwrap()),
        ("themes".into(), json!([{"name":"graphite", "colors": &*crate::settings::theme()}])),  ("fonts".into(), json!(["Monospace", "Sans"])),
        ("updates".into(), update),
        // Signed in by default, so the pairing buttons are live; a test signs out by replacing it.
        ("account".into(), account_value(&[("u1", "google.com", "vijay")], Some("u1"))),
        ("window".into(), json!({"platform":"linux","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true})),
        ("revision".into(), json!(0)),
        ("windowVisible".into(), json!(true)),
        ("placement".into(), Value::Null),
        ("home".into(), json!("/fixture")), ("appHome".into(), json!("/fixture/app")), ("coreConfig".into(), json!("/fixture/.config/h0x-core/config.toml")),
        ("keys".into(), Value::Array(serde_json::from_str::<BTreeMap<String, BTreeMap<String, String>>>(include_str!("../../defaults/keys.json")).unwrap().into_iter().flat_map(|(section, bindings)| bindings.into_iter().map(move |(keys, action)| json!({"section":section,"keys":keys,"action":action}))).collect())),
        ("commands".into(), Value::Array(crate::commands::COMMANDS.iter().map(|c| json!({"name":c.name,"about":c.about,"args":c.args.iter().map(|a| json!({"name":a.name,"required":a.required})).collect::<Vec<_>>()})).collect())),
    ]);
    if populated {
        values.insert("spaces".into(), json!([
            {"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":true,"status":"working","tabs":[{"id":"tab1","index":1,"name":"Build","active":true,"status":"working","panes":1,"zoomed":false,"settled":false,"settled_at":null,"changed_at":1700000000000i64,"working_since":1700000000000i64}]},
            {"id":"s2","index":2,"name":"Remote","folder":"/remote/project","machine":"remote","branch":null,"active":false,"status":"done","tabs":[{"id":"tab2","index":1,"name":"Done","active":true,"status":"done","panes":1,"zoomed":false,"settled":false,"settled_at":null,"changed_at":null,"working_since":null}]}
        ]));
        values.insert("panes".into(), json!([{"pane":"p1","terminal":"t1","tab":"tab1","title":"Build","cwd":"/fixture/project","branch":"main","status":"working","app":"pi","program":program,"focused":true,"zoomed":false}, {"pane":"p2","terminal":"t2","tab":"tab2","title":"Remote task","cwd":"/remote/project","branch":null,"status":"done","app":"pi","program":program,"focused":false,"zoomed":false}]));
        values.insert("terminals".into(), json!([{"address":"t1","name":"Build","title":"Build","argv":["pi"],"parent":null,"labels":{},"state":"running","status":"working","report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}, {"address":"t2","name":"Remote task","title":"Remote task","argv":["pi"],"parent":null,"labels":{},"state":"running","status":"done","report":{"app":"pi"},"program":program,"cwd":"/remote/project"}]));
        values.insert("agents".into(), json!([{"address":"t1","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":"working","app":"pi","program":program,"title":"Build","seq":1,"focused":true}, {"address":"t2","pane":"p2","space":"s2","space_name":"Remote","tab":"tab2","tab_index":1,"tab_name":"Done","status":"done","app":"pi","program":program,"title":"Remote task","seq":2,"focused":false}]));
        values.insert(
            "focused".into(),
            json!({"space":"s1","tab":"tab1","pane":"p1","terminal":"t1","agent":"t1","shown":null,"cwd":"/fixture/project"}),
        );
    }
    values
}

fn module(mut values: BTreeMap<String, Value>, calls: Rc<RefCell<Calls>>) -> HostModule {
    let mut module = HostModule::new("h0x");
    // The agents knownAgents() finds: a test puts them under "knownAgentsList".
    let known_agents = values.remove("knownAgentsList").unwrap_or_else(|| json!([]));
    for (name, value) in values {
        module = module.function(name, move |_| Ok(to_host(&value)));
    }
    module = module.function("feedbackPreview", |a| {
        Ok(to_host(
            &json!({"available":true,"body":{"message":a.string(0)?,"email":a.string(1)?}}),
        ))
    });
    module = module.function("busyVerb", busy_verb_call);
    let shared = calls.clone();
    module = module.function("shared", move |a| {
        Ok(shared.borrow().shared.get(a.string(0)?).map(to_host).unwrap_or(HostValue::Null))
    });
    let shared = calls.clone();
    module = module.function("setShared", move |a| {
        shared.borrow_mut().shared.insert(a.string(0)?.into(), from_host(a.value(1)?));
        Ok(HostValue::Null)
    });
    for name in ["run", "playSound", "setAgentOrder", "openOverlay", "closeOverlay", "notify", "presentUpdateNotes", "openLink", "copyText", "accountSwitch", "accountSignOut", "accountRemove", "accountCancelSignIn", "installOpenCode", "openFile"] {
        let calls = calls.clone();
        module = module.function(name, move |a| {
            if name == "run" {
                let command = a.string(0)?;
                let command = crate::commands::find(command).unwrap_or_else(|| panic!("unknown shipped mod command {command}"));
                let args = a.get(1).map(from_host).unwrap_or(Value::Null);
                crate::commands::validate_args(command, &args).unwrap();
            }
            calls
                .borrow_mut()
                .effects
                .push((name.into(), (0..2).filter_map(|i| a.get(i).map(from_host)).collect()));
            // Never opens anything: answers as the real one would.
            Ok(if name == "openLink" && !a.string(0).is_ok_and(allowed_link) {
                "that link is not allowed".into()
            } else if name == "openOverlay" || name == "notify" {
                "fixture-overlay".into()
            } else {
                HostValue::Null
            })
        });
    }
    for name in ["feedbackPasteImage", "feedbackClearImages", "feedbackAttachImages"] {
        module = module.function(name, |_| Ok(HostValue::Null));
    }
    module = module.async_function("feedbackPickImages", |_| Ok(async { Ok(HostValue::Array(vec![])) }));
    module = module.async_function("knownAgents", move |_| {
        let agents = to_host(&known_agents);
        Ok(async move { Ok(agents) })
    });
    module = module.async_function("pickFolder", |_| Ok(async { Ok(HostValue::Null) }));
    let signing_in = calls.clone();
    module = module.async_function("accountSignIn", move |_| {
        signing_in.borrow_mut().effects.push(("accountSignIn".into(), Vec::new()));
        Ok(async { Ok(HostValue::Null) })
    });
    for name in ["nextCommand", "watchFolder"] {
        module = module.async_function(name, |_| Ok(std::future::pending::<gpui_shell::HostResult>()));
    }
    for name in ["exec", "core", "readTextFile", "writeTextFile", "removeAppFile", "sendFeedback"] {
        let calls = calls.clone();
        module = module.async_function(name, move |a| {
            let first = a.get(0).map(from_host).unwrap_or(Value::Null);
            if let Some(message) = refused(&calls, name, &first, a.get(1).map(from_host), a.get(2).map(from_host)) {
                return Ok(std::future::ready(Err(HostError::new(message))));
            }
            let scripted = scripted(&calls, name, &first, a.get(1).map(from_host));
            let reply = match name {
                _ if scripted.is_some() => scripted,
                "readTextFile" if first == "/fixture/app/settings.json" || first == "/fixture/app/programs.json" || first == "/fixture/.ssh/config" || first == "/fixture/.config/h0x-core/config.toml" => Some(Value::Null),
                // Profile's activity graph: no record yet.
                "readTextFile" if first == "/fixture/app/usage/activity.json" => Some(Value::Null),
                // The to-do panel's first run: no lists yet, so it creates the index and its first list.
                "readTextFile" if first == "/fixture/app/todo/lists.md" || first == "/fixture/app/todo/tasks.md" => Some(Value::Null),
                "writeTextFile" if first == "/fixture/app/todo/lists.md" || first == "/fixture/app/todo/tasks.md" => Some(Value::Null),
                "readTextFile" => first
                    .as_str()
                    .and_then(|p| p.strip_prefix("/fixture/app/layouts/"))
                    .and_then(|p| p.strip_suffix(".json"))
                    .filter(|n| crate::window::shipped_layouts().contains(n))
                    .map(|_| json!("{}")),
                // Profile's Tokens card reads the Token Saver's total: nothing saved, unless a test scripts it.
                "core" if first == json!(["gate", "stats", "--json"]) => Some(json!({"code":0,"stdout":"{\"tokens_saved\":0,\"outputs\":0}","stderr":""})),
                "core" if first == json!(["machine", "ls", "--json"]) => {
                    Some(json!({"code":0,"stdout":"{\"machines\":[{\"name\":\"remote\",\"state\":\"online\"}]}","stderr":""}))
                }
                "core" if first == json!(["machine", "add", "host", "--json"]) => {
                    Some(json!({"code":1,"stdout":"{\"error\":{\"kind\":\"host_key\",\"message\":\"unknown host key\"}}","stderr":""}))
                }
                // The sessions panel lists the shown space's folder.
                "core" if first.as_array().and_then(|a| a.first()).and_then(Value::as_str) == Some("session") => {
                    Some(json!({"code":0,"stdout":"{\"sessions\":[]}","stderr":""}))
                }
                // The worktree dialog lists the repo of the folder it opens on: here, a folder outside git.
                "core" if first.as_array().map(|a| a.iter().take(2).map(|v| v.as_str()).collect::<Vec<_>>()) == Some(vec![Some("worktree"), Some("list")]) => {
                    Some(json!({"code":1,"stdout":"","stderr":"{\"error\":{\"kind\":\"not_git\",\"message\":\"fixture: not a git repository\"}}"}))
                }
                // The files panel lists a folder with sh: kind and name pairs.
                "exec" if first == "sh" && a.get(1).map(from_host).and_then(|v| v.get(2).cloned()) == Some(json!("files")) => {
                    Some(json!({"code":0,"stdout":"d\u{0}src\u{0}f\u{0}README.md\u{0}","stderr":""}))
                }
                "exec"
                    if first == "git"
                        && [
                            json!(["rev-parse", "--show-toplevel"]),
                            json!(["rev-parse", "--path-format=absolute", "--git-common-dir"]),
                            json!(["status", "--porcelain=v2", "--branch"]),
                            json!(["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch"]),
                            json!(["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"]),
                            json!(["rev-parse", "--abbrev-ref", "HEAD"]),
                        ]
                        .contains(&a.get(1).map(from_host).unwrap_or(Value::Null)) =>
                {
                    Some(json!({"code":128,"stdout":"","stderr":"fixture: not a git repository"}))
                }
                _ => None,
            };
            let result = if let Some(reply) = reply {
                Ok(to_host(&reply))
            } else {
                let message = format!("unexpected {name}: {first}, {:?}", a.get(1));
                calls.borrow_mut().unexpected.push(message.clone());
                Err(HostError::new(message))
            };
            Ok(std::future::ready(result))
        });
    }
    module.declarations(DECLARATIONS)
}

#[gpui::test]
fn mod_copies_share_code_without_sharing_props_state_or_lifetime(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { props, mark, next } from 'copy';
const evaluation = mark();
const row = globalThis.__template(value => div().child(value));
export default class Panel extends View {
  init(_, cx) {
    if (props() === 'bad') throw Error('bad props');
    this.count = 0;
    this.count++;
    this.async = 'waiting';
    cx.spawn(async cx => { await next(); this.async = props(); cx.notify(); });
  }
  render() { return row(props() + ':' + this.count + ':' + evaluation + ':' + this.async); }
}
"#).unwrap();
    let marks = Rc::new(Cell::new(0));
    let policy = |name: &'static str| {
        let marks = marks.clone();
        Policy::new().with_host_module(HostModule::new("copy")
            .function("props", move |_| Ok(name.into()))
            .function("mark", move |_| { marks.set(marks.get() + 1); Ok((marks.get() as f64).into()) })
            .async_function("next", |_| Ok(std::future::ready(Ok(HostValue::Null))))
        ).unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let (first, mut second) = window.update(cx, |_, window, cx| {
        let mut first = DescriptionSession::load(runtime.clone(), &root, policy("A"), window, cx).unwrap();
        let mut second = DescriptionSession::load(runtime.clone(), &root, policy("B"), window, cx).unwrap();
        assert!(first.describe(window, cx).unwrap().contains("A:1:1"));
        assert!(second.describe(window, cx).unwrap().contains("B:1:1"));
        assert!(DescriptionSession::load(runtime.clone(), &root, policy("bad"), window, cx).is_err());
        (first, second)
    }).unwrap();
    cx.run_until_parked();
    drop(first);
    cx.run_until_parked();
    window.update(cx, |_, window, cx| {
        let tree = second.describe(window, cx).unwrap();
        assert!(tree.contains("B:1:1:B"), "{tree}");
    }).unwrap();
    drop(second);
    cx.run_until_parked();
    window.update(cx, |_, window, cx| {
        let mut reopened = DescriptionSession::load(runtime.clone(), &root, policy("C"), window, cx).unwrap();
        assert!(reopened.describe(window, cx).unwrap().contains("C:1:1"));
    }).unwrap();
    assert_eq!(marks.get(), 1, "reopening and failed init must reuse evaluated code");
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn mod_code_revisions_share_successes_and_failures_without_poisoning_old_copies(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { version } from './part.js';
export default class Panel extends View { render() { return div().child('version:' + version); } }
"#).unwrap();
    std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); export const version = 1;").unwrap();
    let marks = Rc::new(Cell::new(0));
    let policy = || {
        let marks = marks.clone();
        Policy::new().with_host_module(HostModule::new("copy").function("mark", move |_| {
            marks.set(marks.get() + 1); Ok(HostValue::Null)
        })).unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut old = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
        for version in [2, 3] {
            std::fs::write(root.join("part.js"), format!("import {{ mark }} from 'copy'; mark(); export const version = {version};{}", " ".repeat(version))).unwrap();
            for _ in 0..20 {
                let mut new = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
                assert!(new.describe(window, cx).unwrap().contains(&format!("version:{version}")));
            }
        }
        assert_eq!(marks.get(), 3);
        std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); throw Error('broken save'); export const version = 4;").unwrap();
        for _ in 0..20 {
            assert!(DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).is_err());
        }
        assert_eq!(marks.get(), 4, "a failed revision evaluates once, not on every open");
        assert!(old.describe(window, cx).unwrap().contains("version:1"));
        std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); export const version = 5;").unwrap();
        let mut fixed = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
        assert!(fixed.describe(window, cx).unwrap().contains("version:5"));
        assert_eq!(marks.get(), 5);
        assert!(DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).is_err(),
            "an ungranted host module must not reuse another policy's linked class");
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn mod_host_imports_keep_sync_async_and_missing_export_surfaces_distinct(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { value } from 'copy';
export default class Panel extends View {
  init() { this.kind = typeof value(); }
  render() { return div().child('kind:' + this.kind); }
}
"#).unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let sync = HostModule::new("copy").function("value", |_| Ok(HostValue::Number(1.0)));
        let mut a = DescriptionSession::load(runtime.clone(), &root, Policy::new().with_host_module(sync).unwrap(), window, cx).unwrap();
        assert!(a.describe(window, cx).unwrap().contains("kind:number"));
        let asynchronous = HostModule::new("copy").async_function("value", |_| Ok(std::future::ready(Ok(HostValue::Null))));
        let mut b = DescriptionSession::load(runtime.clone(), &root, Policy::new().with_host_module(asynchronous).unwrap(), window, cx).unwrap();
        assert!(b.describe(window, cx).unwrap().contains("kind:object"));
        let missing = HostModule::new("copy").function("other", |_| Ok(HostValue::Null));
        assert!(DescriptionSession::load(runtime.clone(), &root, Policy::new().with_host_module(missing).unwrap(), window, cx).is_err());
        assert!(a.describe(window, cx).unwrap().contains("kind:number"));
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: the shared code of one mod is never another mod's. Each root keeps its own module
// state, and a file imported by one mod can't be reached by the other's cache entry.
#[gpui::test]
fn different_mods_never_share_module_state_and_a_copy_of_each_shares_its_own(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let source = r#"
import { View, div } from 'gpui-kit';
import { mark } from 'copy';
import { tag } from './part.js';
const evaluation = mark();
export default class Panel extends View {
  render() { return div().child(tag + ':' + evaluation); }
}
"#;
    let roots = ["one", "two"].map(|name| {
        let root = staged.0.join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.js"), source).unwrap();
        std::fs::write(root.join("part.js"), format!("export const tag = '{name}';")).unwrap();
        root
    });
    let marks = Rc::new(Cell::new(0));
    let policy = || {
        let marks = marks.clone();
        Policy::new().with_host_module(HostModule::new("copy").function("mark", move |_| {
            marks.set(marks.get() + 1);
            Ok((marks.get() as f64).into())
        })).unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut sessions = Vec::new();
        for _ in 0..3 {
            for root in &roots {
                sessions.push(DescriptionSession::load(runtime.clone(), root, policy(), window, cx).unwrap());
            }
        }
        // Six copies of two mods evaluate the code twice: once per mod.
        assert_eq!(marks.get(), 2, "copies of one mod share its evaluated code; two mods do not");
        for (index, session) in sessions.iter_mut().enumerate() {
            let tree = session.describe(window, cx).unwrap();
            let (tag, evaluation) = if index % 2 == 0 { ("one", 1) } else { ("two", 2) };
            assert!(tree.contains(&format!("{tag}:{evaluation}")), "{index}: {tree}");
        }
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: the editor helpers at a mod's root are never code (the consent hash leaves the generated
// ones out), and sharing evaluated code between copies must not open that door again.
#[gpui::test]
fn a_mod_still_cannot_import_the_editor_helpers_after_code_sharing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("helpers");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("part.js"), "export const value = 1;").unwrap();
    std::fs::write(root.join("gpui-kit.d.ts"), "export const value = 2;").unwrap();
    let entry = |imported: &str| format!("import {{ View, div }} from 'gpui-kit'; import {{ value }} from '{imported}'; export default class Panel extends View {{ render() {{ return div().child('v' + value); }} }}");
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        std::fs::write(root.join("main.js"), entry("./part.js")).unwrap();
        for _ in 0..2 {
            let mut ok = DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).unwrap();
            assert!(ok.describe(window, cx).unwrap().contains("v1"));
        }
        for imported in ["./gpui-kit.d.ts", "./GPUI-KIT.D.TS"] {
            std::fs::write(root.join("main.js"), entry(imported)).unwrap();
            for _ in 0..2 {
                assert!(DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).is_err(), "{imported}");
            }
        }
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx (FX-A2): the stubs that name the replacement for a timer or `require` still stand on
// the new engine, at module scope and in init: the stdlib now carries LLRT's timers, and a real
// setTimeout installed first would silently replace them.
#[gpui::test]
fn timers_and_require_still_refuse_a_mod_and_name_the_replacement(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("timers");
    std::fs::create_dir_all(&root).unwrap();
    let body = "import { View, div } from 'gpui-kit'; export default class Panel extends View { init() { let hint = 'none'; try { setTimeout(() => {}, 0); } catch (error) { hint = error.message; } this.hint = hint; } render() { return div().child('hint:' + this.hint); } }";
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        for (call, hint) in [
            ("setTimeout(() => {}, 0)", "cx.timer.after"),
            ("setInterval(() => {}, 0)", "cx.timer.every"),
            ("clearTimeout(1)", "cx.timer.after"),
            ("clearInterval(1)", "cx.timer.every"),
            ("require('fs')", "this runtime uses ES modules"),
        ] {
            std::fs::write(root.join("main.js"), format!("{call};\n{body}")).unwrap();
            let error = DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx)
                .err()
                .map(|error| format!("{error:#}"))
                .unwrap_or_else(|| panic!("{call} at module scope must stop the mod"));
            assert!(error.contains("is not available in the shell") && error.contains(hint), "{call}: {error}");
        }
        std::fs::write(root.join("main.js"), body).unwrap();
        let mut session = DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).unwrap();
        let tree = session.describe(window, cx).unwrap();
        assert!(tree.contains("hint:`setTimeout` is not available in the shell: use cx.timer.after"), "{tree}");
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx (FX-A2): the quickjs-jit bump moved the stdlib onto vendored LLRT crates (timers, events,
// streams, abort, ...). A mod still imports only the runtime's own modules: none of those crates,
// nor the engine's std/os/bjson modules, nor a node: alias, became importable. A new reserved
// module is a new host capability and has to change this list on purpose.
#[gpui::test]
fn a_mod_imports_only_the_runtime_s_own_modules_after_the_engine_bump(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    assert_eq!(
        gpui_shell::RESERVED_SPECIFIERS,
        &[
            "gpui-kit", "gpui", "gpui-base", "gpui-component", "gpui-shell", "gpui-fps", "buffer", "console", "crypto",
            "fs/promises", "net", "os", "path", "process", "url", "websocket", "zlib",
        ][..]
    );
    let staged = Staged::new();
    let root = staged.0.join("imports");
    std::fs::create_dir_all(&root).unwrap();
    let entry = |name: &str| format!("import * as imported from '{name}'; import {{ View, div }} from 'gpui-kit'; export default class Panel extends View {{ render() {{ return div().child('exports:' + Object.keys(imported).length); }} }}");
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        for name in ["buffer", "console", "crypto", "fs/promises", "net", "os", "path", "process", "url", "websocket", "zlib"] {
            std::fs::write(root.join("main.js"), entry(name)).unwrap();
            let mut session = DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx)
                .unwrap_or_else(|error| panic!("{name}: {error:#}"));
            assert!(session.describe(window, cx).unwrap().contains("exports:"), "{name}");
        }
        for name in [
            "qjs:std", "qjs:os", "qjs:bjson", "std", "bjson", "timers", "node:timers", "events", "node:events", "stream/web",
            "stream", "abort", "async_hooks", "exceptions", "child_process", "node:child_process", "fs", "node:fs",
            "node:crypto", "http", "https", "dns", "tls", "dgram", "llrt:timers", "llrt:fs", "test",
        ] {
            std::fs::write(root.join("main.js"), entry(name)).unwrap();
            assert!(DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).is_err(), "{name} must not resolve");
        }
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx (FX-A2): every kind of byte view a mod can hand to the host, built fresh on each call.
// `ran` turns true if the host ever ran script while reading one (a getter or a proxy trap).
const BYTE_VIEWS: &str = r#"
function views() {
  const ran = { value: false };
  const detached = new Uint8Array([1, 2, 3]);
  detached.buffer.transfer();
  const shrinking = new ArrayBuffer(4, { maxByteLength: 8 });
  const outOfBounds = new Uint8Array(shrinking, 2, 2);
  shrinking.resize(1);
  const growing = new ArrayBuffer(2, { maxByteLength: 8 });
  const grown = new Uint8Array(growing);
  grown.set([1, 2]);
  growing.resize(5);
  grown[4] = 5;
  const halving = new ArrayBuffer(4, { maxByteLength: 8 });
  const shrunk = new Uint8Array(halving);
  shrunk.set([1, 2, 3, 4]);
  halving.resize(2);
  const shared = new Uint8Array(new SharedArrayBuffer(3));
  shared.set([4, 5, 6]);
  const trapped = new Uint8Array([7, 8, 9]);
  const trappedBuffer = trapped.buffer;
  for (const key of ['buffer', 'length', 'byteLength', 'byteOffset']) {
    Object.defineProperty(trapped, key, { get() { ran.value = true; trappedBuffer.transfer(); return 0; } });
  }
  const proxied = new Proxy(new Uint8Array([1]), {
    get() { ran.value = true; },
    getPrototypeOf() { ran.value = true; return null; },
  });
  return { ran, list: [
    ['detached', detached],
    ['outOfBounds', outOfBounds],
    ['grown', grown],
    ['shrunk', shrunk],
    ['offset', new Uint8Array(new Uint8Array([9, 8, 7, 6]).buffer, 1, 2)],
    ['shared', shared],
    ['empty', new Uint8Array(0)],
    ['buffer', Buffer.from('hi')],
    ['trapped', trapped],
    ['proxied', proxied],
    ['signed', new Int8Array([1])],
    ['plain', new ArrayBuffer(1)],
  ] };
}
"#;
/// The views of [`BYTE_VIEWS`] the host must copy, in order, with the bytes each holds at the call.
const COPIED_VIEWS: [(&str, &[u8]); 7] = [
    ("grown", &[1, 2, 0, 0, 5]),
    ("shrunk", &[1, 2]),
    ("offset", &[8, 7]),
    ("shared", &[4, 5, 6]),
    ("empty", &[]),
    ("buffer", b"hi"),
    ("trapped", &[7, 8, 9]),
];
/// Views over a detached buffer, or out of bounds of a shrunk one: no bytes to borrow.
const DETACHED_VIEWS: [&str; 2] = ["detached", "outOfBounds"];
/// Not a Uint8Array at all, whatever a proxy claims.
const FOREIGN_VIEWS: [&str; 3] = ["proxied", "signed", "plain"];

// HyperOx (FX-A2): `TypedArray::as_bytes` is unsafe on the new engine, because the slice dies the
// moment script runs. fs.writeFile reads a view's internal slots without running script (getters
// and proxy traps never fire), copies exactly the bytes in bounds at the call (a resized, offset or
// shared view), and refuses a detached or out-of-bounds view before it touches the disk.
#[gpui::test]
fn fs_write_file_copies_the_live_bytes_of_any_view_and_refuses_a_detached_one(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("writer");
    let out = staged.0.join("out");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { Buffer } from 'buffer';
import { writeFile } from 'fs/promises';
__VIEWS__
export default class Panel extends View {
  init(_, cx) {
    this.log = [];
    cx.spawn(async cx => {
      const { ran, list } = views();
      for (const [name, view] of list) {
        try { writeFile(__DIR__ + '/' + name + '.bin', view); this.log.push(name + ':queued'); }
        catch (error) { this.log.push(name + ':' + error.message); }
      }
      this.log.push('ran:' + ran.value);
      cx.notify();
    });
  }
  render() { return div().child(this.log.join(' | ')); }
}
"#.replace("__VIEWS__", BYTE_VIEWS).replace("__DIR__", &serde_json::to_string(&out.to_string_lossy()).unwrap())).unwrap();
    let policy = Policy::new().with_capabilities(Capabilities::new().write_roots([out.clone()]));
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(runtime.clone(), &root, policy, window, cx).unwrap();
        session.describe(window, cx).unwrap();
        session
    }).unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx).unwrap()).unwrap();
    assert!(tree.contains("ran:false"), "{tree}");
    for (name, bytes) in COPIED_VIEWS {
        assert!(tree.contains(&format!("{name}:queued")), "{name}: {tree}");
        assert_eq!(std::fs::read(out.join(format!("{name}.bin"))).unwrap(), bytes, "{name}");
    }
    for name in DETACHED_VIEWS {
        assert!(tree.contains(&format!("{name}:fs.writeFile(path, contents) received a detached Uint8Array")), "{name}: {tree}");
        assert!(!out.join(format!("{name}.bin")).exists(), "{name}");
    }
    for name in FOREIGN_VIEWS {
        assert!(tree.contains(&format!("{name}:fs.writeFile(path, contents) expects a string or Uint8Array")), "{name}: {tree}");
        assert!(!out.join(format!("{name}.bin")).exists(), "{name}");
    }
    drop(session);
    cx.run_until_parked();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx (FX-A2): fetch's body goes through the same unsafe borrow. It is read last, after the
// method and headers, so script a getter runs before it (here: a headers getter that detaches the
// body) is seen as a detached body, never as freed bytes. No network: with no grant, a body that was
// read whole reaches the authorization refusal, and one that was not is refused before it.
#[gpui::test]
fn fetch_reads_a_body_view_without_running_script_and_refuses_a_detached_one(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("fetcher");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { Buffer } from 'buffer';
__VIEWS__
export default class Panel extends View {
  init() {
    this.log = [];
    const { ran, list } = views();
    const send = (name, options) => {
      try { fetch('http://127.0.0.1:9/', options); this.log.push(name + ':sent'); }
      catch (error) { this.log.push(name + ':' + error.message); }
    };
    for (const [name, view] of list) send(name, { method: 'POST', body: view });
    this.log.push('ran:' + ran.value);
    const victim = new Uint8Array([1, 2, 3]);
    send('reordered', { method: 'POST', get headers() { victim.buffer.transfer(); return {}; }, body: victim });
  }
  render() { return div().child(this.log.join(' | ')); }
}
"#.replace("__VIEWS__", BYTE_VIEWS)).unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).unwrap();
        let tree = session.describe(window, cx).unwrap();
        assert!(tree.contains("ran:false"), "{tree}");
        for (name, _) in COPIED_VIEWS {
            assert!(tree.contains(&format!("{name}:HTTP request POST http://127.0.0.1:9/ is not granted")), "{name}: {tree}");
        }
        for name in DETACHED_VIEWS.into_iter().chain(["reordered"]) {
            assert!(tree.contains(&format!("{name}:fetch(url, options).body received a detached Uint8Array")), "{name}: {tree}");
        }
        for name in FOREIGN_VIEWS {
            assert!(tree.contains(&format!("{name}:fetch(url, options).body expects a string or Uint8Array")), "{name}: {tree}");
        }
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx (FX-A2): WebSocket.write goes through the same unsafe borrow. Against a real loopback
// server, each view the host may copy arrives as one binary frame holding exactly its bytes at the
// call; a detached, out-of-bounds or foreign view is refused at the call and sends nothing.
#[gpui::test]
fn websocket_write_sends_the_live_bytes_of_any_view_and_refuses_a_detached_one(cx: &mut TestAppContext) {
    use base64::Engine as _;
    use std::io::{Read as _, Write as _};
    // The handshake's accept key is SHA-1 (RFC 6455 section 4.2.2); the app has no SHA-1 crate.
    fn sha1(data: &[u8]) -> [u8; 20] {
        let mut state: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
        let mut message = data.to_vec();
        message.push(0x80);
        while message.len() % 64 != 56 {
            message.push(0);
        }
        message.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
        for block in message.chunks(64) {
            let mut words = [0u32; 80];
            for i in 0..16 {
                words[i] = u32::from_be_bytes(block[4 * i..4 * i + 4].try_into().unwrap());
            }
            for i in 16..80 {
                words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
            }
            let [mut a, mut b, mut c, mut d, mut e] = state;
            for (i, word) in words.iter().enumerate() {
                let (f, k) = match i {
                    0..=19 => ((b & c) | (!b & d), 0x5A827999),
                    20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                    40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                    _ => (b ^ c ^ d, 0xCA62C1D6),
                };
                let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
                e = d;
                d = c;
                c = b.rotate_left(30);
                b = a;
                a = next;
            }
            for (word, add) in state.iter_mut().zip([a, b, c, d, e]) {
                *word = word.wrapping_add(add);
            }
        }
        let mut digest = [0u8; 20];
        for (i, word) in state.iter().enumerate() {
            digest[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
        }
        digest
    }
    let accept = |key: &str| base64::engine::general_purpose::STANDARD.encode(sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
    assert_eq!(accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", "RFC 6455's own example");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (frames, received) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        let request = String::from_utf8(request).unwrap();
        let key = request
            .lines()
            .find_map(|line| line.split_once(':').filter(|(name, _)| name.trim().eq_ignore_ascii_case("sec-websocket-key")).map(|(_, key)| key.trim().to_owned()))
            .unwrap();
        let reply = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept(&key));
        stream.write_all(reply.as_bytes()).unwrap();
        loop {
            let mut head = [0u8; 2];
            if stream.read_exact(&mut head).is_err() {
                break;
            }
            let mut length = (head[1] & 0x7f) as usize;
            if length == 126 {
                let mut extended = [0u8; 2];
                stream.read_exact(&mut extended).unwrap();
                length = u16::from_be_bytes(extended) as usize;
            } else if length == 127 {
                let mut extended = [0u8; 8];
                stream.read_exact(&mut extended).unwrap();
                length = u64::from_be_bytes(extended) as usize;
            }
            let mut mask = [0u8; 4];
            if head[1] & 0x80 != 0 {
                stream.read_exact(&mut mask).unwrap();
            }
            let mut payload = vec![0u8; length];
            stream.read_exact(&mut payload).unwrap();
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
            // Only binary frames; a close (0x8) ends the conversation.
            match head[0] & 0x0f {
                0x2 => {
                    if frames.send(payload).is_err() {
                        break;
                    }
                }
                0x8 => break,
                _ => {}
            }
        }
    });

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("socket");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { Buffer } from 'buffer';
import { WebSocket } from 'websocket';
__VIEWS__
export default class Panel extends View {
  init(_, cx) {
    this.log = [];
    cx.spawn(async cx => {
      try {
        const socket = await WebSocket.connect('__URL__');
        const { ran, list } = views();
        for (const [name, view] of list) {
          try { socket.write(view); this.log.push(name + ':sent'); }
          catch (error) { this.log.push(name + ':' + error.message); }
        }
        this.log.push('ran:' + ran.value);
      } catch (error) {
        this.log.push('failed:' + error.message);
      }
      cx.notify();
    });
  }
  render() { return div().child(this.log.join(' | ')); }
}
"#.replace("__VIEWS__", BYTE_VIEWS).replace("__URL__", &format!("ws://127.0.0.1:{port}/"))).unwrap();
    let policy = Policy::new().with_capabilities(Capabilities::new().network_hosts(["127.0.0.1".to_owned()]));
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(runtime.clone(), &root, policy, window, cx).unwrap();
        session.describe(window, cx).unwrap();
        session
    }).unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx).unwrap()).unwrap();
    assert!(tree.contains("ran:false"), "{tree}");
    for (name, _) in COPIED_VIEWS {
        assert!(tree.contains(&format!("{name}:sent")), "{name}: {tree}");
    }
    for name in DETACHED_VIEWS {
        assert!(tree.contains(&format!("{name}:WebSocket.write(data) received a detached Uint8Array")), "{name}: {tree}");
    }
    for name in FOREIGN_VIEWS {
        assert!(tree.contains(&format!("{name}:WebSocket.write(data) expects a string or Uint8Array")), "{name}: {tree}");
    }
    for (name, bytes) in COPIED_VIEWS {
        let frame = received.recv_timeout(std::time::Duration::from_secs(10)).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(frame, bytes, "{name}");
    }
    drop(session);
    cx.run_until_parked();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx (FX-A2, GHSA-52gx-967m-hxp3): before quickjs-ng 0.16, ArrayBuffer.prototype.transfer
// handed bytes the host allocated (fs.readFile's) to the engine's own realloc: a crash for an empty
// file, a use-after-free otherwise. Now every transfer of host bytes grows, shrinks, empties or
// freezes them safely, zero-fills what it adds, and leaves the old view detached and refused.
#[gpui::test]
fn transferring_the_bytes_of_a_read_file_never_crashes_and_detaches_the_old_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("transfer");
    let data = staged.0.join("data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("empty.bin"), b"").unwrap();
    std::fs::write(data.join("abc.bin"), b"abc").unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { readFile, writeFile } from 'fs/promises';
const dir = __DIR__;
const bytes = buffer => Array.from(new Uint8Array(buffer)).join(',');
export default class Panel extends View {
  init(_, cx) {
    this.log = [];
    cx.spawn(async cx => {
      try {
        const empty = await readFile(dir + '/empty.bin');
        const grown = empty.buffer.transfer(64);
        this.log.push('grown:' + grown.byteLength + ':' + new Uint8Array(grown).every(byte => byte === 0) + ':' + empty.byteLength);
        try { writeFile(dir + '/detached.bin', empty); this.log.push('detached:queued'); }
        catch (error) { this.log.push('detached:' + error.message); }
        this.log.push('shrunk:' + bytes((await readFile(dir + '/abc.bin')).buffer.transfer(1)));
        this.log.push('fixed:' + bytes((await readFile(dir + '/abc.bin')).buffer.transferToFixedLength(2)));
        this.log.push('zero:' + (await readFile(dir + '/abc.bin')).buffer.transfer(0).byteLength);
        await writeFile(dir + '/grown.bin', new Uint8Array((await readFile(dir + '/abc.bin')).buffer.transfer(8)));
        const frozen = (await readFile(dir + '/abc.bin')).buffer.transferToImmutable();
        await writeFile(dir + '/frozen.bin', new Uint8Array(frozen));
        try { frozen.transfer(1); this.log.push('refrozen:moved'); }
        catch (error) { this.log.push('refrozen:' + error.name); }
        this.log.push('done');
      } catch (error) {
        this.log.push('failed:' + error.message);
      }
      cx.notify();
    });
  }
  render() { return div().child(this.log.join(' | ')); }
}
"#.replace("__DIR__", &serde_json::to_string(&data.to_string_lossy()).unwrap())).unwrap();
    let policy = Policy::new().with_capabilities(Capabilities::new().read_roots([data.clone()]).write_roots([data.clone()]));
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(runtime.clone(), &root, policy, window, cx).unwrap();
        session.describe(window, cx).unwrap();
        session
    }).unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx).unwrap()).unwrap();
    for expected in [
        "grown:64:true:0",
        "detached:fs.writeFile(path, contents) received a detached Uint8Array",
        "shrunk:97",
        "fixed:97,98",
        "zero:0",
        "refrozen:TypeError",
        "done",
    ] {
        assert!(tree.contains(expected), "{expected}: {tree}");
    }
    assert!(!data.join("detached.bin").exists());
    assert_eq!(std::fs::read(data.join("grown.bin")).unwrap(), b"abc\0\0\0\0\0");
    assert_eq!(std::fs::read(data.join("frozen.bin")).unwrap(), b"abc");
    drop(session);
    cx.run_until_parked();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx (FX-A2, GHSA-rxpx-wj25-jhqq): quickjs-ng 0.16 fixed a write past the RegExp bytecode
// buffer when growing it fails. A mod that compiles alternations with its heap at the limit gets
// an out-of-memory error, not a corrupt engine. The shell keeps such a failure out of the code
// cache by its text (an InternalError `out of memory`), so the same unchanged code loads again
// once memory is back; a reworded engine message would cache the failure for good.
#[gpui::test]
fn a_mod_that_runs_out_of_memory_compiling_regexps_fails_cleanly_and_loads_again(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("hog");
    std::fs::create_dir_all(&root).unwrap();
    // Indexed loops only: an iterator allocates, and each step near the limit must be in a try.
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { hog } from 'copy';
const sizes = [1 << 24, 1 << 20, 1 << 16, 1 << 12, 1 << 8, 1 << 6];
const patterns = Array.from({ length: 32 }, (_, n) => '(?:' + Array.from({ length: n + 2 }, (_, i) => 'a' + i).join('|') + ')+$');
function exhaust() {
  const held = [];
  let failure = null;
  for (let s = 0; s < sizes.length; s++) {
    try { for (;;) held.push(new ArrayBuffer(sizes[s])); } catch (error) { failure = failure || error; }
    for (let p = 0; p < patterns.length; p++) {
      try { new RegExp(patterns[p], 'u'); } catch (error) { failure = failure || error; }
    }
  }
  return failure;
}
if (hog()) {
  let failure = null;
  try { failure = exhaust(); } catch (error) { failure = failure || error; }
  throw failure;
}
export default class Panel extends View { render() { return div().child('loaded'); } }
"#).unwrap();
    let policy = |hog: bool| Policy::new().with_host_module(HostModule::new("copy").function("hog", move |_| Ok(HostValue::Bool(hog)))).unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let error = DescriptionSession::load(runtime.clone(), &root, policy(true), window, cx)
            .err()
            .map(|error| format!("{error:#}"))
            .expect("a mod that exhausts its heap must not load");
        assert!(error.contains("out of memory"), "{error}");
        let mut loaded = DescriptionSession::load(runtime.clone(), &root, policy(false), window, cx)
            .unwrap_or_else(|error| panic!("the out-of-memory failure was cached: {error:#}"));
        let tree = loaded.describe(window, cx).unwrap();
        assert!(tree.contains("loaded"), "{tree}");
        assert_eq!(runtime.code_cache_counts().0, 1, "one version: the failure was not kept");
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: shared code is keyed by content, like the consent hash (ADR-048). With every watcher
// event lost, an edit that keeps the size and modified time, anywhere the code imports (the entry,
// a helper, a file deeper than the watcher's scan, a file replaced by a link), asks again and never
// reuses the old code; a missing import that appears later is picked up without an event.
#[gpui::test]
fn same_size_edits_anywhere_in_the_import_graph_ask_again_and_never_reuse_stale_code(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("graph");
    let nested = ["d"; 12].join("/");
    let deep = format!("lib/{nested}/deep.js");
    std::fs::create_dir_all(root.join(&deep).parent().unwrap()).unwrap();
    let source = |file: &str, version: char| match file {
        "main.js" => format!("import {{ View, div }} from 'gpui-kit'; import {{ mark }} from 'copy'; import {{ helper }} from './lib/helper.js'; mark(); const entry = 'e{version}'; export default class Panel extends View {{ render() {{ return div().child(entry + helper); }} }}"),
        "lib/helper.js" => format!("import {{ deep }} from './{nested}/deep.js'; export const helper = '-h{version}' + deep;"),
        _ => format!("export const deep = '-d{version}';"),
    };
    // Same byte count, and the modified time put back the way a tool that restores times does.
    let rewrite = |file: &str, text: String| {
        let path = root.join(file);
        let before = std::fs::metadata(&path).unwrap();
        assert_eq!(before.len(), text.len() as u64, "{file}");
        std::fs::write(&path, text).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified().unwrap()).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before.modified().unwrap(), "{file}");
    };
    std::fs::write(root.join("main.js"), source("main.js", '1')).unwrap();
    std::fs::write(root.join("lib/helper.js"), source("lib/helper.js", '1')).unwrap();
    let marks = Rc::new(Cell::new(0));
    let policy = || {
        let marks = marks.clone();
        Policy::new().with_host_module(HostModule::new("copy").function("mark", move |_| {
            marks.set(marks.get() + 1);
            Ok(HostValue::Null)
        })).unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    // The OS watcher missed every event: the mod's revision never moves.
    runtime.set_source_revision_provider(|_| Some(0));
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut text = || match DescriptionSession::load(runtime.clone(), &root, policy(), window, cx) {
            Ok(mut session) => Some(session.describe(window, cx).unwrap()),
            Err(_) => None,
        };
        assert_eq!(text(), None, "the deep import is missing");
        assert_eq!(text(), None, "the deep import is missing");
        std::fs::write(root.join(&deep), source(deep.as_str(), '1')).unwrap();
        let first = text().expect("the missing import appeared");
        assert!(first.contains("e1-h1-d1"), "{first}");
        let evaluations = marks.get();
        assert!(text().unwrap().contains("e1-h1-d1"));
        assert_eq!(marks.get(), evaluations, "unchanged code is shared by copies");
        for (file, shown) in [("main.js", "e2-h1-d1"), ("lib/helper.js", "e2-h2-d1"), (deep.as_str(), "e2-h2-d2")] {
            let consented = content_hash(&root);
            let evaluations = marks.get();
            rewrite(file, source(file, '2'));
            assert_ne!(content_hash(&root), consented, "{file}: the edit must ask again");
            let tree = text().expect(file);
            assert!(tree.contains(shown), "{file}: stale code ran after a same-size edit: {tree}");
            assert_eq!(marks.get(), evaluations + 1, "{file}");
        }
        // The editor config is not code: the answer leaves a JSON one out, and nothing runs it.
        let consented = content_hash(&root);
        std::fs::write(root.join("jsconfig.json"), r#"{"compilerOptions":{"checkJs":false}}"#).unwrap();
        assert_eq!(content_hash(&root), consented);
        assert!(text().unwrap().contains("e2-h2-d2"));
        #[cfg(unix)]
        {
            let path = root.join(&deep);
            let other = root.join("other.js");
            std::fs::write(&other, source(deep.as_str(), '3')).unwrap();
            let before = std::fs::metadata(&path).unwrap().modified().unwrap();
            std::fs::File::options().write(true).open(&other).unwrap().set_modified(before).unwrap();
            let consented = content_hash(&root);
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            assert_ne!(content_hash(&root), consented, "a file replaced by a link must ask again");
            let tree = text().unwrap();
            assert!(tree.contains("e2-h2-d3"), "stale code ran after a file became a link: {tree}");
        }
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: one folder is one mod. The same files in two folders, folders whose names share a
// prefix (`a`, `ab`), and a folder taken over by another mod after a rename never share code.
#[gpui::test]
fn identical_mods_in_prefix_related_or_renamed_folders_never_share_code(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let main = r#"
import { View, div } from 'gpui-kit';
import { mark } from 'copy';
import { tag } from './part.js';
const evaluation = mark();
export default class Panel extends View {
  render() { return div().child(tag + ':' + evaluation); }
}
"#;
    let write = |name: &str, tag: &str| {
        let root = staged.0.join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.js"), main).unwrap();
        std::fs::write(root.join("part.js"), format!("export const tag = '{tag}';")).unwrap();
        root
    };
    let a = write("a", "same");
    let ab = write("ab", "same");
    let marks = Rc::new(Cell::new(0));
    let policy = || {
        let marks = marks.clone();
        Policy::new().with_host_module(HostModule::new("copy").function("mark", move |_| {
            marks.set(marks.get() + 1);
            Ok((marks.get() as f64).into())
        })).unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    // Both folders sit at the same watcher revision.
    runtime.set_source_revision_provider(|_| Some(0));
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut text = |root: &Path| {
            let mut session = DescriptionSession::load(runtime.clone(), root, policy(), window, cx).unwrap();
            session.describe(window, cx).unwrap()
        };
        for _ in 0..2 {
            let tree = text(a.as_path());
            assert!(tree.contains("same:1"), "{tree}");
            let tree = text(ab.as_path());
            assert!(tree.contains("same:2"), "identical files in a and ab are two mods: {tree}");
        }
        assert_eq!(marks.get(), 2);
        let moved = staged.0.join("moved");
        std::fs::rename(&a, &moved).unwrap();
        write("a", "next");
        let tree = text(a.as_path());
        assert!(tree.contains("next:3"), "the new folder a is another mod: {tree}");
        let tree = text(moved.as_path());
        assert!(tree.contains("same:4"), "a moved mod runs from its new folder: {tree}");
        let tree = text(ab.as_path());
        assert!(tree.contains("same:2"), "{tree}");
        assert_eq!(marks.get(), 4);
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: on Windows one folder spelled in another case is the same mod (one evaluation), and a
// folder whose name only extends it is not.
#[cfg(windows)]
#[gpui::test]
fn a_mod_folder_spelled_in_another_case_on_windows_is_one_mod(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let main = "import { View, div } from 'gpui-kit'; import { mark } from 'copy'; const evaluation = mark(); export default class Panel extends View { render() { return div().child('case:' + evaluation); } }";
    for name in ["CaseMod", "CaseMod2"] {
        std::fs::create_dir_all(staged.0.join(name)).unwrap();
        std::fs::write(staged.0.join(name).join("main.js"), main).unwrap();
    }
    let marks = Rc::new(Cell::new(0));
    let policy = || {
        let marks = marks.clone();
        Policy::new().with_host_module(HostModule::new("copy").function("mark", move |_| {
            marks.set(marks.get() + 1);
            Ok((marks.get() as f64).into())
        })).unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let spellings = [
            staged.0.join("CaseMod"),
            staged.0.join("casemod"),
            PathBuf::from(staged.0.join("CaseMod").to_string_lossy().to_uppercase()),
        ];
        for root in &spellings {
            let mut session = DescriptionSession::load(runtime.clone(), root, policy(), window, cx).unwrap();
            let tree = session.describe(window, cx).unwrap();
            assert!(tree.contains("case:1"), "{}: {tree}", root.display());
        }
        let mut session = DescriptionSession::load(runtime.clone(), &staged.0.join("CaseMod2"), policy(), window, cx).unwrap();
        let tree = session.describe(window, cx).unwrap();
        assert!(tree.contains("case:2"), "{tree}");
        assert_eq!(marks.get(), 2);
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: module code is shared by copies (defaults/AGENTS.md), but a function defined at module
// scope acts for the copy that calls it: one copy's storage is never another copy's, and what the
// module scope wrote once stays with the copy that evaluated it.
#[gpui::test]
fn shared_module_code_reaches_only_the_calling_copys_storage(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("storage");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.js"), r#"
import { View, div } from 'gpui-kit';
import { props } from 'copy';
sessionStorage.setItem('module', props());
const read = key => sessionStorage.getItem(key) ?? 'none';
export default class Panel extends View {
  init() {
    const before = read('who');
    sessionStorage.setItem('who', props());
    this.text = props() + '|' + before + '|' + read('who') + '|' + read('module');
  }
  render() { return div().child(this.text); }
}
"#).unwrap();
    let policy = |name: &'static str| {
        Policy::new().with_host_module(HostModule::new("copy").function("props", move |_| Ok(name.into()))).unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut first = DescriptionSession::load(runtime.clone(), &root, policy("A"), window, cx).unwrap();
        let mut second = DescriptionSession::load(runtime.clone(), &root, policy("B"), window, cx).unwrap();
        let tree = first.describe(window, cx).unwrap();
        assert!(tree.contains("A|none|A|A"), "{tree}");
        let tree = second.describe(window, cx).unwrap();
        assert!(tree.contains("B|none|B|none"), "copy B saw copy A's storage: {tree}");
        drop(first);
        let mut third = DescriptionSession::load(runtime.clone(), &root, policy("C"), window, cx).unwrap();
        let tree = third.describe(window, cx).unwrap();
        assert!(tree.contains("C|none|C|none"), "a reopened copy saw an old copy's storage: {tree}");
        let tree = second.describe(window, cx).unwrap();
        assert!(tree.contains("B|none|B|none"), "{tree}");
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: the editor-helper refusal (v0.1.12) holds for every way the resolver can name a root
// helper: relative, through `..`, bare, absolute, a `file:` URL, another case, a re-export from a
// sub folder and links; the same names elsewhere in the mod still load.
#[gpui::test]
fn the_editor_helper_refusal_holds_for_every_way_an_import_can_name_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("helper-paths");
    std::fs::create_dir_all(root.join("lib")).unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("part.js"), "export const value = 1;").unwrap();
    std::fs::write(root.join("jsconfig.json"), "export const value = 2;").unwrap();
    std::fs::write(root.join("lib/jsconfig.json"), "export const value = 4;").unwrap();
    std::fs::write(root.join("lib/again.js"), "export { value } from '../jsconfig.json';").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("jsconfig.json"), root.join("alias.js")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("self")).unwrap();
    }
    let canonical = root.canonicalize().unwrap();
    // A JS string needs Windows separators escaped.
    let absolute = |file: &str| canonical.join(file).display().to_string().replace('\\', "\\\\");
    let entry = |imported: &str| format!("import {{ View, div }} from 'gpui-kit'; import {{ value }} from '{imported}'; export default class Panel extends View {{ render() {{ return div().child('v' + value); }} }}");
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window.update(cx, |_, window, cx| {
        let mut load = |imported: &str| {
            std::fs::write(root.join("main.js"), entry(imported)).unwrap();
            // Twice: the second answer comes from the shared code.
            let mut answers = Vec::new();
            for _ in 0..2 {
                answers.push(match DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx) {
                    Ok(mut session) => Some(session.describe(window, cx).unwrap()),
                    Err(_) => None,
                });
            }
            assert_eq!(answers[0].is_some(), answers[1].is_some(), "{imported}");
            answers.pop().unwrap()
        };
        let mut allowed = vec![("./part.js".to_owned(), "v1"), ("./lib/jsconfig.json".to_owned(), "v4"), (absolute("part.js"), "v1")];
        #[cfg(unix)]
        allowed.push(("./self/part.js".to_owned(), "v1"));
        for (imported, shown) in &allowed {
            let tree = load(imported.as_str()).unwrap_or_else(|| panic!("{imported} must load"));
            assert!(tree.contains(*shown), "{imported}: {tree}");
        }
        let mut refused = vec![
            "./jsconfig.json".to_owned(),
            "./sub/../jsconfig.json".to_owned(),
            "../helper-paths/jsconfig.json".to_owned(),
            "jsconfig.json".to_owned(),
            "./lib/again.js".to_owned(),
            "./JSCONFIG.JSON".to_owned(),
            "./JsConfig.Json".to_owned(),
            absolute("jsconfig.json"),
            format!("file://{}", canonical.join("jsconfig.json").display().to_string().replace('\\', "/")),
        ];
        #[cfg(unix)]
        refused.extend(["./alias.js".to_owned(), "./self/jsconfig.json".to_owned()]);
        for imported in &refused {
            assert_eq!(load(imported.as_str()), None, "{imported} reached the root editor config");
        }
        let tree = load("./part.js").unwrap();
        assert!(tree.contains("v1"), "a refusal must not poison the shared code: {tree}");
    }).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

// HyperOx: editing a mod must not grow what the runtime keeps. Vendor tests of the shell crate do not
// run in CI, so the app gates the code cache here: one evaluated version and one registration per root.
#[gpui::test]
fn editing_a_mod_many_times_keeps_one_cached_version_and_one_registration(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("edited");
    std::fs::create_dir_all(&root).unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    for version in 0..20 {
        std::fs::write(root.join("main.js"), format!(
            "import {{ View, div }} from 'gpui-kit'; export default class Panel extends View {{ render() {{ return div().child('v{version:02}'); }} }}"
        )).unwrap();
        window.update(cx, |_, window, cx| {
            for _ in 0..3 {
                let mut session = DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).unwrap();
                assert!(session.describe(window, cx).unwrap().contains(&format!("v{version:02}")));
            }
        }).unwrap();
        // Closed copies release their code when the window settles.
        cx.run_until_parked();
        assert_eq!(runtime.code_cache_counts(), (1, 1), "after edit {version}");
    }
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

struct Empty;
impl gpui::Render for Empty {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        gpui::div()
    }
}

fn describe(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    populated: bool,
    props: Value,
    update: Value,
    setup: Option<&str>,
) -> anyhow::Result<String> {
    describe_with_values(cx, staged, entry, fixture(populated, props, update), setup)
}

fn describe_with_values(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    setup: Option<&str>,
) -> anyhow::Result<String> {
    let calls = Rc::new(RefCell::new(Calls::default()));
    static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
    let policy = Policy::new()
        .with_storage_path(staged.0.join(format!("store-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
        .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))?;
    let runtime = ShellRuntime::new_isolated()?;
    let root = setup.map(|s| staged.wrapper(entry, s)).unwrap_or_else(|| staged.0.join(entry));
    let window = cx.add_window(|_, _| Empty);
    let result = window.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(runtime, root, policy, window, cx)?;
        let first = session.describe(window, cx)?;
        let second = session.describe(window, cx)?;
        assert!(!first.is_empty() && !second.is_empty(), "empty description: {entry}");
        Ok(second)
    })?;
    window.update(cx, |_, window, _| window.remove_window())?;
    // localStorage writes land on the executor: let them finish while the
    // staged folder is still there, or they recreate it after its drop.
    cx.run_until_parked();
    assert!(calls.borrow().unexpected.is_empty(), "{entry}: {:?}", calls.borrow().unexpected);
    result
}

fn props() -> Value {
    json!({"overlay":"o1","pane":"p1","terminal":"t1","space":"s1","tab":"pane","target":{"pane":"p1","terminal":"t1","id":"s1","space":"s1"},"title":"Fixture","value":"Name","message":"A prefilled message","command":{"name":"space.rename","args":{"id":"s1"}},"notification":{"title":"Finished","body":"Build done","action":{"name":"app.help"}},"action":"new"})
}

#[gpui::test]
fn shipped_initial_descriptions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    let entries = staged.entries();
    let mut count = 0;
    for entry in &entries {
        for populated in [false, true] {
            describe(cx, &staged, entry, populated, props(), updates("current", "current"), None)
                .unwrap_or_else(|e| panic!("{entry}/{}: {e:#}", if populated { "populated" } else { "empty" }));
            count += 1;
        }
    }
    eprintln!(
        "{count} initial-description cases ({} entries, each twice): {:?}",
        entries.len(),
        start.elapsed()
    );
}

/// A mod's localStorage write lands on the executor; one that lands after the
/// staged folder's drop recreates it, and the folder outlives the test.
#[gpui::test]
fn a_described_mod_leaves_no_folder_behind(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let path = staged.0.clone();
    describe(cx, &staged, "mods/agents", true, props(), updates("current", "current"), None).unwrap();
    drop(staged);
    cx.run_until_parked();
    assert!(!path.exists(), "left behind: {:?}", std::fs::read_dir(&path).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>()));
}

#[gpui::test]
fn brand_leaves_room_for_macos_traffic_lights_only_outside_full_screen(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (fullscreen, inset) in [(false, true), (true, false)] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("window".into(), json!({"platform":"macos","titlebar":"none","fullscreen":fullscreen,"buttons":false}));
        let tree = describe_with_values(cx, &staged, "mods/workspace-chrome", values, None).unwrap();
        let root = tree.lines().next().unwrap();
        assert_eq!(root.contains(".pl[Number(76.0)]"), inset, "fullscreen={fullscreen}: {tree}");
    }
}

#[gpui::test]
fn brand_shows_beta_pill_only_when_expanded(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (platform, width, shown) in [("linux", 268, true), ("macos", 268, true), ("windows", 160, true), ("linux", 159, false), ("linux", 44, false), ("macos", 76, false)] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("window".into(), json!({"platform":platform,"titlebar":"none","fullscreen":false,"buttons":false}));
        values.get_mut("layout").unwrap()["children"][0]["size"]["px"] = json!(width);
        let tree = describe_with_values(cx, &staged, "mods/workspace-chrome", values, None).unwrap();
        assert_eq!(tree.contains("brand-beta"), shown, "{platform}/{width}: {tree}");
        assert_eq!(tree.contains("Beta"), shown, "{platform}/{width}: {tree}");
        assert_eq!(tree.contains("HyperOx"), shown, "the pill goes with the brand: {platform}/{width}: {tree}");
        if shown {
            let (brand, pill, search) = (tree.find("HyperOx").unwrap(), tree.find("brand-beta").unwrap(), tree.find("search").unwrap());
            assert!(brand < pill && pill < search, "the pill sits right after the name, before the search button: {tree}");
        }
    }
}

#[gpui::test]
fn tabs_leave_room_for_macos_traffic_lights(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (platform, titlebar, fullscreen, width, lights, zoom, expected) in [
        ("macos", "none", false, 44, true, 1.0, 32),
        ("macos", "none", false, 44, true, 0.5, 108),
        ("macos", "none", false, 44, true, 2.0, 10),
        ("macos", "none", false, 60, true, 1.0, 16),
        ("macos", "none", false, 76, true, 1.0, 10),
        ("macos", "none", false, 268, true, 1.0, 10),
        ("macos", "none", true, 44, true, 1.0, 10),
        ("macos", "system", false, 44, true, 1.0, 10),
        ("macos", "none", false, 44, false, 1.0, 10),
        ("linux", "none", false, 44, true, 1.0, 10),
        ("windows", "none", false, 44, true, 1.0, 10),
    ] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("window".into(), json!({"platform":platform,"titlebar":titlebar,"fullscreen":fullscreen,"buttons":false}));
        values.get_mut("settings").unwrap()["zoom"] = json!(zoom);
        let layout = values.get_mut("layout").unwrap();
        layout["children"][0]["size"]["px"] = json!(width);
        if !lights {
            layout.as_object_mut().unwrap().remove("traffic_lights");
        }
        let tree = describe_with_values(cx, &staged, "mods/tabs", values, None).unwrap();
        let root = tree.lines().next().unwrap();
        assert!(root.contains(&format!(".pl[Number({expected}.0)]")), "{platform}/{titlebar}/{fullscreen}/{width}/{lights}: {tree}");
        assert!(tree.contains("tab-tab1"), "first tab must remain visible: {tree}");
    }
}

#[gpui::test]
fn windows_tab_buttons_use_matching_vector_icons(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for platform in ["windows", "linux"] {
        for maximized in [false, true] {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.insert("window".into(), json!({"platform":platform,"buttons":true,"maximized":maximized}));
            let tree = describe_with_values(cx, &staged, "mods/tabs", values, None).unwrap();
            if platform == "windows" {
                for icon in ["win-min.svg", if maximized { "win-restore.svg" } else { "win-max.svg" }, "win-close.svg"] {
                    assert!(tree.contains(icon), "missing {icon}: {tree}");
                }
            } else {
                assert!(!tree.contains("mods/tabs/win-"), "{tree}");
                assert!(tree.contains("mods/pane/close.svg"), "{tree}");
            }
        }
    }
}

#[gpui::test]
fn font_pickers_contain_scroll_on_the_wrapper(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for which in ["font", "ui_font"] {
        let mut p = props();
        p["section"] = json!("look");
        let tree = describe(
            cx, &staged, "frame/settings", true, p, updates("current", "current"),
            Some(&format!("this.picking = '{which}';")),
        ).unwrap();
        let scroll = tree.lines().find(|line| line.contains(&format!("st-fl-{which}"))).unwrap();
        assert!(scroll.contains("overflow_y_scrollbar"), "{tree}");
        assert!(!scroll.contains("on_scroll_wheel"), "the native scroller must receive the event: {tree}");
        assert_eq!(tree.matches("on_scroll_wheel").count(), 1, "the wrapper must stop scroll chaining: {tree}");
    }
}

#[gpui::test]
fn long_theme_names_stay_inside_their_card(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "catppuccin-macchiato";
    let mut p = props();
    p["section"] = json!("look");
    let mut values = fixture(true, p, updates("current", "current"));
    let theme = values["theme"].clone();
    values.insert("themes".into(), json!([{ "name": long, "light": false, "colors": theme }]));
    let mut settings = values["settings"].clone();
    settings["theme_dark"] = json!(long);
    values.insert("settings".into(), settings);
    let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let card = lines.iter().position(|l| l.contains(&format!("st-t-{long}"))).unwrap();
    let row = lines[card..].iter().find(|l| l.trim_start().starts_with("h_flex") && l.contains("min_w")).unwrap();
    assert!(row.contains(".w_full"), "the name row must fill the card: {row}");
    assert!(row.contains(".min_w[Number(0.0)]"), "the name row must be allowed to shrink: {row}");
    let name = lines[card..].iter().find(|l| l.contains("truncate")).unwrap();
    assert!(name.contains(":tooltip[Str(\"catppuccin macchiato\")]"), "a cut name needs its full text on hover: {name}");
    let check = lines[card..].iter().find(|l| l.contains("check.svg")).unwrap();
    assert!(check.contains(".flex_none"), "the selected check must not shrink: {check}");
}

#[gpui::test]
fn confirm_dialog_background_follows_the_frame_corners(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["title"] = json!("Close space?");
    p["command"] = json!({"name": "space.close", "args": {"id": "s1"}});
    let tree = describe(cx, &staged, "mods/confirm", true, p, updates("current", "current"), None).unwrap();
    let root = tree.lines().find(|l| l.contains(":id[Str(\"confirm\")]")).unwrap();
    assert!(root.contains(".rounded[Number(8.0)]"), "the dialog background must follow the frame's corners: {root}");
}

#[gpui::test]
fn confirm_dialog_with_its_own_buttons_or_none_keeps_the_rounded_corners(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let two = json!([
        {"label":"Remove from HyperOx", "command":{"name":"sessions.hide"}, "primary":true},
        {"label":"Delete completely", "command":{"name":"sessions.trash"}}
    ]);
    for (buttons, choices) in [(two, 2), (json!([]), 0)] {
        let mut p = props();
        p["title"] = json!("Delete session?");
        p["buttons"] = buttons;
        let tree = describe(cx, &staged, "mods/confirm", true, p, updates("current", "current"), None).unwrap();
        let root = tree.lines().find(|l| l.contains(":id[Str(\"confirm\")]")).unwrap();
        assert!(root.contains(".rounded[Number(8.0)]"), "{choices} choices: {root}");
        assert!(tree.contains(":id[Str(\"no\")]"), "Cancel is always there: {tree}");
        let shown = (0..3).filter(|i| tree.contains(&format!(":id[Str(\"choice-{i}\")]"))).count();
        assert_eq!(shown, choices, "the buttons given, no Confirm added: {tree}");
        assert!(!tree.contains(":id[Str(\"yes\")]"), "{tree}");
    }
}

#[gpui::test]
fn pane_header_divider_faces_the_terminal(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (position, reveal) in [("bottom", "always"), ("top", "always"), ("", "always"), ("bottom", "hover"), ("top", "hover")] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("layout".into(), json!({
            "id": "root", "type": "column", "children": [
                {"id": "hidden", "type": "block", "hidden": true,
                 "content": {"tab": "active", "pane": {"header": {"position": "bottom"}}}},
                {"id": "stack", "type": "stack", "active": "shown", "children": [
                    {"id": "inactive", "type": "block",
                     "content": {"tab": "active", "pane": {"header": {"position": "bottom"}}}},
                    {"id": "shown", "type": "block",
                     "content": {"tab": "active", "pane": {"header": {"position": position, "reveal": reveal}}}}
                ]}
            ]
        }));
        if position.is_empty() {
            values.get_mut("layout").unwrap()["children"][1]["children"][1]["content"]["pane"]["header"].as_object_mut().unwrap().remove("position");
        }
        let tree = describe_with_values(cx, &staged, "mods/pane", values, None).unwrap();
        let head = tree.lines().find(|l| l.contains("pane-head-")).unwrap();
        let (edge, outside) = if position == "bottom" { ("t", "b") } else { ("b", "t") };
        assert!(head.contains(&format!(".border_{edge}[Number(1.0)]")), "{position}: {head}");
        assert!(!head.contains(&format!(".border_{outside}[")), "{position}: {head}");
    }
}

#[gpui::test]
fn layout_previews_stay_inside_their_cards(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("look");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("layouts".into(), json!(["main"]));
    let tree = describe_with_values(
        cx, &staged, "frame/settings", values,
        Some("this.previews = { main: 'layouts/portrait.png' }; this.previewsOf = 'main';"),
    ).unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let image = lines.iter().position(|l| l.contains("layouts/portrait.png")).unwrap();
    assert!(lines[image].contains(".h[Number(62.0)]"), "a preview keeps the card's height: {}", lines[image]);
    assert!(lines[image - 1].contains(".overflow_hidden"), "a preview cannot spill out of its card: {}", lines[image - 1]);
}

#[gpui::test]
fn check_materializes_retained_elements_in_a_rendered_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for body in [
        "v_flex().h(400).child(v_virtual_list('rows', 0, 28, (i) => 'a', () => { throw new Error('deferred rows ran'); }))",
        "v_flex().h(400).child(v_virtual_list('rows', 1, 28, (i) => 'a', () => { throw new Error('deferred rows ran'); }))",
        "div().w(100).h(50).left(10).transition('left', 200)",
        "div().w(100).h(50).transition('width', 200)",
        "div().w(100).h(50).left(10).spring('left')",
        "div().opacity(0.5).transition('opacity', 200)",
    ] {
        std::fs::write(staged.0.join("main.js"), format!(
            "import {{ View, div }} from 'gpui-kit'; import {{ v_flex, v_virtual_list }} from 'gpui-base'; export default class Demo extends View {{ render() {{ return {body}; }} }}"
        )).unwrap();
        let runtime = ShellRuntime::new_isolated().unwrap();
        let window = cx.add_window(|_, _| Empty);
        let description = window.update(cx, |_, window, cx| runtime.check(&staged.0, window, cx)).unwrap().unwrap();
        assert!(!description.is_empty(), "{body}");
        gpui::AnyWindowHandle::from(window).update(cx, |_, window, _| window.remove_window()).unwrap();
    }
}

#[gpui::test]
fn long_space_names_use_the_sidebar_width(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let name = "quarterly infrastructure cost review";
    let mut values = fixture(true, props(), updates("current", "current"));
    let spaces = values.get_mut("spaces").unwrap().as_array_mut().unwrap();
    spaces[0]["name"] = json!(name);
    // A worktree of the first space's repo, drawn nested under it.
    spaces.insert(1, json!({"id":"s3","index":2,"name":"portal rewrite","folder":"/fixture/portal","machine":null,"branch":null,"active":false,"status":"idle","tabs":[]}));
    // The remote space is on main in a repo named after it: its tail has nothing to show.
    let git = "this.git[JSON.stringify([null, '/fixture/project'])] = { name: 'h0x', branch: 'feature/rate-limiting', ahead: 0, behind: 0, repo: JSON.stringify([null, '/fixture/project/.git']), linked: false };
        this.git[JSON.stringify([null, '/fixture/portal'])] = { name: 'h0x', branch: 'portal-rewrite', ahead: 0, behind: 0, repo: JSON.stringify([null, '/fixture/project/.git']), linked: true };
        this.git[JSON.stringify(['remote', '/remote/project'])] = { name: 'remote', branch: 'main', ahead: 0, behind: 0, repo: JSON.stringify(['remote', '/remote/project/.git']), linked: false };";
    let tree = describe_with_values(cx, &staged, "mods/spaces", values, Some(git)).unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let text = lines.iter().position(|l| l.contains(&format!("text {name:?}"))).unwrap();
    let label = lines[text - 1];
    assert!(!label.contains(".max_w"), "a wider sidebar must show more of the name: {label}");
    assert!(!label.contains(".flex_shrink[Number(0.0)]"), "the name must give way when the row is full: {label}");
    assert!(label.contains(".min_w[Number(48.0)]"), "the name shrinks, but a short one stays readable: {label}");
    let tail = lines[text + 1..].iter().find(|l| l.contains(".justify_end")).unwrap();
    assert!(tail.contains(".flex_auto") && !tail.contains(".flex_1"), "the git tail must start from its text's width, so both sides give way in proportion: {tail}");
    assert!(tail.contains(".min_w[Number(48.0)]"), "the git tail shrinks, but a short one stays readable: {tail}");
    let remote = lines.iter().position(|l| l.contains("text \"Remote\"")).unwrap();
    let empty = lines[remote + 1..].iter().find(|l| l.contains(".justify_end")).unwrap();
    assert!(empty.contains(".min_w[Number(0.0)]"), "an empty git tail must not take room from the name: {empty}");
    let icon = lines.iter().find(|l| l.contains("branch.svg")).expect("the worktree space is nested");
    assert!(icon.contains(".flex_none"), "a worktree's icon keeps its size while the name gives way: {icon}");
}

#[gpui::test]
fn rebuilt_machine_offers_connect_only_for_identity_mismatch(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (state, why, offered) in [
        ("unreachable", "a different core answers there (\"new-id\")", true),
        ("unreachable", "connection refused", false),
        ("unreachable", "a different core answers there", false),
        ("connected", "a different core answers there (\"new-id\")", false),
    ] {
        let setup = format!(
            "this.machines = [{{name:'cloud', state:{}, why:{}, target:'host'}}]; this.folded.add('cloud');",
            json!(state), json!(why)
        );
        let tree = describe(cx, &staged, "mods/spaces", false, props(), updates("current", "current"), Some(&setup)).unwrap();
        assert_eq!(tree.contains("machine-connect-cloud"), offered, "{state}/{why}: {tree}");
        assert_eq!(tree.contains("rebuilt ·"), offered, "{tree}");
        assert_eq!(tree.contains("This machine was rebuilt or replaced. Click to connect to the new one."), offered, "{tree}");
        assert!(!tree.contains("machine-reconnect-"), "reconnect belongs in the machine row: {tree}");
    }
}

#[gpui::test]
fn machine_picker_keeps_long_lists_scrollable(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe(
        cx, &staged, "mods/machine-add", false, props(), updates("current", "current"),
        Some("this.hosts = Array.from({length: 30}, (_, i) => ({alias: `host-${i}`, aliases: []}));"),
    ).unwrap();
    let scroll = tree.lines().find(|line| line.contains("ma-hosts")).unwrap();
    assert!(scroll.contains("overflow_y_scroll") && !scroll.contains("overflow_y_scrollbar"), "{tree}");
    assert!(scroll.contains(".min_h[Number(0.0)]"), "{tree}");
    assert!(tree.contains("ma-row-host-29"), "{tree}");
    assert_eq!(tree.matches(".flex_none").count(), 60, "rows must not shrink into the viewport: {tree}");
}

#[gpui::test]
fn machine_add_needing_input_keeps_the_picker_and_shows_instructions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new().with_host_module(module(fixture(false, props(), updates("current", "current")), calls.clone())).unwrap();
    let root = staged.wrapper("mods/machine-add", "this.typed = 'host'; this.add('host', cx);");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window.update(cx, |_, window, cx| {
        DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx).unwrap()
    }).unwrap();
    cx.run_until_parked();
    window.update(cx, |_, window, cx| {
        let tree = session.describe(window, cx).unwrap();
        assert!(tree.contains("machine-add"), "{tree}");
        assert!(tree.contains("ma-message-host"), "{tree}");
        assert!(tree.contains("h0x-core machine add host"), "{tree}");
        window.remove_window();
    }).unwrap();
    let calls = calls.borrow();
    assert!(calls.unexpected.is_empty(), "{:?}", calls.unexpected);
    assert!(!calls.effects.iter().any(|(name, _)| name == "openOverlay" || name == "closeOverlay"), "the picker stays open without a setup dialog");
}

#[gpui::test]
fn option_key_settings_are_only_shown_on_macos(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for platform in ["linux", "windows", "macos"] {
        let mut p = props();
        p["section"] = json!("keyboard");
        let mut values = fixture(true, p, updates("current", "current"));
        values.insert("window".into(), json!({"platform":platform}));
        let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
        for value in ["auto", "on", "off", "left", "right"] {
            assert_eq!(tree.contains(&format!("st-option-{value}")), platform == "macos", "{platform}: {tree}");
        }
        assert_eq!(tree.contains("st-s-keyboard"), platform == "macos", "{platform}: {tree}");
    }
}

// Settings → Terminal's scrollback stepper with `person` as settings.json; `steps` presses − and +
// on a copy of it and shows what each would write instead of the value.
fn scrollback_stepper(cx: &mut TestAppContext, staged: &Staged, person: &Value, steps: bool) -> String {
    let mut p = props();
    p["section"] = json!("look");
    let mut setup = "const look = this.look.bind(this); this.look = (t, cx) => { this.person = PERSON; return look(t, cx); };".to_owned();
    if steps {
        setup.push_str(concat!(
            "const stepper = this.stepper.bind(this);",
            "this.stepper = (t, id, value, minus, plus) => {",
            "  if (id !== 'st-scrollback') return stepper(t, id, value, minus, plus);",
            "  const seen = []; const change = this.change;",
            "  this.change = (edit) => { const q = JSON.parse(JSON.stringify(this.person)); edit(q); seen.push(`${q.scrollback_lines}${q.font_ligatures === true ? '+kept' : '+lost'}`); };",
            "  try { minus(null, null); plus(null, null); } finally { this.change = change; }",
            "  return stepper(t, id, `steps ${seen.join(' ')}`, minus, plus);",
            "};",
        ));
    }
    let setup = setup.replace("PERSON", &person.to_string());
    describe(cx, staged, "frame/settings", true, p, updates("current", "current"), Some(&setup)).unwrap()
}

#[gpui::test]
fn scrollback_stepper_moves_to_the_next_stop_keeps_the_ends_and_the_other_settings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (lines, minus, plus) in [
        // Set by hand between two stops: − and + go to the stops around it.
        (json!(7500), 5000, 10000),
        (json!(1000), 1000, 2000),
        (json!(100000), 50000, 100000),
        // Values the app does not use show and step from the default.
        (json!(999), 5000, 20000),
        (json!(100001), 5000, 20000),
        (json!("7500"), 5000, 20000),
        (json!(2000.5), 5000, 20000),
        (Value::Null, 5000, 20000),
    ] {
        let mut person = json!({"font_ligatures": true});
        if !lines.is_null() {
            person["scrollback_lines"] = lines.clone();
        }
        let tree = scrollback_stepper(cx, &staged, &person, true);
        assert!(tree.contains("st-scrollback-minus") && tree.contains("st-scrollback-plus"), "{lines}: {tree}");
        assert!(tree.contains(&format!("steps {minus}+kept {plus}+kept")), "{lines}: {tree}");
    }
}

#[gpui::test]
fn scrollback_stepper_shows_the_count_with_thousands_separators(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (person, shown) in [(json!({"scrollback_lines": 7500}), "7,500"), (json!({}), "10,000"), (json!({"scrollback_lines": 100000}), "100,000")] {
        let tree = scrollback_stepper(cx, &staged, &person, false);
        assert!(tree.contains(shown), "{person} should show {shown}: {tree}");
    }
}

// Settings → Remote (any page runs init) with settings.json holding `file` (None: missing), after a stepper
// press that sets scrollback_lines to 2000. Returns the page and every write made.
fn press_stepper_with_settings_file(cx: &mut TestAppContext, staged: &Staged, file: Option<&str>) -> (String, Vec<(String, String)>) {
    let path = "/fixture/app/settings.json";
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    let files: Vec<(&str, &str)> = file.map(|f| (path, f)).into_iter().collect();
    let setup = "this.change((p) => { p.scrollback_lines = 2000; }, cx);";
    let (tree, calls) = describe_remote_with(cx, staged, &replies, setup, "/fixture/app", &files);
    let c = calls.borrow();
    if let Some(f) = file.filter(|_| c.writes.is_empty()) {
        assert_eq!(c.files.get(path).map(String::as_str), Some(f), "the file is byte-identical");
    }
    (tree, c.writes.clone())
}

#[gpui::test]
fn settings_never_overwrite_a_file_they_could_not_read_and_say_so(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for bad in ["", "   ", "{not json", "[1, 2]", "null", "\u{feff}{\"font_ligatures\": tru", "\u{feff}"] {
        let (tree, writes) = press_stepper_with_settings_file(cx, &staged, Some(bad));
        assert!(writes.is_empty(), "{bad:?}: nothing is written over it: {writes:?}");
        assert!(tree.contains("can't be read"), "{bad:?}: the page says why nothing changed: {tree}");
    }
}

#[gpui::test]
fn settings_change_keeps_every_other_key_in_a_file_with_a_byte_order_mark(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (tree, writes) = press_stepper_with_settings_file(cx, &staged, Some("\u{feff}{\"font_ligatures\": true, \"zoom\": 1.5}"));
    assert!(!tree.contains("can't be read"), "{tree}");
    assert_eq!(writes.len(), 1, "{writes:?}");
    let written: Value = serde_json::from_str(&writes[0].1).unwrap();
    assert_eq!(written, json!({"font_ligatures": true, "zoom": 1.5, "scrollback_lines": 2000}));
}

#[gpui::test]
fn settings_change_creates_a_missing_file(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (tree, writes) = press_stepper_with_settings_file(cx, &staged, None);
    assert!(!tree.contains("can't be read"), "{tree}");
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(serde_json::from_str::<Value>(&writes[0].1).unwrap(), json!({"scrollback_lines": 2000}));
}

#[gpui::test]
fn keep_awake_toggle_creates_a_missing_core_config(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    let (_, calls) = describe_remote_with(cx, &staged, &replies, "this.setKeepAwake(true, cx);", "/fixture/app", &[]);
    let c = calls.borrow();
    assert_eq!(c.writes, vec![("/fixture/.config/h0x-core/config.toml".to_string(), "keep_awake = true\n".to_string())]);
}

const CORE_CONFIG: &str = "/fixture/.config/h0x-core/config.toml";

// Settings → Terminal with core's config.toml holding `file` (None: missing) and writes checked against
// what was read, as the host checks them. `refusals` script reads and writes of that file by host function;
// `setup` runs after init. The keep-awake toggle's id carries its state: `st-keep-awake-on` / `-off`.
fn keep_awake_page(cx: &mut TestAppContext, staged: &Staged, file: Option<&str>, refusals: &[(&str, &[Option<&str>])], setup: &str) -> (String, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls.borrow_mut();
        c.files = file.map(|f| (CORE_CONFIG.to_string(), f.to_string())).into_iter().collect();
        c.replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([])).into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        c.cas = true;
        c.refusals = refusals
            .iter()
            .map(|(name, list)| (format!("{name} {CORE_CONFIG}"), list.iter().map(|o| o.map(str::to_owned)).collect()))
            .collect();
    }
    let setup = String::from("const toggle = this.toggle.bind(this);")
        + "this.toggle = (t, id, on, f) => toggle(t, id === 'st-keep-awake' ? id + (on ? '-on' : '-off') : id, on, f);"
        + setup;
    let tree = describe_settings_with(cx, staged, &calls, "look", &setup, "/fixture/app");
    (tree, calls)
}

// Presses the toggle to `on` once the page is up (its own read of the file is left out so the
// scripted reads belong to the press).
fn keep_awake_press(on: bool) -> String {
    format!("this.loadKeepAwake = async () => {{}}; this.setKeepAwake({on}, cx);")
}

#[gpui::test]
fn keep_awake_toggle_reads_only_a_top_level_true(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let cases: &[(Option<&str>, bool)] = &[
        (None, false),
        (Some(""), false),
        (Some("   \n\t\n"), false),
        (Some("keep_awake = true\n"), true),
        (Some("keep_awake = true"), true),
        (Some("keep_awake=true\n"), true),
        (Some("  \tkeep_awake = true\n"), true),
        (Some("keep_awake = true # stay up\n"), true),
        (Some("keep_awake = true#x\n"), true),
        (Some("keep_awake = true   \n"), true),
        (Some("keep_awake = true\r\n"), true),
        (Some("a = 1\r\nkeep_awake = true\r\nb = 2\r\n"), true),
        (Some("\u{feff}keep_awake = true\n"), true),
        (Some("\u{feff}a = 1\nkeep_awake = true\n"), true),
        (Some("keep_awake = false\n"), false),
        (Some("keep_awake = \"yes\"\n"), false),
        (Some("keep_awake = \"true\"\n"), false),
        (Some("keep_awake = 1\n"), false),
        (Some("keep_awake = True\n"), false),
        (Some("keep_awake = truex\n"), false),
        (Some("keep_awake = true false\n"), false),
        (Some("keep_awake =\n"), false),
        (Some("keep_awake_extra = true\n"), false),
        (Some("# keep_awake = true\n"), false),
        (Some("[bridge]\nkeep_awake = true\n"), false),
        (Some("a = 1\n  [bridge]\nkeep_awake = true\n"), false),
        (Some("keep_awake = false\nkeep_awake = true\n"), false),
        (Some("keep_awake = true\nkeep_awake = false\n"), true),
        (Some("keep_awake = true\n[bridge]\nkeep_awake = false\n"), true),
    ];
    for (file, on) in cases {
        let (tree, calls) = keep_awake_page(cx, &staged, *file, &[], "");
        let want = if *on { "st-keep-awake-on" } else { "st-keep-awake-off" };
        assert!(tree.contains(want), "{file:?} should show {want}: {tree}");
        let c = calls.borrow();
        assert!(c.attempts.is_empty(), "{file:?}: reading writes nothing: {:?}", c.attempts);
        assert!(!tree.contains("can't be read"), "{file:?}: {tree}");
    }
}

#[gpui::test]
fn keep_awake_toggle_is_off_when_core_config_cannot_be_read(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (tree, calls) = keep_awake_page(cx, &staged, Some("keep_awake = true\n"), &[("readTextFile", &[Some("permission denied")])], "");
    assert!(tree.contains("st-keep-awake-off"), "{tree}");
    let c = calls.borrow();
    assert!(c.attempts.is_empty(), "{:?}", c.attempts);
    assert_eq!(c.files.get(CORE_CONFIG).map(String::as_str), Some("keep_awake = true\n"), "the file is byte-identical");
}

#[gpui::test]
fn keep_awake_write_changes_only_its_own_line_of_core_config(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // (file before, pressed to, file after)
    let cases: &[(Option<&str>, bool, &str)] = &[
        (None, true, "keep_awake = true\n"),
        (None, false, "keep_awake = false\n"),
        (Some(""), true, "keep_awake = true\n"),
        (Some("   \n"), true, "keep_awake = true\n   \n"),
        (Some("a = 1\n"), true, "keep_awake = true\na = 1\n"),
        (Some("a = 1"), true, "keep_awake = true\na = 1"),
        (Some("a = 1\r\nb = 2\r\n"), true, "keep_awake = true\r\na = 1\r\nb = 2\r\n"),
        (Some("a = 1\nb = 2\r\n"), true, "keep_awake = true\r\na = 1\nb = 2\r\n"),
        (Some("keep_awake = true\r\nb = 2\r\n"), false, "keep_awake = false\r\nb = 2\r\n"),
        (Some("a = 1\r\nkeep_awake = false\r\n"), true, "a = 1\r\nkeep_awake = true\r\n"),
        (Some("keep_awake = true"), false, "keep_awake = false"),
        (Some("keep_awake = true\n"), false, "keep_awake = false\n"),
        (Some("\u{feff}"), true, "\u{feff}keep_awake = true\n"),
        (Some("\u{feff}a = 1\n"), true, "\u{feff}keep_awake = true\na = 1\n"),
        (Some("\u{feff}keep_awake = false\n"), true, "\u{feff}keep_awake = true\n"),
        (Some("\u{feff}a = 1\nkeep_awake = false\n"), true, "\u{feff}a = 1\nkeep_awake = true\n"),
        (Some("  keep_awake = true  # stay up\nb = 2\n"), false, "keep_awake = false\nb = 2\n"),
        (Some("keep_awake = \"yes\"\n"), true, "keep_awake = true\n"),
        (Some("keep_awake = 1\n"), false, "keep_awake = false\n"),
        (Some("[bridge]\nkeep_awake = true\n"), false, "keep_awake = false\n[bridge]\nkeep_awake = true\n"),
        (Some("# note\n\n[bridge]\r\nkeep_awake = true\r\n"), true, "keep_awake = true\r\n# note\n\n[bridge]\r\nkeep_awake = true\r\n"),
        (Some("keep_awake = true\nkeep_awake = true\n"), false, "keep_awake = false\nkeep_awake = true\n"),
    ];
    for (file, on, after) in cases {
        let (tree, calls) = keep_awake_page(cx, &staged, *file, &[], &keep_awake_press(*on));
        let c = calls.borrow();
        assert_eq!(c.writes, vec![(CORE_CONFIG.to_string(), after.to_string())], "{file:?} pressed {on}");
        assert_eq!(c.attempts.len(), 1, "{file:?}: one write: {:?}", c.attempts);
        assert_eq!(c.attempts[0].2, file.map_or(Value::Null, |f| json!(f)), "{file:?}: written over exactly what was read");
        let want = if *on { "st-keep-awake-on" } else { "st-keep-awake-off" };
        assert!(tree.contains(want), "{file:?} pressed {on} should show {want}: {tree}");
        assert!(!tree.contains("can't be read") && !tree.contains("stale snapshot"), "{file:?}: {tree}");
    }
}

#[gpui::test]
fn keep_awake_never_overwrites_a_core_config_it_could_not_read_and_says_so(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for file in [None, Some("keep_awake = false\na = 1\n")] {
        let (tree, calls) = keep_awake_page(cx, &staged, file, &[("readTextFile", &[Some("permission denied")])], &keep_awake_press(true));
        let c = calls.borrow();
        assert!(c.attempts.is_empty(), "{file:?}: nothing is written over it: {:?}", c.attempts);
        assert_eq!(c.files.get(CORE_CONFIG).map(String::as_str), file, "{file:?}: byte-identical");
        assert!(tree.contains("config.toml can't be read"), "{file:?}: the page says why nothing changed: {tree}");
        assert!(tree.contains("st-keep-awake-off"), "{file:?}: {tree}");
    }
}

#[gpui::test]
fn keep_awake_write_rejected_three_times_shows_the_last_rejection(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let file = "a = 1\n";
    let refusals: &[Option<&str>] = &[Some("first refusal"), Some("second refusal"), Some("third refusal"), Some("fourth refusal")];
    let (tree, calls) = keep_awake_page(cx, &staged, Some(file), &[("writeTextFile", refusals)], &keep_awake_press(true));
    let c = calls.borrow();
    assert_eq!(c.attempts.len(), 3, "three attempts, then it gives up: {:?}", c.attempts);
    assert!(c.attempts.iter().all(|(_, text, expected)| text == "keep_awake = true\na = 1\n" && *expected == json!(file)), "{:?}", c.attempts);
    assert!(c.writes.is_empty(), "{:?}", c.writes);
    assert_eq!(c.files.get(CORE_CONFIG).map(String::as_str), Some(file));
    assert!(tree.contains("third refusal"), "the last rejection is shown: {tree}");
    assert!(!tree.contains("first refusal") && !tree.contains("second refusal") && !tree.contains("fourth refusal"), "{tree}");
    assert!(tree.contains("st-keep-awake-off"), "{tree}");
}

#[gpui::test]
fn keep_awake_write_retries_after_one_rejection_and_clears_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (tree, calls) = keep_awake_page(cx, &staged, Some("a = 1\n"), &[("writeTextFile", &[Some("busy"), None])], &keep_awake_press(true));
    let c = calls.borrow();
    assert_eq!(c.attempts.len(), 2, "{:?}", c.attempts);
    assert_eq!(c.writes, vec![(CORE_CONFIG.to_string(), "keep_awake = true\na = 1\n".to_string())]);
    assert!(!tree.contains("busy"), "a later success clears the rejection: {tree}");
    assert!(tree.contains("st-keep-awake-on"), "{tree}");
}

#[gpui::test]
fn keep_awake_read_rejection_after_a_rejected_write_says_it_cannot_be_read(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let refusals: &[(&str, &[Option<&str>])] = &[("readTextFile", &[None, Some("permission denied")]), ("writeTextFile", &[Some("write refused")])];
    let (tree, calls) = keep_awake_page(cx, &staged, Some("a = 1\n"), refusals, &keep_awake_press(true));
    let c = calls.borrow();
    assert_eq!(c.attempts.len(), 1, "no write after the read failed: {:?}", c.attempts);
    assert!(c.writes.is_empty(), "{:?}", c.writes);
    assert!(tree.contains("config.toml can't be read"), "the unreadable file is what the page reports: {tree}");
    assert!(!tree.contains("write refused"), "{tree}");
}

#[gpui::test]
fn keep_awake_row_sits_under_terminal_after_scrollback(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let tree = describe_settings_with(cx, &staged, &calls, "look", "", "/fixture/app");
    let at = |s: &str| tree.find(s).unwrap_or_else(|| panic!("{s:?} missing: {tree}"));
    assert!(at("TERMINAL") < at("st-scrollback"), "{tree}");
    assert!(at("st-scrollback") < at("Keep this PC awake while agents work"), "{tree}");
    assert!(at("Keep this PC awake while agents work") < at("st-keep-awake"), "{tree}");
    at("While an agent in a terminal on this PC is working, the PC doesn't go to sleep. The display can still turn off and the screen still locks. Saved as keep_awake in h0x-core's config.toml.");
    assert_eq!(tree.matches("st-keep-awake").count(), 1, "one toggle: {tree}");
}

#[gpui::test]
fn settings_sections_and_updates(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    for section in ["look", "alerts", "mods", "updates", "info"] {
        let mut p = props();
        p["section"] = json!(section);
        let tree = describe(cx, &staged, "frame/settings", true, p, updates("current", "current"), None).unwrap();
        if section == "mods" {
            assert!(tree.contains("No mod has asked yet"), "an empty mods list says so: {tree}");
        }
        if section == "info" {
            assert!(
                ["HyperOx", "Agentic development environment", "Built by", "Team Pavii", "Security & blockchain partner", "Buckleson", "Currently closed source"].iter().all(|t| tree.contains(t)),
                "the Info page names the product, its makers and partner: {tree}"
            );
        }
    }
    for app in ["source", "current", "ready"] {
        for core in ["current", "ready", "error", "managed", "updating"] {
            let mut p = props();
            p["section"] = json!("updates");
            let tree = describe(cx, &staged, "frame/settings", true, p, updates(app, core), None)
                .unwrap_or_else(|e| panic!("updates/{app}/{core}: {e:#}"));
            if app == "current" && core == "current" {
                assert!(
                    tree.contains("check-app") && tree.contains("check-core"),
                    "both update buttons must exist: {tree}"
                );
            }
        }
    }
    for (checking, checked, asked) in [
        (false, None, false), (false, None, true),
        (true, None, false), (true, None, true),
        (true, Some(1700000000u64), false), (true, Some(1700000000), true),
        (false, Some(1700000000), false), (false, Some(1700000000), true),
    ] {
        let mut p = props();
        p["section"] = json!("updates");
        let mut u = updates("current", "current");
        u["checked"] = json!(checked);
        u["checking"] = json!(checking);
        let setup = asked.then_some("this.asked = Date.now();");
        let tried = u.get("tried").and_then(|t| t.as_bool()).unwrap_or(false);
        let tree = describe(cx, &staged, "frame/settings", true, p, u, setup).unwrap();
        let succeeded = !checking && checked.is_some();
        assert_eq!(tree.contains("Up to date"), succeeded, "success requires a completed, successful check: {tree}");
        if !checking && checked.is_none() {
            assert!(tree.contains("check-app") && tree.contains("check-core"), "failed checks must remain retryable: {tree}");
        }
        // A check that never ran is not a failed one: without `tried` the page says so.
        let failed_text = if tried { "Check your connection" } else { "Not checked yet" };
        assert!(tree.contains(if checking { "Checking" } else if succeeded { "Up to date" } else { failed_text }), "check status missing: {tree}");
    }
    eprintln!("27 settings cases, each twice: {:?}", start.elapsed());
}

#[gpui::test]
fn settings_info_shows_the_product_makers_and_versions_with_no_source_links(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // A known core version, then none (null, a missing key): the page still renders and says "unknown".
    for (core, shown) in [(Some(json!("0.1.5")), "core 0.1.5"), (Some(Value::Null), "core unknown"), (None, "core unknown")] {
        let mut p = props();
        p["section"] = json!("info");
        let mut u = updates("current", "current");
        let versions = u["core"].as_object_mut().unwrap();
        match &core {
            Some(v) => versions.insert("version".into(), v.clone()),
            None => versions.remove("version"),
        };
        let core = format!("{core:?}");
        let tree = describe(cx, &staged, "frame/settings", true, p, u, None).unwrap_or_else(|e| panic!("{core}: {e:#}"));
        for text in [
            "HyperOx",
            "Agentic development environment",
            "The desktop workspace for AI coding agents.",
            "A secure space to build with AI coding agents.",
            "conversations stay on your own machine.",
            "Learn more",
            "Installation guide",
            "Documentation",
            "Send feedback",
            "Built by",
            "Team Pavii",
            "pavii.tech",
            "Security & blockchain partner",
            "Buckleson",
            "buckleson.com",
            "Currently closed source (open source soon)",
            "v0.1.0 \u{b7} core",
            shown,
            "open-source notices",
        ] {
            assert!(tree.contains(text), "{core}: the Info page shows {text:?}: {tree}");
        }
        for id in ["st-info-learn", "st-info-install", "st-info-docs", "st-info-feedback", "st-info-pavii", "st-info-buckleson"] {
            assert!(tree.contains(id), "{core}: {id} is on the page: {tree}");
        }
        assert!(!tree.to_ascii_lowercase().contains("github"), "{core}: no source-repo links remain: {tree}");
    }
}

#[gpui::test]
fn settings_info_buttons_open_only_allowed_links_and_feedback_is_coming_soon(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let mut p = props();
    p["section"] = json!("info");
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(fixture(true, p, updates("current", "current")), calls.clone()))
        .unwrap();
    // Presses each Info button once, as a click would.
    let setup = "const real = this.button.bind(this); const pressed = new Set(); \
        this.button = (t, id, label, onClick) => { if (id.startsWith('st-info-') && !pressed.has(id)) { pressed.add(id); onClick(); } return real(t, id, label, onClick); };";
    let root = staged.wrapper("frame/settings", setup);
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    let c = calls.borrow();
    assert!(c.unexpected.is_empty(), "no sendFeedback or other unscripted call: {:?}", c.unexpected);
    let links: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "openLink").map(|(_, a)| &a[0]).collect();
    assert_eq!(links, [&json!("https://www.pavii.tech/products/dev-tools/docs/"); 2], "installation guide and documentation: {:?}", c.effects);
    assert!(links.iter().all(|l| l.as_str().is_some_and(allowed_link)), "{links:?}");
    let notes: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert_eq!(notes, [&json!({"title":"The feedback forum is coming soon.","level":"info"})], "feedback shows only the notice, never an error: {:?}", c.effects);
}

fn info_account_tree(cx: &mut TestAppContext, staged: &Staged, account: Value, setup: Option<&str>) -> String {
    let mut values = info_values();
    values.insert("account".into(), account);
    describe_with_values(cx, staged, "frame/settings", values, setup).unwrap()
}

fn profile_values(account: Value) -> BTreeMap<String, Value> {
    let mut p = props();
    p["section"] = json!("profile");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("account".into(), account);
    values
}

fn profile_tree(cx: &mut TestAppContext, staged: &Staged, account: Value, setup: Option<&str>) -> String {
    describe_with_values(cx, staged, "frame/settings", profile_values(account), setup).unwrap()
}

// Setup that leaves the click handler of the page's `this.button(.., id, ..)` in `this.press`.
#[gpui::test]
fn pane_header_copy_button_focuses_the_pane_then_copies_the_screen_or_selection(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = fixture(true, props(), updates("current", "current"));
    let setup = "this.hovered = true; const real = this.copyButton.bind(this); this.copyButton = (t, pane) => { this.press = () => this.copy(pane); return real(t, pane); };";
    let (trees, calls) = describe_pressing(cx, &staged, "mods/pane", values, None, setup, 1);
    assert!(trees[0].contains("ph-c-p1") && trees[0].contains("mods/pane/copy.svg"), "{}", trees[0]);
    let c = calls.borrow();
    let runs: Vec<&Vec<Value>> = c.effects.iter().filter(|(n, _)| n == "run").map(|(_, a)| a).collect();
    assert_eq!(runs, [&vec![json!("pane.focus"), json!({"pane":"p1"})], &vec![json!("terminal.copy_screen"), json!({})]], "{:?}", c.effects);
}

#[gpui::test]
fn pane_menu_offers_copy_and_paste_that_run_the_terminal_commands(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (index, label, command) in [(0, "Copy", "terminal.copy_screen"), (1, "Paste", "terminal.paste")] {
        let values = fixture(true, props(), updates("current", "current"));
        let setup = format!("this.press = (_e, cx) => this.choose({index}, cx);");
        let (trees, calls) = describe_pressing(cx, &staged, "mods/menu", values, None, &setup, 1);
        assert!(trees[0].contains(label), "{label}: {}", trees[0]);
        let c = calls.borrow();
        let hit = c.effects.iter().find(|(n, _)| n == "run").unwrap_or_else(|| panic!("{label}: no run: {:?}", c.effects));
        assert_eq!(Value::Array(hit.1.clone()), json!([command, {}]), "{label}: {:?}", c.effects);
    }
}

fn agents_fixture() -> Value {
    json!([
        {"key":"claude","name":"Claude Code","icon":"icons/claude.svg","tint":false,"run":["claude"],"slot":1,"custom":false,"installed":true},
        {"key":"codex","name":"Codex","icon":"icons/codex.svg","tint":false,"run":["codex"],"slot":2,"custom":false,"installed":false},
        {"key":"aider","name":"Aider","icon":"icons/agent.svg","tint":true,"run":["aider","--model","gpt 5"],"slot":5,"custom":true,"installed":true},
        {"key":"pi","name":"Pi","icon":"icons/pi.svg","tint":true,"run":["pi"],"slot":null,"custom":false,"installed":true}
    ])
}

fn agents_values() -> BTreeMap<String, Value> {
    let mut p = props();
    p["section"] = json!("agents");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("knownAgentsList".into(), agents_fixture());
    values
}

#[gpui::test]
fn new_menu_shows_the_real_slot_keys_the_custom_agents_and_add_agent(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    values.insert("knownAgentsList".into(), agents_fixture());
    let setup = "const real = this.row.bind(this); this.row = (id, icon, name, action, hint, enabled) => { if (id === 'add-agent') this.press = action; return real(id, icon, name, action, hint, enabled); };";
    let (trees, calls) = describe_pressing(cx, &staged, "mods/new-menu", values, None, setup, 1);
    let tree = &trees[0];
    // The key shown is the one bound to the slot (not the row's place); an agent in no slot shows none.
    for text in ["Claude Code", "Ctrl+Shift+1", "Codex", "not installed", "Aider", "Ctrl+Shift+5", "Add agent\u{2026}"] {
        assert!(tree.contains(text), "missing {text}: {tree}");
    }
    assert!(!tree.contains("Ctrl+Shift+2"), "an agent that is not installed shows no key: {tree}");
    let c = calls.borrow();
    let hit = c.effects.iter().find(|(n, _)| n == "run").unwrap_or_else(|| panic!("no run: {:?}", c.effects));
    assert_eq!(Value::Array(hit.1.clone()), json!(["app.settings", {"section":"agents"}]), "{:?}", c.effects);
}

#[gpui::test]
fn palette_offers_a_new_session_for_each_installed_or_own_agent_with_its_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The agents arrive asynchronously: look after the later presses. Each is searched by name, so
    // the many "Sessions" commands can't push it below the rows the palette draws.
    let search = |cx: &mut TestAppContext, query: &str| {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("knownAgentsList".into(), agents_fixture());
        let (trees, _) = describe_pressing(cx, &staged, "frame/palette", values, None, &format!("this.query = '{query}';"), 2);
        trees.last().unwrap().clone()
    };
    // The title is drawn in pieces around the matched letters ("New\u{a0}", "Claude", "\u{a0}Code\u{a0}session").
    for (query, name, key) in [("claude", "Claude", "1"), ("aider", "Aider", "5")] {
        let tree = search(cx, query);
        for text in ["text \"New\\u{a0}\"".to_owned(), format!("text \"{name}\""), "session".to_owned(), "text \"Agent\"".to_owned(), "text \"ctrl\"".to_owned(), "text \"shift\"".to_owned(), format!("text \"{key}\"")] {
            assert!(tree.contains(&text), "{query}: missing {text}: {tree}");
        }
    }
    let tree = search(cx, "codex");
    assert!(!tree.contains("text \"Agent\""), "Codex is not installed, so no agent row: {tree}");
}

#[test]
fn the_agents_page_refuses_every_key_of_the_built_in_program_table() {
    let page = include_str!("../../defaults/frame/settings/agents.js");
    let table: Value = serde_json::from_str(include_str!("../../defaults/programs.json")).unwrap();
    for key in table["programs"].as_object().unwrap().keys() {
        assert!(page.contains(&format!("\"{key}\"")), "{key} is missing from BUILT_IN in agents.js");
    }
}

#[gpui::test]
fn agents_page_lists_the_slots_with_keys_commands_and_who_can_be_edited(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = describe_pressing(cx, &staged, "frame/settings", agents_values(), None, "", 0);
    let tree = &trees[0];
    for text in ["Agents", "ctrl+shift+1", "Claude Code", "claude", "ctrl+shift+5", "Aider", "aider --model gpt 5", "installed", "not installed", "built in", "ag-edit-aider", "ag-rm-aider", "ag-add"] {
        assert!(tree.contains(text), "missing {text}: {tree}");
    }
    assert!(!tree.contains("ag-edit-claude") && !tree.contains("ag-rm-claude"), "a built-in agent is not editable: {tree}");
    assert!(!tree.contains("ag-pi"), "an agent in no slot and not the person's own is not listed: {tree}");
}

const AGENTS_FILE: &str = "/fixture/app/programs.json";

// Fills the form as a person would and saves, then describes the page.
fn agents_save(name: &str, command: &str) -> String {
    format!(
        "this.press = (_e, cx) => {{ this.ag.open(null, cx); this.ag.name.set_value({}); this.ag.command.set_value({}); this.press = (_e, cx) => this.ag.save(cx); }};",
        serde_json::to_string(name).unwrap(),
        serde_json::to_string(command).unwrap()
    )
}

#[gpui::test]
fn agents_page_adds_an_agent_with_its_quoted_command_as_argv_after_the_others_keeping_what_the_file_has(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let before = r#"{"shells":["zz"],"programs":{"old":{"name":"Old","run":["old"],"order":4,"icon":"x.svg","extra":true}}}"#;
    let (_, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], &agents_save("My Agent", "aider --model \"gpt 5\" 'a b' C:\\tools\\x"), 2);
    let c = calls.borrow();
    assert_eq!(c.writes.len(), 1, "{:?}", c.writes);
    assert_eq!(c.writes[0].0, AGENTS_FILE);
    assert_eq!(
        serde_json::from_str::<Value>(&c.writes[0].1).unwrap(),
        json!({"shells":["zz"],"programs":{
            "old":{"name":"Old","run":["old"],"order":4,"icon":"x.svg","extra":true},
            "my-agent":{"name":"My Agent","run":["aider","--model","gpt 5","a b","C:\\tools\\x"],"order":5}}})
    );
    // Created from nothing when the file is missing.
    drop(c);
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", agents_values(), None, &agents_save("Solo", "solo"), 2);
    let c = calls.borrow();
    assert_eq!(serde_json::from_str::<Value>(&c.writes[0].1).unwrap(), json!({"programs":{"solo":{"name":"Solo","run":["solo"],"order":1}}}));
}

#[gpui::test]
fn agents_page_refuses_bad_names_and_commands_and_writes_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "w ".repeat(33);
    let cases: Vec<(String, String, &str)> = vec![
        ("Mine".into(), "".into(), "Enter the command"),
        ("Mine".into(), "   ".into(), "Enter the command"),
        ("".into(), "x".into(), "Enter a name"),
        ("Claude".into(), "x".into(), "built-in agent"),
        ("Vim".into(), "x".into(), "built-in agent"),
        ("Mine".into(), "x \"unclosed".into(), "quote is not closed"),
        ("Mine".into(), long, "At most 32 words"),
        ("x".repeat(41), "x".into(), "at most 40"),
        ("Old".into(), "x".into(), "exists"),
    ];
    let before = r#"{"programs":{"old":{"name":"Old","run":["old"]}}}"#;
    for (name, command, message) in &cases {
        let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], &agents_save(name, command), 2);
        assert!(trees[2].contains(message), "{name:?} {command:?}: {}", trees[2]);
        assert!(calls.borrow().writes.is_empty(), "{name:?} {command:?}: {:?}", calls.borrow().writes);
    }
    // A line break and a control character, which the one-line field would not take.
    for text in ["a\nb", "a\u{7}b"] {
        let setup = format!("{} this.ag.command.value = () => {};", agents_save("Mine", "x"), serde_json::to_string(text).unwrap());
        let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], &setup, 2);
        assert!(trees[2].contains("one line") || trees[2].contains("control character"), "{text:?}: {}", trees[2]);
        assert!(calls.borrow().writes.is_empty(), "{text:?}");
    }
}

#[gpui::test]
fn agents_page_never_overwrites_a_damaged_programs_file_and_shows_why(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for damaged in ["{not json", "[]", r#"{"programs":[]}"#] {
        let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, damaged)], &agents_save("Mine", "mine"), 2);
        assert!(trees[0].contains("can't be read") && trees[2].contains("can't be read"), "{damaged}: {}", trees[2]);
        assert!(!trees[0].contains("ag-add"), "adding is off: {}", trees[0]);
        let c = calls.borrow();
        assert!(c.writes.is_empty(), "{damaged}: {:?}", c.writes);
        assert_eq!(c.files.get(AGENTS_FILE).map(String::as_str), Some(damaged), "byte-identical");
    }
}

#[gpui::test]
fn agents_page_removes_only_the_chosen_own_agent_and_keeps_the_rest(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let before = r#"{"programs":{"aider":{"name":"Aider","run":["aider"],"order":1},"other":{"name":"Other","run":["o"],"order":2}}}"#;
    let (_, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], "this.press = (_e, cx) => this.ag.remove('aider', cx);", 1);
    let c = calls.borrow();
    assert_eq!(c.writes.len(), 1, "{:?}", c.writes);
    assert_eq!(serde_json::from_str::<Value>(&c.writes[0].1).unwrap(), json!({"programs":{"other":{"name":"Other","run":["o"],"order":2}}}));
}

#[gpui::test]
fn new_menu_lists_every_slot_dimmed_when_missing_then_installed_agents_and_never_unslotted_missing_ones(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    values.insert("knownAgentsList".into(), json!([
        {"key":"claude","name":"Claude Code","icon":"icons/claude.svg","tint":false,"run":["claude"],"slot":1,"custom":false,"installed":true},
        {"key":"gemini","name":"Gemini","icon":"icons/gemini.svg","tint":true,"run":["gemini"],"slot":4,"custom":false,"installed":false},
        {"key":"cursor","name":"Cursor","icon":"icons/cursor.svg","tint":true,"run":["cursor-agent"],"slot":null,"custom":false,"installed":false},
        {"key":"pi","name":"Pi","icon":"icons/pi.svg","tint":true,"run":["pi"],"slot":null,"custom":false,"installed":true}
    ]));
    let (trees, _) = describe_pressing(cx, &staged, "mods/new-menu", values, None, "", 0);
    let tree = &trees[0];
    for text in ["Claude Code", "Gemini", "not installed", "Pi"] {
        assert!(tree.contains(text), "missing {text}: {tree}");
    }
    assert!(!tree.contains("Cursor"), "an agent with no slot that is not installed is not offered: {tree}");
}

#[gpui::test]
fn agents_page_shows_a_saved_agent_at_once_and_states_in_full(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = describe_pressing(cx, &staged, "frame/settings", agents_values(), None, &agents_save("Mine", "mine --x"), 2);
    let tree = trees.last().unwrap();
    assert!(tree.contains("ag-mine"), "the new agent is listed without waiting for the app: {tree}");
    assert!(tree.contains("[installed]") && tree.contains("[not installed]"), "{tree}");
}

#[gpui::test]
fn welcome_names_the_real_guide_path_under_a_moved_home(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    values.insert("appHome".into(), json!("/elsewhere/hx"));
    let (trees, _) = describe_pressing(cx, &staged, "frame/welcome", values, None, "this.page = 4;", 0);
    assert!(trees[0].contains("Read /elsewhere/hx/AGENTS.md,"), "{}", trees[0]);
    let (trees, _) = describe_pressing(cx, &staged, "frame/welcome", fixture(true, props(), updates("current", "current")), None, "this.page = 4;", 0);
    assert!(trees[0].contains("Read ~/app/AGENTS.md,"), "{}", trees[0]);
}

fn press_button(id: &str) -> String {
    format!("const real = this.button.bind(this); this.button = (t, id, label, onClick) => {{ if (id === '{id}') this.press = onClick; return real(t, id, label, onClick); }};")
}

#[gpui::test]
fn settings_info_is_layout_c_a_banner_and_four_cards_and_no_account(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let two = account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1"));
    let tree = info_account_tree(cx, &staged, two, None);
    for text in [
        "HyperOx", "st-info-version", "v0.1.0", "Agentic development environment",
        "About", "Resources", "Partners", "Privacy", "st-analytics", "st-analytics-info",
        "Currently closed source (open source soon)", "v0.1.0 \u{b7} core", "open-source notices",
    ] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    assert!(tree.find("HyperOx").unwrap() < tree.find("About").unwrap(), "the banner is above the cards: {tree}");
}

#[gpui::test]
fn settings_info_has_no_account_card_signed_in_or_out_and_keeps_its_cards(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, account) in [
        ("none", account_value(&[], None)),
        ("accounts but none current", account_value(&[("u1", "password", "ann")], None)),
        ("signed in", account_value(&[("u1", "google.com", "vijay")], Some("u1"))),
    ] {
        let tree = info_account_tree(cx, &staged, account, None);
        for text in ["st-acct-", "Not signed in", "Switch", "Sign in", "Sign out", "vijay"] {
            assert!(!tree.contains(text), "{label}: {text:?} moved to Profile: {tree}");
        }
        assert!(tree.contains("st-info-install") && tree.contains("st-analytics"), "{label}: the cards stay: {tree}");
    }
}

#[gpui::test]
fn settings_profile_is_the_first_nav_item_and_look_stays_the_default(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p.as_object_mut().unwrap().remove("section");
    let tree = describe(cx, &staged, "frame/settings", true, p, updates("current", "current"), None).unwrap();
    assert!(tree.contains("st-s-profile") && tree.contains("Profile"), "{tree}");
    assert!(tree.find("st-s-profile").unwrap() < tree.find("st-s-look").unwrap(), "Profile is above Look: {tree}");
    assert!(!tree.contains("st-prof-") && !tree.contains("st-acct-"), "Settings still opens on Look: {tree}");
    let tree = profile_tree(cx, &staged, account_value(&[], None), None);
    assert!(tree.contains("st-prof-title"), "section profile opens the Profile page: {tree}");
}

#[gpui::test]
fn settings_profile_signed_in_shows_the_account_the_included_features_and_the_remove_row(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let two = account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1"));
    let tree = profile_tree(cx, &staged, two, None);
    for text in [
        "vijay", "vijay@example.com", "Google", "Signed in with Google", "st-acct-name", "st-acct-email", "st-acct-provider",
        "st-acct-switch", "Switch", "st-acct-signout", "Sign out",
        "Included with your account", "st-prof-tokens", "Token saving", "st-prof-observe", "Observability engine",
        "st-prof-pii", "Blockchain security for PII masking", "included", "st-prof-pairing", "Phone and Telegram pairing",
        "st-prof-remote", "Set up in Remote", "This computer", "st-acct-remove", "Remove from this computer",
    ] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    // The menu and the confirmation are closed until asked; the account's tokens are never shown.
    for text in ["st-acct-pick-", "st-acct-add", "st-acct-confirm", "st-acct-remove-yes", "Not signed in", "st-prof-signin", "Turned on when you sign in", "needs sign-in", "Your local profile data"] {
        assert!(!tree.contains(text), "{text:?} is not shown at first: {tree}");
    }
    assert!(!tree.contains("GitHub"), "the other account is only in the Switch menu: {tree}");
    assert!(tree.find("st-acct-name").unwrap() < tree.find("Included with your account").unwrap(), "who is above the features: {tree}");
}

#[gpui::test]
fn settings_profile_without_an_account_says_so_offers_sign_in_and_shows_the_features_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, account, switch) in [
        ("none", account_value(&[], None), false),
        ("accounts but none current", account_value(&[("u1", "password", "ann")], None), true),
    ] {
        let tree = profile_tree(cx, &staged, account, None);
        for text in [
            "st-prof-title", "You're using HyperOx without an account", "Your spaces, terminals and agents work as usual. Sign in to turn on the features below.",
            "st-prof-signin", "Sign in with your browser", "Opens pavii.tech. Use Google, GitHub or email.",
            "Turned on when you sign in", "st-prof-tokens", "Token saving", "st-prof-observe", "Observability engine", "st-prof-pii",
            "Blockchain security for PII masking", "off", "st-prof-pairing", "Phone and Telegram pairing", "needs sign-in",
        ] {
            assert!(tree.contains(text), "{label}: {text:?}: {tree}");
        }
        assert!(tree.lines().find(|l| l.contains("\"st-prof-signin\"")).is_some_and(|l| l.contains(":on_click(fn)")), "{label}: {tree}");
        for text in ["Not signed in", "Included", "included", "Set up in Remote", "st-acct-signout", "st-acct-remove", "st-prof-cancel"] {
            assert!(!tree.contains(text), "{label}: {text:?}: {tree}");
        }
        assert_eq!(tree.contains("st-acct-switch"), switch, "{label}: saved accounts can be switched to: {tree}");
    }
}

#[gpui::test]
fn settings_profile_sign_in_starts_the_browser_sign_in_and_waiting_shows_only_cancel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_out = || profile_values(account_value(&[], None));
    // The sign-in button's handler is `this.signIn`.
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", signed_out(), None, "this.press = (_e, cx) => this.signIn(cx);", 1);
    let names: Vec<String> = calls.borrow().effects.iter().map(|(n, _)| n.clone()).collect();
    assert_eq!(names, ["accountSignIn"], "{:?}", calls.borrow().effects);
    // While it waits: the line, Cancel, and no second way to start another.
    let (trees, _) = describe_pressing(cx, &staged, "frame/settings", signed_out(), None, "this.signingIn = true;", 0);
    for text in ["Finish signing in using your browser", "st-prof-cancel", "Cancel", "st-prof-title"] {
        assert!(trees[0].contains(text), "{text:?}: {}", trees[0]);
    }
    for text in ["st-prof-signin", "Sign in with your browser", "st-acct-switch"] {
        assert!(!trees[0].contains(text), "{text:?} while waiting: {}", trees[0]);
    }
    // Signed in, adding an account waits under the header; the account stays.
    let signed_in = profile_values(account_value(&[("u1", "google.com", "vijay")], Some("u1")));
    let (trees, _) = describe_pressing(cx, &staged, "frame/settings", signed_in, None, "this.signingIn = true;", 0);
    for text in ["Finish signing in using your browser", "st-prof-cancel", "st-acct-name", "vijay", "Included with your account"] {
        assert!(trees[0].contains(text), "{text:?}: {}", trees[0]);
    }
}

#[gpui::test]
fn settings_profile_cancel_calls_account_cancel_sign_in_and_starts_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.signingIn = true; {}", press_button("st-prof-cancel"));
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", profile_values(account_value(&[], None)), None, &setup, 1);
    let names: Vec<String> = calls.borrow().effects.iter().map(|(n, _)| n.clone()).collect();
    assert_eq!(names, ["accountCancelSignIn"], "{:?}", calls.borrow().effects);
}

#[gpui::test]
fn settings_profile_set_up_in_remote_goes_to_the_remote_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_in = profile_values(account_value(&[("u1", "google.com", "vijay")], Some("u1")));
    let (trees, _) = describe_pressing(cx, &staged, "frame/settings", signed_in, None, &press_button("st-prof-remote"), 1);
    assert!(trees[0].contains("st-prof-remote"), "{}", trees[0]);
    assert!(trees[1].contains("Control your terminals from your phone") && !trees[1].contains("Included with your account"), "{}", trees[1]);
}

#[gpui::test]
fn settings_profile_esc_closes_the_menu_then_the_confirm_then_cancels_the_sign_in_then_closes_settings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_in = || profile_values(account_value(&[("u1", "google.com", "vijay")], Some("u1")));
    // Everything open at once; each Esc undoes one, in that order. `escapeAccount` is what the key handler calls.
    let esc = |n: usize| {
        format!(
            "this.acctMenu = 'switch'; this.acctConfirm = 'u1'; this.signingIn = true; this.left = {n}; \
             const go = (_e, cx) => {{ this.escapeAccount(); if (--this.left > 0) this.press = go; }}; if (this.left > 0) this.press = go;"
        )
    };
    // The Switch menu is never drawn while a sign-in waits (it holds "Add account"), so it is hidden from the start;
    // the first Esc still goes to it (the confirm stays), which keeps the order.
    for (n, menu, confirm, waiting, cancels) in [(0, false, true, true, 0), (1, false, true, true, 0), (2, false, false, true, 0), (3, false, false, true, 1)] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", signed_in(), None, &esc(n), 3);
        let tree = trees.last().unwrap();
        assert_eq!(tree.contains("st-acct-menu"), menu, "{n} Esc: {tree}");
        assert_eq!(tree.contains("st-acct-confirm"), confirm, "{n} Esc: {tree}");
        assert_eq!(tree.contains("Finish signing in using your browser"), waiting, "{n} Esc: {tree}");
        let cancelled = calls.borrow().effects.iter().filter(|(name, _)| name == "accountCancelSignIn").count();
        assert_eq!(cancelled, cancels, "{n} Esc: {:?}", calls.borrow().effects);
        assert!(!calls.borrow().effects.iter().any(|(name, _)| name == "closeOverlay"), "{n} Esc: Settings stays open: {:?}", calls.borrow().effects);
    }
    // With nothing open Esc falls through to closing Settings, and the key handler tries the account first.
    let main = include_str!("../../defaults/frame/settings/main.js");
    assert!(main.contains("else if (!this.escapeAccount()) return this.close();"), "the Esc order is in the key handler");
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", signed_in(), None, "this.press = (_e, cx) => { if (!this.escapeAccount()) this.close(); };", 1);
    assert!(calls.borrow().effects.iter().any(|(name, _)| name == "closeOverlay"), "{:?}", calls.borrow().effects);
}

#[gpui::test]
fn settings_profile_switch_menu_lists_accounts_with_a_check_on_the_current_and_add_account(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let accounts = account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam"), ("u3", "password", "ann")], Some("u2"));
    let tree = profile_tree(cx, &staged, accounts, Some("this.acctMenu = 'switch';"));
    for text in ["st-acct-menu", "st-acct-pick-u1", "st-acct-pick-u2", "st-acct-pick-u3", "st-acct-current-u2", "st-acct-add", "Add account", "GitHub", "Email", "Google"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    assert_eq!(tree.matches("st-acct-current-").count(), 1, "one check, on the current account: {tree}");
    assert!(!tree.contains("st-acct-current-u1") && !tree.contains("st-acct-current-u3"), "{tree}");
    assert!(!tree.contains("st-acct-confirm") && !tree.contains("st-acct-remove-yes"), "{tree}");
}

#[gpui::test]
fn settings_profile_remove_asks_first_and_says_what_is_deleted(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let accounts = || account_value(&[("u1", "google.com", "vijay")], Some("u1"));
    let tree = profile_tree(cx, &staged, accounts(), None);
    assert!(tree.contains("st-acct-remove") && tree.contains("Remove from this computer"), "{tree}");
    assert!(!tree.contains("st-acct-confirm") && !tree.contains("Your local profile data"), "no remove without the confirm step: {tree}");
    let tree = profile_tree(cx, &staged, accounts(), Some("this.acctConfirm = 'u1';"));
    assert!(
        tree.contains("Remove vijay from this computer? Your local profile data for this account is deleted; your online account stays."),
        "{tree}"
    );
    assert!(tree.contains("st-acct-confirm") && tree.contains("st-acct-remove-yes") && tree.contains("st-acct-remove-no"), "{tree}");
    // A confirmation left for another account is not shown for this one.
    let tree = profile_tree(cx, &staged, accounts(), Some("this.acctConfirm = 'someone-else';"));
    assert!(!tree.contains("st-acct-confirm"), "{tree}");
}

#[gpui::test]
fn settings_info_privacy_text_names_the_account_id_and_keeps_the_rest_word_for_word(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = info_account_tree(cx, &staged, account_value(&[], None), Some("this.analyticsAbout = true;"));
    for text in [ANALYTICS_ABOUT[0], ANALYTICS_ABOUT[1], ANALYTICS_ABOUT[2], "When you're signed in, your usage is linked to your HyperOx account ID (not your email)."] {
        assert!(tree.contains(text), "{text}: {tree}");
    }
}

#[gpui::test]
fn settings_profile_shows_a_very_long_name_and_email_whole_and_keeps_its_buttons(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let name = format!("Ana Mar\u{ed}a {}", "L\u{f3}pez-Garc\u{ed}a ".repeat(30)).trim_end().to_string();
    let email = format!("{name}@example.com");
    let account = account_value(&[("u1", "google.com", name.as_str())], Some("u1"));
    let tree = profile_tree(cx, &staged, account.clone(), None);
    for text in [name.as_str(), email.as_str(), "st-acct-name", "st-acct-email", "st-acct-switch", "st-acct-signout", "Google", "st-acct-remove"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    let tree = info_account_tree(cx, &staged, account, None);
    for text in ["About", "Privacy"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
}

#[gpui::test]
fn settings_profile_without_a_name_shows_the_email_and_without_either_says_account(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let only = |email: Value, provider: &str| {
        let a = json!({"uid":"u1","provider":provider,"name":null,"email":email,"picture":null});
        json!({"current": a.clone(), "accounts": [a]})
    };
    // The header between the name and the buttons.
    let card = |tree: &str| {
        let (start, end) = (tree.find("st-acct-name").unwrap_or_else(|| panic!("{tree}")), tree.find("st-acct-switch").unwrap_or_else(|| panic!("{tree}")));
        assert!(start < end, "the name is above the buttons: {tree}");
        tree[start..end].to_string()
    };
    let tree = profile_tree(cx, &staged, only(json!("ann@example.com"), "password"), None);
    let shown = card(&tree);
    assert!(shown.contains("ann@example.com") && shown.contains("st-acct-email") && shown.contains("Email"), "{shown}");
    assert!(!tree.contains("Not signed in") && tree.contains("st-acct-signout"), "{tree}");
    for email in [Value::Null, json!("")] {
        let tree = profile_tree(cx, &staged, only(email.clone(), "github.com"), None);
        let shown = card(&tree);
        assert!(shown.contains("Account") && shown.contains("GitHub"), "{email}: {shown}");
        assert!(!tree.contains("st-acct-email") && !tree.contains("Not signed in"), "{email}: {tree}");
    }
}

// The Remote page with the bridge answering `ls`, and `account` replaced.
fn describe_remote_account(cx: &mut TestAppContext, staged: &Staged, account: Value, ls: Value) -> String {
    describe_remote_account_themed(cx, staged, account, ls, &[])
}

// The same, with some theme colours replaced (a light theme, say).
fn describe_remote_account_themed(cx: &mut TestAppContext, staged: &Staged, account: Value, ls: Value, colors: &[(&str, &str)]) -> String {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies = remote_replies(ls, json!([])).into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let mut p = props();
    p["section"] = json!("remote");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("account".into(), account);
    for (key, color) in colors {
        values.get_mut("theme").unwrap()[*key] = json!(color);
    }
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls))
        .unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), staged.wrapper("frame/settings", ""), policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    tree
}

#[gpui::test]
fn settings_remote_pairing_is_gated_on_signing_in_but_existing_pairings_stay(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let paired = json!([{"id":"i1","transport":"telegram","user_id":"42","label":"me","paired_at_ms":1700000000000i64}]);
    let signed_out = account_value(&[], None);
    for (label, ids) in [("no pairings", json!([])), ("one pairing", paired)] {
        let tree = describe_remote_account(cx, &staged, signed_out.clone(), bridge_ls(ids.clone(), false, "set"));
        assert!(tree.contains("Sign in to pair a phone or Telegram.") && tree.contains("st-r-signin"), "{label}: {tree}");
        assert!(tree.contains("st-r-pair") && tree.contains("st-r-web-start"), "{label}: the buttons are there, disabled: {tree}");
        // Disabled: the standard disabled colours (VQA-POLISH-1 D3: no opacity), no pointer, no click handler.
        let pair_line = tree.lines().find(|l| l.contains("\"st-r-pair\"")).unwrap_or_else(|| panic!("{label}: {tree}"));
        assert!(!pair_line.contains(".opacity[") && !pair_line.contains(":on_click(fn)") && !pair_line.contains(".cursor_pointer"), "{label}: {pair_line}");
        let web_line = tree.lines().find(|l| l.contains("\"st-r-web-start\"")).unwrap_or_else(|| panic!("{label}: {tree}"));
        assert!(!web_line.contains(".opacity[") && !web_line.contains(":on_click(fn)"), "{label}: {web_line}");
        if ids != json!([]) {
            assert!(tree.contains("Paired with 1 account") && tree.contains("st-r-unpair-i1") && tree.contains("st-r-lock"), "{label}: existing pairings keep working: {tree}");
        }
        // Signed in: no note, live buttons.
        let tree = describe_remote_account(cx, &staged, account_value(&[("u1", "google.com", "vijay")], Some("u1")), bridge_ls(ids, false, "set"));
        assert!(!tree.contains("Sign in to pair") && !tree.contains("st-r-signin"), "{label}: {tree}");
        let pair_line = tree.lines().find(|l| l.contains("\"st-r-pair\"")).unwrap_or_else(|| panic!("{label}: {tree}"));
        assert!(pair_line.contains(":on_click(fn)") && !pair_line.contains(".opacity["), "{label}: {pair_line}");
    }
}

// VQA-POLISH-1 D3: a disabled Start/Pair is drawn in the theme's own disabled colours, never faded, in dark and light.
#[gpui::test]
fn settings_remote_disabled_buttons_use_the_theme_disabled_colours_in_dark_and_light(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let light: &[(&str, &str)] = &[("raised", "#dfdfdf"), ("dim", "#6b6b6b"), ("border", "#c8c8c8"), ("foreground", "#1c1c1c")];
    for (label, colors) in [("dark", &[][..]), ("light", light)] {
        let mut theme = fixture(true, props(), updates("current", "current"))["theme"].clone();
        for (key, color) in colors {
            theme[*key] = json!(color);
        }
        let tree = describe_remote_account_themed(cx, &staged, account_value(&[], None), bridge_ls(json!([]), false, "set"), colors);
        for id in ["st-r-pair", "st-r-web-start"] {
            let quoted = format!("\"{id}\"");
            let line = tree.lines().find(|l| l.contains(&quoted)).unwrap_or_else(|| panic!("{label} {id}: {tree}"));
            assert!(!line.contains(".opacity["), "{label} {id}: no opacity hack: {line}");
            for (call, key) in [("text_color", "dim"), ("bg", "raised"), ("border_color", "border")] {
                let want = format!(".{call}[Str({})]", theme[key]);
                assert!(line.contains(&want), "{label} {id}: {want}: {line}");
            }
            assert!(!line.contains(":on_click(fn)") && !line.contains(".cursor_pointer"), "{label} {id}: {line}");
        }
    }
}

// VQA-POLISH-1 D3: the "How to use" button sits in its own padded row, apart from the heading above it.
#[gpui::test]
fn settings_remote_how_to_use_row_is_spaced_from_its_heading(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    for setup in ["", "this.showHelp = true;"] {
        let (tree, _) = describe_remote(cx, &staged, &replies, setup);
        let lines: Vec<&str> = tree.lines().collect();
        let at = lines.iter().position(|l| l.contains("\"st-r-help\"")).unwrap_or_else(|| panic!("{setup:?}: {tree}"));
        let indent = |l: &str| l.len() - l.trim_start().len();
        let parent = lines[..at].iter().rev().find(|&&l| indent(l) < indent(lines[at])).unwrap_or_else(|| panic!("{setup:?}: no parent: {tree}"));
        assert!(parent.contains(".pt[Number(8.0)]") && parent.contains(".pb[Number(14.0)]"), "{setup:?}: {parent}");
    }
}

// VQA-POLISH-1 D5: unlocked with no devices says Unlocked, unlocked with devices says On, locked is unchanged either way.
#[gpui::test]
fn settings_remote_status_reads_unlocked_on_or_locked(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let paired = json!([{"id":"i1", "transport":"telegram", "user_id":"42", "label":"My phone", "paired_at_ms":1700000000000i64}]);
    let status = |cx: &mut TestAppContext, ids: Value, locked: bool| describe_remote(cx, &staged, &remote_replies(bridge_ls(ids, locked, "set"), json!([])), "").0;
    let tree = status(cx, json!([]), false);
    assert!(tree.contains("Remote control: Unlocked") && tree.contains("No devices paired yet."), "no devices: {tree}");
    assert!(!tree.contains("Remote control: On") && !tree.contains("Paired devices can reach your terminals."), "no devices: {tree}");
    assert!(tree.contains("st-r-lock"), "it can still be locked: {tree}");
    let tree = status(cx, paired.clone(), false);
    assert!(tree.contains("Remote control: On") && tree.contains("Paired devices can reach your terminals."), "one device: {tree}");
    assert!(!tree.contains("Remote control: Unlocked") && !tree.contains("No devices paired yet."), "one device: {tree}");
    for (label, ids) in [("locked, one device", paired), ("locked, no devices", json!([]))] {
        let tree = status(cx, ids, true);
        assert!(tree.contains("Remote control: Locked") && tree.contains("until you unlock.") && tree.contains("Unlock"), "{label}: {tree}");
        assert!(!tree.contains("Remote control: On") && !tree.contains("Remote control: Unlocked") && !tree.contains("No devices paired yet."), "{label}: {tree}");
    }
}

// VQA-POLISH-1 D6: the Info tile and the welcome header draw the HyperOx mark in the theme's foreground, no PNG.
#[gpui::test]
fn settings_info_and_welcome_use_the_theme_coloured_mark_in_dark_and_light(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mark = "mods/workspace-chrome/hyperox-mark.svg";
    for (theme, foreground) in [("dark", "#ededed"), ("light", "#1c1c1c")] {
        for (entry, section, size) in [("frame/settings", Some("info"), 26.0), ("frame/welcome", None, 20.0)] {
            let mut p = props();
            if let Some(section) = section {
                p["section"] = json!(section);
            }
            let mut values = fixture(true, p, updates("current", "current"));
            values.get_mut("theme").unwrap()["foreground"] = json!(foreground);
            let tree = describe_with_values(cx, &staged, entry, values, None).unwrap_or_else(|e| panic!("{theme} {entry}: {e:#}"));
            let sized = format!(".size[Number({size:?})]");
            let logo = tree.lines().find(|l| l.contains(mark) && l.contains(&sized)).unwrap_or_else(|| panic!("{theme} {entry}: no {size} px mark: {tree}"));
            assert!(logo.trim_start().starts_with("svg"), "{theme} {entry}: an svg, not an image: {logo}");
            assert!(logo.contains(&format!(".text_color[Str(\"{foreground}\")]")), "{theme} {entry}: coloured by the foreground: {logo}");
            assert!(!tree.contains("hyperox.png"), "{theme} {entry}: no PNG logo: {tree}");
        }
    }
}

#[gpui::test]
fn settings_remote_sign_in_note_opens_profile_and_starts_no_sign_in(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("remote");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("account".into(), account_value(&[], None));
    // The page is shown once the bridge has answered; the fixture's core does not, so it is given.
    let setup = format!("this.remote = {{identities: [], locked: false, telegram_token: 'set'}}; {}", press_button("st-r-signin"));
    let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", values, None, &setup, 1);
    assert!(trees[0].contains("Sign in to pair a phone or Telegram.") && trees[0].contains("st-r-signin"), "{}", trees[0]);
    assert!(trees[1].contains("st-prof-title") && trees[1].contains("st-prof-signin") && !trees[1].contains("st-r-signin"), "{}", trees[1]);
    assert!(!calls.borrow().effects.iter().any(|(name, _)| name.starts_with("account")), "no sign-in starts: {:?}", calls.borrow().effects);
}

#[gpui::test]
fn logo_menu_shows_the_current_account_the_others_and_the_account_actions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut menu = |account: Value, setup: Option<&str>| {
        let mut values = fixture(true, json!({"menu":"account","overlay":"o1"}), updates("current", "current"));
        values.insert("account".into(), account);
        describe_with_values(cx, &staged, "frame/account", values, setup).unwrap()
    };
    let tree = menu(account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1")), None);
    for text in ["account-menu", "vijay", "Google", "account-switch-u2", "sam", "GitHub", "account-settings", "Account settings", "account-signout", "Sign out"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    assert!(!tree.contains("account-switch-u1") && !tree.contains("account-add"), "the current account is not offered as a switch, and adding is in Profile: {tree}");
    assert!(!tree.contains("st-info") && !tree.contains("search"), "it is the menu, not the bar: {tree}");
    // Signed out: no name, no Sign out; the one item is "Sign in".
    let tree = menu(account_value(&[], None), None);
    assert!(tree.contains("Not signed in") && tree.contains("account-settings") && tree.contains("Sign in") && !tree.contains("Account settings"), "{tree}");
    assert!(!tree.contains("account-signout") && !tree.contains("account-switch-"), "{tree}");
}

#[gpui::test]
fn logo_menu_choices_close_the_menu_then_switch_or_open_settings_profile(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, effect, args) in [
        ("account-switch-u2", "accountSwitch", json!(["u2"])),
        ("account-signout", "accountSignOut", json!(["u1"])),
        ("account-settings", "run", json!(["app.settings", {"section":"profile"}])),
    ] {
        let mut values = fixture(true, json!({"menu":"account","overlay":"o1"}), updates("current", "current"));
        values.insert("account".into(), account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1")));
        let setup = format!(
            "const real = this.row.bind(this); \
             this.row = (id, label, hint, action) => {{ if (id === '{id}') this.press = action; return real(id, label, hint, action); }};"
        );
        let (_, calls) = describe_pressing(cx, &staged, "frame/account", values, None, &setup, 1);
        let c = calls.borrow();
        let names: Vec<&str> = c.effects.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"closeOverlay"), "{id}: the menu closes: {:?}", c.effects);
        let hit = c.effects.iter().find(|(n, _)| n == effect).unwrap_or_else(|| panic!("{id}: no {effect}: {:?}", c.effects));
        assert_eq!(Value::Array(hit.1.clone()), args, "{id}: {:?}", c.effects);
        assert!(!names.contains(&"accountSignIn"), "{id}: signing in is only on the Profile page: {:?}", c.effects);
    }
}

#[gpui::test]
fn logo_menu_is_not_drawn_in_the_bar_and_the_brand_is_clickable(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe(cx, &staged, "mods/workspace-chrome", true, props(), updates("current", "current"), None).unwrap();
    assert!(tree.contains("\"brand\"") && tree.contains("HyperOx"), "{tree}");
    assert!(!tree.contains("account-menu") && !tree.contains("account-add"), "the menu opens in its own popup: {tree}");
}

#[gpui::test]
fn logo_menu_waits_while_an_account_change_runs_and_the_user_mod_only_opens_the_frame(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, json!({"overlay":"o1"}), updates("current", "current"));
    values.insert("account".into(), account_value(&[("u1", "google.com", "vijay")], Some("u1")));
    let tree = describe_with_values(cx, &staged, "frame/account", values, Some("this.busy = true;")).unwrap();
    assert!(tree.contains("Waiting") && !tree.contains("account-add") && !tree.contains("account-signout"), "{tree}");
    // The logo only opens the frame: the mods/ copy (a person's to edit) has no account calls to use.
    let chrome = include_str!("../../defaults/mods/workspace-chrome/main.js");
    assert!(chrome.contains("mod: \"frame-account\"") && !chrome.contains("account(") && !chrome.contains("accountSign") && !chrome.contains("accountSwitch"), "{chrome}");
}

#[gpui::test]
fn settings_profile_token_saving_row_shows_the_real_state_signed_in_or_out_and_is_not_a_sign_in_feature(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_in = account_value(&[("u1", "google.com", "vijay")], Some("u1"));
    // Default (no file, empty file, true) is on; only an explicit false is off.
    for (label, account, heading) in [("signed in", signed_in, "Included with your account"), ("signed out", account_value(&[], None), "Turned on when you sign in")] {
        for (file, on) in [(None, true), (Some("{}"), true), (Some(r#"{"token_saver": true}"#), true), (Some(r#"{"token_saver": false}"#), false)] {
            let (trees, _) = describe_pressing(cx, &staged, "frame/settings", profile_values(account.clone()), file, "", 0);
            let tree = &trees[0];
            let at = tree.find("st-prof-tokens").unwrap_or_else(|| panic!("{label} {file:?}: {tree}"));
            let row = &tree[at..tree.find("st-prof-observe").unwrap_or(tree.len())];
            let (shown, hidden) = if on { ("text \"on\"", "text \"off\"") } else { ("text \"off\"", "text \"on\"") };
            assert!(row.contains("Token saving") && row.contains(shown) && !row.contains(hidden), "{label} {file:?}: {row}");
            assert!(at < tree.find(heading).unwrap(), "{label} {file:?}: Token saving sits above the sign-in list: {tree}");
        }
    }
}

#[gpui::test]
fn settings_profile_token_saving_agrees_with_0x_modes_and_the_app_for_values_that_are_not_a_boolean(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_in = account_value(&[("u1", "google.com", "vijay")], Some("u1"));
    // Only false is off. A wrong type is the default, on: in Profile, on the 0x Modes switch, and where the app reads it (bool_or_true).
    let wrong: Vec<String> = [r#"null"#, "0", "1", r#""false""#, r#""off""#, r#""""#, "[]", "{}", "[false]"].iter().map(|v| format!(r#"{{"token_saver": {v}}}"#)).collect();
    for file in &wrong {
        let person: crate::settings::Person = serde_json::from_str(file).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert!(person.token_saver, "{file}: the app reads it as on");
    }
    // A file the page can't read (empty, not JSON, not an object) is the default person too.
    let unreadable = ["", "{not json", "null", "[]", "true", "\u{feff}"];
    for file in wrong.iter().map(String::as_str).chain(unreadable) {
        let (modes, _) = describe_pressing(cx, &staged, "frame/settings", modes_values(), Some(file), TOKEN_SAVER_PRESS, 0);
        assert!(modes[0].contains("st-token-saver-on") && !modes[0].contains("st-token-saver-off"), "{file:?}: 0x Modes: {}", modes[0]);
        for (label, account) in [("signed in", signed_in.clone()), ("signed out", account_value(&[], None))] {
            let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", profile_values(account), Some(file), "", 0);
            let tree = &trees[0];
            // One Token saving row, on, and it is never listed with the sign-in features.
            assert_eq!((tree.matches("st-prof-tokens").count(), tree.matches("Token saving").count()), (1, 1), "{label} {file:?}: {tree}");
            let at = tree.find("st-prof-tokens").unwrap();
            let row = &tree[at..tree.find("st-prof-observe").unwrap_or_else(|| panic!("{label} {file:?}: {tree}"))];
            assert!(row.contains("text \"on\"") && !row.contains("text \"off\""), "{label} {file:?}: {row}");
            assert!(calls.borrow().writes.is_empty(), "{label} {file:?}: showing the row writes nothing: {:?}", calls.borrow().writes);
        }
    }
}

#[gpui::test]
fn settings_profile_with_saved_accounts_but_none_current_lists_them_all_with_no_check(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let saved = account_value(&[("u1", "password", "ann"), ("u2", "github.com", "sam")], None);
    let tree = profile_tree(cx, &staged, saved, Some("this.acctMenu = 'switch';"));
    for text in ["st-prof-title", "st-prof-signin", "st-acct-switch", "st-acct-menu", "st-acct-pick-u1", "st-acct-pick-u2", "ann", "sam", "st-acct-add", "Add account", "Turned on when you sign in", "off"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    for text in ["st-acct-current-", "st-acct-name", "st-acct-signout", "st-acct-remove", "Included with your account", "st-prof-cancel"] {
        assert!(!tree.contains(text), "{text:?}: nobody is current: {tree}");
    }
}

#[gpui::test]
fn settings_profile_waiting_with_the_menu_open_shows_one_cancel_and_no_second_sign_in_button(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = Some("this.signingIn = true; this.acctMenu = 'switch';");
    let tree = profile_tree(cx, &staged, account_value(&[("u1", "password", "ann")], None), setup);
    assert!(tree.contains("Finish signing in using your browser") && tree.contains("st-prof-title"), "{tree}");
    assert_eq!(tree.matches("\"st-prof-cancel\"").count(), 1, "{tree}");
    for text in ["st-prof-signin", "Sign in with your browser", "st-acct-switch", "Waiting\u{2026}"] {
        assert!(!tree.contains(text), "{text:?} while a sign-in waits: {tree}");
    }
    let tree = profile_tree(cx, &staged, account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1")), setup);
    assert!(tree.contains("Finish signing in using your browser") && tree.contains("st-acct-name") && tree.contains("Included with your account"), "{tree}");
    assert_eq!(tree.matches("\"st-prof-cancel\"").count(), 1, "{tree}");
    assert!(!tree.contains("st-prof-signin"), "{tree}");
}

#[gpui::test]
fn settings_profile_a_running_switch_shows_waiting_but_never_cancel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_in = || account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1"));
    for (label, account, setup) in [
        ("signed in", signed_in(), "this.acctBusy = true;"),
        ("signed in, menu open", signed_in(), "this.acctBusy = true; this.acctMenu = 'switch';"),
        ("saved, none current", account_value(&[("u1", "password", "ann")], None), "this.acctBusy = true;"),
    ] {
        let tree = profile_tree(cx, &staged, account, Some(setup));
        assert!(tree.contains("Waiting\u{2026}"), "{label}: {tree}");
        for text in ["st-prof-cancel", "Finish signing in using your browser", "st-acct-switch", "st-acct-signout"] {
            assert!(!tree.contains(text), "{label}: {text:?} while a switch runs: {tree}");
        }
    }
}

#[gpui::test]
fn settings_profile_hides_a_remove_confirm_left_for_another_saved_account_or_when_signed_out(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let two = account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1"));
    let tree = profile_tree(cx, &staged, two, Some("this.acctConfirm = 'u2';"));
    assert!(tree.contains("st-acct-remove") && tree.contains("Remove from this computer"), "{tree}");
    for text in ["st-acct-confirm", "st-acct-remove-yes", "Remove sam", "Remove vijay", "Your local profile data"] {
        assert!(!tree.contains(text), "{text:?}: {tree}");
    }
    let saved = account_value(&[("u1", "google.com", "vijay")], None);
    let tree = profile_tree(cx, &staged, saved, Some("this.acctConfirm = 'u1';"));
    assert!(!tree.contains("st-acct-confirm") && !tree.contains("st-acct-remove"), "signed out has nothing to remove: {tree}");
}

#[gpui::test]
fn settings_profile_ids_carry_an_odd_uid_whole(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "x".repeat(128);
    let uids = ["Ab-9_z", "u.1 \u{fc}", long.as_str()];
    for current in uids {
        let accounts = account_value(&[(uids[0], "google.com", "ann"), (uids[1], "github.com", "sam"), (uids[2], "password", "bo")], Some(current));
        let setup = format!("this.acctMenu = 'switch'; this.acctConfirm = {};", serde_json::to_string(current).unwrap());
        let tree = profile_tree(cx, &staged, accounts, Some(setup.as_str()));
        for uid in uids {
            assert!(tree.contains(&format!("\"st-acct-pick-{uid}\"")), "{uid:?}: {tree}");
        }
        assert!(tree.contains(&format!("\"st-acct-current-{current}\"")), "{current:?}: {tree}");
        assert_eq!(tree.matches("st-acct-current-").count(), 1, "{current:?}: {tree}");
        assert!(tree.contains("st-acct-confirm"), "the confirm for the current uid shows: {current:?}: {tree}");
    }
}

// The letter in the avatar of the Profile header (`st-acct-avatar`).
fn profile_initial(tree: &str) -> String {
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains(r#":id[Str("st-acct-avatar")]"#))
        .unwrap_or_else(|| panic!("no avatar: {tree}"));
    lines.get(at + 1).map(|l| l.trim().to_string()).unwrap_or_default()
}

#[gpui::test]
fn settings_profile_initial_comes_from_the_name_then_the_email_then_account(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let one = |name: Value, email: Value| {
        let a = json!({"uid":"u1","provider":"password","name":name,"email":email,"picture":null});
        json!({"current": a.clone(), "accounts": [a]})
    };
    for (name, email, want) in [
        (json!("zoe"), json!("ann@example.com"), "Z"),
        (Value::Null, json!("bob@example.com"), "B"),
        (json!(""), json!("bob@example.com"), "B"),
        (Value::Null, Value::Null, "A"),
        (json!(""), json!(""), "A"),
        (json!("\u{e9}mile"), Value::Null, "\u{c9}"),
    ] {
        let tree = profile_tree(cx, &staged, one(name.clone(), email.clone()), None);
        assert_eq!(profile_initial(&tree), format!("text \"{want}\""), "{name} {email}: {tree}");
    }
}

#[gpui::test]
fn settings_profile_initial_of_a_name_starting_with_an_emoji_is_a_whole_character(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let a = json!({"uid":"u1","provider":"github.com","name":"\u{1f980} Ferris","email":null,"picture":null});
    let tree = profile_tree(cx, &staged, json!({"current": a.clone(), "accounts": [a]}), None);
    assert!(!tree.contains('\u{fffd}'), "half a character: {tree}");
    assert_eq!(profile_initial(&tree), "text \"\u{1f980}\"", "{tree}");
}

#[gpui::test]
fn settings_closing_while_a_sign_in_waits_cancels_it_first_and_only_then(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, account, state, want) in [
        ("signed out, waiting", account_value(&[], None), "this.signingIn = true;", vec!["accountCancelSignIn", "closeOverlay"]),
        ("signed in, adding, waiting", account_value(&[("u1", "google.com", "vijay")], Some("u1")), "this.signingIn = true;", vec!["accountCancelSignIn", "closeOverlay"]),
        ("nothing waits", account_value(&[], None), "", vec!["closeOverlay"]),
        ("a switch runs", account_value(&[("u1", "google.com", "vijay")], Some("u1")), "this.acctBusy = true;", vec!["closeOverlay"]),
    ] {
        let setup = format!("{state} this.press = (_e, cx) => this.close();");
        let (_, calls) = describe_pressing(cx, &staged, "frame/settings", profile_values(account), None, &setup, 1);
        let names: Vec<String> =
            calls.borrow().effects.iter().map(|(n, _)| n.clone()).filter(|n| n == "accountCancelSignIn" || n == "closeOverlay").collect();
        assert_eq!(names, want, "{label}: {:?}", calls.borrow().effects);
        assert!(!calls.borrow().effects.iter().any(|(n, _)| n == "accountSignIn"), "{label}: {:?}", calls.borrow().effects);
    }
}

#[gpui::test]
fn logo_menu_signed_out_offers_sign_in_that_opens_settings_profile(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, account) in [("nobody saved", account_value(&[], None)), ("saved, none current", account_value(&[("u1", "password", "ann")], None))] {
        let mut values = fixture(true, json!({"menu":"account","overlay":"o1"}), updates("current", "current"));
        values.insert("account".into(), account);
        let setup = "const real = this.row.bind(this); \
             this.row = (id, label, hint, action) => { if (id === 'account-settings') { this.press = action; this.label = label; } return real(id, label, hint, action); };";
        let (trees, calls) = describe_pressing(cx, &staged, "frame/account", values, None, setup, 1);
        assert!(trees[0].contains("Sign in") && !trees[0].contains("Account settings") && !trees[0].contains("account-signout"), "{label}: {}", trees[0]);
        let c = calls.borrow();
        let names: Vec<&str> = c.effects.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"closeOverlay"), "{label}: {:?}", c.effects);
        let run = c.effects.iter().find(|(n, _)| n == "run").unwrap_or_else(|| panic!("{label}: no run: {:?}", c.effects));
        assert_eq!(Value::Array(run.1.clone()), json!(["app.settings", {"section":"profile"}]), "{label}");
        assert!(!names.iter().any(|n| n.starts_with("accountSign")), "{label}: signing in is only on the Profile page: {:?}", c.effects);
    }
}

// `entry` with settings.json in `values`' app home holding `settings` (None: missing) and `setup` run after its
// init. A press is what `setup` leaves in `this.press`: a timer runs it with a live cx, as a click would. Describes
// the entry once its tasks have finished, then again after each of `presses` presses; returns each description.
fn describe_pressing(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    settings: Option<&str>,
    setup: &str,
    presses: usize,
) -> (Vec<String>, Rc<RefCell<Calls>>) {
    describe_pressing_files(cx, staged, entry, values, settings, &[], setup, presses)
}

// `describe_pressing` with more files on the disk (path, text).
#[allow(clippy::too_many_arguments)]
fn describe_pressing_files(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    settings: Option<&str>,
    files: &[(&str, &str)],
    setup: &str,
    presses: usize,
) -> (Vec<String>, Rc<RefCell<Calls>>) {
    describe_pressing_replying(cx, staged, entry, values, settings, files, &[], setup, presses)
}

// `describe_pressing_files` where `replies` (a core or exec command line prefix, its reply) are answered too.
#[allow(clippy::too_many_arguments)]
fn describe_pressing_replying(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    settings: Option<&str>,
    files: &[(&str, &str)],
    replies: &[(&str, Value)],
    setup: &str,
    presses: usize,
) -> (Vec<String>, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().files.extend(files.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    calls.borrow_mut().replies.extend(replies.iter().map(|(k, v)| (k.to_string(), v.clone())));
    // Any scripted reply records the disk; no core or exec call starts with this one.
    calls.borrow_mut().replies.insert("fixture-unused".into(), Value::Null);
    if let Some(text) = settings {
        let home = values["appHome"].as_str().unwrap();
        calls.borrow_mut().files.insert(format!("{home}/settings.json"), text.into());
    }
    // The palette keeps its recent commands in storage.
    static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
    let policy = Policy::new()
        .with_storage_path(staged.0.join(format!("pressing-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
        .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let setup = format!("{setup} cx.timer.every(50, (cx) => {{ const press = this.press; this.press = null; if (press) {{ press(null, cx); cx.notify(); }} }});");
    let root = staged.wrapper(entry, &setup);
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
        .unwrap()
        .unwrap();
    let mut trees = Vec::new();
    for _ in 0..=presses {
        advance(cx, 150);
        trees.push(window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap());
    }
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    (trees, calls)
}

fn info_values() -> BTreeMap<String, Value> {
    let mut p = props();
    p["section"] = json!("info");
    fixture(true, p, updates("current", "current"))
}

// The written settings.json files, each read back as JSON.
fn written(calls: &Rc<RefCell<Calls>>, path: &str) -> Vec<Value> {
    let c = calls.borrow();
    c.writes
        .iter()
        .map(|(p, text)| {
            assert_eq!(p, path, "only settings.json is written: {:?}", c.writes);
            serde_json::from_str(text).unwrap_or_else(|e| panic!("{text:?}: {e}"))
        })
        .collect()
}

const ANALYTICS_SWITCH_PRESS: &str = "const toggle = this.toggle.bind(this); \
    this.toggle = (t, id, on, onClick) => { if (id === 'st-analytics') this.press = onClick; return toggle(t, id, on, onClick); };";

#[gpui::test]
fn settings_analytics_switch_turns_sharing_off_then_on_again_keeping_every_other_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let off = json!({"share_analytics": false});
    // settings.json, then what each of two presses writes: off is share_analytics false, on removes the key.
    // Only false is off; anything else shows (and so turns) as on.
    for (file, first, second) in [
        (None, off.clone(), json!({})),
        (Some("{}"), off.clone(), json!({})),
        (Some(r#"{"share_analytics": true, "zoom": 1.25}"#), json!({"share_analytics": false, "zoom": 1.25}), json!({"zoom": 1.25})),
        (Some(r#"{"share_analytics": false, "zoom": 1.25}"#), json!({"zoom": 1.25}), json!({"share_analytics": false, "zoom": 1.25})),
        (Some(r#"{"share_analytics": null}"#), off.clone(), json!({})),
        (Some(r#"{"share_analytics": "no"}"#), off.clone(), json!({})),
        (Some(r#"{"share_analytics": 0}"#), off.clone(), json!({})),
        (Some("\u{feff}{\"share_analytics\": false}"), json!({}), off.clone()),
    ] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", info_values(), file, ANALYTICS_SWITCH_PRESS, 2);
        assert_eq!(written(&calls, "/fixture/app/settings.json"), [first, second], "{file:?}");
        for tree in &trees {
            assert!(tree.contains("Share usage analytics") && tree.contains("st-analytics"), "{file:?}: {tree}");
            assert!(!tree.contains("can't be read"), "{file:?}: {tree}");
        }
        assert!(calls.borrow().unexpected.is_empty(), "{file:?}: {:?}", calls.borrow().unexpected);
    }
}

#[gpui::test]
fn settings_analytics_switch_never_overwrites_a_settings_file_it_could_not_read(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for bad in ["", "   ", "{not json", "[]", "null", "\"share_analytics\""] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", info_values(), Some(bad), ANALYTICS_SWITCH_PRESS, 1);
        assert!(calls.borrow().writes.is_empty(), "{bad:?}: {:?}", calls.borrow().writes);
        assert!(trees[1].contains("can't be read"), "{bad:?}: the page says why nothing changed: {}", trees[1]);
    }
}

fn modes_values() -> BTreeMap<String, Value> {
    let mut p = props();
    p["section"] = json!("modes");
    fixture(true, p, updates("current", "current"))
}

// Keeps the Token Saver switch's click and names the switch by its state: st-token-saver-on or -off.
const TOKEN_SAVER_PRESS: &str = "const toggle = this.toggle.bind(this); \
    this.toggle = (t, id, on, onClick, asTag) => { if (id !== 'st-token-saver') return toggle(t, id, on, onClick, asTag); \
    this.press = onClick; return toggle(t, on ? 'st-token-saver-on' : 'st-token-saver-off', on, onClick, asTag); };";

#[gpui::test]
fn settings_nav_lists_0x_modes_between_alerts_and_mods_and_it_opens_on_click(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Another page: the nav item is there without its page.
    let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", info_values(), None, "", 0);
    let tree = &trees[0];
    let at = |id: &str| tree.find(&format!("\"st-s-{id}\"")).unwrap_or_else(|| panic!("st-s-{id}: {tree}"));
    assert!(at("alerts") < at("modes") && at("modes") < at("mods"), "0x Modes is between Alerts and Mods: {tree}");
    let line = tree.lines().find(|l| l.contains("\"st-s-modes\"")).unwrap();
    assert!(line.contains(":on_click(fn)"), "{line}");
    assert!(tree.contains("0x Modes") && tree.contains("gauge.svg"), "the nav names it with its icon: {tree}");
    assert!(!tree.contains("st-token-saver") && !tree.contains("0X MODES"), "the Info page is not the 0x Modes page: {tree}");
    assert!(calls.borrow().cores.is_empty() && calls.borrow().unexpected.is_empty(), "{:?} {:?}", calls.borrow().cores, calls.borrow().unexpected);
}

#[gpui::test]
fn settings_0x_modes_page_renders_token_saver_on_for_the_default_person_and_off_only_for_an_explicit_false_without_calling_the_core(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // No file, an empty one, one with other keys and one with token_saver true: the default person, on. Only an explicit false is off.
    for (file, on) in [(None, true), (Some("{}"), true), (Some(r#"{"zoom": 1.25}"#), true), (Some(r#"{"token_saver": true}"#), true), (Some(r#"{"token_saver": false}"#), false)] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), file, TOKEN_SAVER_PRESS, 0);
        let tree = &trees[0];
        let (shown, hidden) = if on { ("st-token-saver-on", "st-token-saver-off") } else { ("st-token-saver-off", "st-token-saver-on") };
        for text in ["0X MODES", "Token Saver", "Optional power-ups for your agents. Turn each one on or off here.", shown, "Tokens saved: ", "ZK Proofs", "Observability"] {
            assert!(tree.contains(text), "{file:?}: {text:?}: {tree}");
        }
        assert_eq!(tree.matches("Coming soon").count(), 2, "{file:?}: {tree}");
        assert!(!tree.contains(hidden) && !tree.contains("can't be read"), "{file:?}: {tree}");
        let c = calls.borrow();
        assert!(c.cores.is_empty() && c.execs.is_empty(), "{file:?}: rendering never calls the core: {:?} {:?}", c.cores, c.execs);
        assert!(c.writes.is_empty() && c.unexpected.is_empty(), "{file:?}: {:?} {:?}", c.writes, c.unexpected);
    }
}

// Opens the 0x Modes page from another one, as a nav click does.
const OPEN_MODES: &str = "this.press = (_e, cx) => this.openSection('modes', cx);";

fn gate_stats_reply(code: i64, stdout: &str) -> Value {
    json!({"code": code, "stdout": stdout, "stderr": ""})
}

#[gpui::test]
fn settings_0x_modes_tokens_saved_line_comes_from_one_gate_stats_call_made_when_the_page_opens(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let big = r#"{"tokens_saved":1234567,"outputs":17000,"bytes_in":9,"bytes_shown":1}"#;
    let cases = [
        (gate_stats_reply(0, r#"{"tokens_saved":12345,"outputs":17,"bytes_in":100,"bytes_shown":10}"#), "Tokens saved: 12,345 (~$0.04)"),
        (gate_stats_reply(0, big), "Tokens saved: 1,234,567 (~$3.70)"),
        (gate_stats_reply(0, r#"{"tokens_saved":0,"outputs":0,"bytes_in":0,"bytes_shown":0}"#), "Tokens saved: 0 (~$0.00)"),
        (gate_stats_reply(0, "not json"), "Tokens saved: \u{2014}"),
        (gate_stats_reply(0, ""), "Tokens saved: \u{2014}"),
        (gate_stats_reply(0, "{}"), "Tokens saved: \u{2014}"),
        (gate_stats_reply(0, r#"{"tokens_saved":-5,"outputs":1}"#), "Tokens saved: \u{2014}"),
        (gate_stats_reply(0, r#"{"tokens_saved":"7","outputs":1}"#), "Tokens saved: \u{2014}"),
        (gate_stats_reply(2, ""), "Tokens saved: \u{2014}"),
        (gate_stats_reply(1, r#"{"error":{"kind":"unknown","message":"unknown command"}}"#), "Tokens saved: \u{2014}"),
    ];
    for (reply, line) in cases {
        let replies = [("gate stats --json", reply.clone())];
        let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, OPEN_MODES, 1);
        assert!(trees[1].contains(line), "{reply}: {line:?}: {}", trees[1]);
        assert!(!trees[1].contains("big outputs"), "{reply}: {}", trees[1]);
        assert!(trees[1].contains("st-modes-refresh") && trees[1].contains("Refresh"), "{reply}: {}", trees[1]);
        let c = calls.borrow();
        assert_eq!(c.cores, [["gate", "stats", "--json"]], "{reply}: one call, made on opening the page");
        assert!(c.unexpected.is_empty(), "{reply}: {:?}", c.unexpected);
    }
}

#[gpui::test]
fn settings_0x_modes_zero_hint_shows_only_with_token_saver_on_and_no_tokens_saved(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let zero = r#"{"tokens_saved":0,"outputs":0,"bytes_in":0,"bytes_shown":0}"#;
    let five = r#"{"tokens_saved":5,"outputs":1,"bytes_in":9,"bytes_shown":1}"#;
    let off = Some(r#"{"token_saver": false}"#);
    for (stats, file, shown) in [(zero, None, true), (five, None, false), (zero, off, false), ("not json", None, false)] {
        let replies = [("gate stats --json", gate_stats_reply(0, stats))];
        let (trees, _calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), file, &[], &replies, OPEN_MODES, 1);
        assert_eq!(trees[1].contains("st-modes-zero-hint"), shown, "{stats} {file:?}: {}", trees[1]);
        assert_eq!(trees[1].contains("big enough to shrink."), shown, "{stats} {file:?}: {}", trees[1]);
    }
}

// Refresh runs the stats call again, as the button does; a second press while one is in flight asks nothing more.
#[gpui::test]
fn settings_0x_modes_refresh_asks_the_core_again_and_shows_the_new_total(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let reply = gate_stats_reply(0, r#"{"tokens_saved":2000000,"outputs":3,"bytes_in":9,"bytes_shown":1}"#);
    let replies = [("gate stats --json", reply)];
    let setup = "this.press = (_e, cx) => { this.openSection('modes', cx); this.press = (_e, cx) => { this.refreshSaved(cx); this.refreshSaved(cx); }; };";
    let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, setup, 2);
    assert!(trees[2].contains("Tokens saved: 2,000,000 (~$6.00)") && trees[2].contains("st-modes-refresh"), "{}", trees[2]);
    assert_eq!(calls.borrow().cores.len(), 2, "one call on opening, one on Refresh: {:?}", calls.borrow().cores);
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
}

// The `gate stats --json` calls the core was asked.
fn gate_stats_calls(calls: &Rc<RefCell<Calls>>) -> usize {
    calls.borrow().cores.iter().filter(|c| *c == &["gate", "stats", "--json"]).count()
}

// Odd answers, the largest whole number JS keeps exactly, thousands separators and the dollars either side of each
// half cent: the line is exactly "Tokens saved: <n> (~$x.xx)" or a dash, never an exponent or NaN.
#[gpui::test]
fn settings_0x_modes_tokens_saved_line_with_huge_partial_odd_and_boundary_answers(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let dash = "Tokens saved: \u{2014}";
    let cases = [
        (r#"{"tokens_saved":999,"outputs":1}"#, "Tokens saved: 999 (~$0.00)"),
        (r#"{"tokens_saved":1000,"outputs":1}"#, "Tokens saved: 1,000 (~$0.00)"),
        (r#"{"tokens_saved":999999,"outputs":1}"#, "Tokens saved: 999,999 (~$3.00)"),
        (r#"{"tokens_saved":1000000,"outputs":1}"#, "Tokens saved: 1,000,000 (~$3.00)"),
        // $0.004998 and $0.005001; $0.024999 and $0.025002.
        (r#"{"tokens_saved":1666,"outputs":1}"#, "Tokens saved: 1,666 (~$0.00)"),
        (r#"{"tokens_saved":1667,"outputs":1}"#, "Tokens saved: 1,667 (~$0.01)"),
        (r#"{"tokens_saved":8333,"outputs":1}"#, "Tokens saved: 8,333 (~$0.02)"),
        (r#"{"tokens_saved":8334,"outputs":1}"#, "Tokens saved: 8,334 (~$0.03)"),
        // Partial or out-of-range answers.
        (r#"{"tokens_saved":9007199254740992,"outputs":1}"#, dash),
        (r#"{"tokens_saved":1.5,"outputs":1}"#, dash),
        (r#"{"tokens_saved":null,"outputs":1}"#, dash),
        (r#"{"tokens_saved":5000}"#, dash),
        (r#"{"tokens_saved":5000,"outputs":-1}"#, dash),
        (r#"{"outputs":3}"#, dash),
        ("null", dash),
        ("[]", dash),
        (r#"[{"tokens_saved":1,"outputs":1}]"#, dash),
        ("\"12345\"", dash),
    ];
    for (stdout, line) in cases {
        let replies = [("gate stats --json", gate_stats_reply(0, stdout))];
        let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, OPEN_MODES, 1);
        assert!(trees[1].contains(&format!("{line:?}")), "{stdout}: {line:?}: {}", trees[1]);
        let saved = trees[1].lines().find(|l| l.contains("Tokens saved:")).unwrap_or_else(|| panic!("{stdout}: {}", trees[1]));
        assert!(!saved.contains("NaN") && !saved.contains("e+") && !trees[1].contains("big outputs"), "{stdout}: {saved}");
        assert!(trees[1].contains("\"Refresh\"") && !trees[1].contains("Refreshing"), "{stdout}: done loading: {}", trees[1]);
        assert_eq!(gate_stats_calls(&calls), 1, "{stdout}: {:?}", calls.borrow().cores);
    }
    // Number.MAX_SAFE_INTEGER: every digit kept and grouped, the dollars written out in full.
    let replies = [("gate stats --json", gate_stats_reply(0, r#"{"tokens_saved":9007199254740991,"outputs":9007199254740991}"#))];
    let (trees, _) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, OPEN_MODES, 1);
    let saved = trees[1].lines().find(|l| l.contains("Tokens saved:")).unwrap_or_else(|| panic!("{}", trees[1]));
    assert!(saved.contains("Tokens saved: 9,007,199,254,740,991 (~$27") && saved.trim_end().ends_with(".22)\""), "{saved}");
    assert!(!saved.contains("e+") && !saved.contains("NaN"), "{saved}");
}

// The same tokens cost the same on 0x Modes and on the Profile card: a half cent rounds up on both. 5,000 tokens are
// $0.015, which the Profile card shows as $0.02 (Math.round); a float toFixed(2) shows $0.01.
#[gpui::test]
fn settings_0x_modes_rounds_a_half_cent_up_like_the_profile_card(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (tokens, dollars) in [(5000, "0.02"), (15000, "0.05"), (25000, "0.08"), (35000, "0.11")] {
        let replies = [("gate stats --json", gate_stats_reply(0, &format!(r#"{{"tokens_saved":{tokens},"outputs":1}}"#)))];
        let (trees, _) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, OPEN_MODES, 1);
        assert!(trees[1].contains(&format!("(~${dollars})\"")), "{tokens}: 0x Modes must show ~${dollars} as Profile does (main.js savedText uses toFixed): {}", trees[1]);
        let tree = describe_tokens_live(cx, &staged, "[]", "all", &tokens.to_string());
        assert!(text_under(&tree, "st-prof-tokens-saved").contains(&format!("(~${dollars})")), "{tokens}: {tree}");
    }
}

// Refresh pressed twice while the opening's request is still in flight: one call in all.
#[gpui::test]
fn settings_0x_modes_refresh_while_the_opening_request_is_in_flight_asks_nothing_more(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("gate stats --json", gate_stats_reply(0, r#"{"tokens_saved":42,"outputs":1}"#))];
    let setup = "this.press = (_e, cx) => { this.openSection('modes', cx); this.refreshSaved(cx); this.refreshSaved(cx); };";
    let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, setup, 1);
    assert!(trees[1].contains("\"Tokens saved: 42 (~$0.00)\""), "{}", trees[1]);
    assert_eq!(gate_stats_calls(&calls), 1, "{:?}", calls.borrow().cores);
}

// While a request is in flight the button reads Refreshing... and neither opening, Refresh nor the timer asks again.
#[gpui::test]
fn settings_0x_modes_shows_refreshing_and_asks_nothing_while_a_request_is_in_flight(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("gate stats --json", gate_stats_reply(0, r#"{"tokens_saved":42,"outputs":1}"#))];
    let setup = "this.savedLoading = true; this.press = (_e, cx) => { this.openSection('modes', cx); this.press = (_e, cx) => this.refreshSaved(cx); };";
    let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, setup, 36);
    let last = trees.last().unwrap();
    assert!(last.contains("st-modes-refresh") && last.contains("\"Refreshing\u{2026}\""), "{last}");
    assert!(last.contains("\"Tokens saved: \u{2014}\""), "{last}");
    assert_eq!(gate_stats_calls(&calls), 0, "{:?}", calls.borrow().cores);
}

// About every 5 s while 0x Modes is shown; nothing more once another page is shown, and opening Settings on 0x
// Modes catches up at the first tick.
#[gpui::test]
fn settings_0x_modes_refreshes_every_five_seconds_while_shown_and_stops_when_left(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("gate stats --json", gate_stats_reply(0, r#"{"tokens_saved":7000,"outputs":2}"#))];
    // 71 descriptions 150 ms apart: about 10.6 s on the page.
    let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, OPEN_MODES, 70);
    let n = gate_stats_calls(&calls);
    assert!((2..=3).contains(&n), "opening, then about one call per 5 s: {n}: {:?}", calls.borrow().cores);
    assert!(trees.last().unwrap().contains("\"Tokens saved: 7,000 (~$0.02)\""), "{}", trees.last().unwrap());

    let leave = "this.press = (_e, cx) => { this.openSection('modes', cx); this.press = (_e, cx) => this.openSection('info', cx); };";
    let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, leave, 70);
    assert!(!trees.last().unwrap().contains("Tokens saved:"), "info is shown: {}", trees.last().unwrap());
    assert_eq!(gate_stats_calls(&calls), 1, "only the opening; none after leaving: {:?}", calls.borrow().cores);

    let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", modes_values(), None, &[], &replies, "", 36);
    assert!(gate_stats_calls(&calls) >= 1, "{:?}", calls.borrow().cores);
    assert!(trees.last().unwrap().contains("\"Tokens saved: 7,000 (~$0.02)\""), "{}", trees.last().unwrap());
}

// Profile's live total: asked about every 5 s while Profile is shown, never again once another page is.
#[gpui::test]
fn settings_profile_live_saved_refreshes_while_shown_and_stops_when_left(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("gate stats --json", gate_stats_reply(0, r#"{"tokens_saved":7000,"outputs":2}"#))];
    let stay = "this.press = (_e, cx) => this.openSection('profile', cx);";
    let (_, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, stay, 70);
    assert!(gate_stats_calls(&calls) >= 2, "opening, then every 5 s: {:?}", calls.borrow().cores);
    let leave = "this.press = (_e, cx) => { this.openSection('profile', cx); this.press = (_e, cx) => this.openSection('info', cx); };";
    let (_, calls) = describe_pressing_replying(cx, &staged, "frame/settings", info_values(), None, &[], &replies, leave, 70);
    assert_eq!(gate_stats_calls(&calls), 1, "only the opening; none after leaving: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn settings_0x_modes_as_the_first_page_and_other_pages_never_ask_the_core_for_stats(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), None, "", 0);
    assert!(trees[0].contains("Tokens saved: \u{2014}"), "{}", trees[0]);
    assert!(calls.borrow().cores.is_empty(), "{:?}", calls.borrow().cores);
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", info_values(), None, "", 0);
    assert!(calls.borrow().cores.is_empty(), "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn settings_0x_modes_coming_soon_rows_have_nothing_to_click(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), None, "", 0);
    let tree = &trees[0];
    // The two rows follow the savings line and its Refresh button; nothing from the first row to the last "Coming soon"
    // has an id, a click or a hand cursor.
    let start = tree.find("ZK Proofs").unwrap_or_else(|| panic!("{tree}"));
    let end = tree.rfind("Coming soon").unwrap_or_else(|| panic!("{tree}"));
    assert!(start < end, "{tree}");
    let rows = &tree[start..end];
    assert!(["ZK Proofs", "Observability"].iter().all(|t| rows.contains(t)), "{rows}");
    for click in [":on_click(fn)", ":on_mouse_down(fn)", ":on_mouse_up(fn)", ".cursor_pointer", "\"st-"] {
        assert!(!rows.contains(click), "{click:?}: {rows}");
    }
    let c = calls.borrow();
    assert!(c.writes.is_empty() && c.effects.iter().all(|(n, _)| n != "run" && n != "openLink"), "{:?} {:?}", c.writes, c.effects);
    // Opening 0x Modes reads the live savings once (ADR-137); the rows themselves ask the core for nothing.
    let gate = ["gate".to_string(), "stats".to_string()];
    assert!(c.cores.iter().all(|a| a.starts_with(&gate)) && c.unexpected.is_empty(), "{:?} {:?}", c.cores, c.unexpected);
}

#[gpui::test]
fn settings_token_saver_switch_off_writes_false_and_on_removes_the_key_keeping_every_other_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // settings.json, what one press writes, and whether the switch was on before it.
    for (file, write, was_on) in [
        (None, json!({"token_saver": false}), true),
        (Some("{}"), json!({"token_saver": false}), true),
        (Some(r#"{"token_saver": true, "zoom": 1.25}"#), json!({"token_saver": false, "zoom": 1.25}), true),
        (Some(r#"{"zoom": 1.25, "share_analytics": false}"#), json!({"token_saver": false, "zoom": 1.25, "share_analytics": false}), true),
        (Some(r#"{"token_saver": false, "zoom": 1.25, "share_analytics": false}"#), json!({"zoom": 1.25, "share_analytics": false}), false),
        (Some(r#"{"token_saver": false}"#), json!({}), false),
        (Some("\u{feff}{\"token_saver\": false}"), json!({}), false),
    ] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), file, TOKEN_SAVER_PRESS, 1);
        assert_eq!(written(&calls, "/fixture/app/settings.json"), [write], "{file:?}");
        let (before, after) = if was_on { ("st-token-saver-on", "st-token-saver-off") } else { ("st-token-saver-off", "st-token-saver-on") };
        assert!(trees[0].contains(before) && !trees[0].contains(after), "{file:?}: {}", trees[0]);
        assert!(trees[1].contains(after) && !trees[1].contains(before), "{file:?}: the switch shows what was written: {}", trees[1]);
        assert!(calls.borrow().cores.is_empty() && calls.borrow().unexpected.is_empty(), "{file:?}: {:?} {:?}", calls.borrow().cores, calls.borrow().unexpected);
    }
    // A Windows app home: the switch writes that home's settings.json.
    let home = "C:\\Users\\Zo\u{eb} Q\\AppData\\Roaming\\h0x-ade";
    let mut values = modes_values();
    values.insert("appHome".into(), json!(home));
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", values, Some(r#"{"zoom": 1.25}"#), TOKEN_SAVER_PRESS, 1);
    assert_eq!(written(&calls, &format!("{home}/settings.json")), [json!({"token_saver": false, "zoom": 1.25})]);
}

#[gpui::test]
fn settings_token_saver_with_a_value_that_is_not_false_shows_on_and_one_press_writes_false(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Only false is off; a wrong type (which the app reads as the default, on, see bool_or_true in settings.rs) neither crashes the page nor reads as off.
    for value in [r#""no""#, "1", "0", "null", r#""false""#, "[]"] {
        let file = format!(r#"{{"token_saver": {value}, "zoom": 1.25}}"#);
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), Some(&file), TOKEN_SAVER_PRESS, 1);
        assert!(trees[0].contains("st-token-saver-on") && !trees[0].contains("can't be read"), "{value}: {}", trees[0]);
        assert_eq!(written(&calls, "/fixture/app/settings.json"), [json!({"token_saver": false, "zoom": 1.25})], "{value}");
        assert!(trees[1].contains("st-token-saver-off"), "{value}: {}", trees[1]);
        assert!(calls.borrow().unexpected.is_empty(), "{value}: {:?}", calls.borrow().unexpected);
    }
}

#[gpui::test]
fn settings_token_saver_switch_never_overwrites_a_settings_file_it_could_not_read(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for bad in ["", "{not json", "[]", "null", "true"] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), Some(bad), TOKEN_SAVER_PRESS, 1);
        assert!(calls.borrow().writes.is_empty(), "{bad:?}: {:?}", calls.borrow().writes);
        assert!(trees[1].contains("can't be read") && trees[1].contains("st-token-saver-on"), "{bad:?}: {}", trees[1]);
    }
}

#[gpui::test]
fn settings_token_saver_toggled_off_and_on_again_and_again_leaves_no_key_and_no_stray_false(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // settings.json, the file without Token Saver's own state, and whether the switch starts on.
    // A key in another case is someone else's; a duplicate key reads as its last value (JSON.parse) and is written once.
    for (file, base, starts_on) in [
        (None, json!({}), true),
        (Some("{}"), json!({}), true),
        (Some("\u{feff}{\"zoom\": 1.25}"), json!({"zoom": 1.25}), true),
        (Some(r#"{"token_saver": false, "zoom": 1.25}"#), json!({"zoom": 1.25}), false),
        (Some(r#"{"token_saver": "false", "zoom": 1.25}"#), json!({"zoom": 1.25}), true),
        (Some(r#"{"Token_Saver": false}"#), json!({"Token_Saver": false}), true),
        (Some(r#"{"token_saver": false, "token_saver": true}"#), json!({}), true),
        (Some(r#"{"token_saver": true, "token_saver": false}"#), json!({}), false),
    ] {
        let mut off = base.clone();
        off["token_saver"] = json!(false);
        let presses = 6;
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), file, TOKEN_SAVER_PRESS, presses);
        let want: Vec<Value> = (0..presses).map(|i| if starts_on == (i % 2 == 0) { off.clone() } else { base.clone() }).collect();
        assert_eq!(written(&calls, "/fixture/app/settings.json"), want, "{file:?}");
        for (i, tree) in trees.iter().enumerate() {
            let on = starts_on == (i % 2 == 0);
            let (shown, hidden) = if on { ("st-token-saver-on", "st-token-saver-off") } else { ("st-token-saver-off", "st-token-saver-on") };
            assert!(tree.contains(shown) && !tree.contains(hidden) && !tree.contains("can't be read"), "{file:?} after {i} presses: {tree}");
        }
        assert!(calls.borrow().writes.iter().all(|(_, text)| !text.contains("\"token_saver\": true")), "{file:?}: {:?}", calls.borrow().writes);
        assert!(calls.borrow().cores.is_empty() && calls.borrow().unexpected.is_empty(), "{file:?}: {:?} {:?}", calls.borrow().cores, calls.borrow().unexpected);
    }
}

#[gpui::test]
fn settings_token_saver_clicked_twice_before_it_redraws_writes_one_state_only(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Both clicks act on the state they were drawn with: the same change twice, never on then off.
    let double = "const toggle = this.toggle.bind(this); \
        this.toggle = (t, id, on, onClick, asTag) => { if (id !== 'st-token-saver') return toggle(t, id, on, onClick, asTag); \
        this.press = (e, cx) => { onClick(e, cx); onClick(e, cx); }; return toggle(t, on ? 'st-token-saver-on' : 'st-token-saver-off', on, onClick, asTag); };";
    for (file, write, after) in [
        (Some(r#"{"zoom": 1.25}"#), json!({"token_saver": false, "zoom": 1.25}), "st-token-saver-off"),
        (Some(r#"{"token_saver": false, "zoom": 1.25}"#), json!({"zoom": 1.25}), "st-token-saver-on"),
    ] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), file, double, 1);
        let writes = written(&calls, "/fixture/app/settings.json");
        assert!(!writes.is_empty() && writes.iter().all(|w| *w == write), "{file:?}: {writes:?}");
        assert!(trees[1].contains(after) && !trees[1].contains("can't be read"), "{file:?}: {}", trees[1]);
        assert!(calls.borrow().unexpected.is_empty(), "{file:?}: {:?}", calls.borrow().unexpected);
    }
}

// Names the Smart routing switch by its state (st-smart-routing-on or -off) and keeps its click.
const SMART_ROUTING_PRESS: &str = "const toggle = this.toggle.bind(this); \
    this.toggle = (t, id, on, onClick, asTag) => { if (id !== 'st-smart-routing') return toggle(t, id, on, onClick, asTag); \
    this.press = onClick; return toggle(t, on ? 'st-smart-routing-on' : 'st-smart-routing-off', on, onClick, asTag); };";

#[gpui::test]
fn settings_smart_routing_row_sits_under_token_saver_with_its_heading_and_is_off_by_default(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Token Saver on (the default, or explicit), and smart_routing absent, false or not a bool: the row is there, enabled, and off.
    for file in ["{}", r#"{"token_saver": true}"#, r#"{"token_saver": true, "smart_routing": false}"#, r#"{"token_saver": true, "smart_routing": "yes"}"#, r#"{"token_saver": true, "smart_routing": 1}"#] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), Some(file), SMART_ROUTING_PRESS, 0);
        let tree = &trees[0];
        for text in ["Smart routing", "Picks the right tools and model for tasks you start with a prompt (logs and data questions run on a cheaper model).", "st-smart-routing-off"] {
            assert!(tree.contains(text), "{file}: {text:?}: {tree}");
        }
        assert!(!tree.contains("st-smart-routing-on") && !tree.contains("Turn on Token Saver") && !tree.contains("can't be read"), "{file}: {tree}");
        let (saver, routing, saved) = (tree.find("Token Saver").unwrap(), tree.find("Smart routing").unwrap(), tree.find("Tokens saved: ").unwrap());
        assert!(saver < routing && routing < saved, "{file}: the row is under Token Saver: {tree}");
        let c = calls.borrow();
        assert!(c.writes.is_empty() && c.cores.is_empty() && c.unexpected.is_empty(), "{file}: {:?} {:?} {:?}", c.writes, c.cores, c.unexpected);
    }
}

#[gpui::test]
fn settings_smart_routing_switch_on_writes_true_and_off_removes_the_key_keeping_every_other_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (file, write, was_on) in [
        (r#"{"token_saver": true}"#, json!({"token_saver": true, "smart_routing": true}), false),
        (r#"{"token_saver": true, "smart_routing": false, "zoom": 1.25}"#, json!({"token_saver": true, "smart_routing": true, "zoom": 1.25}), false),
        (r#"{"token_saver": true, "smart_routing": true, "zoom": 1.25}"#, json!({"token_saver": true, "zoom": 1.25}), true),
        ("\u{feff}{\"token_saver\": true, \"smart_routing\": true}", json!({"token_saver": true}), true),
    ] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), Some(file), SMART_ROUTING_PRESS, 1);
        assert_eq!(written(&calls, "/fixture/app/settings.json"), [write], "{file:?}");
        let (before, after) = if was_on { ("st-smart-routing-on", "st-smart-routing-off") } else { ("st-smart-routing-off", "st-smart-routing-on") };
        assert!(trees[0].contains(before) && !trees[0].contains(after), "{file:?}: {}", trees[0]);
        assert!(trees[1].contains(after) && !trees[1].contains(before), "{file:?}: the switch shows what was written: {}", trees[1]);
        assert!(calls.borrow().cores.is_empty() && calls.borrow().unexpected.is_empty(), "{file:?}: {:?} {:?}", calls.borrow().cores, calls.borrow().unexpected);
    }
}

#[gpui::test]
fn settings_smart_routing_is_disabled_with_a_note_when_token_saver_is_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Token Saver explicitly off: the row is shown, has no switch to press, and says why. A stored smart_routing true is kept, not shown on.
    for file in [r#"{"token_saver": false}"#, r#"{"token_saver": false, "smart_routing": true}"#, r#"{"token_saver": false, "smart_routing": true, "zoom": 1.25}"#] {
        let file = Some(file);
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), file, SMART_ROUTING_PRESS, 0);
        let tree = &trees[0];
        assert!(tree.contains("Smart routing") && tree.contains("Turn on Token Saver to use this."), "{file:?}: {tree}");
        assert!(!tree.contains("st-smart-routing"), "{file:?}: no switch while Token Saver is off: {tree}");
        let c = calls.borrow();
        assert!(c.writes.is_empty() && c.cores.is_empty() && c.unexpected.is_empty(), "{file:?}: {:?} {:?} {:?}", c.writes, c.cores, c.unexpected);
    }
}

#[gpui::test]
fn settings_token_saver_off_makes_smart_routing_inert_and_keeps_its_stored_value_for_when_it_is_back_on(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (saver, routing) = ("st-token-saver", "st-smart-routing");
    // settings.json, the switches pressed in order, what each press writes, and the Smart routing switch shown after it (None: inert).
    let cases: [(Option<&str>, Vec<&str>, Vec<Value>, Vec<Option<&str>>); 3] = [
        (
            Some(r#"{"token_saver": true, "smart_routing": true, "zoom": 1.25}"#),
            vec![saver, saver, routing, saver],
            vec![
                json!({"token_saver": false, "smart_routing": true, "zoom": 1.25}),
                json!({"smart_routing": true, "zoom": 1.25}),
                json!({"zoom": 1.25}),
                json!({"token_saver": false, "zoom": 1.25}),
            ],
            vec![None, Some("st-smart-routing-on"), Some("st-smart-routing-off"), None],
        ),
        (
            None,
            vec![routing, saver, saver],
            vec![json!({"smart_routing": true}), json!({"smart_routing": true, "token_saver": false}), json!({"smart_routing": true})],
            vec![Some("st-smart-routing-on"), None, Some("st-smart-routing-on")],
        ),
        (
            Some(r#"{"token_saver": false, "smart_routing": true}"#),
            vec![saver, routing],
            vec![json!({"smart_routing": true}), json!({})],
            vec![Some("st-smart-routing-on"), Some("st-smart-routing-off")],
        ),
    ];
    for (file, steps, writes, shown) in cases {
        // Presses the two switches in the order of `steps` (their ids), one per press, and names each by its state (-on or -off).
        let setup = format!(
            "this.steps = {}; const toggle = this.toggle.bind(this); \
             this.toggle = (t, id, on, onClick, asTag) => {{ if (id !== 'st-token-saver' && id !== 'st-smart-routing') return toggle(t, id, on, onClick, asTag); \
             if (id === this.steps[0]) this.press = (e, cx) => {{ this.steps.shift(); onClick(e, cx); }}; \
             return toggle(t, id + (on ? '-on' : '-off'), on, onClick, asTag); }};",
            json!(steps)
        );
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), file, &setup, steps.len());
        assert_eq!(written(&calls, "/fixture/app/settings.json"), writes, "{file:?} {steps:?}");
        for (tree, shown) in trees[1..].iter().zip(&shown) {
            assert!(tree.contains("Smart routing") && !tree.contains("can't be read"), "{file:?}: {tree}");
            match shown {
                Some(id) => {
                    assert!(tree.contains(id) && !tree.contains("Turn on Token Saver"), "{file:?}: {id}: {tree}");
                    assert!(tree.contains("st-token-saver-on"), "{file:?}: {tree}");
                }
                None => {
                    assert!(!tree.contains("st-smart-routing") && tree.contains("Turn on Token Saver to use this."), "{file:?}: inert: {tree}");
                    assert!(tree.contains("st-token-saver-off"), "{file:?}: {tree}");
                }
            }
        }
        assert!(calls.borrow().cores.is_empty() && calls.borrow().unexpected.is_empty(), "{file:?}: {:?} {:?}", calls.borrow().cores, calls.borrow().unexpected);
    }
}

#[gpui::test]
fn settings_inert_smart_routing_row_has_nothing_to_click(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for file in [Some(r#"{"token_saver": false}"#), Some(r#"{"token_saver": false, "smart_routing": true}"#)] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), file, "", 0);
        let tree = &trees[0];
        // From the row's title to the savings line below it: no id, click or hand cursor.
        let start = tree.find("Smart routing").unwrap_or_else(|| panic!("{file:?}: {tree}"));
        let end = tree.find("Tokens saved: ").unwrap_or_else(|| panic!("{file:?}: {tree}"));
        assert!(start < end, "{file:?}: {tree}");
        let row = &tree[start..end];
        for click in [":on_click(fn)", ":on_mouse_down(fn)", ":on_mouse_up(fn)", ".cursor_pointer", "\"st-"] {
            assert!(!row.contains(click), "{file:?}: {click:?}: {row}");
        }
        assert!(calls.borrow().writes.is_empty(), "{file:?}: {:?}", calls.borrow().writes);
    }
}

#[gpui::test]
fn settings_smart_routing_reads_a_crlf_file_and_writes_a_windows_app_home(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // A file saved with CRLF (and with a BOM too) reads as on; the press turns it off, keeping the other keys.
    for file in ["{\r\n  \"token_saver\": true,\r\n  \"smart_routing\": true,\r\n  \"zoom\": 1.25\r\n}\r\n", "\u{feff}{\r\n\"smart_routing\": true,\r\n\"token_saver\": true,\r\n\"zoom\": 1.25}\r\n"] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), Some(file), SMART_ROUTING_PRESS, 1);
        assert!(trees[0].contains("st-smart-routing-on") && !trees[0].contains("can't be read"), "{file:?}: {}", trees[0]);
        assert_eq!(written(&calls, "/fixture/app/settings.json"), [json!({"token_saver": true, "zoom": 1.25})], "{file:?}");
        assert!(trees[1].contains("st-smart-routing-off"), "{file:?}: {}", trees[1]);
    }
    // A Windows app home: the switch writes that home's settings.json.
    let home = "C:\\Users\\Zo\u{eb} Q\\AppData\\Roaming\\h0x-ade";
    let mut values = modes_values();
    values.insert("appHome".into(), json!(home));
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", values, Some(r#"{"token_saver": true}"#), SMART_ROUTING_PRESS, 1);
    assert_eq!(written(&calls, &format!("{home}/settings.json")), [json!({"token_saver": true, "smart_routing": true})]);
}

#[gpui::test]
fn settings_smart_routing_reads_an_unreadable_settings_file_as_the_default_person_and_writes_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // An unreadable file reads as the default person: Token Saver on, so the row is enabled and off; nothing is written until a press.
    for bad in ["", "   ", "\r\n", "{not json", "[]", "null"] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", modes_values(), Some(bad), SMART_ROUTING_PRESS, 0);
        assert!(trees[0].contains("st-smart-routing-off") && !trees[0].contains("Turn on Token Saver"), "{bad:?}: {}", trees[0]);
        assert!(calls.borrow().writes.is_empty(), "{bad:?}: {:?}", calls.borrow().writes);
    }
}

const ANALYTICS_TITLE: &str = "How HyperOx handles your data (beta)";
const ANALYTICS_ABOUT: [&str; 3] = [
    "During the beta, HyperOx sends app and device info, the features and agents you use, model and tool names, token counts and estimated cost, and the prompts you type to agents with secrets removed (long text is cut short). Never agent replies, terminal output or file contents. Failure reports are sent too. You are identified by a random install ID or your account ID, not your name or email.",
    "After the beta we plan to move data collection to zero-knowledge proofs.",
    "You can turn this off any time with the switch above, or by email (see the Privacy Policy). Failure reports stay on so we can fix crashes and update problems.",
];

#[gpui::test]
fn settings_analytics_about_is_closed_until_asked_and_privacy_policy_opens_only_the_privacy_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Closed at first, whatever the switch says.
    for file in [None, Some(r#"{"share_analytics": false}"#)] {
        let (trees, _) = describe_pressing(cx, &staged, "frame/settings", info_values(), file, "", 0);
        assert!(trees[0].contains("st-analytics-info"), "{file:?}: the i button is there: {}", trees[0]);
        assert!(!trees[0].contains(ANALYTICS_TITLE) && !trees[0].contains("st-analytics-more") && !trees[0].contains("Privacy Policy"), "{file:?}: {}", trees[0]);
        assert!(ANALYTICS_ABOUT.iter().all(|p| !trees[0].contains(p)), "{file:?}: {}", trees[0]);
    }
    // Open: the title, the three paragraphs word for word, and the Privacy Policy button, which opens the privacy page.
    let setup = "this.analyticsAbout = true; const button = this.button.bind(this); \
        this.button = (t, id, label, onClick) => { if (id === 'st-analytics-more') this.press = onClick; return button(t, id, label, onClick); };";
    let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", info_values(), None, setup, 1);
    for tree in &trees {
        for text in [ANALYTICS_TITLE, ANALYTICS_ABOUT[0], ANALYTICS_ABOUT[1], ANALYTICS_ABOUT[2], "Privacy Policy", "st-analytics-more"] {
            assert!(tree.contains(text), "the open panel shows {text:?}: {tree}");
        }
    }
    let c = calls.borrow();
    let links: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "openLink").map(|(_, a)| &a[0]).collect();
    assert_eq!(links, [&json!("https://pavii.tech/hyperox/privacy")], "{:?}", c.effects);
    assert!(allowed_link("https://pavii.tech/hyperox/privacy"));
    assert!(!c.effects.iter().any(|(n, _)| n == "notify"), "no \"Can't open the link\": {:?}", c.effects);
    assert!(c.writes.is_empty() && c.unexpected.is_empty(), "{:?} {:?}", c.writes, c.unexpected);
}

#[gpui::test]
fn machines_page_offers_the_android_app_by_qr_and_link_with_two_coming_soon_badges(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    const APK: &str = "https://github.com/buckleson/h0x-ADE-Releases/releases/latest/download/HyperOx-android.apk";
    let mut p = props();
    p["section"] = json!("machines");
    let values = fixture(true, p, updates("current", "current"));
    let replies = [("machine ls", core_ok(json!({"machines":[]})))];
    let setup = "const button = this.button.bind(this);         this.button = (t, id, label, onClick, icon, kind, external) => { if (id === 'st-m-apk') this.press = onClick; return button(t, id, label, onClick, icon, kind, external); };";
    let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", values, None, &[], &replies, setup, 1);
    for tree in &trees {
        for text in [
            "MOBILE APP",
            "Use HyperOx on your Android phone: check your agents, approve prompts and type into terminals over SSH or Tailscale.",
            "frame/settings/android-qr.svg",
            "Scan to download the Android app (APK)",
            "Download APK",
        ] {
            assert!(tree.contains(text), "the Machines page shows {text:?}: {tree}");
        }
        assert!(tree.lines().find(|l| l.contains("\"st-m-apk\"")).is_some_and(|l| l.contains(":on_click(fn)")), "{tree}");
        for (id, label) in [("st-m-play", "Google Play: coming soon"), ("st-m-store", "App Store: coming soon")] {
            let line = tree.lines().find(|l| l.contains(&format!("\"{id}\""))).unwrap_or_else(|| panic!("{id}: {tree}"));
            assert!(!line.contains(":on_click(fn)") && !line.contains(".cursor_pointer"), "{id} is not clickable: {line}");
            assert!(tree.contains(label), "{label}: {tree}");
        }
    }
    let c = calls.borrow();
    let links: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "openLink").map(|(_, a)| &a[0]).collect();
    assert_eq!(links, [&json!(APK)], "Download APK opens exactly the latest APK: {:?}", c.effects);
    assert!(allowed_link(APK));
    assert!(!c.effects.iter().any(|(n, _)| n == "notify"), "{:?}", c.effects);
    // The page reads the machine list, and the Mobile app block itself asks the core for nothing.
    assert!(c.cores.iter().all(|a| a.join(" ").starts_with("machine ls")), "{:?}", c.cores);
    assert!(c.writes.is_empty() && c.unexpected.is_empty(), "{:?} {:?}", c.writes, c.unexpected);
}

#[gpui::test]
fn machines_page_keeps_the_mobile_app_block_on_a_white_card_when_machines_fail_or_exist_in_light_and_dark(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let failed = || core_error("unavailable");
    let listed = || core_ok(json!({"machines":[{"name":"remote","state":"online"}]}));
    for (label, light, reply, failing) in [
        ("machine ls fails, dark", false, failed(), true),
        ("machine ls fails, light", true, failed(), true),
        ("one machine, light", true, listed(), false),
        ("one machine, dark", false, listed(), false),
    ] {
        let mut p = props();
        p["section"] = json!("machines");
        let mut values = fixture(true, p, updates("current", "current"));
        let colors = [("background", "#fafafa", "#111111"), ("foreground", "#1c1c1c", "#ededed"), ("dim", "#6b6b6b", "#8a8a8a"), ("border", "#d9d9d9", "#333333")];
        for (key, on_light, on_dark) in colors {
            values.get_mut("theme").unwrap()[key] = json!(if light { on_light } else { on_dark });
        }
        let (dim, border) = (values["theme"]["dim"].clone(), values["theme"]["border"].clone());
        let replies = [("machine ls", reply)];
        let (trees, calls) = describe_pressing_replying(cx, &staged, "frame/settings", values, None, &[], &replies, "", 1);
        let tree = trees.last().unwrap();
        if failing {
            assert!(tree.contains("fixture unavailable"), "{label}: the error shows: {tree}");
        } else {
            assert!(tree.contains("\"st-m-rename-remote\"") && tree.contains("\"st-m-rm-remote\""), "{label}: the machine shows: {tree}");
        }
        for text in ["text \"MOBILE APP\"", "text \"Scan to download the Android app (APK)\"", "text \"Download APK\"", "text \"Google Play: coming soon\"", "text \"App Store: coming soon\""] {
            assert!(tree.contains(text), "{label}: {text}: {tree}");
        }
        // The QR keeps dark modules on a white card in every theme, so a phone can scan it.
        let card = tree.lines().find(|l| l.contains("\"st-m-qr\"")).unwrap_or_else(|| panic!("{label}: {tree}"));
        assert!(card.contains(".bg[Str(\"#ffffff\")]"), "{label}: a white card: {card}");
        let qr = tree.lines().find(|l| l.contains("frame/settings/android-qr.svg")).unwrap_or_else(|| panic!("{label}: {tree}"));
        assert!(qr.trim_start().starts_with("svg") && qr.contains(".text_color[Str(\"#000000\")]"), "{label}: black modules: {qr}");
        // The badges follow the theme and stay inert.
        for id in ["st-m-play", "st-m-store"] {
            let badge = tree.lines().find(|l| l.contains(&format!("\"{id}\""))).unwrap_or_else(|| panic!("{label}: {id}: {tree}"));
            assert!(badge.contains(&format!(".text_color[Str({dim})]")) && badge.contains(&format!(".border_color[Str({border})]")), "{label}: {badge}");
            assert!(!badge.contains(":on_click(fn)") && !badge.contains(".cursor_pointer"), "{label}: {badge}");
        }
        assert!(tree.lines().find(|l| l.contains("\"st-m-apk\"")).is_some_and(|l| l.contains(":on_click(fn)")), "{label}: {tree}");
        let c = calls.borrow();
        // Showing the block opens nothing, tells nothing, and asks the core only for the machine list.
        assert!(!c.effects.iter().any(|(n, _)| n == "openLink" || n == "notify"), "{label}: {:?}", c.effects);
        assert!(!c.cores.is_empty() && c.cores.iter().all(|a| a.join(" ").starts_with("machine ls")), "{label}: {:?}", c.cores);
        assert!(c.writes.is_empty() && c.unexpected.is_empty(), "{label}: {:?} {:?}", c.writes, c.unexpected);
    }
}

const FOUND_VIA_QUESTION: &str = "How did you find HyperOx?";
const FOUND_VIA: [(&str, &str, &str); 6] = [
    ("w-found-friend", "Friend", "friend"),
    ("w-found-x", "X / Twitter", "x"),
    ("w-found-github", "GitHub", "github"),
    ("w-found-search", "Search", "search"),
    ("w-found-other", "Other", "other"),
    ("w-found-skip", "Skip", "skip"),
];

// The welcome on its last page, pressing its button `id`.
fn welcome_pressing(id: &str) -> String {
    format!(
        "this.page = 4; const button = this.button.bind(this); \
        this.button = (t, id, label, primary, onClick, icon) => {{ if (id === '{id}') this.press = onClick; return button(t, id, label, primary, onClick, icon); }};"
    )
}

#[gpui::test]
fn welcome_asks_how_you_found_hyperox_once_and_saves_each_answer_with_the_other_keys(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, _, answer) in FOUND_VIA {
        let values = fixture(true, props(), updates("current", "current"));
        let (trees, calls) = describe_pressing(cx, &staged, "frame/welcome", values, Some(r#"{"appearance": "dark", "zoom": 1.25}"#), &welcome_pressing(id), 1);
        assert!(trees[0].contains(FOUND_VIA_QUESTION) && trees[0].contains("Make it yours"), "{id}: {}", trees[0]);
        for (id, label, _) in FOUND_VIA {
            assert!(trees[0].contains(id) && trees[0].contains(label), "{id} {label:?}: {}", trees[0]);
        }
        assert_eq!(written(&calls, "/fixture/app/settings.json"), [json!({"appearance": "dark", "zoom": 1.25, "found_via": answer})], "{id}");
        // Answered: gone, and the rest of the page (and Done) is still there.
        assert!(!trees[1].contains(FOUND_VIA_QUESTION) && !trees[1].contains("w-found-"), "{id}: {}", trees[1]);
        assert!(trees[1].contains("Make it yours") && trees[1].contains("w-start"), "{id}: {}", trees[1]);
        assert!(calls.borrow().unexpected.is_empty(), "{id}: {:?}", calls.borrow().unexpected);
    }
}

#[gpui::test]
fn welcome_asks_only_while_found_via_was_never_set_and_only_on_the_last_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (file, asked) in [
        (None, true),
        (Some("{}"), true),
        (Some(r#"{"found_via": null}"#), true),
        (Some(r#"{"zoom": 1.25, "share_analytics": false}"#), true),
        // Any answer counts as asked, even one this version doesn't know.
        (Some(r#"{"found_via": "skip"}"#), false),
        (Some(r#"{"found_via": "github"}"#), false),
        (Some(r#"{"found_via": "carrier-pigeon"}"#), false),
        (Some(r#"{"found_via": ""}"#), false),
        (Some(r#"{"found_via": 0}"#), false),
        // A settings.json the welcome can't read: it doesn't ask.
        (Some(""), false),
        (Some("{not json"), false),
        (Some("null"), false),
    ] {
        let values = fixture(true, props(), updates("current", "current"));
        let (trees, calls) = describe_pressing(cx, &staged, "frame/welcome", values, file, "this.page = 4;", 0);
        assert_eq!(trees[0].contains(FOUND_VIA_QUESTION), asked, "{file:?}: {}", trees[0]);
        assert_eq!(trees[0].contains("w-found-skip"), asked, "{file:?}: {}", trees[0]);
        assert!(trees[0].contains("w-start"), "{file:?}: {}", trees[0]);
        assert!(calls.borrow().writes.is_empty(), "{file:?}: only an answer writes: {:?}", calls.borrow().writes);
    }
    for page in 1..=3 {
        let values = fixture(true, props(), updates("current", "current"));
        let (trees, _) = describe_pressing(cx, &staged, "frame/welcome", values, None, &format!("this.page = {page};"), 0);
        assert!(!trees[0].contains(FOUND_VIA_QUESTION), "page {page}: {}", trees[0]);
    }
}

#[gpui::test]
fn welcome_panels_page_changes_the_panels_only_when_one_is_toggled(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = || fixture(true, props(), updates("current", "current"));
    // Only viewing page 3: nothing is written, so the tab bar keeps its own default list.
    let (trees, calls) = describe_pressing(cx, &staged, "frame/welcome", values(), None, "this.page = 3;", 1);
    assert!(trees[1].contains("w-panel-files"), "{}", trees[1]);
    assert_eq!(calls.borrow().shared.get("workspace.panels"), None);
    assert_eq!(calls.borrow().shared.get("workspace.panels.added"), None);
    // A toggle starts from all four and turns one off.
    let (_, calls) = describe_pressing(cx, &staged, "frame/welcome", values(), None, "this.page = 3; this.press = (_e, cx) => this.togglePanel('todo');", 1);
    assert_eq!(calls.borrow().shared.get("workspace.panels"), Some(&json!(["files", "changes", "sessions"])));
}

#[gpui::test]
fn welcome_shows_state_tags_key_hints_and_the_lowercase_beta_tag(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = || fixture(true, props(), updates("current", "current"));
    // Page 3: the panels are one ruled list with [on]/[off] tags and mods/<name> labels; the key hints sit by the dots.
    let (trees, _) = describe_pressing(cx, &staged, "frame/welcome", values(), Some(r#"{}"#), "this.page = 3; this.press = (_e, cx) => this.togglePanel('files');", 1);
    let tree = &trees[0];
    for text in ["text \"beta\"", "text \"Enter\"", "text \"next\"", "text \"Esc\"", "text \"close\"", "mods/files", "mods/changes", "mods/sessions", "mods/todo", "text \"on\"", "w-opencode", "w-panel-files"] {
        assert!(tree.contains(text), "missing {text}: {tree}");
    }
    assert!(!tree.contains("BETA"), "{tree}");
    // A toggle turns that row's tag to [off]: with files off, "off" shows and "on" still shows for the others.
    assert!(trees[1].contains("text \"off\"") && trees[1].contains("text \"on\""), "{}", trees[1]);
    // Page 2 says where each machine is with a tag (the fixture has one listed, so the button is Next, not Not now); page 1 hints the zoom keys and folds "Coming from h0x?".
    let (trees, _) = describe_pressing(cx, &staged, "frame/welcome", values(), None, "this.page = 2;", 0);
    assert!(trees[0].contains("text \"here\"") && trees[0].contains("text \"online\"") && trees[0].contains("text \"next\""), "{}", trees[0]);
    let (trees, _) = describe_pressing(cx, &staged, "frame/welcome", values(), None, "", 0);
    assert!(trees[0].contains("ctrl +/\u{2212}") && trees[0].contains("w-coming") && !trees[0].contains("w-migrate-copy"), "{}", trees[0]);
    let (trees, _) = describe_pressing(cx, &staged, "frame/welcome", values(), None, "this.fold = true;", 0);
    assert!(trees[0].contains("w-migrate-copy"), "{}", trees[0]);
}

// The welcome's OpenCode card on page 3; `press` runs at the test's press, once the card has been drawn (the
// press timer can fire before the first page-3 render).
fn welcome_opencode(press: &str) -> String {
    format!(
        "this.page = 3; const segment = this.segment.bind(this); \
        this.segment = (t, items, now, onPick) => {{ if (items[0][1] === 'No') this.pick = onPick; return segment(t, items, now, onPick); }}; \
        const go = (_e, cx) => {{ if (!this.pick) {{ this.press = go; return; }} const pick = this.pick; {press} }}; this.press = go;"
    )
}

#[gpui::test]
fn welcome_offers_opencode_defaulting_to_no_and_installs_only_after_yes_and_continuing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let installs = |calls: &Rc<RefCell<Calls>>| calls.borrow().effects.iter().filter(|(n, _)| n == "installOpenCode").count();
    let run = |cx: &mut TestAppContext, press: &str, presses: usize| {
        let values = fixture(true, props(), updates("current", "current"));
        describe_pressing(cx, &staged, "frame/welcome", values, None, &welcome_opencode(press), presses)
    };
    // Untouched: the card is there with No chosen, and nothing is installed (even on Done).
    let (trees, calls) = run(cx, "this.start();", 1);
    assert!(trees[0].contains("OpenCode CLI") && trees[0].contains("(free)") && trees[0].contains("w-seg-Yes") && trees[0].contains("w-seg-No"), "{}", trees[0]);
    assert!(!trees[0].contains("Installed"), "{}", trees[0]);
    assert_eq!(installs(&calls), 0, "{:?}", calls.borrow().effects);
    assert_eq!(calls.borrow().shared.get("welcome.opencode"), None);
    // Yes alone starts nothing; Yes, then Done starts it once.
    let (_, calls) = run(cx, "pick(true, cx);", 1);
    assert_eq!(calls.borrow().shared.get("welcome.opencode"), Some(&json!(true)));
    assert_eq!(installs(&calls), 0, "{:?}", calls.borrow().effects);
    let (_, calls) = run(cx, "pick(true, cx); this.start(); this.start();", 1);
    assert_eq!(installs(&calls), 1, "{:?}", calls.borrow().effects);
    assert!(calls.borrow().effects.iter().any(|(n, _)| n == "closeOverlay"), "onboarding still closes");
    // No after Yes: nothing.
    let (_, calls) = run(cx, "pick(true, cx); pick(false, cx); this.start();", 1);
    assert_eq!(calls.borrow().shared.get("welcome.opencode"), Some(&json!(false)));
    assert_eq!(installs(&calls), 0, "{:?}", calls.borrow().effects);
}

#[gpui::test]
fn welcome_shows_opencode_as_installed_and_never_installs_it_again(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = fixture(true, props(), updates("current", "current"));
    let setup = "this.page = 3; this.openCodeInstalled = true; this.press = (_e, cx) => { this.start(); };";
    let (trees, calls) = describe_pressing(cx, &staged, "frame/welcome", values, None, setup, 1);
    assert!(trees[0].contains("OpenCode CLI") && trees[0].contains("text \"installed\""), "{}", trees[0]);
    assert!(!trees[0].contains("w-seg-Yes"), "{}", trees[0]);
    assert!(!calls.borrow().effects.iter().any(|(n, _)| n == "installOpenCode"), "{:?}", calls.borrow().effects);
}

// Next on page 3 and Done both ask to install: one install, however the person moves on.
#[gpui::test]
fn welcome_starts_opencode_once_across_next_done_and_flip_flops(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let installs = |calls: &Rc<RefCell<Calls>>| calls.borrow().effects.iter().filter(|(n, _)| n == "installOpenCode").count();
    let run = |cx: &mut TestAppContext, press: &str| {
        let values = fixture(true, props(), updates("current", "current"));
        describe_pressing(cx, &staged, "frame/welcome", values, None, &welcome_opencode(press), 1)
    };
    // Next from page 3 (twice, as a double click would), then Done.
    let (_, calls) = run(cx, "pick(true, cx); this.installOpenCodeIfWanted(); this.installOpenCodeIfWanted(); this.start();");
    assert_eq!(installs(&calls), 1, "{:?}", calls.borrow().effects);
    // Yes, No, Yes, then Done twice.
    let (_, calls) = run(cx, "pick(true, cx); pick(false, cx); pick(true, cx); this.start(); this.start();");
    assert_eq!(installs(&calls), 1, "{:?}", calls.borrow().effects);
    // Found installed after Yes was picked: nothing to start.
    let (_, calls) = run(cx, "pick(true, cx); this.openCodeInstalled = true; this.installOpenCodeIfWanted(); this.start();");
    assert_eq!(installs(&calls), 0, "{:?}", calls.borrow().effects);
    // Next with No chosen starts nothing, and onboarding still ends.
    let (_, calls) = run(cx, "pick(false, cx); this.installOpenCodeIfWanted(); this.start();");
    assert_eq!(installs(&calls), 0, "{:?}", calls.borrow().effects);
    assert!(calls.borrow().effects.iter().any(|(n, _)| n == "closeOverlay"), "{:?}", calls.borrow().effects);
}

#[gpui::test]
fn welcome_done_and_open_a_space_work_without_answering_how_you_found_hyperox(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (has_spaces, label) in [(true, "Done"), (false, "Open a space")] {
        let mut values = fixture(true, props(), updates("current", "current"));
        if !has_spaces {
            values.insert("spaces".into(), json!([]));
        }
        let (trees, calls) = describe_pressing(cx, &staged, "frame/welcome", values, None, &welcome_pressing("w-start"), 1);
        assert!(trees[0].contains(FOUND_VIA_QUESTION) && trees[0].contains(label), "{label}: {}", trees[0]);
        let c = calls.borrow();
        assert_eq!(c.shared.get("frame.welcomed"), Some(&json!("finished")), "{label}: {:?}", c.shared);
        assert!(c.effects.iter().any(|(n, a)| n == "closeOverlay" && a.first() == Some(&json!("o1"))), "{label}: {:?}", c.effects);
        assert_eq!(c.effects.iter().any(|(n, a)| n == "run" && a.first() == Some(&json!("space.new"))), !has_spaces, "{label}: {:?}", c.effects);
        assert!(c.writes.is_empty(), "{label}: closing unanswered writes nothing: {:?}", c.writes);
    }
}

#[gpui::test]
fn welcome_appearance_and_answer_edit_settings_json_in_a_windows_app_home_and_keep_each_other(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let home = "C:\\Users\\Zo\u{eb} Q\\AppData\\Roaming\\h0x-ade";
    let path = format!("{home}/settings.json");
    let values = || {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("appHome".into(), json!(home));
        values
    };
    // setAppearance as before the edit() refactor: a value is set, System (null) removes the key, other keys stay.
    let both = r#"{"found_via": "github", "appearance": "light"}"#;
    for (file, value, expected) in [
        (both, "'dark'", Some(json!({"found_via": "github", "appearance": "dark"}))),
        (both, "null", Some(json!({"found_via": "github"}))),
        ("{}", "'light'", Some(json!({"appearance": "light"}))),
        ("{not json", "'dark'", None),
    ] {
        let setup = format!("this.page = 4; this.press = (_e, cx) => this.setAppearance({value}, cx);");
        let (_, calls) = describe_pressing(cx, &staged, "frame/welcome", values(), Some(file), &setup, 0);
        assert_eq!(written(&calls, &path), expected.into_iter().collect::<Vec<_>>(), "{file} {value}");
        assert!(calls.borrow().unexpected.is_empty(), "{file} {value}: {:?}", calls.borrow().unexpected);
    }
    // The answer, written to the same file, keeps the appearance.
    let (trees, calls) = describe_pressing(cx, &staged, "frame/welcome", values(), Some(r#"{"appearance": "dark"}"#), &welcome_pressing("w-found-skip"), 1);
    assert!(trees[0].contains(FOUND_VIA_QUESTION) && !trees[1].contains(FOUND_VIA_QUESTION), "{}\n{}", trees[0], trees[1]);
    assert_eq!(written(&calls, &path), [json!({"appearance": "dark", "found_via": "skip"})]);
    // An unreadable file is never written over, by an answer either.
    let (_, calls) = describe_pressing(cx, &staged, "frame/welcome", values(), Some("{not json"), "this.page = 4; this.press = (_e, cx) => this.setFoundVia('skip', cx);", 0);
    assert!(calls.borrow().writes.is_empty(), "{:?}", calls.borrow().writes);
}

// A scripted rejection of a read or write (`Calls::refusals`), or a stale `expected` under `Calls::cas`.
fn refused(calls: &Rc<RefCell<Calls>>, name: &str, first: &Value, text: Option<Value>, expected: Option<Value>) -> Option<String> {
    if name != "readTextFile" && name != "writeTextFile" {
        return None;
    }
    let mut c = calls.borrow_mut();
    let path = first.as_str()?.to_owned();
    if name == "writeTextFile" {
        let text = text.as_ref().and_then(Value::as_str).unwrap_or_default().to_owned();
        c.attempts.push((path.clone(), text, expected.clone().unwrap_or(Value::Null)));
    }
    let outcome = c.refusals.get_mut(&format!("{name} {path}")).and_then(|list| if list.len() > 1 { Some(list.remove(0)) } else { list.first().cloned() });
    if let Some(outcome) = outcome {
        if outcome.is_some() {
            return outcome;
        }
    }
    let current = c.files.get(&path).map_or(Value::Null, |t| json!(t));
    (name == "writeTextFile" && c.cas && expected.unwrap_or(Value::Null) != current).then(|| "stale snapshot: the file changed on disk".to_owned())
}

// The scripted answer to a `core` or `writeTextFile` call, recording it; None when nothing is scripted.
fn scripted(calls: &Rc<RefCell<Calls>>, name: &str, first: &Value, text: Option<Value>) -> Option<Value> {
    let mut c = calls.borrow_mut();
    if c.replies.is_empty() {
        return None;
    }
    match name {
        "writeTextFile" => {
            let (path, text): (String, String) = (first.as_str()?.into(), text?.as_str()?.into());
            c.files.insert(path.clone(), text.clone());
            c.writes.push((path, text));
            Some(Value::Null)
        }
        // A file put on disk by the test reads back; anything else falls through to the defaults.
        "readTextFile" => Some(json!(c.files.get(first.as_str()?)?)),
        "removeAppFile" => {
            c.removes.push(first.as_str()?.into());
            // A `removeAppFile refuses` reply makes every removal reject.
            if c.replies.contains_key("removeAppFile refuses") {
                return None;
            }
            c.files.remove(first.as_str()?);
            Some(Value::Null)
        }
        "core" => {
            let args: Vec<String> = serde_json::from_value(first.clone()).ok()?;
            let key = args.join(" ");
            let reply = c.replies.iter().filter(|(k, _)| key.starts_with(k.as_str())).max_by_key(|(k, _)| k.len()).map(|(_, v)| v.clone());
            c.cores.push(args);
            reply
        }
        "exec" => {
            let mut args = vec![first.as_str()?.to_owned()];
            args.extend(serde_json::from_value::<Vec<String>>(text?).ok()?);
            let key = args.join(" ");
            let reply = c.replies.iter().filter(|(k, _)| key.starts_with(k.as_str())).max_by_key(|(k, _)| k.len()).map(|(_, v)| v.clone());
            c.execs.push(args);
            reply
        }
        _ => None,
    }
}

// The Remote page as it looks once its tasks have finished: `replies` answer core, `setup` runs after init.
fn describe_remote(cx: &mut TestAppContext, staged: &Staged, replies: &[(&str, Value)], setup: &str) -> (String, Rc<RefCell<Calls>>) {
    describe_remote_in(cx, staged, replies, setup, "/fixture/app")
}

// The Remote page with the app folder at `app_home`.
fn describe_remote_in(
    cx: &mut TestAppContext,
    staged: &Staged,
    replies: &[(&str, Value)],
    setup: &str,
    app_home: &str,
) -> (String, Rc<RefCell<Calls>>) {
    describe_remote_with(cx, staged, replies, setup, app_home, &[])
}

// The Remote page with `files` already on disk.
fn describe_remote_with(
    cx: &mut TestAppContext,
    staged: &Staged,
    replies: &[(&str, Value)],
    setup: &str,
    app_home: &str,
    files: &[(&str, &str)],
) -> (String, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().files = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    calls.borrow_mut().replies = replies.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let tree = describe_settings_with(cx, staged, &calls, "remote", setup, app_home);
    (tree, calls)
}

// Settings → `section` with `calls` prepared by the caller, once its tasks have finished.
fn describe_settings_with(cx: &mut TestAppContext, staged: &Staged, calls: &Rc<RefCell<Calls>>, section: &str, setup: &str, app_home: &str) -> String {
    let mut p = props();
    p["section"] = json!(section);
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("appHome".into(), json!(app_home));
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let root = staged.wrapper("frame/settings", setup);
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(runtime, root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    tree
}

// `entry` on the populated fixture with `props`, once its tasks have finished: `replies` answer core and exec.
fn describe_scripted(cx: &mut TestAppContext, staged: &Staged, entry: &str, props: Value, replies: &[(&str, Value)]) -> (String, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies = replies.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(fixture(true, props, updates("current", "current")), calls.clone()))
        .unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(runtime, staged.0.join(entry), policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    (tree, calls)
}

fn git_ok(stdout: &str) -> Value {
    json!({"code":0, "stdout":stdout, "stderr":""})
}

#[gpui::test]
fn worktree_remove_sends_one_path_argument_and_shows_a_submodule_refusal(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The linked checkout the space shows: its path goes to core as one argument.
    let linked = "/fixture/project";
    let listing = json!({"default_branch":"main","worktrees":[
        {"path":"/r","branch":"main","main":true,"dirty":false,"ahead":0,"behind":0,"integrated":null,"at":0},
        {"path":linked,"branch":"topic","main":false,"dirty":false,"ahead":0,"behind":0,"integrated":null,"at":0},
    ]});
    let reply = |stdout: Value, stderr: Value| json!({"code":1, "stdout":stdout, "stderr":stderr});
    let refusal = json!({"error":{"kind":"unpushed","message":"submodules with unpushed commits: libs/a, ../up"}}).to_string();
    let mut p = props();
    p["action"] = json!("remove");
    p["branch"] = json!("topic"); // starts the removal at once
    let (tree, calls) = describe_scripted(cx, &staged, "mods/worktree", p, &[
        ("worktree list --json -- /fixture/project", json!({"code":0, "stdout":listing.to_string(), "stderr":""})),
        ("worktree remove --json -- /fixture/project", reply(json!(""), json!(refusal))),
    ]);
    let c = calls.borrow();
    assert!(c.unexpected.is_empty(), "{:?}", c.unexpected);
    let sent: Vec<&str> = c.cores.iter().map(|a| a[1].as_str()).collect();
    assert_eq!(sent, ["list", "remove"], "{:?}", c.cores);
    assert_eq!(c.cores[1], ["worktree", "remove", "--json", "--", linked], "{:?}", c.cores);
    // Core owns the submodule checks: the app runs no git itself and removes nothing on a refusal.
    assert!(c.execs.is_empty(), "{:?}", c.execs);
    assert!(!format!("{:?}", c.effects).contains("space.close"), "{:?}", c.effects);
    assert!(tree.contains("libs/a, ../up") && tree.contains("Enter again removes it anyway"), "{tree}");
}

#[gpui::test]
fn changes_panel_diffs_never_run_external_diff_textconv_or_fsmonitor(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    const READ: &str = "git --no-optional-locks -c core.fsmonitor=false -c diff.autoRefreshIndex=false";
    // With a HEAD one numstat diff; on an unborn branch the staged and unstaged ones.
    for (head, numstats) in [(git_ok("abc\n"), 1), (json!({"code":128, "stdout":"", "stderr":"fatal: no HEAD"}), 2)] {
        let (tree, calls) = describe_scripted(cx, &staged, "mods/changes", props(), &[
            ("git rev-parse --show-toplevel", git_ok("/r\n")),
            (format!("{READ} status").as_str(), git_ok(" M a.txt\0")),
            (format!("{READ} rev-parse --verify HEAD").as_str(), head.clone()),
            (format!("{READ} diff").as_str(), git_ok("1\t2\ta.txt\0")),
        ]);
        let c = calls.borrow();
        assert!(tree.contains("a.txt"), "{tree}");
        let diffs: Vec<&Vec<String>> = c.execs.iter().filter(|a| a.iter().any(|x| x == "diff")).collect();
        assert_eq!(diffs.iter().filter(|a| a.iter().any(|x| x == "--numstat")).count(), numstats, "{head}: {:?}", c.execs);
        for args in &diffs {
            let diff = args.iter().position(|x| x == "diff").unwrap();
            let before = &args[..diff];
            assert!(before.windows(2).any(|w| w == ["-c", "core.fsmonitor=false"]), "{args:?}");
            assert!(args[diff..].iter().any(|x| x == "--no-ext-diff") && args[diff..].iter().any(|x| x == "--no-textconv"), "{args:?}");
        }
    }
}

fn bridge_ls(identities: Value, locked: bool, token: &str) -> Value {
    core_ok(json!({"identities":identities, "locked":locked, "telegram_token":token}))
}

fn login_status(enabled: bool, user: Option<&str>, recovery_left: u32) -> Value {
    core_ok(json!({"enabled":enabled, "user":user, "created_ms":user.map(|_| 1700000000000i64), "recovery_left":recovery_left}))
}

// The core's refusal of `bridge login`, as `--json` prints it.
fn login_refused(code: &str) -> Value {
    json!({"code":1, "stdout":"", "stderr":json!({"error":code, "message":format!("core says {code}")}).to_string()})
}

fn login_set_reply() -> Value {
    core_ok(json!({
        "user":"vijay", "password":"abcde-fghjk-mnpqr-stuvw",
        "otpauth":"otpauth://totp/HyperOx:vijay?secret=JBSWY3DPEHPK3PXP&issuer=HyperOx",
        "qr":{"size":3, "rows":["101", "010", "111"]},
        "recovery":["aaaaa-bbbbb", "ccccc-ddddd", "eeeee-fffff", "ggggg-hhhhh", "jjjjj-kkkkk", "mmmmm-nnnnn", "ppppp-qqqqq", "rrrrr-sssss", "ttttt-uuuuu", "vvvvv-wwwww"],
        "revoked":2
    }))
}

fn login_calls(calls: &Rc<RefCell<Calls>>) -> Vec<Vec<String>> {
    calls.borrow().cores.iter().filter(|a| a.get(..2) == Some(&["bridge".to_string(), "login".to_string()][..]) && a.get(2).map(String::as_str) != Some("status")).cloned().collect()
}

fn remote_replies(ls: Value, terminals: Value) -> Vec<(&'static str, Value)> {
    vec![
        ("bridge ls", ls),
        ("bridge login status", login_status(false, None, 0)),
        ("bridge log", core_ok(json!({"entries":[
            {"time_ms":1700000000000i64, "identity":"i1", "command":"list", "result":"ok"},
            {"time_ms":1700000060000i64, "identity":"i1", "command":"send", "what":"t1", "result":"ok"}
        ]}))),
        ("ls --json", core_ok(json!({"terminals":terminals}))),
    ]
}

#[gpui::test]
fn settings_remote_page_shows_unpaired_paired_and_locked(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let paired = json!([{"id":"i1", "transport":"telegram", "user_id":"42", "label":"My phone", "paired_at_ms":1700000000000i64}]);
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(bridge_ls(json!([]), false, "unset"), json!([])), "");
    for want in ["Remote control: Unlocked", "No paired devices yet.", "Not set", "@BotFather", "Stopped", "Same Wi-Fi", "ACTIVITY", "send"] {
        assert!(tree.contains(want), "unpaired page lacks {want:?}: {tree}");
    }
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(bridge_ls(paired.clone(), false, "set"), json!([])), "");
    assert!(tree.contains("My phone") && tree.contains("st-r-unpair-i1") && tree.contains("Bot token ✓ saved"), "{tree}");
    assert!(tree.contains("st-r-lock") && !tree.contains("No paired devices yet."), "{tree}");
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(bridge_ls(paired, true, "set"), json!([])), "");
    assert!(tree.contains("Remote control: Locked") && tree.contains("Unlock"), "{tree}");
}

#[gpui::test]
fn settings_remote_page_shows_the_bot_running_or_stopped(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let ls = || bridge_ls(json!([]), false, "set");
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(ls(), json!([])), "");
    assert!(tree.contains("st-r-bot-start") && !tree.contains("st-r-bot-stop"), "{tree}");
    let running = json!([{"name":"h0x-bridge-telegram", "state":"live", "labels":{"h0x-bridge":"telegram"}}]);
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(ls(), running), "");
    assert!(tree.contains("st-r-bot-stop") && !tree.contains("st-r-bot-start"), "{tree}");
    let finished = json!([{"name":"h0x-bridge-telegram", "state":"finished"}]);
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(ls(), finished), "");
    assert!(tree.contains("st-r-bot-start"), "a finished bot is stopped: {tree}");
}

#[gpui::test]
fn settings_remote_page_shows_the_pair_code_and_the_web_qr(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let web = json!([{"name":"h0x-bridge-web", "state":"live"}]);
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), web);
    let output = json!({"url":"http://192.168.1.5:7000", "pair":"http://192.168.1.5:7000/#t=abc"});
    replies.push(("read h0x-bridge-web", json!({"code":0, "stdout":format!("starting\n{output}\n"), "stderr":""})));
    replies.push(("bridge qr http://192.168.1.5:7000/#t=abc",core_ok(json!({"size":3, "rows":["101", "010", "111"]}))));
    let far = now_ms() + 600_000;
    let setup = format!("this.pairing = {{ code: 'AB12CD', expires_ms: {far} }}; this.reach = 'tunnel';");
    let (tree, calls) = describe_remote(cx, &staged, &replies, &setup);
    assert!(tree.contains("/pair AB12CD") && tree.contains("Send this to your bot in Telegram:"), "{tree}");
    assert!(tree.contains("Scan with your phone") && tree.contains("st-r-web-stop"), "{tree}");
    assert!(tree.contains("http://192.168.1.5:7000/#t=abc"), "the link is shown: {tree}");
    assert!(tree.contains("Traffic passes through Cloudflare"), "{tree}");
    // 3 rows of runs: 1 0 1 / 0 1 0 / 111, inside a quiet zone, 5 px per module.
    assert!(tree.matches("#000000").count() >= 6 && tree.contains("#ffffff"), "the QR grid is drawn: {tree}");
    assert!(calls.borrow().cores.iter().any(|c| c.get(..2) == Some(&["bridge".to_string(), "qr".to_string()][..])), "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn settings_remote_page_shows_the_panel_warning_only_when_there_is_one(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let text = "Messages are end-to-end encrypted; the page itself is delivered by Cloudflare, so an attacker who controls that path could change it";
    let ready = |extra: &str| format!("{{\"url\":\"http://10.0.0.2:7000\"{extra}}}\n");
    let shown = |cx: &mut TestAppContext, extra: &str| {
        let mut replies = web_replies(&ready(extra));
        replies.push(("bridge qr", core_ok(json!({"size":1, "rows":["1"]}))));
        describe_remote(cx, &staged, &replies, "").0
    };
    let tree = shown(cx, &format!(",\"warning\":\"{text}\""));
    assert!(tree.contains(text) && tree.contains("Scan with your phone"), "{tree}");
    for extra in [",\"warning\":null", "", ",\"warning\":\"\"", ",\"warning\":7"] {
        let tree = shown(cx, extra);
        assert!(tree.contains("Scan with your phone") && !tree.contains("st-r-warning") && !tree.contains("Cloudflare, so"), "{extra}: {tree}");
    }
}

#[gpui::test]
fn settings_remote_page_with_an_older_core_says_to_update(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let old = json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'bridge'\n"});
    let (tree, _) = describe_remote(cx, &staged, &[("bridge", old)], "");
    assert!(tree.contains("Update h0x-core to use remote control."), "{tree}");
    assert!(!tree.contains("unrecognized") && !tree.contains("Remote control: Unlocked"), "{tree}");
}

#[gpui::test]
fn settings_remote_token_goes_through_a_file_that_is_deleted_and_is_never_shown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge telegram token --file", core_ok(json!({"telegram_token":"set"}))));
    let setup = "this.tokenInput.set_value('123456:SECRET-TOKEN'); this.tokenAt = 0; this.saveToken(cx, true);";
    let (tree, calls) = describe_remote(cx, &staged, &replies, setup);
    let c = calls.borrow();
    let path = "/fixture/app/telegram-token.tmp";
    assert_eq!(c.writes, vec![(path.to_string(), "123456:SECRET-TOKEN".to_string())], "written once");
    assert_eq!(c.removes, vec![path.to_string(), path.to_string()], "a leftover is removed first, the file last");
    assert!(c.files.is_empty(), "no file holds the token: {:?}", c.files);
    assert!(c.cores.iter().any(|a| a.join(" ") == format!("bridge telegram token --file {path}")), "--file is called: {:?}", c.cores);
    assert!(c.cores.iter().all(|a| !a.join(" ").contains("SECRET")), "the token is never an argument: {:?}", c.cores);
    let saved: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert_eq!(saved, [&json!({"title":"Bot token saved","level":"success"})], "one success toast: {:?}", c.effects);
    assert!(tree.contains("Bot token ✓ saved"), "{tree}");
    assert!(!tree.contains("SECRET"), "the token is never shown: {tree}");
    assert!(c.effects.iter().all(|(_, a)| !a.iter().any(|v| v.to_string().contains("SECRET"))), "the token is never in a toast: {:?}", c.effects);
}

#[gpui::test]
fn settings_remote_token_file_is_deleted_when_core_refuses(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "unset"), json!([]));
    replies.push(("bridge telegram token --file", core_error("invalid")));
    let (tree, calls) = describe_remote(cx, &staged, &replies, "this.tokenInput.set_value('9:BAD-TOKEN'); this.tokenAt = 0; this.saveToken(cx, true);");
    let c = calls.borrow();
    assert_eq!(c.writes.len(), 1, "{:?}", c.writes);
    assert_eq!(c.removes.last().map(String::as_str), Some("/fixture/app/telegram-token.tmp"), "deleted even on failure: {:?}", c.removes);
    assert!(c.files.is_empty(), "no file holds the token: {:?}", c.files);
    assert!(tree.contains("fixture invalid") && !tree.contains("BAD-TOKEN"), "{tree}");
    let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert_eq!(toasts, [&json!({"title":"Couldn't save the bot token","body":"fixture invalid","level":"error"})], "the core's refusal is toasted: {:?}", c.effects);
}

#[gpui::test]
fn settings_remote_token_leftover_file_is_removed_before_and_after(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let path = "/fixture/app/telegram-token.tmp";
    let setup = "this.tokenInput.set_value('8:NEW-TOKEN'); this.tokenAt = 0; this.saveToken(cx, true);";
    for (label, reply) in [("saved", core_ok(json!({"telegram_token":"set"}))), ("refused", core_error("invalid"))] {
        let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
        replies.push(("bridge telegram token --file", reply));
        let (_, calls) = describe_remote_with(cx, &staged, &replies, setup, "/fixture/app", &[(path, "1:OLD-TOKEN")]);
        let c = calls.borrow();
        assert_eq!(c.removes.first().map(String::as_str), Some(path), "{label}: the leftover goes first: {:?}", c.removes);
        assert!(c.files.is_empty(), "{label}: no file holds a token: {:?}", c.files);
    }
}

#[gpui::test]
fn settings_remote_token_file_is_deleted_when_the_core_call_throws(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // No reply for the token command: the core call itself rejects.
    let replies = remote_replies(bridge_ls(json!([]), false, "unset"), json!([]));
    let setup = "this.tokenInput.set_value('5:THROW-TOKEN'); this.tokenAt = 0; this.saveToken(cx, true);";
    let (tree, calls) = describe_remote(cx, &staged, &replies, setup);
    let c = calls.borrow();
    let path = "/fixture/app/telegram-token.tmp".to_string();
    assert_eq!(c.writes, vec![(path.clone(), "5:THROW-TOKEN".to_string())], "{:?}", c.writes);
    assert!(c.cores.iter().any(|a| a.join(" ") == format!("bridge telegram token --file {path}")), "{:?}", c.cores);
    assert_eq!(c.removes, vec![path.clone(), path], "removed before and after the throw");
    assert!(c.files.is_empty(), "no file holds the token: {:?}", c.files);
    assert!(c.unexpected.iter().all(|m| !m.contains("THROW-TOKEN")), "{:?}", c.unexpected);
    assert!(tree.contains("unexpected core") && !tree.contains("Bot token ✓ saved") && !tree.contains("THROW-TOKEN"), "{tree}");
    let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert!(toasts.len() == 1 && toasts[0]["level"] == "error" && toasts[0]["title"] == "Couldn't save the bot token", "only the failure is toasted: {:?}", c.effects);
    assert!(!toasts[0].to_string().contains("THROW-TOKEN"), "{:?}", toasts);
}

#[gpui::test]
fn settings_remote_token_is_never_written_when_the_leftover_cannot_be_removed(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let path = "/fixture/app/telegram-token.tmp";
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge telegram token --file", core_ok(json!({"telegram_token":"set"}))));
    replies.push(("removeAppFile refuses", Value::Null));
    let setup = "this.tokenInput.set_value('6:NEW-TOKEN'); this.tokenAt = 0; this.saveToken(cx, true);";
    let (tree, calls) = describe_remote_with(cx, &staged, &replies, setup, "/fixture/app", &[(path, "1:OLD-TOKEN")]);
    let c = calls.borrow();
    assert!(c.writes.is_empty(), "nothing is written over a leftover: {:?}", c.writes);
    assert!(c.cores.iter().all(|a| a.get(..3) != Some(&["bridge".to_string(), "telegram".to_string(), "token".to_string()][..])), "core is never asked: {:?}", c.cores);
    assert_eq!(c.removes, vec![path.to_string(), path.to_string()], "tried first, and again in the finally");
    assert_eq!(c.files.get(path).map(String::as_str), Some("1:OLD-TOKEN"), "the leftover is untouched, not overwritten");
    // The fixture's core already reports a saved token, so the saved row may show; the failure is shown too.
    assert!(tree.contains("unexpected removeAppFile"), "{tree}");
    let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert!(toasts.len() == 1 && toasts[0]["level"] == "error", "a failure toast, never a saved one: {:?}", c.effects);
    assert!(!toasts[0].to_string().contains("NEW-TOKEN") && !toasts[0].to_string().contains("OLD-TOKEN"), "{:?}", toasts);
    assert!(!tree.contains("NEW-TOKEN") && !tree.contains("OLD-TOKEN"), "{tree}");
}

// The Remote page's replies with the web panel running and `core read h0x-bridge-web` printing `stdout`.
fn web_replies(stdout: &str) -> Vec<(&'static str, Value)> {
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([{"name":"h0x-bridge-web", "state":"live"}]));
    replies.push(("read h0x-bridge-web", json!({"code":0, "stdout":stdout, "stderr":""})));
    replies
}

// The `core` calls that start a terminal.
fn starts(calls: &Rc<RefCell<Calls>>) -> Vec<Vec<String>> {
    calls.borrow().cores.iter().filter(|a| a.first().map(String::as_str) == Some("run")).cloned().collect()
}

#[gpui::test]
fn settings_remote_pair_code_shows_only_until_it_expires(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    for (label, expires) in [("exactly now", "Date.now()"), ("a minute ago", "Date.now() - 60000"), ("at zero", "0"), ("missing", "undefined")] {
        let setup = format!("this.pairing = {{ code: 'GONE42', expires_ms: {expires} }};");
        let (tree, _) = describe_remote(cx, &staged, &replies, &setup);
        assert!(!tree.contains("GONE42"), "a code expiring {label} is hidden: {tree}");
        assert!(tree.contains("Press Pair my Telegram for a one-time code, then send it to your bot."), "{label}: {tree}");
        assert!(!tree.contains("st-r-pair-copy") && !tree.contains("Send this to your bot"), "no Copy without a live code ({label}): {tree}");
    }
    let (tree, _) = describe_remote(cx, &staged, &replies, "this.pairing = { code: 'DAY123', expires_ms: Date.now() + 86400000 };");
    assert!(tree.contains("/pair DAY123") && tree.contains("Send this to your bot in Telegram:"), "{tree}");
    assert!(tree.contains("works for 86400 s.") || tree.contains("works for 86399 s."), "a day ahead counts whole seconds: {tree}");
    let far = "this.pairing = { code: 'FAR999', expires_ms: Date.now() + 10 * 365 * 86400000 };";
    let (tree, _) = describe_remote(cx, &staged, &replies, far);
    assert!(tree.contains("/pair FAR999") && !tree.contains("NaN") && !tree.contains("Infinity"), "{tree}");
}

#[gpui::test]
fn settings_remote_blank_token_makes_no_call(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "unset"), json!([]));
    // Enter (the submit handler: saves any text) and the pause (shape only) alike.
    for save in ["this.tokenAt = 0; this.saveToken(cx, true);", "this.saveToken(cx);"] {
        for value in ["", "   ", "\\t \\t"] {
            let setup = format!("this.tokenInput.set_value('{value}'); {save}");
            let (tree, calls) = describe_remote(cx, &staged, &replies, &setup);
            let c = calls.borrow();
            assert!(c.writes.is_empty(), "nothing is written for {value:?} ({save}): {:?}", c.writes);
            assert!(c.removes.is_empty(), "nothing is removed for {value:?} ({save}): {:?}", c.removes);
            assert!(c.cores.iter().all(|a| !a.join(" ").starts_with("bridge telegram")), "no call for {value:?} ({save}): {:?}", c.cores);
            assert!(c.effects.iter().all(|(n, _)| n != "notify"), "no toast for {value:?} ({save}): {:?}", c.effects);
            assert!(tree.contains("Not set up") && !tree.contains("Bot token ✓ saved"), "{value:?}: {tree}");
        }
    }
}

#[gpui::test]
fn settings_remote_long_padded_token_is_trimmed_and_never_an_argument(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge telegram token --file", core_ok(json!({"telegram_token":"set"}))));
    let setup = "this.tokenInput.set_value('  ' + 'Z'.repeat(4096) + '  \\n'); this.tokenAt = 0; this.saveToken(cx, true);";
    let (tree, calls) = describe_remote(cx, &staged, &replies, setup);
    let c = calls.borrow();
    let path = "/fixture/app/telegram-token.tmp".to_string();
    assert_eq!(c.writes, vec![(path.clone(), "Z".repeat(4096))], "trimmed, written whole");
    assert_eq!(c.removes.last(), Some(&path), "then deleted");
    assert!(c.files.is_empty(), "no file holds the token: {:?}", c.files);
    assert!(c.cores.iter().all(|a| !a.join(" ").contains("ZZZZ")), "the token is never an argument: {:?}", c.cores);
    assert!(c.effects.iter().any(|(n, a)| n == "notify" && a[0] == json!({"title":"Bot token saved","level":"success"})), "{:?}", c.effects);
    assert!(tree.contains("Bot token ✓ saved") && !tree.contains("ZZZZ"), "{tree}");
}

#[gpui::test]
fn settings_remote_token_file_sits_in_a_windows_app_home(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge telegram token --file", core_ok(json!({"telegram_token":"set"}))));
    let home = r"C:\Users\Ana López\AppData\Roaming\h0x-ade";
    let setup = "this.tokenInput.set_value('7:WIN-TOKEN'); this.tokenAt = 0; this.saveToken(cx, true);";
    let (tree, calls) = describe_remote_in(cx, &staged, &replies, setup, home);
    let c = calls.borrow();
    let path = format!("{home}/telegram-token.tmp");
    assert_eq!(c.writes, vec![(path.clone(), "7:WIN-TOKEN".to_string())], "{:?}", c.writes);
    assert_eq!(c.removes.last(), Some(&path), "{:?}", c.removes);
    assert!(c.files.is_empty(), "no file holds the token: {:?}", c.files);
    assert!(
        c.cores.iter().any(|a| *a == ["bridge", "telegram", "token", "--file", path.as_str()]),
        "the path with a space is one argument: {:?}",
        c.cores
    );
    assert!(c.effects.iter().any(|(n, a)| n == "notify" && a[0] == json!({"title":"Bot token saved","level":"success"})), "{:?}", c.effects);
    assert!(tree.contains("Bot token ✓ saved") && !tree.contains("WIN-TOKEN"), "{tree}");
}

// The Remote page after `ms` more of the clock (its timers run), as describe_remote.
fn describe_remote_after(cx: &mut TestAppContext, staged: &Staged, replies: &[(&str, Value)], setup: &str, ms: u64) -> (String, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies = replies.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let mut p = props();
    p["section"] = json!("remote");
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(fixture(true, p, updates("current", "current")), calls.clone()))
        .unwrap();
    let root = staged.wrapper("frame/settings", setup);
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    advance(cx, ms);
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    (tree, calls)
}

// What the token box's "change" handler records (main.js), a second ago: the pause is over.
const TOKEN_PASTED: &str = "this.tokenAt = Date.now() - 1000;";

#[gpui::test]
fn settings_remote_token_saves_itself_after_the_pause_only_when_it_has_the_token_shape(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let path = "/fixture/app/telegram-token.tmp".to_string();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge telegram token --file", core_ok(json!({"telegram_token":"set"}))));
    let tail = "AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw";
    // (typed, saved as): 20 characters after the colon is the shortest token; padding is trimmed.
    for (typed, saved) in [
        (format!("123456789:{tail}"), format!("123456789:{tail}")),
        ("1:abcdefghij_-CDEFGHIJ".to_string(), "1:abcdefghij_-CDEFGHIJ".to_string()),
        (format!("  123456789:{tail} \\t\\n"), format!("123456789:{tail}")),
    ] {
        // A second run of the clock afterwards: the field was cleared, so nothing is saved twice.
        let (tree, calls) = describe_remote_after(cx, &staged, &replies, &format!("this.tokenInput.set_value('{typed}'); {TOKEN_PASTED}"), 1000);
        let c = calls.borrow();
        assert_eq!(c.writes, vec![(path.clone(), saved.clone())], "{typed:?} is saved once, trimmed");
        assert_eq!(c.removes, vec![path.clone(), path.clone()], "{typed:?}: the leftover first, the file last");
        assert!(c.files.is_empty(), "no file holds the token: {:?}", c.files);
        assert!(c.cores.iter().any(|a| *a == ["bridge", "telegram", "token", "--file", path.as_str()]), "{:?}", c.cores);
        assert!(c.cores.iter().all(|a| !a.join(" ").contains("abcdefghij") && !a.join(" ").contains(tail)), "the token is never an argument: {:?}", c.cores);
        let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
        assert_eq!(toasts, [&json!({"title":"Bot token saved","level":"success"})], "{typed:?}: {:?}", c.effects);
        assert!(tree.contains("Bot token ✓ saved") && !tree.contains(tail) && !tree.contains("abcdefghij"), "{tree}");
    }
}

#[gpui::test]
fn settings_remote_partial_or_malformed_token_is_never_saved_on_a_pause(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "unset"), json!([]));
    replies.push(("bridge telegram token --file", core_ok(json!({"telegram_token":"set"}))));
    let tail = "AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw";
    let mut cases: Vec<(String, &str)> = [
        "123", "123:", "123:short", "1:abcdefghij_-CDEFGHI", ":AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
        "abc:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw", "12 3:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
        "123:AAHdqTcvCH1vGWJxf SeofSAs0K5PALDsaw", "123:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDs$w",
        "1:2:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
        "\u{663}\u{664}:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw", "123:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsa\u{e9}",
        "C:\\\\Users\\\\Ana\\\\token.txt",
    ]
    .iter()
    .map(|v| (format!("this.tokenInput.set_value('{v}'); {TOKEN_PASTED}"), *v))
    .collect();
    // A valid token that is not waiting: never changed, still inside the pause, or off the Remote page.
    let valid = format!("this.tokenInput.set_value('123456789:{tail}');");
    cases.push((valid.clone(), "never changed"));
    cases.push((format!("{valid} this.tokenAt = Date.now() + 600000;"), "changed just now"));
    cases.push((format!("{valid} {TOKEN_PASTED} this.section = 'look';"), "on another page"));
    for (setup, label) in &cases {
        let (tree, calls) = describe_remote_after(cx, &staged, &replies, setup, 1000);
        let c = calls.borrow();
        assert!(c.writes.is_empty() && c.removes.is_empty(), "{label:?} is not saved: {:?} {:?}", c.writes, c.removes);
        assert!(c.cores.iter().all(|a| a.get(..2) != Some(&["bridge".to_string(), "telegram".to_string()][..])), "{label:?}: {:?}", c.cores);
        assert!(c.effects.iter().all(|(n, _)| n != "notify"), "{label:?}: no toast: {:?}", c.effects);
    }
}

#[gpui::test]
fn settings_remote_status_line_follows_the_token_and_telegram_pairings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let id = |n: u32, transport: &str| json!({"id":format!("i{n}"), "transport":transport, "user_id":format!("{n}"), "label":format!("Device {n}"), "paired_at_ms":1700000000000i64});
    for (label, ids, token, setup, status, editing) in [
        ("fresh", json!([]), "unset", "", "Not set up", true),
        ("token only", json!([]), "set", "", "Token saved. Now pair your Telegram.", false),
        ("a web pairing is not Telegram", json!([id(1, "web")]), "set", "", "Token saved. Now pair your Telegram.", false),
        ("one", json!([id(1, "telegram")]), "set", "", "Paired with 1 account", false),
        ("two and a web one", json!([id(1, "telegram"), id(2, "web"), id(3, "telegram")]), "set", "", "Paired with 2 accounts", false),
        ("paired but the token was removed", json!([id(1, "telegram")]), "unset", "", "Paired with 1 account", true),
        ("Change pressed", json!([]), "set", "this.changingToken = true;", "Token saved. Now pair your Telegram.", true),
    ] {
        let (tree, _) = describe_remote(cx, &staged, &remote_replies(bridge_ls(ids, false, token), json!([])), setup);
        assert!(tree.contains(status), "{label}: lacks {status:?}: {tree}");
        assert!(!tree.contains("1 accounts") && !tree.contains("0 account"), "{label}: {tree}");
        assert_eq!(tree.contains("@BotFather") && tree.contains("It saves by itself once you paste it."), editing, "{label}: the input and its hint: {tree}");
        assert_eq!(tree.contains("Bot token ✓ saved"), !editing, "{label}: {tree}");
        assert_eq!(tree.contains("st-r-token-change"), !editing, "{label}: Change only on the saved row: {tree}");
        assert!(!tree.contains("st-r-token\""), "{label}: no Save button: {tree}");
        // Pairing sits beside the token, above the bot's row.
        let pair = tree.find("st-r-pair").unwrap_or_else(|| panic!("{label}: no Pair button: {tree}"));
        assert!(pair < tree.find("st-r-bot-").unwrap(), "{label}: {tree}");
    }
}

#[gpui::test]
fn settings_remote_pair_code_is_large_with_a_copy_button_that_copies_the_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    // Presses Copy once, as a click would.
    let press = "const real = this.button.bind(this); let pressed = false; \
        this.button = (t, id, label, onClick) => { if (id === 'st-r-pair-copy' && !pressed) { pressed = true; onClick(); } return real(t, id, label, onClick); };";
    let setup = format!("this.pairing = {{ code: '482913', expires_ms: Date.now() + 600000 }}; {press}");
    let (tree, calls) = describe_remote(cx, &staged, &replies, &setup);
    let c = calls.borrow();
    let copies: Vec<&Vec<Value>> = c.effects.iter().filter(|(n, _)| n == "copyText").map(|(_, a)| a).collect();
    assert_eq!(copies, [&vec![json!("/pair 482913")]], "Copy copies the whole command, once: {:?}", c.effects);
    let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert_eq!(toasts, [&json!({"title":"Copied","level":"success"})], "{:?}", c.effects);
    assert!(tree.contains("st-r-pair-copy") && tree.contains("Send this to your bot in Telegram:") && tree.contains("The code works for "), "{tree}");
    let lines: Vec<&str> = tree.lines().collect();
    let code = lines.iter().position(|l| l.contains("/pair 482913")).unwrap_or_else(|| panic!("{tree}"));
    assert!(lines[code.saturating_sub(1)..=code].iter().any(|l| l.contains(".text_size[Number(24.0)]")), "the command is large: {tree}");
    // An expired code has no Copy, and nothing is copied.
    let setup = format!("this.pairing = {{ code: '482913', expires_ms: Date.now() - 1 }}; {press}");
    let (tree, calls) = describe_remote(cx, &staged, &replies, &setup);
    assert!(!tree.contains("st-r-pair-copy") && !tree.contains("482913"), "{tree}");
    assert!(calls.borrow().effects.iter().all(|(n, _)| n != "copyText"), "{:?}", calls.borrow().effects);
}

#[gpui::test]
fn settings_remote_how_to_use_lists_the_bot_commands_only_when_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    let commands = ["/menu", "/sessions", "/projects", "/help", "/agents", "/read", "/send", "/lock"];
    let (tree, _) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("st-r-help") && tree.contains("How to use") && !tree.contains("Hide how to use"), "{tree}");
    assert!(!tree.contains("List your terminals and pick one.") && !tree.contains("/sessions"), "closed by default: {tree}");
    let (tree, _) = describe_remote(cx, &staged, &replies, "this.showHelp = true;");
    assert!(tree.contains("Hide how to use"), "{tree}");
    let mut at = 0;
    for command in commands {
        let found = tree[at..].find(command).unwrap_or_else(|| panic!("{command} is not listed in order: {tree}"));
        at += found + 1;
    }
}

#[gpui::test]
fn settings_look_lists_the_new_themes_under_dark_and_light(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("look");
    let mut values = fixture(true, p, updates("current", "current"));
    let colors = values["theme"].clone();
    let dark = ["graphite", "amber-minimal", "candyland", "claymorphism", "darkmatter"];
    let light = ["paper", "soft-pop", "neo-brutalism"];
    let list: Vec<Value> = dark.iter().map(|n| (n, false)).chain(light.iter().map(|n| (n, true))).map(|(n, l)| json!({"name":n, "light":l, "colors":colors})).collect();
    values.insert("themes".into(), json!(list));
    let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
    let at = |name: &str| tree.find(&format!("st-t-{name}")).unwrap_or_else(|| panic!("{name} is not offered: {tree}"));
    let last_dark = dark.iter().map(|n| at(n)).max().unwrap();
    let first_light = light.iter().map(|n| at(n)).min().unwrap();
    assert!(last_dark < first_light, "Dark comes first, then Light: {tree}");
    for label in ["amber minimal", "soft pop", "neo brutalism"] {
        assert!(tree.contains(label), "{label} is shown with spaces: {tree}");
    }
}

#[gpui::test]
fn brand_logo_is_the_same_foreground_coloured_svg_mark_on_every_chrome(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let file_chrome = |text: &str| serde_json::from_str::<Value>(text).unwrap()["colors"]["chrome"].as_str().unwrap().to_owned();
    let paper = crate::settings::themes().into_iter().find(|(n, _)| n == "paper").unwrap().1["chrome"].clone();
    let graphite = crate::settings::themes().into_iter().find(|(n, _)| n == "graphite").unwrap().1["chrome"].clone();
    let cases = [
        ("graphite", graphite, false),
        ("amber-minimal", file_chrome(include_str!("../../defaults/themes/amber-minimal.json")), false),
        ("candyland", file_chrome(include_str!("../../defaults/themes/candyland.json")), false),
        ("claymorphism", file_chrome(include_str!("../../defaults/themes/claymorphism.json")), false),
        ("darkmatter", file_chrome(include_str!("../../defaults/themes/darkmatter.json")), false),
        ("black", "#000000".to_owned(), false),
        ("translucent dark", "#0f0f0f80".to_owned(), false),
        ("paper", paper, true),
        ("soft-pop", file_chrome(include_str!("../../defaults/themes/soft-pop.json")), true),
        ("neo-brutalism", file_chrome(include_str!("../../defaults/themes/neo-brutalism.json")), true),
        ("white", "#ffffff".to_owned(), true),
        ("translucent light", "#f0f0f0ff".to_owned(), true),
    ];
    let mark = "mods/workspace-chrome/hyperox-mark.svg";
    for (label, chrome, light) in cases {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.get_mut("theme").unwrap()["chrome"] = json!(chrome);
        // Each chrome gets a readable foreground: dark text on a light chrome, light on a dark one.
        values.get_mut("theme").unwrap()["foreground"] = json!(if light { "#1c1c1c" } else { "#ededed" });
        values.get_mut("layout").unwrap()["children"][0]["size"]["px"] = json!(268);
        let tree = describe_with_values(cx, &staged, "mods/workspace-chrome", values.clone(), None).unwrap();
        let lines: Vec<&str> = tree.lines().collect();
        let logos: Vec<&&str> = lines.iter().filter(|l| l.contains(mark)).collect();
        assert_eq!(logos.len(), 1, "{label} ({chrome}): one logo: {tree}");
        let logo = logos[0];
        assert!(logo.trim_start().starts_with("svg"), "{label}: an svg, not an image: {logo}");
        assert!(logo.contains(".size[Number(20.0)]"), "{label}: 20 px: {logo}");
        let color = format!(".text_color[Str({})]", values["theme"]["foreground"]);
        assert!(logo.contains(&color), "{label}: coloured by the theme's foreground {color}: {logo}");
        assert!(!tree.contains("#111111") && !tree.contains(".png"), "{label} ({chrome}): no tile, no PNG: {tree}");
        // The rail hides the brand.
        values.get_mut("layout").unwrap()["children"][0]["size"]["px"] = json!(44);
        let tree = describe_with_values(cx, &staged, "mods/workspace-chrome", values, None).unwrap();
        assert!(!tree.contains(mark) && !tree.contains(".png"), "{label}: rail: {tree}");
    }
}

#[gpui::test]
fn settings_remote_web_link_is_the_first_json_line_with_a_url_or_pair(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let qr = |calls: &Rc<RefCell<Calls>>| calls.borrow().cores.iter().filter(|a| a.get(..2) == Some(&["bridge".to_string(), "qr".to_string()][..])).cloned().collect::<Vec<_>>();
    let stdout = "Starting…\r\n42\r\nnull\r\n{\"event\":\"ready\"}\r\n{\"url\":\"http://10.0.0.2:7000\",\"pair\":\"http://10.0.0.2:7000/#t=first\"}\r\n{\"url\":\"http://10.0.0.3:7000\",\"pair\":\"http://10.0.0.3:7000/#t=second\"}\r\n";
    let mut replies = web_replies(stdout);
    replies.push(("bridge qr", core_ok(json!({"size":1, "rows":["1"]}))));
    let (tree, calls) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("http://10.0.0.2:7000/#t=first") && !tree.contains("#t=second"), "the first link wins: {tree}");
    assert_eq!(qr(&calls), vec![vec!["bridge", "qr", "http://10.0.0.2:7000/#t=first", "--json"]], "{:?}", calls.borrow().cores);

    let (tree, calls) = describe_remote(cx, &staged, &web_replies("Starting the panel\n"), "");
    assert!(tree.contains("st-r-web-stop") && tree.contains("Running"), "{tree}");
    assert!(!tree.contains("Scan with your phone") && qr(&calls).is_empty(), "no link yet: {tree}");

    let (tree, calls) = describe_remote(cx, &staged, &web_replies("{\"url\":\"http://10.0.0.4:7000\"}\n"), "");
    assert!(tree.contains("http://10.0.0.4:7000") && tree.contains("Scan with your phone"), "a url alone is the link: {tree}");
    assert!(qr(&calls).is_empty(), "no pair link, no QR: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn settings_remote_odd_qr_replies_keep_the_page_and_the_link(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let blacks = |tree: &str| tree.matches("#000000").count();
    // The same page without a QR: a url-only link with the same text.
    let (base, _) = describe_remote(cx, &staged, &web_replies("{\"url\":\"http://10.0.0.2:7000/#t=qr\"}\n"), "");
    for (label, reply, extra) in [
        ("no modules", core_ok(json!({"size":0, "rows":[]})), 0),
        ("uneven rows", core_ok(json!({"size":4, "rows":["1", "0110", "", "2x"]})), 2),
        ("not json", json!({"code":0, "stdout":"QR unavailable", "stderr":""}), 0),
        ("no rows", core_ok(json!({"size":21})), 0),
        ("rows that are not text", core_ok(json!({"size":2, "rows":[1, 0]})), 0),
    ] {
        let mut replies = web_replies("{\"pair\":\"http://10.0.0.2:7000/#t=qr\"}\n");
        replies.push(("bridge qr", reply));
        let (tree, calls) = describe_remote(cx, &staged, &replies, "");
        assert!(tree.contains("Scan with your phone") && tree.contains("#t=qr") && tree.contains("st-r-web-stop"), "{label}: {tree}");
        assert_eq!(blacks(&tree), blacks(&base) + extra, "{label}: dark modules drawn: {tree}");
        assert!(calls.borrow().cores.iter().any(|a| a.join(" ").starts_with("bridge qr")), "{label}: {:?}", calls.borrow().cores);
    }
    let mut replies = web_replies("{\"pair\":\"http://10.0.0.2:7000/#t=qr\"}\n");
    replies.push(("bridge qr", core_error("qr")));
    let (tree, _) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("fixture qr") && tree.contains("Scan with your phone") && tree.contains("#t=qr"), "a refused QR says why: {tree}");
}

#[gpui::test]
fn settings_remote_vps_start_needs_a_machine_and_a_public_host(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    for (label, setup) in [
        ("nothing picked", "this.reach = 'vps'; this.startWeb(cx);"),
        ("no host", "this.reach = 'vps'; this.via = 'remote'; this.startWeb(cx);"),
        ("a blank host", "this.reach = 'vps'; this.via = 'remote'; this.publicHost.set_value('   '); this.startWeb(cx);"),
        ("no machine", "this.reach = 'vps'; this.publicHost.set_value('vps.example.com'); this.startWeb(cx);"),
    ] {
        let (tree, calls) = describe_remote(cx, &staged, &replies, setup);
        assert!(tree.contains("Pick a machine and type its public host."), "{label}: {tree}");
        assert!(starts(&calls).is_empty(), "{label}: nothing starts: {:?}", calls.borrow().cores);
    }
    let setup = "this.reach = 'vps'; this.via = 'remote'; this.publicHost.set_value(' vps.example.com '); this.startWeb(cx);";
    let (tree, calls) = describe_remote(cx, &staged, &replies, setup);
    let runs = starts(&calls);
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(runs[0].ends_with(&["bridge", "web", "--json", "--via", "remote", "--public-host", "vps.example.com"].map(String::from)), "{runs:?}");
    assert!(tree.contains("st-r-via-remote") && !tree.contains("Pick a machine"), "{tree}");

    let mut replies = replies.clone();
    replies.push(("machine ls", core_ok(json!({"machines":[]}))));
    let (tree, _) = describe_remote(cx, &staged, &replies, "this.reach = 'vps';");
    assert!(tree.contains("Add a machine first (Machines page).") && !tree.contains("st-r-via-"), "{tree}");
}

#[gpui::test]
fn settings_remote_web_starts_once_with_the_chosen_reach(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    for (reach, tail) in [("lan", vec!["--lan"]), ("tailscale", vec!["--tailscale"]), ("tunnel", vec!["--tunnel", "--for", "1440", "--yes"]), ("bogus", vec!["--lan"])] {
        let setup = format!("this.reach = '{reach}'; this.startWeb(cx); this.startWeb(cx);");
        let (_, calls) = describe_remote(cx, &staged, &replies, &setup);
        let runs = starts(&calls);
        assert_eq!(runs.len(), 1, "{reach}: a second Start while busy is ignored: {runs:?}");
        let mut want = vec!["run", "--bg", "--no-parent", "--outlive-parent", "--name", "h0x-bridge-web", "--label", "h0x-bridge=web"];
        want.extend(["--", "h0x-core", "bridge", "web", "--json"]);
        want.extend(tail);
        assert_eq!(runs[0], want, "{reach}");
        assert_eq!(runs[0].iter().any(|a| a == "--for"), reach == "tunnel", "{reach}: only the tunnel start carries --for");
    }
    let (tree, _) = describe_remote(cx, &staged, &web_replies(""), "");
    assert!(tree.contains("st-r-web-stop") && !tree.contains("st-r-web-start"), "a running panel offers only Stop: {tree}");
}

#[gpui::test]
fn settings_remote_stopping_a_bridge_that_is_gone_shows_why(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = web_replies("");
    replies.push(("kill", core_error("not_found")));
    let setup = "this.remoteAction('st-r-web-stop', () => this.coreJson(['kill', 'h0x-bridge-web']), cx);";
    let (tree, calls) = describe_remote(cx, &staged, &replies, setup);
    assert!(calls.borrow().cores.iter().any(|a| *a == ["kill", "h0x-bridge-web"]), "{:?}", calls.borrow().cores);
    assert!(tree.contains("fixture not_found") && tree.contains("Remote control: Unlocked") && tree.contains("st-r-web-stop"), "{tree}");
}

// EP-A1: the "Pair phone" view. The running panel's ready line carries PAIR_READY (a 1-module QR, 45 px wide);
// `bridge pair --transport web --link --json` answers with PAIR_FRESH (a 3-module QR, 55 px wide).
const PAIR_READY: &str = "http://10.0.0.2:7000/#t=ready";
const PAIR_FRESH: &str = "http://10.0.0.2:7000/#t=fresh";
const PAIR_LINK_ARGS: [&str; 6] = ["bridge", "pair", "--transport", "web", "--link", "--json"];

// The Remote page's replies with the web panel running (its ready line `ready`) or stopped; `pair` answers `--link`.
fn pair_replies_with(running: bool, ready: &str, pair: Option<Value>) -> Vec<(&'static str, Value)> {
    let mut replies = if running { web_replies(ready) } else { remote_replies(bridge_ls(json!([]), false, "set"), json!([])) };
    replies.push(("bridge qr", core_ok(json!({"size":1, "rows":["1"]}))));
    replies.push(("run", core_ok(json!({}))));
    if let Some(reply) = pair {
        replies.push(("bridge pair --transport web --link --json", reply));
    }
    replies
}

fn pair_replies(running: bool, pair: Option<Value>) -> Vec<(&'static str, Value)> {
    pair_replies_with(running, &format!("{{\"url\":\"http://10.0.0.2:7000\",\"pair\":\"{PAIR_READY}\"}}\n"), pair)
}

// A fresh one-time code as `bridge pair --link --json` answers it, expiring at `expires` (epoch ms).
fn fresh_code(expires: Value) -> Value {
    core_ok(json!({"link":PAIR_FRESH, "qr":{"size":3, "rows":["101", "010", "111"]}, "expires_ms":expires}))
}

fn signed_in() -> Value {
    account_value(&[("u1", "google.com", "vijay")], Some("u1"))
}

// Presses each button of `ids` once, in order, as clicks would; `double` presses each twice in one frame (a double-click).
fn press_each(ids: &[&str], double: bool) -> String {
    let press = if double { "(e, cx) => { onClick(e, cx); onClick(e, cx); }" } else { "onClick" };
    format!(
        "const realButton = this.button.bind(this); const want = {}; \
        this.button = (t, id, label, onClick, ...rest) => {{ if (id === want[0] && !this.press) {{ want.shift(); this.press = {press}; }} return realButton(t, id, label, onClick, ...rest); }};",
        json!(ids)
    )
}

// Settings → `section` as `account`, with `setup` and the presses it arranges; the descriptions before and after each press.
fn describe_pair(
    cx: &mut TestAppContext,
    staged: &Staged,
    section: &str,
    account: Value,
    replies: &[(&str, Value)],
    setup: &str,
    presses: usize,
) -> (String, Rc<RefCell<Calls>>) {
    let mut p = props();
    p["section"] = json!(section);
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("account".into(), account);
    let (trees, calls) = describe_pressing_replying(cx, staged, "frame/settings", values, None, &[], replies, setup, presses);
    (trees.last().unwrap().clone(), calls)
}

// Every `bridge pair` call; each one must be the web `--link` form.
fn link_calls(calls: &Rc<RefCell<Calls>>) -> usize {
    let c = calls.borrow();
    let pairs: Vec<&Vec<String>> = c.cores.iter().filter(|a| a.get(..2) == Some(&["bridge".to_string(), "pair".to_string()][..])).collect();
    assert!(pairs.iter().all(|a| **a == PAIR_LINK_ARGS), "{pairs:?}");
    pairs.len()
}

fn kills(calls: &Rc<RefCell<Calls>>) -> Vec<Vec<String>> {
    calls.borrow().cores.iter().filter(|a| a.first().map(String::as_str) == Some("kill")).cloned().collect()
}

fn id_line<'a>(tree: &'a str, id: &str) -> &'a str {
    let quoted = format!("\"{id}\"");
    tree.lines().find(|l| l.contains(&quoted)).unwrap_or_else(|| panic!("no {id}: {tree}"))
}

// The QR box of the pairing view and the grid under it.
fn pair_qr(tree: &str) -> (&str, &str) {
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains("\"st-r-pair-qr\"")).unwrap_or_else(|| panic!("no QR: {tree}"));
    let grid = *lines[at + 1..].iter().find(|l| l.contains(".w[Number(")).unwrap_or_else(|| panic!("no grid: {tree}"));
    (lines[at], grid)
}

// The lines of the pairing view, from its heading to Back.
fn pair_view_lines(tree: &str) -> Vec<&str> {
    let lines: Vec<&str> = tree.lines().collect();
    let lan = lines.iter().position(|l| l.contains("\"st-r-pair-reach-lan\"")).unwrap_or_else(|| panic!("{tree}"));
    let start = lines[..lan].iter().rposition(|l| l.contains("Pair phone")).unwrap_or_else(|| panic!("{tree}"));
    let back = lines.iter().position(|l| l.contains("\"st-r-pair-back\"")).unwrap_or_else(|| panic!("{tree}"));
    lines[start.saturating_sub(2)..=(back + 1).min(lines.len() - 1)].to_vec()
}

fn solid_bg() -> String {
    format!(".bg[Str({})]", fixture(true, props(), updates("current", "current"))["theme"]["solid"])
}

#[gpui::test]
fn pair_phone_on_the_remote_page_opens_the_pairing_view_with_a_fresh_code_and_never_restarts(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = pair_replies(true, Some(fresh_code(json!(now_ms() + 65_500))));
    // Before: the normal view offers a live Pair phone.
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &replies, "", 0);
    assert!(tree.contains("Phone / web panel") && id_line(&tree, "st-r-pair-phone").contains(":on_click(fn)"), "{tree}");
    assert!(!tree.contains("st-r-pair-back"), "the pairing view is closed until asked: {tree}");
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &press_each(&["st-r-pair-phone"], false), 1);
    for want in ["Pair phone", "Same Wi-Fi", "Through Tailscale", "From anywhere (Cloudflare)", "st-r-pair-reach-lan", "st-r-pair-reach-tailscale", "st-r-pair-reach-tunnel", "st-r-pair-link-copy", "st-r-newcode", "New code", "st-r-pair-back"] {
        assert!(tree.contains(want), "the pairing view lacks {want:?}: {tree}");
    }
    assert!(!tree.contains("Through my VPS") && !tree.contains("st-r-pair-reach-vps"), "three paths only: {tree}");
    assert!(!tree.contains("Phone / web panel") && !tree.contains("st-r-pair-start"), "a running panel needs no start: {tree}");
    assert!(tree.contains(PAIR_FRESH) && !tree.contains(PAIR_READY), "the fresh code replaces the ready line's: {tree}");
    assert!(tree.contains("works once · expires in 1:0"), "a padded m:ss countdown from the absolute expires_ms: {tree}");
    let (qr, grid) = pair_qr(&tree);
    assert!(qr.contains(".opacity[Number(1.0)]") && grid.contains(".w[Number(88.0)]"), "the fresh QR, not dimmed: {qr} / {grid}");
    assert!(id_line(&tree, "st-r-newcode").contains(":on_click(fn)"), "{tree}");
    assert_eq!(link_calls(&calls), 1, "opening on a running panel asks for one fresh code: {:?}", calls.borrow().cores);
    assert!(starts(&calls).is_empty() && kills(&calls).is_empty(), "the panel is never restarted: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn pair_new_code_redraws_the_qr_without_restarting_the_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = pair_replies(true, Some(fresh_code(json!(now_ms() + 600_000))));
    // Open without a press: the ready line's code is shown.
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, "this.pairView = true;", 0);
    assert!(tree.contains(PAIR_READY) && pair_qr(&tree).1.contains(".w[Number(72.0)]"), "{tree}");
    assert_eq!(link_calls(&calls), 0, "{:?}", calls.borrow().cores);
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert!(tree.contains(PAIR_FRESH) && !tree.contains(PAIR_READY), "{tree}");
    assert!(pair_qr(&tree).1.contains(".w[Number(88.0)]"), "the QR is redrawn from the new code: {tree}");
    assert!(tree.contains("works once · expires in 10:0") || tree.contains("works once · expires in 9:5"), "{tree}");
    assert_eq!(link_calls(&calls), 1, "{:?}", calls.borrow().cores);
    assert!(starts(&calls).is_empty() && kills(&calls).is_empty(), "no restart: {:?}", calls.borrow().cores);
    assert!(!tree.contains("Couldn't make a new code.") && !tree.contains("st-r-pair-old"), "{tree}");
}

#[gpui::test]
fn pair_expired_code_is_dimmed_says_expired_and_makes_new_code_primary(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let solid = solid_bg();
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    for (label, expires) in [("a second ago", json!(now_ms() - 1000)), ("exactly now", json!(now_ms())), ("a day ago", json!(now_ms() - 86_400_000)), ("negative", json!(-5))] {
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(fresh_code(expires))), &setup, 1);
        assert!(tree.contains("Expired") && !tree.contains("works once"), "{label}: {tree}");
        let (qr, _) = pair_qr(&tree);
        assert!(qr.contains(".opacity[Number(0.25)]"), "{label}: the QR is dimmed: {qr}");
        let new_code = id_line(&tree, "st-r-newcode");
        assert!(new_code.contains(&solid) && new_code.contains(":on_click(fn)"), "{label}: New code is the primary action: {new_code}");
    }
    // A live code: not dimmed, New code is not primary.
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(fresh_code(json!(now_ms() + 300_000)))), &setup, 1);
    assert!(!tree.contains("Expired") && pair_qr(&tree).0.contains(".opacity[Number(1.0)]"), "{tree}");
    assert!(!id_line(&tree, "st-r-newcode").contains(&solid), "{tree}");
    // The ready line's own expires_ms in the past: the ready code is expired too.
    let ready = format!("{{\"url\":\"http://10.0.0.2:7000\",\"pair\":\"{PAIR_READY}\",\"expires_ms\":{}}}\n", now_ms() - 1000);
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies_with(true, &ready, None), "this.pairView = true;", 0);
    assert!(tree.contains(PAIR_READY) && tree.contains("Expired") && pair_qr(&tree).0.contains(".opacity[Number(0.25)]"), "{tree}");
}

#[gpui::test]
fn pair_countdown_without_a_usable_expiry_shows_no_countdown_and_never_nan(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let qr = json!({"size":3, "rows":["101", "010", "111"]});
    for (label, reply) in [
        ("missing", core_ok(json!({"link":PAIR_FRESH, "qr":qr}))),
        ("null", fresh_code(Value::Null)),
        ("a word", fresh_code(json!("soon"))),
        ("zero", fresh_code(json!(0))),
    ] {
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(reply)), &setup, 1);
        assert!(tree.contains(PAIR_FRESH) && tree.contains("Scan with your phone"), "{label}: {tree}");
        assert!(!tree.contains("works once") && !tree.contains("Expired") && !tree.contains("NaN"), "{label}: no countdown: {tree}");
        assert!(pair_qr(&tree).0.contains(".opacity[Number(1.0)]"), "{label}: {tree}");
    }
    // Ten years away: a large count, never NaN or Infinity.
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(fresh_code(json!(now_ms() + 10 * 365 * 86_400_000)))), &setup, 1);
    assert!(tree.contains("works once · expires in ") && !tree.contains("NaN") && !tree.contains("Infinity"), "{tree}");
}

#[gpui::test]
fn pair_new_code_with_a_malformed_answer_keeps_the_ready_code_and_says_why(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let far = now_ms() + 600_000;
    for (label, reply) in [
        ("not JSON", json!({"code":0, "stdout":"<html>oops", "stderr":""})),
        ("empty", json!({"code":0, "stdout":"", "stderr":""})),
        ("null", core_ok(Value::Null)),
        ("link not a string", core_ok(json!({"link":7, "qr":{"size":1, "rows":["1"]}, "expires_ms":far}))),
        ("qr missing", core_ok(json!({"link":PAIR_FRESH, "expires_ms":far}))),
        ("rows missing", core_ok(json!({"link":PAIR_FRESH, "qr":{"size":3}, "expires_ms":far}))),
        ("rows not a list", core_ok(json!({"link":PAIR_FRESH, "qr":{"size":3, "rows":"101"}, "expires_ms":far}))),
        ("size missing", core_ok(json!({"link":PAIR_FRESH, "qr":{"rows":["1"]}, "expires_ms":far}))),
    ] {
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(reply)), &setup, 1);
        assert_eq!(link_calls(&calls), 1, "{label}");
        assert!(tree.contains("Couldn't make a new code."), "{label}: the problem banner says so: {tree}");
        assert!(tree.contains(PAIR_READY) && !tree.contains(PAIR_FRESH), "{label}: the ready code stays: {tree}");
        assert!(pair_qr(&tree).1.contains(".w[Number(72.0)]"), "{label}: the ready QR stays: {tree}");
        assert!(!tree.contains("st-r-pair-old") && !tree.contains("NaN"), "{label}: {tree}");
        assert!(starts(&calls).is_empty() && kills(&calls).is_empty(), "{label}: {:?}", calls.borrow().cores);
    }
}

#[gpui::test]
fn pair_new_code_with_empty_qr_rows_still_shows_the_link_and_copy(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let reply = core_ok(json!({"link":PAIR_FRESH, "qr":{"size":0, "rows":[]}, "expires_ms":now_ms() + 600_000}));
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(reply)), &setup, 1);
    assert!(tree.contains(PAIR_FRESH) && tree.contains("st-r-pair-link-copy") && tree.contains("works once"), "{tree}");
    assert!(!tree.contains("NaN"), "{tree}");
}

// Suspected bug: newCode accepts any array as rows (loadRemote checks every row is a string); qrGrid then calls
// `row.match` on a number and the render throws. A non-string row should fall back like the ready-line QR does.
#[gpui::test]
fn pair_new_code_with_non_string_qr_rows_falls_back_to_the_link(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let reply = core_ok(json!({"link":PAIR_FRESH, "qr":{"size":2, "rows":[1, 0]}, "expires_ms":now_ms() + 600_000}));
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(reply)), &setup, 1);
    assert!(tree.contains("Cannot draw the QR code; use the link below.") || tree.contains("Couldn't make a new code."), "{tree}");
    assert!(tree.contains("st-r-pair-link-copy"), "{tree}");
}

#[gpui::test]
fn pair_with_a_core_that_rejects_link_keeps_the_ready_code_and_says_to_update(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    for (label, stderr) in [
        ("unexpected argument", "error: unexpected argument '--link' found\n\nUsage: h0x-core bridge pair --transport <TRANSPORT> --json\n\nFor more information, try '--help'.\n"),
        ("unrecognized", "error: unrecognized option '--link'\n"),
        ("Unknown argument", "Unknown argument: --link\n"),
    ] {
        let old = json!({"code":2, "stdout":"", "stderr":stderr});
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(old)), &setup, 1);
        assert_eq!(link_calls(&calls), 1, "{label}");
        assert!(tree.contains("st-r-pair-old") && tree.contains("Update HyperOx core for new codes without restarting"), "{label}: {tree}");
        assert!(tree.contains(PAIR_READY) && pair_qr(&tree).1.contains(".w[Number(72.0)]"), "{label}: the ready-line QR stays: {tree}");
        assert!(!tree.contains("--link") && !tree.contains("Update h0x-core to use remote control."), "{label}: the raw refusal is not a problem banner: {tree}");
        assert!(starts(&calls).is_empty() && kills(&calls).is_empty(), "{label}: {:?}", calls.borrow().cores);
        assert!(id_line(&tree, "st-r-newcode").contains(":on_click(fn)"), "{label}: New code stays pressable: {tree}");
    }
}

#[gpui::test]
fn pair_new_code_when_no_panel_is_running_shows_the_core_error_in_the_banner(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let message = "No phone panel is running. Start it from Settings → Remote.";
    let refusal = json!({"code":1, "stdout":"", "stderr":json!({"error":{"kind":"not_running", "message":message, "hint":""}}).to_string()});
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(refusal)), &setup, 1);
    assert_eq!(link_calls(&calls), 1);
    assert!(tree.contains(message), "{tree}");
    assert!(!tree.contains("st-r-pair-old") && !tree.contains("Update HyperOx core"), "not mistaken for an old core: {tree}");
    assert!(tree.contains(PAIR_READY), "{tree}");
    assert!(starts(&calls).is_empty() && kills(&calls).is_empty(), "no silent restart: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn pair_new_code_double_click_or_while_busy_makes_at_most_one_call(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = pair_replies(true, Some(fresh_code(json!(now_ms() + 600_000))));
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], true));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert_eq!(link_calls(&calls), 1, "a double-click asks once: {:?}", calls.borrow().cores);
    assert!(tree.contains(PAIR_FRESH), "{tree}");
    // A call still running: the button shows it is busy and a press asks nothing.
    let setup = format!("this.pairView = true; this.remoteBusy.newcode = true; {}", press_each(&["st-r-newcode"], false));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert_eq!(link_calls(&calls), 0, "{:?}", calls.borrow().cores);
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains("\"st-r-newcode\"")).unwrap_or_else(|| panic!("{tree}"));
    assert!(lines[at..(at + 3).min(lines.len())].iter().any(|l| l.contains('…')), "busy label: {tree}");
    assert!(tree.contains(PAIR_READY), "{tree}");
}

// The choice rows' handler is not a button, so the press does what their on_click does: set the path and redraw.
#[gpui::test]
fn pair_switching_the_path_while_running_never_restarts_the_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = pair_replies(true, Some(fresh_code(json!(now_ms() + 600_000))));
    let setup = "this.pairView = true; this.press = (_e, cx) => { this.reach = 'tunnel'; cx.notify(); };";
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, setup, 1);
    assert!(id_line(&tree, "st-r-pair-reach-tunnel").contains(":on_click(fn)"), "{tree}");
    let lines: Vec<&str> = tree.lines().collect();
    let tunnel = lines.iter().position(|l| l.contains("\"st-r-pair-reach-tunnel\"")).unwrap();
    assert!(lines[tunnel..(tunnel + 3).min(lines.len())].iter().any(|l| l.contains('◉')), "the new path is chosen: {tree}");
    assert!(tree.contains("Traffic passes through Cloudflare."), "{tree}");
    assert!(starts(&calls).is_empty() && kills(&calls).is_empty() && link_calls(&calls) == 0, "no silent restart or new code: {:?}", calls.borrow().cores);
    assert!(tree.contains(PAIR_READY) && pair_qr(&tree).1.contains(".w[Number(72.0)]"), "the running panel's code stays: {tree}");
}

// Suspected bug: a path chosen earlier on the normal view ("Through my VPS") is not one of the pairing view's
// three, so no path shows as chosen and "Start and show QR" would start the VPS path the view never offered.
#[gpui::test]
fn pair_view_always_shows_one_of_its_three_paths_chosen(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for reach in ["lan", "tailscale", "tunnel", "vps"] {
        let setup = format!("this.reach = '{reach}'; this.pairView = true;");
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(false, None), &setup, 0);
        let region = pair_view_lines(&tree);
        assert_eq!(region.iter().filter(|l| l.contains('◉')).count(), 1, "{reach}: one path is chosen: {tree}");
    }
}

#[gpui::test]
fn pair_back_returns_to_the_normal_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = pair_replies(true, Some(fresh_code(json!(now_ms() + 600_000))));
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-pair-back"], false));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert!(tree.contains("Phone / web panel") && tree.contains("st-r-pair-phone") && tree.contains("st-r-web-stop"), "{tree}");
    assert!(!tree.contains("st-r-pair-back") && !tree.contains("st-r-newcode") && !tree.contains("Or run `h0x --pair`"), "{tree}");
    assert!(starts(&calls).is_empty() && kills(&calls).is_empty() && link_calls(&calls) == 0, "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn pair_buttons_are_disabled_signed_out_and_live_signed_in(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_out = account_value(&[], None);
    // (section, running, setup, the button)
    let cases = [
        ("remote", false, "", "st-r-pair-phone"),
        ("machines", false, "", "st-m-pair-phone"),
        ("remote", false, "this.pairView = true;", "st-r-pair-start"),
        ("remote", true, "this.pairView = true;", "st-r-newcode"),
    ];
    for (section, running, setup, id) in cases {
        let (tree, calls) = describe_pair(cx, &staged, section, signed_out.clone(), &pair_replies(running, None), setup, 0);
        let line = id_line(&tree, id);
        assert!(!line.contains(":on_click(fn)") && !line.contains(".cursor_pointer") && !line.contains(".opacity["), "signed out, {id} is disabled: {line}");
        assert!(link_calls(&calls) == 0 && starts(&calls).is_empty(), "{id}: {:?}", calls.borrow().cores);
        if setup.contains("pairView") {
            assert!(tree.contains("Or run `h0x --pair` in a terminal") && tree.contains("st-r-pair-cmd-copy"), "the terminal hint stays signed out: {tree}");
        }
        // Then signed in: the same button is live.
        let (tree, _) = describe_pair(cx, &staged, section, signed_in(), &pair_replies(running, None), setup, 0);
        assert!(id_line(&tree, id).contains(":on_click(fn)"), "signed in, {id} is live: {tree}");
    }
}

#[gpui::test]
fn pair_phone_on_the_machines_page_switches_to_the_remote_pairing_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (tree, _) = describe_pair(cx, &staged, "machines", signed_in(), &pair_replies(false, None), "", 0);
    let line = id_line(&tree, "st-m-pair-phone");
    assert!(line.contains(":on_click(fn)") && line.contains(&solid_bg()), "a live primary button under Mobile app: {line}");
    assert!(tree.find("st-m-apk").unwrap() < tree.find("st-m-pair-phone").unwrap(), "{tree}");
    let (tree, calls) = describe_pair(cx, &staged, "machines", signed_in(), &pair_replies(false, None), &press_each(&["st-m-pair-phone"], false), 1);
    assert!(tree.contains("Control your terminals from your phone") && !tree.contains("st-m-apk"), "the Remote section is shown: {tree}");
    assert!(tree.contains("st-r-pair-back") && tree.contains("st-r-pair-start") && tree.contains("Start and show QR"), "in its pairing view: {tree}");
    assert!(starts(&calls).is_empty() && link_calls(&calls) == 0, "opening starts nothing: {:?}", calls.borrow().cores);
}

// Suspected bug: openPair checks termRunning() before the Remote page has loaded, so from the Machines page a
// running panel never gets the fresh code the Remote page's entry asks for; the ready line's (maybe used) code shows.
#[gpui::test]
fn pair_phone_on_the_machines_page_asks_a_running_panel_for_a_fresh_code_too(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = pair_replies(true, Some(fresh_code(json!(now_ms() + 600_000))));
    let (tree, calls) = describe_pair(cx, &staged, "machines", signed_in(), &replies, &press_each(&["st-m-pair-phone"], false), 1);
    assert!(tree.contains("st-r-pair-back"), "{tree}");
    assert_eq!(link_calls(&calls), 1, "as from the Remote page: {:?}", calls.borrow().cores);
    assert!(tree.contains(PAIR_FRESH), "{tree}");
}

#[gpui::test]
fn pair_start_and_show_qr_runs_the_existing_start_once_with_the_chosen_path(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(false, None), &press_each(&["st-r-pair-phone"], false), 1);
    let line = id_line(&tree, "st-r-pair-start");
    assert!(line.contains(":on_click(fn)") && line.contains(&solid_bg()) && tree.contains("Start and show QR"), "{tree}");
    assert!(!tree.contains("st-r-pair-qr") && !tree.contains("st-r-newcode"), "nothing to scan before it runs: {tree}");
    for (reach, tail) in [("lan", vec!["--lan"]), ("tailscale", vec!["--tailscale"]), ("tunnel", vec!["--tunnel", "--for", "1440", "--yes"])] {
        let setup = format!("this.reach = '{reach}'; {}", press_each(&["st-r-pair-phone", "st-r-pair-start"], true));
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(false, None), &setup, 2);
        let runs = starts(&calls);
        assert_eq!(runs.len(), 1, "{reach}: a double-click starts once: {runs:?}");
        let mut want = vec!["run", "--bg", "--no-parent", "--outlive-parent", "--name", "h0x-bridge-web", "--label", "h0x-bridge=web", "--", "h0x-core", "bridge", "web", "--json"];
        want.extend(tail);
        assert_eq!(runs[0], want, "{reach}");
        assert_eq!(link_calls(&calls), 0, "{reach}: no code is asked of a stopped panel: {:?}", calls.borrow().cores);
    }
}

fn stale_shell_replies() -> Vec<(&'static str, Value)> {
    let shell = json!([{"name":"h0x-bridge-web", "state":"live", "argv":["powershell.exe", "-NoLogo"]}]);
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), shell);
    replies.push(("kill", core_ok(json!({}))));
    replies.push(("rm", core_ok(json!({}))));
    replies.push(("run", core_ok(json!({}))));
    replies
}

fn core_verbs(calls: &Rc<RefCell<Calls>>) -> Vec<String> {
    calls.borrow().cores.iter().filter_map(|a| a.first().cloned()).filter(|v| ["kill", "rm", "run"].contains(&v.as_str())).collect()
}

#[gpui::test]
fn pair_shows_a_qr_sized_placeholder_until_the_link_arrives(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let waiting = pair_replies_with(true, "", None);
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &waiting, "this.pairView = true;", 0);
    assert!(tree.contains("st-r-qr-wait") && tree.contains("Generating QR code…"), "{tree}");
    assert!(!tree.contains("Starting…") && !tree.contains("st-r-pair-qr") && !tree.contains("st-r-qr-retry"), "{tree}");
    let (tree, _) = describe_remote(cx, &staged, &web_replies(""), "");
    assert!(tree.contains("st-r-qr-wait") && tree.contains("Generating QR code…") && !tree.contains("Starting…"), "{tree}");
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, None), "this.pairView = true;", 0);
    assert!(tree.contains("st-r-pair-qr") && !tree.contains("st-r-qr-wait") && !tree.contains("Generating"), "{tree}");
}

#[gpui::test]
fn pair_a_same_named_shell_is_a_stopped_panel_and_start_replaces_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &stale_shell_replies(), "this.pairView = true;", 0);
    assert!(tree.contains("st-r-pair-start") && !tree.contains("Generating") && !tree.contains("st-r-qr-wait"), "{tree}");
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-pair-start"], false));
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &stale_shell_replies(), &setup, 1);
    assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{:?}", calls.borrow().cores);
    assert!(!starts(&calls)[0].iter().any(|a| a == "--keep"), "{:?}", starts(&calls));
    let (tree, _) = describe_remote(cx, &staged, &stale_shell_replies(), "");
    assert!(tree.contains("st-r-web-start") && !tree.contains("st-r-web-stop"), "{tree}");
}

#[gpui::test]
fn pair_gives_up_after_thirty_seconds_and_try_again_replaces_the_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = pair_replies_with(true, "", None);
    replies.push(("kill", core_ok(json!({}))));
    replies.push(("rm", core_ok(json!({}))));
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &replies, "this.pairView = true; this.webWaitAt = Date.now() - 20000;", 0);
    assert!(tree.contains("Generating QR code…") && !tree.contains("st-r-qr-retry"), "still within 30 s: {tree}");
    let late = "this.pairView = true; this.webWaitAt = Date.now() - 31000;";
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &replies, late, 0);
    assert!(tree.contains("Couldn't start the phone panel.") && tree.contains("st-r-qr-retry") && !tree.contains("Generating"), "{tree}");
    let setup = format!("{late} {}", press_each(&["st-r-qr-retry"], false));
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{:?}", calls.borrow().cores);
}

// QR-WAIT edge cases. The (upper-cased) heading of the Phone / web panel section says whether the wait clock is unset ("none"),
// the one the scenario recorded in `this.firstWait` ("kept"), or a newer one ("new").
const WAIT_SHOWN: &str = "const realHeading = this.heading.bind(this); \
    this.heading = (t, text) => realHeading(t, text === 'Phone / web panel' ? `${text} [wait ${this.webWaitAt === 0 ? 'none' : this.webWaitAt === this.firstWait ? 'kept' : 'new'}]` : text);";

// The Remote page, signed in, kept open: its timers run as the test advances the clock.
fn remote_live(cx: &mut TestAppContext, staged: &Staged, replies: &[(&str, Value)], setup: &str) -> (gpui::WindowHandle<Empty>, DescriptionSession, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies = replies.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let mut p = props();
    p["section"] = json!("remote");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("account".into(), signed_in());
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let root = staged.wrapper("frame/settings", setup);
    let window = cx.add_window(|_, _| Empty);
    let session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    (window, session, calls)
}

fn live_tree(cx: &mut TestAppContext, window: gpui::WindowHandle<Empty>, session: &mut DescriptionSession) -> String {
    window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap()
}

// The panel's ready line, as `core read h0x-bridge-web` prints it once the link is there.
fn ready_read() -> Value {
    json!({"code":0, "stdout":format!("{{\"url\":\"http://10.0.0.2:7000\",\"pair\":\"{PAIR_READY}\"}}\n"), "stderr":""})
}

// The Remote page's replies with `terminals` listed and every start, kill and rm answered.
fn terminal_replies(terminals: Value) -> Vec<(&'static str, Value)> {
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), terminals);
    replies.push(("read h0x-bridge-web", json!({"code":0, "stdout":"", "stderr":""})));
    replies.push(("kill", core_ok(json!({}))));
    replies.push(("rm", core_ok(json!({}))));
    replies.push(("run", core_ok(json!({}))));
    replies
}

#[gpui::test]
fn qr_wait_a_link_at_29_seconds_shows_the_qr_never_the_error_and_clears_the_clock(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Already there when the page reads the panel at 29 s.
    let setup = format!("{WAIT_SHOWN} this.webWaitAt = Date.now() - 29000; this.firstWait = this.webWaitAt;");
    let (tree, _) = describe_remote(cx, &staged, &pair_replies(true, None), &setup);
    assert!(tree.contains("Scan with your phone") && tree.contains(PAIR_READY) && tree.contains("[WAIT NONE]"), "{tree}");
    assert!(!tree.contains("st-r-qr-wait") && !tree.contains("st-r-qr-retry") && !tree.contains("Couldn't start the phone panel."), "{tree}");
    let pair = format!("this.pairView = true; {setup}");
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, None), &pair, 0);
    assert!(tree.contains("st-r-pair-qr") && !tree.contains("st-r-qr-wait") && !tree.contains("Couldn't start"), "{tree}");
    // Arriving on a later read, still inside the 30 s: the placeholder turns into the QR with no error between.
    let setup = format!("{WAIT_SHOWN} this.webWaitAt = Date.now() - 24000; this.firstWait = this.webWaitAt;");
    let (window, mut session, calls) = remote_live(cx, &staged, &pair_replies_with(true, "", None), &setup);
    let tree = live_tree(cx, window, &mut session);
    assert!(tree.contains("Generating QR code…") && tree.contains("[WAIT KEPT]") && !tree.contains("st-r-qr-retry"), "{tree}");
    calls.borrow_mut().replies.insert("read h0x-bridge-web".into(), ready_read());
    advance(cx, 3100); // the page reads the panel every third second
    let tree = live_tree(cx, window, &mut session);
    assert!(tree.contains("Scan with your phone") && tree.contains(PAIR_READY) && tree.contains("[WAIT NONE]"), "{tree}");
    assert!(!tree.contains("st-r-qr-wait") && !tree.contains("Couldn't start") && !tree.contains("st-r-qr-retry"), "{tree}");
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
}

#[gpui::test]
fn qr_wait_a_link_after_the_error_replaces_it_with_the_qr(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for pair_view in [false, true] {
        let setup = format!("{} {WAIT_SHOWN} this.webWaitAt = Date.now() - 31000; this.firstWait = this.webWaitAt;", if pair_view { "this.pairView = true;" } else { "" });
        let (window, mut session, calls) = remote_live(cx, &staged, &pair_replies_with(true, "", None), &setup);
        let tree = live_tree(cx, window, &mut session);
        assert!(tree.contains("Couldn't start the phone panel.") && tree.contains("st-r-qr-retry") && !tree.contains("Generating"), "pair view {pair_view}: {tree}");
        calls.borrow_mut().replies.insert("read h0x-bridge-web".into(), ready_read());
        advance(cx, 3100);
        let tree = live_tree(cx, window, &mut session);
        let qr = if pair_view { "st-r-pair-qr" } else { "Scan with your phone" };
        assert!(tree.contains(qr) && tree.contains(PAIR_READY), "pair view {pair_view}: {tree}");
        assert!(!tree.contains("Couldn't start") && !tree.contains("st-r-qr-retry") && !tree.contains("st-r-qr-wait"), "pair view {pair_view}: {tree}");
        if !pair_view {
            assert!(tree.contains("[WAIT NONE]"), "the clock is cleared once the link is there: {tree}");
        }
        // Nothing was restarted by the link arriving.
        assert!(starts(&calls).is_empty() && kills(&calls).is_empty(), "{:?}", calls.borrow().cores);
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
    }
}

#[gpui::test]
fn qr_wait_only_an_argv_word_bridge_is_the_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let running = [
        json!(["h0x-core", "bridge", "web", "--json", "--lan"]),
        json!([r"C:\Program Files\HyperOx\h0x-core.exe", "bridge", "web", "--json"]),
        json!(["/home/ana/.local/bin/h0x-core", "bridge", "web"]),
    ];
    // Not the bridge: the word inside another argument, a path, another word, another case, nothing.
    let stale = [
        json!(["powershell.exe", "-Command", "echo bridge"]),
        json!(["/usr/local/bin/bridge", "web"]),
        json!([r"C:\tools\bridge.exe", "web"]),
        json!(["h0x-core", "bridges", "web"]),
        json!(["h0x-core", "Bridge", "web"]),
        json!(["h0x-core", " bridge"]),
        json!([]),
    ];
    for argv in &running {
        let terms = json!([{"name":"h0x-bridge-web", "state":"live", "argv":argv}]);
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), "", 0);
        assert!(tree.contains("st-r-web-stop") && tree.contains("st-r-qr-wait") && !tree.contains("st-r-web-start"), "{argv}: {tree}");
        assert!(calls.borrow().cores.iter().any(|a| *a == ["read", "h0x-bridge-web"]), "{argv}: {:?}", calls.borrow().cores);
    }
    for argv in &stale {
        let terms = json!([{"name":"h0x-bridge-web", "state":"live", "argv":argv}]);
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms.clone()), "", 0);
        assert!(tree.contains("st-r-web-start") && !tree.contains("st-r-web-stop") && !tree.contains("st-r-qr-wait"), "{argv}: {tree}");
        assert!(calls.borrow().cores.iter().all(|a| a.first().map(String::as_str) != Some("read")), "a shell's screen is never read: {argv}: {:?}", calls.borrow().cores);
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), &press_each(&["st-r-web-start"], false), 1);
        assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{argv}: {:?}", calls.borrow().cores);
        assert_eq!(kills(&calls), [["kill", "h0x-bridge-web"]], "{argv}");
        assert!(calls.borrow().cores.iter().any(|a| *a == ["rm", "h0x-bridge-web"]), "{argv}: {:?}", calls.borrow().cores);
    }
    // A core that lists no argv at all keeps the old rule: the name alone is the panel.
    for terms in [json!([{"name":"h0x-bridge-web", "state":"live"}]), json!([{"name":"h0x-bridge-web", "state":"live", "argv":null}])] {
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms.clone()), "", 0);
        assert!(tree.contains("st-r-web-stop") && !tree.contains("st-r-web-start"), "{terms}: {tree}");
    }
}

#[gpui::test]
fn qr_wait_the_real_ls_shape_has_agent_and_no_argv(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The core's `ls --json` carries `agent`, never `argv`: only `h0x-core` is a bridge.
    for (name, start, stop) in [("h0x-bridge-web", "st-r-web-start", "st-r-web-stop"), ("h0x-bridge-telegram", "st-r-bot-start", "st-r-bot-stop")] {
        let row = |agent: &str| json!([{"name":name, "state":"live", "agent":agent, "cwd":"/x", "address":"t1", "turn":0}]);
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row("h0x-core")), "", 0);
        assert!(tree.contains(stop) && !tree.contains(start), "{name}: {tree}");
        for agent in ["powershell", "pwsh", "cmd", "bash"] {
            let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row(agent)), "", 0);
            assert!(tree.contains(start) && !tree.contains(stop), "{name} {agent}: {tree}");
            let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row(agent)), &press_each(&[start], false), 1);
            assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{name} {agent}: {:?}", calls.borrow().cores);
            assert_eq!(kills(&calls), [["kill", name]], "{name} {agent}");
        }
    }
    // Web: a running bridge by agent shows the Generating box and reads its screen; a stale shell never does.
    let web = |agent: &str| json!([{"name":"h0x-bridge-web", "state":"live", "agent":agent}]);
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(web("h0x-core")), "", 0);
    assert!(tree.contains("st-r-qr-wait"), "{tree}");
    assert!(calls.borrow().cores.iter().any(|a| *a == ["read", "h0x-bridge-web"]), "{:?}", calls.borrow().cores);
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(web("powershell")), "", 0);
    assert!(!tree.contains("st-r-qr-wait"), "{tree}");
    assert!(calls.borrow().cores.iter().all(|a| a.first().map(String::as_str) != Some("read")), "{:?}", calls.borrow().cores);
}

// An empty, null or missing agent (and no argv) is the "neither" shape: the name alone is the panel.
#[gpui::test]
fn qr_wait_an_empty_or_null_agent_without_argv_keeps_the_name_rule(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // An empty agent (a terminal with no program name) is never the bridge: Start is offered.
    for (name, start, stop) in [("h0x-bridge-web", "st-r-web-start", "st-r-web-stop"), ("h0x-bridge-telegram", "st-r-bot-start", "st-r-bot-stop")] {
        let terms = json!([{"name":name, "state":"live", "agent":"", "cwd":"/x", "address":"t1", "turn":0}]);
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), "", 0);
        assert!(tree.contains(start) && !tree.contains(stop), "{name} empty agent: {tree}");
    }
    // A null agent without argv is the older record shape: the name rule stands.
    for agent in [Value::Null] {
        for (name, start, stop) in [("h0x-bridge-web", "st-r-web-start", "st-r-web-stop"), ("h0x-bridge-telegram", "st-r-bot-start", "st-r-bot-stop")] {
            let terms = json!([{"name":name, "state":"live", "agent":agent, "cwd":"/x", "address":"t1", "turn":0}]);
            let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), "", 0);
            assert!(tree.contains(stop) && !tree.contains(start), "{name} {agent}: {tree}");
        }
        let terms = json!([{"name":"h0x-bridge-web", "state":"live", "agent":agent, "argv":null}]);
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), "", 0);
        assert!(tree.contains("st-r-web-stop") && tree.contains("st-r-qr-wait"), "{agent}: {tree}");
        assert!(calls.borrow().cores.iter().any(|a| *a == ["read", "h0x-bridge-web"]), "{agent}: {:?}", calls.borrow().cores);
    }
}

// Only the exact `h0x-core` agent is the bridge: the core strips `.exe` itself, and case or spaces make another program.
#[gpui::test]
fn qr_wait_an_agent_must_be_exactly_h0x_core(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for agent in ["H0X-CORE", "H0x-Core", "h0x-core.exe", "h0x-core.EXE", " h0x-core", "h0x-core ", "h0x", "h0x-core-bridge"] {
        let terms = json!([{"name":"h0x-bridge-web", "state":"live", "agent":agent, "cwd":"/x", "address":"t1", "turn":0}]);
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms.clone()), "", 0);
        assert!(tree.contains("st-r-web-start") && !tree.contains("st-r-web-stop") && !tree.contains("st-r-qr-wait"), "{agent}: {tree}");
        assert!(calls.borrow().cores.iter().all(|a| a.first().map(String::as_str) != Some("read")), "{agent}: {:?}", calls.borrow().cores);
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), &press_each(&["st-r-web-start"], false), 1);
        assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{agent}: {:?}", calls.borrow().cores);
        assert_eq!(kills(&calls), [["kill", "h0x-bridge-web"]], "{agent}");
    }
}

// With both fields present and disagreeing, argv decides; a null argv falls through to the agent.
#[gpui::test]
fn qr_wait_argv_wins_over_a_disagreeing_agent(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let running = [
        json!({"argv":["h0x-core", "bridge", "web", "--json"], "agent":"powershell"}),
        json!({"argv":[r"C:\Program Files\HyperOx\h0x-core.exe", "bridge", "web"], "agent":""}),
        json!({"argv":null, "agent":"h0x-core"}),
    ];
    let stale = [
        json!({"argv":["powershell.exe", "-NoLogo"], "agent":"h0x-core"}),
        json!({"argv":[], "agent":"h0x-core"}),
        json!({"argv":["h0x-core", "ls"], "agent":"h0x-core"}),
        json!({"argv":null, "agent":"powershell"}),
    ];
    let row = |fields: &Value| {
        let mut t = json!({"name":"h0x-bridge-web", "state":"live", "cwd":"/x", "address":"t1", "turn":0});
        t.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        json!([t])
    };
    for fields in &running {
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row(fields)), "", 0);
        assert!(tree.contains("st-r-web-stop") && !tree.contains("st-r-web-start"), "{fields}: {tree}");
    }
    for fields in &stale {
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row(fields)), "", 0);
        assert!(tree.contains("st-r-web-start") && !tree.contains("st-r-web-stop"), "{fields}: {tree}");
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row(fields)), &press_each(&["st-r-web-start"], false), 1);
        assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{fields}: {:?}", calls.borrow().cores);
    }
}

// A finished terminal is stopped even when its agent is h0x-core: Start removes it without a kill.
#[gpui::test]
fn qr_wait_a_finished_h0x_core_agent_is_stopped(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (name, start, stop) in [("h0x-bridge-web", "st-r-web-start", "st-r-web-stop"), ("h0x-bridge-telegram", "st-r-bot-start", "st-r-bot-stop")] {
        let terms = json!([{"name":name, "state":"finished", "agent":"h0x-core", "cwd":"/x", "address":"t1", "turn":0}]);
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms.clone()), "", 0);
        assert!(tree.contains(start) && !tree.contains(stop) && !tree.contains("st-r-qr-wait"), "{name}: {tree}");
        assert!(calls.borrow().cores.iter().all(|a| a.first().map(String::as_str) != Some("read")), "{name}: {:?}", calls.borrow().cores);
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), &press_each(&[start], false), 1);
        assert_eq!(core_verbs(&calls), ["rm", "run"], "a finished terminal is not killed: {name}: {:?}", calls.borrow().cores);
    }
}

// The Pair phone view reads the real `ls --json` shape too: a shell under the name offers Start and replaces it.
#[gpui::test]
fn pair_the_real_ls_shape_with_a_shell_agent_offers_start_and_replaces_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let row = |agent: &str| json!([{"name":"h0x-bridge-web", "state":"live", "agent":agent, "cwd":"/x", "address":"t1", "turn":0}]);
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row("powershell")), "this.pairView = true;", 0);
    assert!(tree.contains("st-r-pair-start") && tree.contains("Start and show QR"), "{tree}");
    assert!(!tree.contains("st-r-qr-wait") && !tree.contains("Generating") && !tree.contains("st-r-newcode"), "{tree}");
    assert_eq!(link_calls(&calls), 0, "{:?}", calls.borrow().cores);
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-pair-start"], false));
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row("powershell")), &setup, 1);
    assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{:?}", calls.borrow().cores);
    assert_eq!(kills(&calls), [["kill", "h0x-bridge-web"]]);
    assert!(calls.borrow().cores.iter().any(|a| *a == ["rm", "h0x-bridge-web"]), "{:?}", calls.borrow().cores);
    assert_eq!(starts(&calls).len(), 1, "{:?}", calls.borrow().cores);
    // Entered through the Pair phone button: a shell asks no code of itself; the real bridge does.
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row("powershell")), &press_each(&["st-r-pair-phone"], false), 1);
    assert!(tree.contains("st-r-pair-back") && tree.contains("st-r-pair-start"), "{tree}");
    assert_eq!(link_calls(&calls), 0, "{:?}", calls.borrow().cores);
    let mut replies = terminal_replies(row("h0x-core"));
    replies.push(("bridge pair", fresh_code(json!(now_ms() + 600_000))));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &press_each(&["st-r-pair-phone"], false), 1);
    assert!(tree.contains("st-r-pair-back") && !tree.contains("st-r-pair-start") && tree.contains(PAIR_FRESH), "{tree}");
    // Two codes, both intended: the Remote page's first load finds no ready line on the panel's screen and asks for one
    // to draw a QR; pressing Pair phone then always asks the running panel for a fresh one.
    assert_eq!(link_calls(&calls), 2, "{:?}", calls.borrow().cores);
    assert!(core_verbs(&calls).is_empty(), "a running bridge is never restarted: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn qr_wait_a_finished_panel_is_stopped_and_starts_without_a_kill(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for argv in [json!(["h0x-core", "bridge", "web", "--json"]), json!(["powershell.exe", "-NoLogo"])] {
        let terms = json!([{"name":"h0x-bridge-web", "state":"finished", "argv":argv}]);
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms.clone()), "", 0);
        assert!(tree.contains("st-r-web-start") && !tree.contains("st-r-web-stop") && !tree.contains("st-r-qr-wait"), "{argv}: {tree}");
        assert!(calls.borrow().cores.iter().all(|a| a.first().map(String::as_str) != Some("read")), "{argv}: {:?}", calls.borrow().cores);
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), &press_each(&["st-r-web-start"], false), 1);
        assert!(kills(&calls).is_empty(), "a finished terminal is not killed: {argv}: {:?}", calls.borrow().cores);
        assert_eq!(starts(&calls).len(), 1, "{argv}: {:?}", calls.borrow().cores);
        assert!(!starts(&calls)[0].iter().any(|a| a == "--keep"), "{:?}", starts(&calls));
    }
}

#[gpui::test]
fn qr_wait_stop_kills_the_running_panel_only(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let terms = json!([{"name":"h0x-bridge-web", "state":"live", "argv":["h0x-core", "bridge", "web", "--json", "--lan"]}]);
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(terms), &press_each(&["st-r-web-stop"], false), 1);
    assert_eq!(core_verbs(&calls), ["kill"], "Stop neither removes nor restarts: {:?}", calls.borrow().cores);
    assert_eq!(kills(&calls), [["kill", "h0x-bridge-web"]]);
    assert!(!tree.contains("Couldn't start"), "{tree}");
}

#[gpui::test]
fn qr_wait_kill_and_rm_errors_do_not_block_the_fresh_start(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shell = json!([{"name":"h0x-bridge-web", "state":"live", "argv":["powershell.exe", "-NoLogo"]}]);
    let mut replies = terminal_replies(shell);
    replies.push(("kill", core_error("not_found")));
    replies.push(("rm", core_error("busy")));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &press_each(&["st-r-web-start"], false), 1);
    assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{:?}", calls.borrow().cores);
    assert!(!tree.contains("fixture not_found") && !tree.contains("fixture busy"), "a failed clean-up is not the start's problem: {tree}");
    // The same from Try again, and a double-click restarts once.
    let mut replies = pair_replies_with(true, "", None);
    replies.push(("kill", core_error("not_found")));
    replies.push(("rm", core_error("busy")));
    let setup = format!("this.pairView = true; this.webWaitAt = Date.now() - 31000; {}", press_each(&["st-r-qr-retry"], true));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{:?}", calls.borrow().cores);
    assert!(!tree.contains("fixture not_found") && !tree.contains("fixture busy"), "{tree}");
    // A failing start itself is still shown.
    let mut replies = pair_replies_with(true, "", None);
    replies.push(("kill", core_ok(json!({}))));
    replies.push(("rm", core_ok(json!({}))));
    replies.push(("run", core_error("name_taken")));
    let setup = format!("this.pairView = true; this.webWaitAt = Date.now() - 31000; {}", press_each(&["st-r-qr-retry"], false));
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert!(tree.contains("fixture name_taken"), "{tree}");
}

// TUNNEL-DAY: a tunnel start asks the core for its longest life: exactly one `--for 1440` (the core accepts 1..=1440), before `--yes`.
fn assert_tunnel_for_a_day(argv: &[String], what: &str) {
    let fors: Vec<usize> = argv.iter().enumerate().filter(|(_, a)| *a == "--for").map(|(i, _)| i).collect();
    assert_eq!(fors.len(), 1, "{what}: exactly one --for: {argv:?}");
    let at = fors[0];
    assert_eq!(argv.get(at + 1).map(String::as_str), Some("1440"), "{what}: --for is followed by 1440: {argv:?}");
    let minutes: u32 = argv[at + 1].parse().unwrap_or(0);
    assert!((1..=1440).contains(&minutes), "{what}: within the core's range: {argv:?}");
    let tunnel = argv.iter().position(|a| a == "--tunnel").unwrap_or_else(|| panic!("{what}: no --tunnel: {argv:?}"));
    let yes = argv.iter().position(|a| a == "--yes").unwrap_or_else(|| panic!("{what}: no --yes: {argv:?}"));
    assert!(tunnel < at && at + 1 < yes, "{what}: --tunnel, --for 1440, then --yes: {argv:?}");
    assert!(argv.ends_with(&["--tunnel", "--for", "1440", "--yes"].map(String::from)), "{what}: {argv:?}");
    assert_eq!(argv.iter().filter(|a| *a == "--yes").count(), 1, "{what}: {argv:?}");
    assert!(!argv.iter().any(|a| a == "--lan" || a == "--tailscale" || a == "--via"), "{what}: one reach only: {argv:?}");
}

fn assert_no_for(argv: &[String], what: &str) {
    assert!(!argv.iter().any(|a| a == "--for" || a == "1440"), "{what}: only a tunnel start carries --for: {argv:?}");
}

#[gpui::test]
fn tunnel_day_the_remote_page_start_button_passes_for_1440(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.reach = 'tunnel'; {}", press_each(&["st-r-web-start"], true));
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(json!([])), &setup, 1);
    let runs = starts(&calls);
    assert_eq!(runs.len(), 1, "a double-click starts once: {:?}", calls.borrow().cores);
    assert_eq!(core_verbs(&calls), ["run"], "nothing in the way, nothing cleared: {:?}", calls.borrow().cores);
    assert_tunnel_for_a_day(&runs[0], "Remote page Start");
}

#[gpui::test]
fn tunnel_day_pair_start_and_show_qr_passes_for_1440(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Through Pair phone (openPair keeps a tunnel path) and with the pairing view already open.
    for (label, setup) in [
        ("from Pair phone", format!("this.reach = 'tunnel'; {}", press_each(&["st-r-pair-phone", "st-r-pair-start"], false))),
        ("pairing view open", format!("this.pairView = true; this.reach = 'tunnel'; {}", press_each(&["st-r-pair-start"], false))),
    ] {
        let presses = if label == "from Pair phone" { 2 } else { 1 };
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(false, None), &setup, presses);
        let runs = starts(&calls);
        assert_eq!(runs.len(), 1, "{label}: {:?}", calls.borrow().cores);
        assert_tunnel_for_a_day(&runs[0], label);
    }
}

#[gpui::test]
fn tunnel_day_try_again_after_couldnt_start_passes_for_1440(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = pair_replies_with(true, "", None);
    replies.push(("kill", core_ok(json!({}))));
    replies.push(("rm", core_ok(json!({}))));
    for pair_view in [true, false] {
        let late = format!("this.pairView = {pair_view}; this.reach = 'tunnel'; this.webWaitAt = Date.now() - 31000;");
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &late, 0);
        assert!(tree.contains("Couldn't start the phone panel.") && tree.contains("st-r-qr-retry"), "pair view {pair_view}: {tree}");
        let setup = format!("{late} {}", press_each(&["st-r-qr-retry"], true));
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
        assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "pair view {pair_view}: a forced restart, once: {:?}", calls.borrow().cores);
        assert_tunnel_for_a_day(&starts(&calls)[0], &format!("Try again, pair view {pair_view}"));
    }
}

#[gpui::test]
fn tunnel_day_restarting_a_stale_or_leftover_panel_passes_for_1440(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // A same-named shell is killed and removed, then the tunnel panel runs; from the Remote page and the pairing view.
    for (label, setup, presses) in [
        ("Remote page Start", format!("this.reach = 'tunnel'; {}", press_each(&["st-r-web-start"], false)), 1),
        ("Start and show QR", format!("this.pairView = true; this.reach = 'tunnel'; {}", press_each(&["st-r-pair-start"], false)), 1),
    ] {
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &stale_shell_replies(), &setup, presses);
        assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{label}: {:?}", calls.borrow().cores);
        assert_eq!(kills(&calls), [["kill", "h0x-bridge-web"]], "{label}");
        assert_tunnel_for_a_day(&starts(&calls)[0], label);
    }
    // A finished leftover panel is removed (not killed), then the tunnel panel runs.
    let finished = json!([{"name":"h0x-bridge-web", "state":"finished", "agent":"h0x-core", "cwd":"/x", "address":"t1", "turn":0}]);
    let setup = format!("this.reach = 'tunnel'; {}", press_each(&["st-r-web-start"], false));
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(finished), &setup, 1);
    assert_eq!(core_verbs(&calls), ["rm", "run"], "{:?}", calls.borrow().cores);
    assert_tunnel_for_a_day(&starts(&calls)[0], "finished leftover");
}

#[gpui::test]
fn tunnel_day_switching_from_tunnel_to_lan_then_starting_has_no_for(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The path is clicked to Same Wi-Fi (as the choice's handler does) before Start is pressed.
    let switch = "this.reach = 'tunnel'; this.press = (_e, cx) => { this.reach = 'lan'; cx.notify(); };";
    for (label, view, start) in [("Remote page", "", "st-r-web-start"), ("pairing view", "this.pairView = true;", "st-r-pair-start")] {
        let setup = format!("{view} {switch} {}", press_each(&[start], false));
        let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(json!([])), &setup, 2);
        let runs = starts(&calls);
        assert_eq!(runs.len(), 1, "{label}: {:?}", calls.borrow().cores);
        assert!(runs[0].ends_with(&["bridge", "web", "--json", "--lan"].map(String::from)), "{label}: {runs:?}");
        assert_no_for(&runs[0], label);
    }
    // A tunnel start, then Same Wi-Fi, then a second start: only the first carries --for.
    let setup = "this.reach = 'tunnel'; this.press = (_e, cx) => { this.startWeb(cx); \
        this.press = (_e, cx) => { this.reach = 'lan'; cx.notify(); this.press = (_e, cx) => this.startWeb(cx); }; };";
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(json!([])), setup, 3);
    let runs = starts(&calls);
    assert_eq!(runs.len(), 2, "{:?}", calls.borrow().cores);
    assert_tunnel_for_a_day(&runs[0], "first, tunnel");
    assert!(runs[1].ends_with(&["--json", "--lan"].map(String::from)), "{runs:?}");
    assert_no_for(&runs[1], "second, lan");
}

#[gpui::test]
fn tunnel_day_lan_tailscale_and_vps_starts_never_pass_for(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    for (reach, extra) in [("lan", ""), ("tailscale", ""), ("vps", "this.via = 'remote'; this.publicHost.set_value('vps.example.com');"), ("", ""), ("TUNNEL", "")] {
        let setup = format!("this.reach = '{reach}'; {extra} this.startWeb(cx);");
        let (_, calls) = describe_remote(cx, &staged, &replies, &setup);
        let runs = starts(&calls);
        assert_eq!(runs.len(), 1, "{reach:?}: {:?}", calls.borrow().cores);
        assert_no_for(&runs[0], reach);
        assert!(!runs[0].iter().any(|a| a == "--tunnel" || a == "--yes"), "{reach:?}: {runs:?}");
    }
    // A forced restart (Try again) of a VPS panel carries no --for either.
    let mut replies = pair_replies_with(true, "", None);
    replies.push(("kill", core_ok(json!({}))));
    replies.push(("rm", core_ok(json!({}))));
    let setup = "this.reach = 'vps'; this.via = 'remote'; this.publicHost.set_value('vps.example.com'); this.startWeb(cx, true);";
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, setup, 0);
    assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{:?}", calls.borrow().cores);
    assert!(starts(&calls)[0].ends_with(&["--via", "remote", "--public-host", "vps.example.com"].map(String::from)), "{:?}", starts(&calls));
    assert_no_for(&starts(&calls)[0], "VPS Try again");
}

#[gpui::test]
fn tunnel_day_start_bot_is_unchanged_and_never_passes_for(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = format!("this.reach = 'tunnel'; {}", press_each(&["st-r-bot-start"], false));
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(json!([])), &setup, 1);
    let want = ["run", "--bg", "--no-parent", "--outlive-parent", "--name", "h0x-bridge-telegram", "--label", "h0x-bridge=telegram", "--", "h0x-core", "bridge", "run"];
    assert_eq!(starts(&calls), [want], "the bot ignores the panel's path: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn qr_wait_the_telegram_bot_row_uses_the_same_rule(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let row = |argv: Value, state: &str| json!([{"name":"h0x-bridge-telegram", "state":state, "argv":argv}]);
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row(json!(["h0x-core", "bridge", "run"]), "live")), "", 0);
    assert!(tree.contains("st-r-bot-stop") && !tree.contains("st-r-bot-start"), "{tree}");
    for (argv, state) in [(json!(["powershell.exe", "-NoLogo"]), "live"), (json!(["bash", "-c", "echo bridge"]), "live"), (json!(["h0x-core", "bridge", "run"]), "finished")] {
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(row(argv.clone(), state)), "", 0);
        assert!(tree.contains("st-r-bot-start") && !tree.contains("st-r-bot-stop"), "{argv} {state}: {tree}");
    }
    // Start bot runs without --keep.
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(json!([])), &press_each(&["st-r-bot-start"], false), 1);
    let want = ["run", "--bg", "--no-parent", "--outlive-parent", "--name", "h0x-bridge-telegram", "--label", "h0x-bridge=telegram", "--", "h0x-core", "bridge", "run"];
    assert_eq!(starts(&calls), [want], "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn qr_wait_start_bot_replaces_a_same_named_shell(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // AC: a same-named terminal that is not the bridge is killed and removed before a fresh start, for the bot too.
    let shell = json!([{"name":"h0x-bridge-telegram", "state":"live", "argv":["powershell.exe", "-NoLogo"]}]);
    let (_, calls) = describe_pair(cx, &staged, "remote", signed_in(), &terminal_replies(shell), &press_each(&["st-r-bot-start"], false), 1);
    assert_eq!(core_verbs(&calls), ["kill", "rm", "run"], "{:?}", calls.borrow().cores);
    assert_eq!(kills(&calls), [["kill", "h0x-bridge-telegram"]]);
}

#[gpui::test]
fn qr_wait_leaving_the_page_and_coming_back_keeps_the_clock(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Away at the first second, back at the second; away again at the third and back at the fourth, 15 s (of the wall clock) later.
    let steps = "let step = 0; cx.timer.every(1000, (cx) => { step += 1; \
        if (step === 1 || step === 3) this.openSection('look', cx); \
        if (step === 2) this.openSection('remote', cx); \
        if (step === 4) { this.webWaitAt -= 15000; this.firstWait = this.webWaitAt; this.openSection('remote', cx); } cx.notify(); });";
    let setup = format!("{WAIT_SHOWN} this.webWaitAt = Date.now() - 20000; this.firstWait = this.webWaitAt; {steps}");
    let (window, mut session, calls) = remote_live(cx, &staged, &pair_replies_with(true, "", None), &setup);
    let tree = live_tree(cx, window, &mut session);
    assert!(tree.contains("Generating QR code…") && tree.contains("[WAIT KEPT]"), "{tree}");
    advance(cx, 1000);
    let tree = live_tree(cx, window, &mut session);
    assert!(!tree.contains("st-r-qr-wait") && !tree.contains("Couldn't start"), "another page shows no wait box: {tree}");
    advance(cx, 1000);
    let tree = live_tree(cx, window, &mut session);
    assert!(tree.contains("Generating QR code…") && tree.contains("[WAIT KEPT]"), "back again: the same clock, not a fresh one: {tree}");
    advance(cx, 2000);
    let tree = live_tree(cx, window, &mut session);
    assert!(tree.contains("[WAIT KEPT]") && tree.contains("Couldn't start the phone panel.") && tree.contains("st-r-qr-retry"), "35 s in all: {tree}");
    // The link arriving while the page shows the error clears it.
    calls.borrow_mut().replies.insert("read h0x-bridge-web".into(), ready_read());
    advance(cx, 3100);
    let tree = live_tree(cx, window, &mut session);
    assert!(tree.contains("[WAIT NONE]") && tree.contains(PAIR_READY) && !tree.contains("Couldn't start"), "{tree}");
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
}

#[gpui::test]
fn pair_copy_buttons_copy_the_link_and_the_terminal_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = pair_replies(true, Some(fresh_code(json!(now_ms() + 600_000))));
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-pair-link-copy", "st-r-pair-cmd-copy"], false));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 2);
    assert!(tree.contains("Or run `h0x --pair` in a terminal"), "{tree}");
    let c = calls.borrow();
    let copies: Vec<&Vec<Value>> = c.effects.iter().filter(|(n, _)| n == "copyText").map(|(_, a)| a).collect();
    assert_eq!(copies, [&vec![json!(PAIR_READY)], &vec![json!("h0x --pair")]], "{:?}", c.effects);
    let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert!(toasts.iter().all(|t| t["title"] == "Copied"), "{:?}", c.effects);
    // The terminal hint is shown on a stopped panel too.
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(false, None), "this.pairView = true;", 0);
    assert!(tree.contains("Or run `h0x --pair` in a terminal") && tree.contains("st-r-pair-cmd-copy"), "{tree}");
}

#[gpui::test]
fn pair_a_very_long_link_may_shrink_and_keeps_its_copy_button(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = format!("http://10.0.0.2:7000/#t={}", "a".repeat(600));
    let reply = core_ok(json!({"link":long, "qr":{"size":1, "rows":["1"]}, "expires_ms":now_ms() + 600_000}));
    let setup = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(true, Some(reply)), &setup, 1);
    assert!(tree.contains(&long), "the whole link is there to copy: {tree}");
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains("\"st-r-link\"")).unwrap_or_else(|| panic!("{tree}"));
    assert!(lines[at].contains(".flex_1") && lines[at].contains(".min_w[Number(0.0)]"), "the link may shrink: {}", lines[at]);
    assert!(lines[at..].iter().any(|l| l.contains("\"st-r-pair-link-copy\"")), "Copy follows the link: {tree}");
}

#[gpui::test]
fn pair_view_uses_only_theme_colours_besides_the_qr(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let theme = fixture(true, props(), updates("current", "current"))["theme"].clone();
    let mut allowed: BTreeSet<String> = theme.as_object().unwrap().values().filter_map(Value::as_str).map(str::to_lowercase).collect();
    allowed.extend(["#000000".to_string(), "#ffffff".to_string()]); // the QR's modules: black on white in every theme
    let press = format!("this.pairView = true; {}", press_each(&["st-r-newcode"], false));
    let old = json!({"code":2, "stdout":"", "stderr":"error: unexpected argument '--link' found\n"});
    let cases: [(&str, bool, Option<Value>, &str, usize); 4] = [
        ("stopped", false, None, "this.pairView = true;", 0),
        ("live", true, Some(fresh_code(json!(now_ms() + 600_000))), &press, 1),
        ("expired", true, Some(fresh_code(json!(now_ms() - 1000))), &press, 1),
        ("old core", true, Some(old), &press, 1),
    ];
    for (label, running, reply, setup, presses) in cases {
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), &pair_replies(running, reply), setup, presses);
        for line in pair_view_lines(&tree) {
            for part in line.split("Str(\"#").skip(1) {
                let hex = format!("#{}", part.split('"').next().unwrap()).to_lowercase();
                assert!(allowed.contains(&hex), "{label}: {hex} is not a theme colour: {line}");
            }
        }
    }
}

#[gpui::test]
fn settings_remote_activity_keeps_the_newest_twenty_newest_first(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let log = |n: i64| {
        let entries: Vec<Value> =
            (0..n).map(|i| json!({"time_ms":1700000000000i64 + i * 1000, "identity":"i1", "command":format!("cmd-{i:02}"), "result":"ok"})).collect();
        core_ok(json!({ "entries": entries }))
    };
    let with_log = |reply: Value| {
        let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
        replies.iter_mut().find(|(k, _)| *k == "bridge log").unwrap().1 = reply;
        replies
    };
    for (label, reply) in [("no entries", log(0)), ("a failed log", core_error("log"))] {
        let (tree, _) = describe_remote(cx, &staged, &with_log(reply), "");
        assert!(tree.contains("Nothing yet.") && tree.contains("Remote control: Unlocked"), "{label}: {tree}");
        assert!(!tree.contains("cmd-") && !tree.contains("fixture log"), "{label}: {tree}");
    }
    let (tree, calls) = describe_remote(cx, &staged, &with_log(log(20)), "");
    assert!(calls.borrow().cores.iter().any(|a| *a == ["bridge", "log", "-n", "20", "--json"]), "{:?}", calls.borrow().cores);
    assert!((0..20).all(|i| tree.contains(&format!("cmd-{i:02}"))) && !tree.contains("Nothing yet."), "all 20 shown: {tree}");
    assert!(tree.find("cmd-19") < tree.find("cmd-00"), "newest first: {tree}");
    let (tree, _) = describe_remote(cx, &staged, &with_log(log(21)), "");
    assert!(!tree.contains("cmd-00") && (1..21).all(|i| tree.contains(&format!("cmd-{i:02}"))), "the oldest of 21 is dropped: {tree}");
    assert!(tree.find("cmd-20") < tree.find("cmd-01"), "newest first: {tree}");
}

#[gpui::test]
fn settings_remote_unicode_device_labels_show_in_devices_and_activity(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let ids = json!([
        {"id":"i1", "transport":"telegram", "user_id":"42", "label":"Ана · 手机 📱", "paired_at_ms":1700000000000i64},
        {"id":"i2", "transport":"web", "user_id":"user-77"},
        {"id":"i3", "transport":"web"}
    ]);
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(bridge_ls(ids, false, "set"), json!([])), "");
    // The device row and both activity entries (identity i1) carry the label.
    assert!(tree.matches("Ана · 手机 📱").count() >= 3, "{tree}");
    assert!(tree.contains("user-77") && tree.contains("web · paired"), "{tree}");
    for id in ["i1", "i2", "i3"] {
        assert!(tree.contains(&format!("st-r-unpair-{id}")), "{id} can be removed: {tree}");
    }
}

#[gpui::test]
fn settings_remote_locked_with_the_bot_and_the_panel_both_running(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let both = json!([{"name":"h0x-bridge-telegram", "state":"live"}, {"name":"h0x-bridge-web", "state":"live"}]);
    let mut replies = remote_replies(bridge_ls(json!([]), true, "set"), both);
    replies.push(("read h0x-bridge-web", json!({"code":0, "stdout":"{\"url\":\"http://10.0.0.9:7000\"}\n", "stderr":""})));
    let (tree, _) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("Remote control: Locked") && tree.contains("Unlock"), "{tree}");
    assert!(tree.contains("st-r-bot-stop") && tree.contains("st-r-web-stop"), "{tree}");
    assert!(!tree.contains("st-r-bot-start") && !tree.contains("st-r-web-start"), "{tree}");
    assert!(tree.matches("Running").count() >= 2 && tree.contains("http://10.0.0.9:7000"), "{tree}");
    // Only the exact terminal names count as running.
    let lookalikes = json!([{"name":"h0x-bridge-web-2", "state":"live"}, {"name":"old-h0x-bridge-telegram", "state":"live"}]);
    let (tree, _) = describe_remote(cx, &staged, &remote_replies(bridge_ls(json!([]), false, "set"), lookalikes), "");
    assert!(tree.contains("st-r-bot-start") && tree.contains("st-r-web-start"), "{tree}");
}

#[gpui::test]
fn settings_remote_unreadable_bridge_answers_show_a_message(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, reply, want) in [
        ("not json", json!({"code":0, "stdout":"garbage", "stderr":""}), "Couldn't read remote control."),
        ("no identities", core_ok(json!({"locked":false})), "Couldn't read remote control."),
        ("a silent failure", json!({"code":1, "stdout":"", "stderr":""}), "It didn't work."),
        ("an unknown command", json!({"code":2, "stdout":"", "stderr":"error: unknown command \"bridge\"\n"}), "Update h0x-core to use remote control."),
    ] {
        let (tree, _) = describe_remote(cx, &staged, &[("bridge ls", reply)], "");
        assert!(tree.contains(want), "{label}: {tree}");
        assert!(!tree.contains("Reading remote control") && !tree.contains("Remote control: Unlocked"), "{label}: {tree}");
    }
}

/// The consent dialog (ADR-048) names the mod, its folder and its powers, and
/// offers both answers; a failed save shows why.
#[gpui::test]
fn consent_dialog_names_the_mod_and_both_answers(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = json!({"overlay":"o1","id":"my-mod","folder":"/fixture/app/mods/my-mod","hash":"abc"});
    let tree = describe(cx, &staged, "frame/consent", true, p.clone(), updates("current", "current"), None).unwrap();
    for want in ["my-mod", "/fixture/app/mods/my-mod", "run programs, read and write files in your home folder and your spaces, and talk to agents", "consent-yes", "consent-no", "Don't allow"] {
        assert!(tree.contains(want), "consent dialog lacks {want:?}: {tree}");
    }
    let tree = describe(cx, &staged, "frame/consent", true, p, updates("current", "current"), Some("this.error = 'Could not save: denied';")).unwrap();
    assert!(tree.contains("Could not save: denied"), "a failed save shows: {tree}");
}

#[gpui::test]
fn animated_images_advance_with_explicit_and_implicit_ids(cx: &mut TestAppContext) {
    use gpui::{Styled as _, http_client::{AsyncBody, FakeHttpClient, Response}};
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};
    use std::{sync::Arc, time::Duration};

    cx.update(gpui_shell::init);
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            encoder.encode_frame(Frame::from_parts(RgbaImage::from_pixel(2, 2, Rgba(color)), 0, 0, Delay::from_numer_denom_ms(20, 1))).unwrap();
        }
    }
    let (ready, waiting) = async_channel::unbounded::<()>();
    let client = FakeHttpClient::create(move |_| {
        let bytes = bytes.clone();
        let waiting = waiting.clone();
        async move {
            waiting.recv().await.unwrap();
            Ok(Response::builder().status(200).body(AsyncBody::from(bytes)).unwrap())
        }
    });
    cx.update(|cx| cx.set_http_client(client));
    let staged = Staged::new();
    for explicit in [false, true] {
        let runtime = ShellRuntime::new_isolated().unwrap();
        let url = format!("https://images.example/animation-{explicit}.gif");
        let source = format!("import {{ View, image }} from 'gpui-kit'; export default class Demo extends View {{ render() {{ return image('{url}'){}.size(20); }} }}", if explicit { ".id('clip')" } else { "" });
        std::fs::write(staged.0.join("main.js"), source).unwrap();
        let context = cx.add_empty_window();
        let view = context.update(|window, cx| {
            let root = runtime.try_load(&staged.0, window, cx).unwrap();
            root.read(cx).content().clone()
        });
        struct AnimationRoot(gpui::AnyView);
        impl gpui::Render for AnimationRoot {
            fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
                self.0.clone().cached(gpui::StyleRefinement::default().size_full())
            }
        }
        // Load while inactive, then tick frames explicitly so the executor can park.
        context.deactivate_window();
        let root = context.update(|window, cx| window.replace_root(cx, |_, _| AnimationRoot(view.clone())));
        context.run_until_parked();
        // A cached subtree must keep its pending load across an unrelated parent draw.
        context.update(|_, cx| root.update(cx, |_, cx| cx.notify()));
        context.run_until_parked();
        ready.try_send(()).unwrap();
        context.run_until_parked();
        let resource = gpui::Resource::Uri(url.into());
        let still: Arc<gpui::RenderImage> = context.update(|_, cx| cx.fetch_asset::<gpui::ImgResourceLoader>(&resource).unwrap().unwrap());
        assert_eq!(still.frame_count(), 1);
        let data = context.update(|window, _| window.displayed_images().into_iter().find(|image| image.frame_count() == 2)).unwrap();
        assert_eq!(data.as_bytes(0).unwrap().as_ptr(), still.as_bytes(0).unwrap().as_ptr());
        context.update(|window, cx| {
            window.replace_root(cx, |_, _| Empty);
            window.activate_window();
        });
        context.run_until_parked();
        context.update(|window, cx| { window.replace_root(cx, |_, _| AnimationRoot(view.clone())); });
        let draw = |context: &mut gpui::VisualTestContext| {
            context.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        };
        draw(context);
        assert!(context.update(|window, _| window.is_window_active()));
        assert_eq!(data.frame_count(), 2);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        assert!(!context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)));
        // GPUI's image clock is wall time, not the test executor's clock.
        std::thread::sleep(Duration::from_millis(25));
        draw(context);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)), "the next animation frame must paint (explicit id: {explicit})");
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        std::thread::sleep(Duration::from_millis(25));
        draw(context);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)));
        context.update(|window, cx| { window.replace_root(cx, |_, _| Empty); });
        context.deactivate_window();
    }
}

#[gpui::test]
fn settings_keep_notes_in_the_whats_new_window(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = json!([
        {"version":"1.8.0","date":"2026-10-26","items":[{"headline":"Newest headline","detail":"Newest details","fixed":false,"media":[]},{"headline":"","detail":"Newest fix","fixed":true,"media":[]}],"spotlight":true},
        {"version":"1.7.0","date":"2026-10-25","items":[{"headline":"Older headline","detail":"Older details","fixed":false,"media":[]},{"headline":"Another older headline","detail":"Hidden detail","fixed":false,"media":[]}],"spotlight":true}
    ]);
    let mut update = updates("ready", "current");
    update["notes"] = notes.clone();
    let mut p = props();
    p["section"] = json!("updates");
    let tree = describe(cx, &staged, "frame/settings", true, p, update.clone(), None).unwrap();
    assert!(tree.contains("st-whats-new") && tree.contains("st-app-update") && tree.contains("st-check-core"));
    assert!(!tree.contains("Newest details") && !tree.contains("Older headline"));
    let mut p = props();
    p["notes"] = notes;
    let tree = describe(cx, &staged, "frame/whatsnew", true, p, update, None).unwrap();
    assert!(tree.contains("Newest details") && tree.contains("Older details"));
    assert!(tree.contains("Also fixed") && tree.contains("Newest fix"));
    assert!(tree.contains("Oct 26") && !tree.contains("2026-10-26"));
}

#[gpui::test]
fn local_state_and_overlay_initial_descriptions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    for page in 1..=4 {
        let tree = describe(
            cx,
            &staged,
            "frame/welcome",
            true,
            props(),
            updates("current", "current"),
            Some(&format!("this.page = {page};")),
        )
        .unwrap();
        let expected = ["HyperOx runs your terminals in the background", "Add your other machines", "Choose your panels", "Make it yours"][page - 1];
        assert!(tree.contains(expected), "welcome page {page}: {tree}");
    }
    for setup in ["", "this.sent = true;", "this.error = 'Fixture error';"] {
        let tree = describe(
            cx,
            &staged,
            "frame/feedback",
            true,
            props(),
            updates("current", "current"),
            Some(setup),
        )
        .unwrap();
        assert!(tree.contains("feedback"), "{tree}");
        if setup.is_empty() {
            assert!(
                tree.contains("Input #") && tree.contains("Textarea #") && tree.contains("A prefilled message"),
                "{tree}"
            );
        } else {
            assert!(
                tree.contains(if setup.contains("sent") { "Your browser opened a new GitHub issue" } else { "Fixture error" }),
                "{tree}"
            );
        }
    }
    for query in ["settings", "no-such-command"] {
        let tree = describe(
            cx,
            &staged,
            "frame/palette",
            true,
            props(),
            updates("current", "current"),
            Some(&format!("this.query = {query:?};")),
        )
        .unwrap();
        // The query sits in a native text field; what the list shows tells it apart.
        let expected = if query == "settings" { "Settings" } else { "Nothing matches" };
        assert!(tree.contains(expected), "palette query {query}: {tree}");
    }
    // Reviewed overlay contract table, not extracted from arbitrary JS call sites.
    let scenarios = [
        ("mods/menu", json!({"tab":"pane","target":{"pane":"p1","terminal":"t1"}})),
        ("mods/menu", json!({"tab":"tab","target":{"id":"tab1","space":"s1"}})),
        ("mods/menu", json!({"tab":"space","target":{"id":"s1"}})),
        ("mods/prompt", json!({"machines":true})),
        (
            "mods/confirm",
            json!({"title":"Close space?","command":{"name":"space.close","args":{"id":"s1"}}}),
        ),
        (
            "mods/toast",
            json!({"title":"Done","body":"Build complete","level":"success","action":{"name":"app.help"}}),
        ),
        ("mods/peek", json!({"terminal":"t1"})),
        ("mods/peek", json!({"terminal":"missing"})),
        ("mods/worktree", json!({"space":"s1","action":"new"})),
        ("mods/worktree", json!({"space":"s1","action":"remove"})),
    ];
    let entries = staged.entries();
    for (entry, patch) in scenarios {
        assert!(entries.iter().any(|e| e == entry), "orphan scenario: {entry}");
        let mut p = props();
        p.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        describe(cx, &staged, entry, true, p, updates("current", "current"), None).unwrap();
    }
    eprintln!("18 local-state/overlay cases, each twice: {:?}", start.elapsed());
}

#[gpui::test]
fn duplicate_element_negative_control(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let dir = staged.0.join("negative");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("main.js"), "import { View, div } from 'gpui-kit'; export default class Bad extends View { render() { const child = div().child('reused'); return div().child(div().child(child)).child(div().child(child)); } }").unwrap();
    let error = describe(cx, &staged, "negative", false, props(), updates("current", "current"), None).unwrap_err();
    assert!(format!("{error:#}").contains("already added to a parent"), "{error:#}");
}

#[test]
fn shipped_layouts_and_keys() {
    let staged = Staged::new();
    let mods: BTreeSet<_> = staged
        .entries()
        .into_iter()
        .filter_map(|p| p.strip_prefix("mods/").map(str::to_owned))
        .collect();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/layouts");
    let mut layouts = BTreeSet::new();
    fn references(v: &Value, mods: &BTreeSet<String>) {
        match v {
            Value::Object(o) => {
                if let Some(Value::String(name)) = o.get("mod") {
                    assert!(mods.contains(name), "unknown layout mod {name}");
                }
                for v in o.values() {
                    references(v, mods);
                }
            }
            Value::Array(a) => {
                for v in a {
                    references(v, mods);
                }
            }
            _ => {}
        }
    }
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<Node>(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        references(&serde_json::from_str::<Value>(&text).unwrap(), &mods);
        layouts.insert(path.file_stem().unwrap().to_str().unwrap().to_owned());
    }
    assert_eq!(layouts, crate::window::shipped_layouts().into_iter().map(str::to_owned).collect());
    let mod_commands = ["ribbon.next", "tabs.todo"];
    for text in [
        include_str!("../../defaults/keys.json"),
        include_str!("../../defaults/keys.macos.json"),
    ] {
        crate::keys::parse(text).unwrap();
        let sections: BTreeMap<String, BTreeMap<String, String>> = serde_json::from_str(text).unwrap();
        for bindings in sections.values() {
            for action in bindings.values() {
                let name = action.split(':').next().unwrap();
                if let Some(command) = crate::commands::find(name) {
                    let args = match action.split_once(':') {
                        Some((_, value)) => {
                            assert!(!command.args.is_empty(), "unexpected shipped key argument {action}");
                            crate::commands::shorthand(command, value)
                        }
                        None => Value::Null,
                    };
                    crate::commands::validate_args(command, &args).unwrap();
                    assert!(crate::commands::missing(command, &args).is_none(), "missing shipped key argument {action}");
                }
                assert!(
                    action == "terminal"
                        || action.starts_with("send:")
                        || crate::commands::COMMANDS.iter().any(|c| c.name == name)
                        || (mod_commands.contains(&name) && mods.contains(name.split('.').next().unwrap())),
                    "unknown shipped key action {action}"
                );
            }
        }
    }
}

#[gpui::test]
fn picker_scrolls_the_selection_into_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    let tabs: Vec<Value> = (1..=12)
        .map(|i| json!({"id":format!("tab{i}"),"index":i,"name":format!("Task {i}"),"active":i==1,"status":"done","panes":1,"zoomed":false,"settled":false,"settled_at":null,"changed_at":null,"working_since":null}))
        .collect();
    values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":true,"status":"working","tabs":tabs}
    ]));
    // Selecting the last row (with the arrows) must scroll it into the visible 320px.
    let tree = describe_with_values(cx, &staged, "mods/picker", values, Some("this.at = 999; cx.notify();")).unwrap();
    let top = tree.lines()
        .find(|l| l.contains("pk-space-here"))
        .unwrap_or_else(|| panic!("selected row missing: {tree}"));
    let px: f64 = top.split(".top[Number(").nth(1).unwrap_or_else(|| panic!("selected row must be placed inside the scrolled list: {tree}")).split(")").next().unwrap().parse().unwrap();
    assert!(px <= 320.0 - 32.0, "selected row at {px}px is below the visible list: {tree}");
}

#[gpui::test]
fn status_bar_shows_the_real_palette_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut bound = fixture(true, props(), updates("current", "current"));
    bound.insert("keys".into(), json!([{"section":"global","keys":"ctrl-p","action":"app.palette"}]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", bound, None).unwrap();
    assert!(tree.contains("Ctrl+P"), "hint must show the real binding: {tree}");
    assert!(!tree.contains("Shift P"), "stale hardcoded hint: {tree}");

    let mut unbound = fixture(true, props(), updates("current", "current"));
    unbound.insert("keys".into(), json!([{"section":"global","keys":"ctrl-k","action":"app.help"}]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", unbound, None).unwrap();
    assert!(tree.contains("commands"), "unbound hint still offers commands: {tree}");
    assert!(!tree.contains("Shift P"), "unbound hint must not invent a key: {tree}");
}

#[test]
fn busy_verbs_are_24_and_never_herd() {
    assert_eq!(BUSY_VERBS.len(), 24);
    assert_eq!(BUSY_VERBS.iter().collect::<BTreeSet<_>>().len(), 24, "no verb twice");
    for verb in BUSY_VERBS {
        assert!(!verb.to_lowercase().contains("herd"), "{verb}");
        assert!(!verb.is_empty() && verb.ends_with("ing"), "{verb}");
    }
    assert_eq!(BUSY_VERBS[0], "Oxygenating");
    assert_eq!(BUSY_VERBS[23], "Pondering");
}

#[test]
fn busy_verb_rotates_every_four_seconds() {
    let since = 1_700_000_000_000.0;
    let at = |ms: f64| busy_verb("t1", Some(since), since + ms);
    // "t1" hashes to 21: it starts on the 22nd verb.
    assert_eq!(at(0.0), "Assembling\u{2026}");
    assert_eq!(at(3999.0), "Assembling\u{2026}", "same verb inside one 4 s step");
    assert_eq!(at(4000.0), "Noodling\u{2026}");
    assert_eq!(at(8000.0), "Pondering\u{2026}");
    assert_eq!(at(12000.0), "Oxygenating\u{2026}", "wraps after the last verb");
    assert_eq!(at(24.0 * 4000.0), at(0.0), "a full turn is 24 steps");
    for step in 0..24u32 {
        let verb = at(f64::from(step) * 4000.0);
        assert!(BUSY_VERBS.iter().any(|v| verb == format!("{v}\u{2026}")), "{verb}");
        assert_ne!(verb, at(f64::from(step + 1) * 4000.0), "step {step} moves on");
    }
    // A clock behind working_since shows the first step, not a panic.
    assert_eq!(at(-5000.0), at(0.0));
}

#[test]
fn busy_verb_differs_between_panes_deterministically() {
    let since = Some(1_700_000_000_000.0);
    let now = 1_700_000_123_456.0;
    assert_ne!(busy_verb("t1", since, now), busy_verb("t2", since, now));
    assert_eq!(busy_verb("t1", since, now), busy_verb("t1", since, now));
    assert_eq!(busy_verb("t2", since, since.unwrap()), "Noodling\u{2026}");
    // Remote addresses and Windows-looking ids hash too.
    assert_ne!(busy_verb("vps/t7", since, now), busy_verb("vps/t8", since, now));
    assert!(busy_verb("C:\\work\\t1", since, now).ends_with('\u{2026}'));
}

#[test]
fn busy_verb_without_working_since_uses_the_id_alone() {
    for now in [0.0, 1_700_000_000_000.0, 1_700_000_004_000.0, f64::NAN] {
        assert_eq!(busy_verb("t1", None, now), "Assembling\u{2026}");
    }
    assert_eq!(busy_verb("", None, 0.0), "Oxygenating\u{2026}", "an empty id is the first verb");
}

#[gpui::test]
fn busy_verb_shows_only_while_working(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let verbs = |tree: &str| BUSY_VERBS.iter().filter(|v| tree.contains(&format!("{v}\u{2026}"))).count();
    for status in ["working", "blocked", "done", "idle"] {
        let mut values = fixture(true, props(), updates("current", "current"));
        for list in ["panes", "agents", "terminals"] {
            values.get_mut(list).unwrap()[0]["status"] = json!(status);
        }
        for entry in ["mods/peek", "mods/pane", "mods/agents"] {
            let tree = describe_with_values(cx, &staged, entry, values.clone(), None).unwrap();
            let shown = verbs(&tree);
            if status == "working" {
                assert_eq!(shown, 1, "{entry}: one verb for the one working agent: {tree}");
            } else {
                assert_eq!(shown, 0, "{entry}: no verb while {status}: {tree}");
            }
            assert!(!tree.to_lowercase().contains("herding"), "{entry}: {tree}");
        }
    }
}

#[gpui::test]
fn a_kept_working_sub_agent_is_listed_once_under_its_parent_with_one_busy_verb(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let verbs = |tree: &str| BUSY_VERBS.iter().map(|v| tree.matches(&format!("{v}\u{2026}")).count()).sum::<usize>();
    // t3 was started by t1 (working, in the fixture) and then given a pane of its own.
    for pinned in [false, true] {
        let mut values = fixture(true, props(), updates("current", "current"));
        let program = values["agents"][0]["program"].clone();
        values.get_mut("agents").unwrap().as_array_mut().unwrap().push(json!({"address":"t3","pane":"p3","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":"working","app":"pi","program":program,"title":"Helper","seq":3,"focused":false,"pinned":pinned}));
        values.get_mut("panes").unwrap().as_array_mut().unwrap().push(json!({"pane":"p3","terminal":"t3","tab":"tab1","title":"Helper","cwd":"/fixture/project","branch":"main","status":"working","app":"pi","program":program,"focused":false,"zoomed":false}));
        values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(json!({"address":"t3","name":"Helper","title":"Helper","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"working","report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}));
        let tree = describe_with_values(cx, &staged, "mods/agents", values, None).unwrap();
        assert!(tree.contains(":id[Str(\"ag-t1\")]") && tree.contains(":id[Str(\"sub-t3\")]"), "pinned {pinned}: {tree}");
        if pinned {
            // A pinned one keeps its own row too, and that row says it is busy.
            assert!(tree.contains(":id[Str(\"ag-t3\")]"), "{tree}");
            assert_eq!(verbs(&tree), 2, "one verb per working row: {tree}");
        } else {
            assert!(!tree.contains(":id[Str(\"ag-t3\")]"), "no second row for the sub-agent: {tree}");
            assert_eq!(verbs(&tree), 2, "the parent's row and the sub-agent's sub-row carry one verb each: {tree}");
        }
        assert!(!tree.to_lowercase().contains("herding"), "{tree}");
    }
}

#[gpui::test]
fn a_working_kept_sub_agent_under_an_idle_parent_shows_one_busy_verb_on_its_sub_row(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let verbs = |tree: &str| BUSY_VERBS.iter().map(|v| tree.matches(&format!("{v}\u{2026}")).count()).sum::<usize>();
    let mut values = fixture(true, props(), updates("current", "current"));
    let program = values["agents"][0]["program"].clone();
    values.get_mut("agents").unwrap().as_array_mut().unwrap()[0]["status"] = json!("idle");
    values.get_mut("agents").unwrap().as_array_mut().unwrap().push(json!({"address":"t3","pane":"p3","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":"working","app":"pi","program":program,"title":"Helper","seq":3,"focused":false,"pinned":false}));
    values.get_mut("panes").unwrap().as_array_mut().unwrap().push(json!({"pane":"p3","terminal":"t3","tab":"tab1","title":"Helper","cwd":"/fixture/project","branch":"main","status":"working","app":"pi","program":program,"focused":false,"zoomed":false}));
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(json!({"address":"t3","name":"Helper","title":"Helper","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"working","report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}));
    let tree = describe_with_values(cx, &staged, "mods/agents", values, None).unwrap();
    assert!(tree.contains(":id[Str(\"sub-t3\")]") && !tree.contains(":id[Str(\"ag-t3\")]"), "{tree}");
    assert_eq!(verbs(&tree), 1, "only the working sub-agent has a verb: {tree}");
}

// The files panel's editing: the real mod under a wrapper that takes commands from the test,
// with the disk, the writes and the core calls faked and recorded.
#[derive(Default)]
struct FilesDisk {
    files: BTreeMap<String, String>,
    fail: Option<String>,
    read_fail: Option<String>,
    send_code: i64,
    reads: Vec<Value>,
    writes: Vec<(String, String, Value)>,
    sends: Vec<Vec<String>>,
    commands: std::collections::VecDeque<String>,
    notes: Vec<String>,
    opens: Vec<(String, Value)>,
    /// `exec` calls except folder listings: program, arguments, options.
    execs: Vec<(String, Vec<String>, Value)>,
    /// What a folder's listing script finds, by folder path: (`d` or `f`, name).
    listing: BTreeMap<String, Vec<(char, String)>>,
    /// What the next create calls answer, in order: `Ok((code, stderr))`, or `Err` to reject; none left is success.
    create_results: std::collections::VecDeque<Result<(i64, String), String>>,
    /// Windows said OK to a PowerShell create but no file appeared: the listing never gains the new name.
    lose_creates: bool,
}

const FILES_SCENARIO: &str = r#"
import Real from './mods/files/main.js';
import { command, note } from 'fixture';
import { EditorState } from 'gpui-base';
export default class Scenario extends Real {
  // Keeps the not-text card's buttons so the scenario can press them.
  openedCard(t, button) { return super.openedCard(t, (id, label, click) => { (this.clicks ??= {})[id] = click; return button(id, label, click); }); }
  init(props, cx) {
    super.init(props, cx);
    // Records the lines the panel scrolls its editor to (0-based), then does it.
    const make = EditorState.new;
    EditorState.new = (o) => {
      const s = make(o), real = s.set_cursor_line;
      s.set_cursor_line = (l) => { (this.cursors ??= []).push(l); return real(l); };
      return s;
    };
    cx.timer.every(50, cx => {
      for (let c = command(); c !== null; c = command()) {
        const at = c.indexOf(' '), verb = at < 0 ? c : c.slice(0, at), arg = c.slice(at + 1);
        if (verb === 'open') this.show(arg, cx);
        else if (verb === 'line') this.setLine(Number(arg));
        else if (verb === 'openline') { const at2 = arg.indexOf(' '); this.show(arg.slice(at2 + 1), cx); this.line = Number(arg.slice(0, at2)); }
        else if (verb === 'openfile') this.openFile(arg, cx);
        else if (verb === 'click') this.clicks[arg](null, cx);
        else if (verb === 'back') this.show(null, cx);
        else if (verb === 'rekey') this.context = { ...this.context, key: 'stale' };
        else if (verb === 'keep') this.save(cx, true);
        else if (verb === 'reload') this.reload(cx);
        else if (verb === 'refresh') this.refresh(cx);
        else if (verb === 'select') { const [path, kind] = arg.split(' '); this.sel = { path, dir: kind === 'd' }; }
        else if (verb === 'newfile') this.startCreate('file', cx);
        else if (verb === 'newfolder') this.startCreate('folder', cx);
        else if (verb === 'collapse') this.collapseAll(cx);
        else if (verb === 'submit') { if (this.creating) { this.creating.input.set_value(arg); this.commitCreate(arg, cx); } }
        else if (verb === 'state') {
          const d = this.doc;
          note(JSON.stringify({ file: this.file ?? null, value: this.code ? this.code.value() : null, editable: Boolean(d?.editable),
            opened: this.opened ?? null, cursors: this.cursors ?? [], pending: this.line ?? null, dirty: Boolean(d?.dirty), conflict: Boolean(d?.conflict), error: d?.error ?? null, hint: d?.hint ?? null,
            creating: this.creating ? { kind: this.creating.kind, dir: this.creating.dir, error: this.creating.error } : null, sel: this.sel ?? null, folders: [...this.folders] }));
        }
        cx.notify();
      }
    });
  }
}
"#;

fn files_disk(files: &[(&str, &str)]) -> Rc<RefCell<FilesDisk>> {
    Rc::new(RefCell::new(FilesDisk {
        files: files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect(),
        ..Default::default()
    }))
}

fn files_values(agents: Value) -> BTreeMap<String, Value> {
    let mut values = fixture(true, props(), updates("current", "current"));
    values.insert("agents".into(), agents);
    values
}

fn files_module(values: BTreeMap<String, Value>, disk: Rc<RefCell<FilesDisk>>) -> HostModule {
    let mut module = HostModule::new("h0x");
    for (name, value) in values {
        module = module.function(name, move |_| Ok(to_host(&value)));
    }
    for name in ["nextCommand", "watchFolder"] {
        module = module.async_function(name, |_| Ok(std::future::pending::<gpui_shell::HostResult>()));
    }
    let execs = disk.clone();
    module = module.async_function("exec", move |a| {
        let program = a.string(0)?.to_owned();
        let args: Vec<String> = a.get(1).map(from_host).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let options = a.get(2).map(from_host).unwrap_or(Value::Null);
        let mut disk = execs.borrow_mut();
        let windows_listing = program == "powershell" && args.last().is_some_and(|script| script.contains("Get-ChildItem"));
        let stdout = if windows_listing {
            let folder = args.last().and_then(|script| script.rsplit("} '").next()).unwrap_or_default().trim_end_matches('\'').to_owned();
            let found = disk.listing.get(&folder).cloned().unwrap_or_default();
            serde_json::to_string(&found.iter().map(|(kind, name)| json!({"name": name, "dir": *kind == 'd'})).collect::<Vec<_>>()).unwrap()
        } else if program == "sh" && args.get(1).is_some_and(|script| script.starts_with("n=0;")) {
            let found = disk.listing.get(&args[3]).cloned().unwrap_or_default();
            found.iter().map(|(kind, name)| format!("{kind}\0{name}\0")).collect::<String>()
        } else {
            let create = (program == "sh" && args.get(1).is_some_and(|script| script.contains("mkdir"))) || program == "powershell";
            // What a PowerShell New-Item makes: the folder it lands in and the entry (kind, name), as a listing shows it.
            let made = args.last().filter(|script| program == "powershell" && script.contains("New-Item")).and_then(|script| {
                let full = script.rsplit("} '").next()?.trim_end_matches('\'').replace("''", "'");
                let (folder, name) = full.rsplit_once('/')?;
                Some((folder.to_owned(), (if script.contains("-ItemType Directory") { 'd' } else { 'f' }, name.to_owned())))
            });
            disk.execs.push((program, args, options));
            let answer = if create { disk.create_results.pop_front() } else { None };
            if let (Some((folder, entry)), None | Some(Ok((0, _)))) = (made, &answer) {
                if !disk.lose_creates {
                    disk.listing.entry(folder).or_default().push(entry);
                }
            }
            match answer {
                Some(Err(message)) => return Ok(std::future::ready(Err(HostError::new(message)))),
                Some(Ok((code, stderr))) => return Ok(std::future::ready(Ok(to_host(&json!({"code":code,"stdout":"","stderr":stderr}))))),
                None => String::new(),
            }
        };
        Ok(std::future::ready(Ok(to_host(&json!({"code":0,"stdout":stdout,"stderr":""})))))
    });
    // Shared values (the panel keeps its linked file there across a reload), in memory per panel.
    let store: Rc<RefCell<BTreeMap<String, Value>>> = Rc::new(RefCell::new(BTreeMap::new()));
    let read = store.clone();
    module = module.function("shared", move |a| Ok(read.borrow().get(a.string(0)?).map(to_host).unwrap_or(HostValue::Null)));
    let write = store.clone();
    module = module.function("setShared", move |a| {
        write.borrow_mut().insert(a.string(0)?.into(), from_host(a.value(1)?));
        Ok(HostValue::Null)
    });
    // The host decides like a terminal click: programs are shown in their folder, the rest opened.
    let opens = disk.clone();
    module = module.function("openFile", move |a| {
        let path = a.string(0)?.to_owned();
        let options = a.get(1).map(from_host).unwrap_or(Value::Null);
        let answer = if options["reveal"] == json!(true) || path.ends_with(".exe") { "revealed" } else { "opened" };
        opens.borrow_mut().opens.push((path, options));
        Ok(HostValue::Str(answer.into()))
    });
    let read = disk.clone();
    module = module.async_function("readTextFile", move |a| {
        let path = a.string(0)?.to_owned();
        let mut disk = read.borrow_mut();
        disk.reads.push(json!([path, a.get(1).map(from_host).unwrap_or(Value::Null)]));
        let text = disk.files.get(&path).cloned();
        let result = match disk.read_fail.clone() {
            Some(message) => Err(HostError::new(message)),
            None => Ok(to_host(&json!(text))),
        };
        Ok(std::future::ready(result))
    });
    let write = disk.clone();
    module = module.async_function("writeTextFile", move |a| {
        let path = a.string(0)?.to_owned();
        let text = a.string(1)?.to_owned();
        let expected = a.get(2).map(from_host).unwrap_or(Value::Null);
        let mut disk = write.borrow_mut();
        disk.writes.push((path.clone(), text.clone(), expected.clone()));
        let current = disk.files.get(&path).map_or(Value::Null, |t| json!(t));
        let result = if current != expected {
            Err(HostError::new("stale snapshot: the file changed on disk"))
        } else if let Some(message) = disk.fail.clone() {
            Err(HostError::new(message))
        } else {
            disk.files.insert(path, text);
            Ok(HostValue::Null)
        };
        Ok(std::future::ready(result))
    });
    module.async_function("core", move |a| {
        let args: Vec<String> = serde_json::from_value(a.get(0).map(from_host).unwrap_or(Value::Null)).unwrap();
        let mut disk = disk.borrow_mut();
        let code = disk.send_code;
        disk.sends.push(args);
        Ok(std::future::ready(Ok(to_host(&json!({"code":code,"stdout":"","stderr":""})))))
    })
}

struct FilesMounted(gpui::Entity<gpui_shell::ShellRoot>);
impl gpui::Render for FilesMounted {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        self.0.clone()
    }
}

fn mount_files(
    cx: &mut TestAppContext,
    staged: &Staged,
    values: BTreeMap<String, Value>,
    disk: &Rc<RefCell<FilesDisk>>,
) -> (gpui::VisualTestContext, Rc<ShellRuntime>, gpui::Entity<gpui_shell::ShellRoot>) {
    std::fs::write(staged.0.join("main.js"), FILES_SCENARIO).unwrap();
    let (commands, notes) = (disk.clone(), disk.clone());
    gpui_shell::policy::set_default(
        Policy::new()
            .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
            .with_host_module(files_module(values, disk.clone()))
            .unwrap()
            .with_host_module(
                HostModule::new("fixture")
                    .function("command", move |_| {
                        Ok(commands.borrow_mut().commands.pop_front().map_or(HostValue::Null, |c| to_host(&json!(c))))
                    })
                    .function("note", move |a| {
                        notes.borrow_mut().notes.push(a.string(0)?.to_owned());
                        Ok(HostValue::Null)
                    }),
            )
            .unwrap(),
    );
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| FilesMounted(runtime.try_load(&staged.0, window, cx).unwrap()));
    let root = window.update(cx, |mounted, _, _| mounted.0.clone()).unwrap();
    let mut visual = gpui::VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    (visual, runtime, root)
}

fn files_wait(visual: &mut gpui::VisualTestContext, ms: u64) {
    visual.executor().advance_clock(std::time::Duration::from_millis(ms));
    visual.run_until_parked();
}

// Hands the scenario one command; its poll timer runs it within the 50 ms advanced here.
fn files_step(visual: &mut gpui::VisualTestContext, disk: &Rc<RefCell<FilesDisk>>, command: &str) {
    disk.borrow_mut().commands.push_back(command.into());
    files_wait(visual, 50);
}

fn files_state(visual: &mut gpui::VisualTestContext, disk: &Rc<RefCell<FilesDisk>>) -> Value {
    files_step(visual, disk, "state");
    serde_json::from_str(disk.borrow().notes.last().expect("the scenario reports its state")).unwrap()
}

// Focuses the open editor with a click into its body (below the header), then types.
fn files_type(visual: &mut gpui::VisualTestContext, text: &str) {
    visual.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx)
    });
    visual.simulate_click(gpui::point(gpui::px(300.), gpui::px(300.)), gpui::Modifiers::none());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input(text);
}

fn files_keys(visual: &mut gpui::VisualTestContext, keys: &str) {
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_keystrokes(keys);
}

fn files_writes(disk: &Rc<RefCell<FilesDisk>>) -> Vec<(String, String, Value)> {
    disk.borrow().writes.clone()
}

fn files_sends(disk: &Rc<RefCell<FilesDisk>>) -> Vec<Vec<String>> {
    disk.borrow().sends.iter().filter(|a| a.first().map(String::as_str) == Some("send")).cloned().collect()
}

// The calls that make a file or a folder (not listings, git or anything else).
fn files_creates(disk: &Rc<RefCell<FilesDisk>>) -> Vec<(String, Vec<String>, Value)> {
    disk.borrow()
        .execs
        .iter()
        .filter(|(program, args, _)| {
            (program == "sh" && args.get(1).is_some_and(|script| script.contains("mkdir")))
                || (program == "powershell" && args.last().is_some_and(|script| script.contains("New-Item")))
        })
        .cloned()
        .collect()
}

fn files_note(list: &str) -> String {
    format!("HyperOx: the user edited {list} in the editor. Re-read before changing it.")
}

fn idle_agent() -> Value {
    json!([{"address":"idle1","space":"s1","status":"idle"}])
}

fn describe_files(
    cx: &mut TestAppContext,
    staged: &Staged,
    values: BTreeMap<String, Value>,
    disk: &Rc<RefCell<FilesDisk>>,
    setup: &str,
) -> String {
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(files_module(values, disk.clone()))
        .unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let root = staged.wrapper("mods/files", setup);
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(runtime, root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    tree
}

// A file that is not text goes to the system, never to the editor: a card says what was done.
#[gpui::test]
fn files_panel_hands_a_video_to_the_system_and_a_program_to_its_folder_and_previews_text(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/a.txt", "hello\n"), ("/fixture/project/video.mp4", "\0\0\0 ftyp"), ("/fixture/project/setup.exe", "MZ\0\0")]);
    let opens = |disk: &Rc<RefCell<FilesDisk>>| disk.borrow().opens.clone();

    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('video.mp4', cx);");
    assert_eq!(opens(&disk), [("/fixture/project/video.mp4".to_owned(), Value::Null)], "{tree}");
    assert!(tree.contains("video.mp4") && tree.contains("Opened in its default app"), "{tree}");
    assert!(tree.contains("Open again") && tree.contains("Show in folder"), "{tree}");
    assert!(disk.borrow().reads.is_empty(), "a video is never read as text: {:?}", disk.borrow().reads);

    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('setup.exe', cx);");
    assert!(tree.contains("Shown in its folder") && !tree.contains("Opened in its default app"), "{tree}");

    let before = opens(&disk).len();
    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('a.txt', cx);");
    assert_eq!(opens(&disk).len(), before, "text is previewed, not opened");
    assert!(!tree.contains("Open again") && !tree.contains("Opened in"), "{tree}");
}

#[gpui::test]
fn files_panel_open_again_and_show_in_folder_call_the_host_and_a_remote_file_is_never_opened(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/video.mp4", "\0\0\0 ftyp")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "open video.mp4");
    files_wait(&mut visual, 200);
    assert_eq!(files_state(&mut visual, &disk)["opened"], json!({"full": "/fixture/project/video.mp4", "how": "opened"}));
    files_step(&mut visual, &disk, "click files-show-folder");
    files_step(&mut visual, &disk, "click files-open-again");
    let log = disk.borrow().opens.clone();
    assert_eq!(
        log,
        [
            ("/fixture/project/video.mp4".to_owned(), Value::Null),
            ("/fixture/project/video.mp4".to_owned(), json!({"reveal": true})),
            ("/fixture/project/video.mp4".to_owned(), Value::Null),
        ]
    );
    files_wait(&mut visual, 50);
    assert_eq!(files_state(&mut visual, &disk)["opened"]["how"], json!("opened"), "Open again says what it did");

    // A remote panel: the read-only preview or the error as before, openFile never called.
    let mut remote = files_values(idle_agent());
    remote.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
    let disk = files_disk(&[("/fixture/project/video.mp4", "\0\0\0 ftyp")]);
    let tree = describe_files(cx, &staged, remote, &disk, "this.show('video.mp4', cx);");
    assert!(disk.borrow().opens.is_empty(), "{:?}", disk.borrow().opens);
    assert!(tree.contains("Binary file") && !tree.contains("Open again"), "{tree}");
}

// A local file with a text extension but binary bytes: the same card, with its two buttons.
#[gpui::test]
fn files_panel_offers_the_buttons_for_a_local_binary_file_it_cannot_preview(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/blob.txt", "a\0b")]);
    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('blob.txt', cx);");
    assert!(tree.contains("Binary file") && tree.contains("Open again") && tree.contains("Show in folder"), "{tree}");
    assert!(disk.borrow().opens.is_empty(), "nothing is opened until a button is pressed");
}

#[gpui::test]
fn files_panel_scrolls_to_the_line_of_a_link_once_the_file_is_loaded_and_clamps_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let hundred: String = (1..=100).map(|n| format!("line {n}
")).collect();
    let disk = files_disk(&[("/fixture/project/a.txt", &hundred)]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);

    // No file opened: a line is ignored.
    files_step(&mut visual, &disk, "line 30");
    assert_eq!(files_state(&mut visual, &disk)["cursors"], json!([]));

    // The line is held until the file is loaded, then shown (the view's line numbers are 0-based).
    files_step(&mut visual, &disk, "openline 30 a.txt");
    files_wait(&mut visual, 200);
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["cursors"].clone(), state["pending"].clone()), (json!([29]), Value::Null), "{state}");

    // Past the end: the last line (the file's trailing newline makes line 101 empty).
    files_step(&mut visual, &disk, "line 5000");
    assert_eq!(files_state(&mut visual, &disk)["cursors"], json!([29, 100]));

    // The file already open: a new line shows at once; opening it again without a line moves nothing.
    files_step(&mut visual, &disk, "openline 7 a.txt");
    files_step(&mut visual, &disk, "open a.txt");
    files_wait(&mut visual, 200);
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["cursors"].clone(), state["pending"].clone()), (json!([29, 100, 6]), Value::Null), "{state}");
}

#[gpui::test]
fn files_panel_keeps_opening_files_and_going_back_after_a_line_jump(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let hundred: String = (1..=100).map(|n| format!("line {n}
")).collect();
    let disk = files_disk(&[("/fixture/project/a.txt", &hundred), ("/fixture/project/b.txt", "second
")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "openline 7 a.txt");
    files_wait(&mut visual, 200);
    files_step(&mut visual, &disk, "open b.txt");
    files_wait(&mut visual, 200);
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["file"].clone(), state["value"].clone()), (json!("b.txt"), json!("second
")), "{state}");
    files_step(&mut visual, &disk, "back");
    assert_eq!(files_state(&mut visual, &disk)["file"], Value::Null);
}

#[gpui::test]
fn files_panel_keeps_a_linked_file_and_its_line_when_the_folder_context_settles_after_the_click(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let hundred: String = (1..=100).map(|n| format!("line {n}\n")).collect();
    let disk = files_disk(&[("/fixture/project/a.txt", &hundred)]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "openfile /fixture/project/a.txt");
    files_step(&mut visual, &disk, "line 30");
    files_wait(&mut visual, 200);
    // The context key changes (a fresh profile's first look at the folder): the file stays, at its line.
    files_step(&mut visual, &disk, "rekey");
    files_wait(&mut visual, 300);
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["file"], json!("a.txt"), "{state}");
    assert_eq!(state["cursors"].as_array().and_then(|c| c.last()), Some(&json!(29)), "{state}");
    assert_eq!(state["value"], json!(hundred), "{state}");
    // Going back is the person's own choice and is kept.
    files_step(&mut visual, &disk, "back");
    files_step(&mut visual, &disk, "rekey");
    files_wait(&mut visual, 300);
    assert_eq!(files_state(&mut visual, &disk)["file"], Value::Null);
}

#[gpui::test]
fn files_panel_marks_remote_and_oversized_files_read_only_and_shows_unsaved_state(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = "/fixture/project/notes.txt";

    let mut remote = files_values(idle_agent());
    remote.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
    let disk = files_disk(&[(notes, "hello\n")]);
    let tree = describe_files(cx, &staged, remote, &disk, "this.show('notes.txt', cx);");
    assert!(tree.contains("read-only: remote machine"), "a remote file is a read-only preview: {tree}");
    assert!(disk.borrow().reads.contains(&json!([notes, {"on":"remote"}])), "{:?}", disk.borrow().reads);

    // 400,000 characters is the largest file still edited in place.
    for (size, readonly) in [(400_000, false), (400_001, true)] {
        let disk = files_disk(&[("/fixture/project/big.txt", &"a".repeat(size))]);
        let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('big.txt', cx);");
        assert_eq!(tree.contains("read-only: too large"), readonly, "{size} characters");
        assert!(!tree.contains("This file is no longer available") && !tree.contains("Cannot preview"), "{size} characters");
    }

    // An empty file is still a file: editable, not "no longer available".
    let disk = files_disk(&[(notes, "")]);
    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('notes.txt', cx);");
    assert!(
        !tree.contains("read-only") && !tree.contains("This file is no longer available") && !tree.contains("Loading file"),
        "{tree}"
    );

    let disk = files_disk(&[(notes, "hello\n")]);
    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('notes.txt', cx);");
    assert!(
        tree.contains("notes.txt") && !tree.contains("● ") && !tree.contains("Changed on disk") && !tree.contains("read-only"),
        "{tree}"
    );

    // Edits held back by a conflict come back with the file: marked unsaved, with the bar and the error.
    let disk = files_disk(&[(notes, "theirs\n")]);
    let tree = describe_files(
        cx,
        &staged,
        files_values(idle_agent()),
        &disk,
        "this.drafts.set('/fixture/project/notes.txt', { saved: 'old\\n', draft: 'mine\\n', error: 'Not saved: disk full' }); this.show('notes.txt', cx);",
    );
    for expected in ["● notes.txt", "Changed on disk", "files-reload", "Reload", "files-keep", "Keep mine", "Not saved: disk full"] {
        assert!(tree.contains(expected), "missing {expected}: {tree}");
    }
    assert!(disk.borrow().writes.is_empty(), "showing a file writes nothing");
}

// A read that fails shows its reason, cut to 120 characters (not bytes).
#[gpui::test]
fn files_panel_shows_why_a_file_cannot_be_previewed_capped_at_120_characters(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The reason the panel shows when reading the file fails with `message`.
    let shown = |cx: &mut TestAppContext, message: &str| -> String {
        let disk = files_disk(&[("/fixture/project/notes.txt", "hello\n")]);
        disk.borrow_mut().read_fail = Some(message.to_owned());
        let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('notes.txt', cx);");
        let line = tree
            .lines()
            .find_map(|l| l.split_once("Cannot preview this file: "))
            .unwrap_or_else(|| panic!("no reason shown for {message:?}: {tree}"))
            .1;
        line[..line.rfind('"').unwrap_or_else(|| panic!("{line}"))].to_owned()
    };

    let message = "/etc/notes.txt is outside your home folder and your spaces";
    let short = shown(cx, message);
    assert!(short.ends_with(message), "a short reason shows whole: {short}");
    // What the host puts before the message (the call it rejected), if anything.
    let lead = short.chars().count() - message.chars().count();
    assert!(lead < 120, "{short}");
    let prefix: String = short.chars().take(lead).collect();

    // Exactly 120 characters show whole; the 121st is cut, and so is the rest of a long one.
    let fill = 120 - lead;
    let exact = "a".repeat(fill);
    assert_eq!(shown(cx, &exact), format!("{prefix}{exact}"));
    assert_eq!(shown(cx, &format!("{exact}b")), format!("{prefix}{exact}"));
    assert_eq!(shown(cx, &"x".repeat(500)).chars().count(), 120);
    // Characters, not bytes: a two-byte letter on the boundary stays whole.
    let accents = format!("{}é", "a".repeat(fill - 1));
    assert_eq!(shown(cx, &accents), format!("{prefix}{accents}"));
    assert_eq!(shown(cx, &"é".repeat(fill + 1)), format!("{prefix}{}", "é".repeat(fill)));
    // A character outside the BMP straddling the cap: never shown half, the panel still renders.
    let straddle = shown(cx, &format!("{}😀tail", "a".repeat(fill - 1)));
    assert!(straddle.starts_with(&format!("{prefix}{}", "a".repeat(fill - 1))), "{straddle}");
    assert!(!straddle.contains('😀') && !straddle.contains("tail"), "{straddle}");
    // An empty message still shows the line, with only what the host adds.
    assert_eq!(shown(cx, ""), prefix);
}

// Something in the preview that throws no message at all (null, undefined, an
// empty error or string) reads "unknown error", never "null" or "undefined".
#[gpui::test]
fn files_panel_says_unknown_error_when_a_preview_fails_without_a_message(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for thrown in ["null", "undefined", "new Error('')", "''"] {
        let disk = files_disk(&[("/fixture/project/notes.txt", "hello\n")]);
        // The drafts lookup runs inside the preview's try, after the read.
        let setup = format!(
            "this.drafts = {{ get() {{ throw {thrown}; }}, delete() {{}}, set() {{}} }}; this.show('notes.txt', cx);"
        );
        let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, &setup);
        assert!(tree.contains("Cannot preview this file: unknown error"), "{thrown}: {tree}");
        assert!(!tree.contains("Cannot preview this file: null") && !tree.contains("Cannot preview this file: undefined"), "{thrown}: {tree}");
    }
}

// New File / New Folder / Refresh / Collapse All sit in the header of the tree (not above an open file),
// and drawing the panel never calls the host: the work is in the click handlers.
#[gpui::test]
fn files_panel_header_has_the_four_buttons_and_drawing_calls_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/a.txt", "hello\n")]);
    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.refresh(cx);");
    for icon in ["file-plus.svg", "folder-plus.svg", "refresh-cw.svg", "chevrons-down-up.svg"] {
        assert!(tree.contains(icon), "{icon}: {tree}");
    }
    for id in ["files-new-file", "files-new-folder", "files-refresh", "files-collapse"] {
        assert!(tree.contains(id), "{id}: {tree}");
    }
    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('a.txt', cx);");
    assert!(!tree.contains("file-plus.svg"), "an open file has no tree buttons: {tree}");

    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "newfile");
    let before = (disk.borrow().execs.len(), disk.borrow().sends.len(), disk.borrow().writes.len(), disk.borrow().reads.len());
    for _ in 0..5 {
        visual.update(|window, cx| window.draw(cx).clear(cx));
    }
    let after = (disk.borrow().execs.len(), disk.borrow().sends.len(), disk.borrow().writes.len(), disk.borrow().reads.len());
    assert_eq!(before, after, "drawing makes no host calls");
}

// New File in the root creates `<root>/<name>` (never over an existing file) and opens it like a click.
#[gpui::test]
fn files_panel_new_file_in_the_root_creates_the_path_and_opens_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "newfile");
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["creating"], json!({"kind":"file","dir":"","error":null}), "{state}");
    files_step(&mut visual, &disk, "submit new.txt");
    let creates = files_creates(&disk);
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert_eq!(creates[0].0, "sh");
    assert_eq!(creates[0].1[3..], ["/fixture/project/new.txt", "file"], "{creates:?}");
    assert_eq!(creates[0].2, json!({"on":null}));
    assert!(files_writes(&disk).is_empty(), "the file is made by the shell, empty: {:?}", files_writes(&disk));
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["file"].clone(), state["sel"]["path"].clone()), (Value::Null, json!("new.txt"), json!("new.txt")), "{state}");
}

// New Folder goes into the selected folder (opened first), and New File next to a selected file goes into its parent.
#[gpui::test]
fn files_panel_new_folder_goes_into_the_selected_folder_and_new_file_into_a_files_parent(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    disk.borrow_mut().listing.insert("/fixture/project".into(), vec![('d', "src".into())]);
    disk.borrow_mut().listing.insert("/fixture/project/src".into(), vec![('f', "a.txt".into())]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "select src d");
    files_step(&mut visual, &disk, "newfolder");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"]["dir"].clone(), state["folders"].clone()), (json!("src"), json!(["src"])), "the folder is opened: {state}");
    files_step(&mut visual, &disk, "submit lib");
    let creates = files_creates(&disk);
    assert_eq!(creates[0].1[3..], ["/fixture/project/src/lib", "folder"], "{creates:?}");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["sel"].clone(), state["file"].clone()), (json!({"path":"src/lib","dir":true}), Value::Null), "a folder is selected, not opened: {state}");

    files_step(&mut visual, &disk, "select src/a.txt f");
    files_step(&mut visual, &disk, "newfile");
    assert_eq!(files_state(&mut visual, &disk)["creating"]["dir"], json!("src"));
    files_step(&mut visual, &disk, "submit b.txt");
    assert_eq!(files_creates(&disk)[1].1[3..], ["/fixture/project/src/b.txt", "file"]);

    // Collapse All closes every folder and forgets the selection, so the next one lands in the root.
    files_step(&mut visual, &disk, "collapse");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["folders"].clone(), state["sel"].clone()), (json!([]), Value::Null), "{state}");
}

// A name that cannot be made is refused inline, nothing is run, and the row stays for another try.
#[gpui::test]
fn files_panel_refuses_invalid_and_existing_names_without_creating_anything(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    disk.borrow_mut().listing.insert("/fixture/project".into(), vec![('f', "readme.md".into()), ('d', "src".into())]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "newfile");
    for name in ["", "   ", ".", "..", "a/b.txt", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "tab\tname", "readme.md", "src"] {
        files_step(&mut visual, &disk, &format!("submit {name}"));
        let state = files_state(&mut visual, &disk);
        assert!(state["creating"]["error"].is_string(), "{name:?} is refused: {state}");
        assert!(files_creates(&disk).is_empty(), "{name:?} runs nothing: {:?}", files_creates(&disk));
    }
    let state = files_state(&mut visual, &disk);
    assert!(state["creating"]["error"].as_str().unwrap().contains("already exists"), "{state}");
    // A good name still works after all the refusals.
    files_step(&mut visual, &disk, "submit ok.txt");
    assert_eq!(files_creates(&disk).len(), 1);
}

// Esc drops the row and creates nothing.
#[gpui::test]
fn files_panel_escape_cancels_the_new_name_row(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "newfolder");
    assert_ne!(files_state(&mut visual, &disk)["creating"], Value::Null);
    files_keys(&mut visual, "escape");
    files_wait(&mut visual, 100);
    assert_eq!(files_state(&mut visual, &disk)["creating"], Value::Null, "Esc cancels");
    assert!(files_creates(&disk).is_empty() && files_writes(&disk).is_empty());
}

// A Windows root with spaces goes through PowerShell with the path as one quoted literal; a trailing
// dot or space is refused (on every system); a remote machine's folder is made on that machine.
#[gpui::test]
fn files_panel_creates_in_a_windows_folder_with_spaces_and_on_a_remote_machine(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = "C:/Users/Jo Smith/my project";
    let mut values = files_values(idle_agent());
    values.insert("window".into(), json!({"platform":"windows","titlebar":"none","fullscreen":false,"buttons":false}));
    values.get_mut("spaces").unwrap()[0]["folder"] = json!(root);
    values.get_mut("panes").unwrap()[0]["cwd"] = json!(root);
    values.get_mut("focused").unwrap()["cwd"] = json!(root);
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
    files_step(&mut visual, &disk, "newfile");
    for name in ["dot.", "space "] {
        files_step(&mut visual, &disk, &format!("submit {name}"));
        assert!(files_state(&mut visual, &disk)["creating"]["error"].as_str().unwrap().contains("space or dot"), "{name:?}");
    }
    assert!(files_creates(&disk).is_empty());
    files_step(&mut visual, &disk, "submit new file.txt");
    let creates = files_creates(&disk);
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert_eq!(creates[0].0, "powershell");
    let script = creates[0].1.last().unwrap();
    assert!(script.contains("-ItemType File") && script.ends_with(&format!("'{root}/new file.txt'")), "{script}");
    assert!(script.contains("-LiteralPath"), "the path is literal, not a wildcard: {script}");

    // The remote space (Linux window): the folder is made through the core on that machine.
    let mut remote = files_values(idle_agent());
    remote.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, remote, &disk);
    files_step(&mut visual, &disk, "newfolder");
    files_step(&mut visual, &disk, "submit dot.");
    assert!(files_creates(&disk).is_empty(), "a trailing dot is refused even in a Linux window: the machine may be Windows");
    files_step(&mut visual, &disk, "submit dir.d");
    let creates = files_creates(&disk);
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert_eq!((creates[0].1[3..].to_vec(), creates[0].2.clone()), (vec!["/fixture/project/dir.d".to_owned(), "folder".to_owned()], json!({"on":"remote"})));
}

// The one script every POSIX create runs; the name only ever arrives as "$1".
const FILES_CREATE_SH: &str = r#"if [ "$2" = folder ]; then mkdir "$1"; else set -C; : > "$1"; fi"#;

// The PowerShell `-Command` that makes the folder `full`: one single-quoted literal, every quote ('‘’‚‛) doubled.
fn files_create_ps_folder(full: &str) -> String {
    let quoted: String = full
        .chars()
        .flat_map(|c| if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') { vec![c, c] } else { vec![c] })
        .collect();
    format!("& {{ param($p) New-Item -ItemType Directory -LiteralPath $p -ErrorAction Stop | Out-Null }} '{quoted}'")
}

// Values for a space (and its pane) in `root`, in a Windows window when `windows`.
fn files_values_in(root: &str, windows: bool) -> BTreeMap<String, Value> {
    let mut values = files_values(idle_agent());
    if windows {
        values.insert("window".into(), json!({"platform":"windows","titlebar":"none","fullscreen":false,"buttons":false}));
    }
    values.get_mut("spaces").unwrap()[0]["folder"] = json!(root);
    values.get_mut("panes").unwrap()[0]["cwd"] = json!(root);
    values.get_mut("focused").unwrap()["cwd"] = json!(root);
    values
}

// New Folder in the root (Collapse All first forgets the last selection), named `name`.
fn files_new_root_folder(visual: &mut gpui::VisualTestContext, disk: &Rc<RefCell<FilesDisk>>, name: &str) {
    files_step(visual, disk, "collapse");
    files_step(visual, disk, "newfolder");
    files_step(visual, disk, &format!("submit {name}"));
}

// Shell syntax in a name reaches `sh` only as "$1" after the folder (so never as an option), in a folder
// whose own path has a quote, spaces, `$` and a backtick: the script is the same text for every name.
#[gpui::test]
fn files_panel_passes_any_name_to_sh_as_one_argument_never_inside_the_script(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = "/home/o'neil/my $HOME `id` dir";
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values_in(root, false), &disk);
    let long = "x".repeat(300);
    let names = [
        "$(rm -rf x)",
        "`rm -rf x`",
        "a; rm -rf x",
        "a && b",
        "it's",
        "''",
        "'; rm -rf x; '",
        "$1",
        "${IFS}x",
        "@(1,2)",
        "-rf",
        "--help",
        "~x",
        long.as_str(),
    ];
    for (i, name) in names.iter().enumerate() {
        files_new_root_folder(&mut visual, &disk, name);
        let creates = files_creates(&disk);
        assert_eq!(creates.len(), i + 1, "{name:?} runs once: {creates:?}");
        let (program, args, options) = creates.last().unwrap().clone();
        let full = format!("{root}/{name}");
        assert_eq!(
            (program.as_str(), args.clone(), options),
            ("sh", vec!["-c".to_owned(), FILES_CREATE_SH.to_owned(), "files".to_owned(), full, "folder".to_owned()], json!({"on":null})),
            "{name:?}"
        );
        assert!(args[3].starts_with(&format!("{root}/")), "the folder leads, so a leading - is never an option: {args:?}");
    }
    // A newline, a colon (`$env:PATH`), a double quote or a climb out of the folder is refused before anything runs.
    files_step(&mut visual, &disk, "newfolder");
    for name in ["a\nb", "$env:PATH", "\"$1\"", "../escape", "x/../../etc", "\u{202e}gpj.exe", "zero\u{200b}width", "CON"] {
        files_step(&mut visual, &disk, &format!("submit {name}"));
        assert!(files_state(&mut visual, &disk)["creating"]["error"].is_string(), "{name:?} is refused");
    }
    assert_eq!(files_creates(&disk).len(), names.len(), "a refused name runs nothing");
}

// On Windows every name reaches PowerShell inside one single-quoted literal with its quotes doubled (the
// typographic ones too, which PowerShell also reads as quotes), in a folder whose path has ', $, & and spaces.
#[gpui::test]
fn files_panel_quotes_any_name_as_one_powershell_literal_on_windows(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = "C:/Users/O'Neil/$5 & co \u{2018}x\u{2019}/proj";
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values_in(root, true), &disk);
    let long = "y".repeat(260);
    let names = [
        "it's",
        "''",
        "a'; Remove-Item -Recurse x; '",
        "\u{2018}a\u{2019}\u{201a}b\u{201b}",
        "\u{2019}; calc; \u{2018}",
        "$(Remove-Item -Recurse x)",
        "`whoami`",
        "a; calc",
        "a && b",
        "@(1,2)",
        "$HOME",
        "-Force",
        long.as_str(),
    ];
    for (i, name) in names.iter().enumerate() {
        files_new_root_folder(&mut visual, &disk, name);
        let creates = files_creates(&disk);
        assert_eq!(creates.len(), i + 1, "{name:?} runs once: {creates:?}");
        let (program, args, options) = creates.last().unwrap().clone();
        let full = format!("{root}/{name}");
        assert_eq!(
            (program.as_str(), args, options),
            ("powershell", vec!["-NoProfile".to_owned(), "-Command".to_owned(), files_create_ps_folder(&full)], json!({"on":null})),
            "{name:?}"
        );
    }
}

// Names must be portable (the folder may be on another machine than the window's system): Windows device
// names are refused everywhere, in a Linux window as in a Windows one, and nothing runs.
#[gpui::test]
fn files_panel_refuses_windows_device_names_everywhere(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for values in [files_values(idle_agent()), files_values_in("C:/proj", true)] {
        let disk = files_disk(&[]);
        let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
        files_step(&mut visual, &disk, "newfile");
        for name in ["CON", "con", "PRN", "AUX", "NUL", "COM1", "COM9", "LPT1", "LPT9", "aux.txt", "Nul.tar.gz", "com1.log"] {
            files_step(&mut visual, &disk, &format!("submit {name}"));
            let state = files_state(&mut visual, &disk);
            assert!(state["creating"]["error"].as_str().unwrap().contains("reserved on Windows"), "{name:?} is refused: {state}");
            assert!(files_creates(&disk).is_empty(), "{name:?} runs nothing: {:?}", files_creates(&disk));
        }
        // Names that only start like a device are fine.
        for name in ["console", "com10", "lpt0", "nul_x", "auxiliary.txt"] {
            files_step(&mut visual, &disk, &format!("submit {name}"));
            assert!(files_state(&mut visual, &disk)["creating"].is_null(), "{name:?} is allowed");
            files_step(&mut visual, &disk, "newfile");
        }
        assert_eq!(files_creates(&disk).len(), 5);
    }
}

// Bidi overrides and isolates, zero-width characters, DEL and C1 controls disguise a name: refused everywhere.
#[gpui::test]
fn files_panel_refuses_invisible_and_text_direction_characters(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for values in [files_values(idle_agent()), files_values_in("C:/proj", true)] {
        let disk = files_disk(&[]);
        let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
        files_step(&mut visual, &disk, "newfile");
        for name in ["\u{202e}gpj.exe", "a\u{2066}b", "a\u{2069}b", "zero\u{200b}width", "a\u{200d}b", "a\u{2060}b", "a\u{feff}", "del\u{7f}", "c1\u{85}x"] {
            files_step(&mut visual, &disk, &format!("submit {name}"));
            let state = files_state(&mut visual, &disk);
            assert!(state["creating"]["error"].as_str().unwrap().contains("invisible"), "{name:?} is refused: {state}");
        }
        assert!(files_creates(&disk).is_empty());
    }
}

// Enter pressed twice before the first create answers makes one file, once.
#[gpui::test]
fn files_panel_double_enter_creates_only_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "newfile");
    // Both run in the same poll tick, before the first exec has answered.
    disk.borrow_mut().commands.extend(["submit once.txt".to_owned(), "submit once.txt".to_owned()]);
    files_wait(&mut visual, 50);
    files_wait(&mut visual, 50);
    let creates = files_creates(&disk);
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert_eq!(creates[0].1[3], "/fixture/project/once.txt");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["file"].clone()), (Value::Null, json!("once.txt")), "{state}");
}

// A create that fails (denied, taken by a race, an empty stderr, a rejected call) shows why in the row,
// which stays open; nothing is selected or opened. A later good try still works.
#[gpui::test]
fn files_panel_shows_a_failed_create_in_the_row_and_keeps_it_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    let denied = "sh: 1: cannot create /fixture/project/new.txt: Permission denied";
    let raced = "sh: 1: cannot create /fixture/project/new.txt: File exists";
    disk.borrow_mut().create_results.extend([Ok((2, denied.to_owned())), Ok((2, raced.to_owned())), Ok((1, String::new())), Err("connection lost".to_owned())]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "newfile");
    for (i, shown) in [denied, raced, "Cannot create this", "connection lost"].iter().enumerate() {
        files_step(&mut visual, &disk, "submit new.txt");
        assert_eq!(files_creates(&disk).len(), i + 1);
        let state = files_state(&mut visual, &disk);
        let error = state["creating"]["error"].as_str().unwrap_or_else(|| panic!("the row stays with a reason: {state}"));
        assert!(error.ends_with(*shown), "{shown:?}: {state}");
        assert_eq!((state["creating"]["kind"].clone(), state["creating"]["dir"].clone()), (json!("file"), json!("")), "{state}");
        assert_eq!((state["file"].clone(), state["sel"].clone(), state["error"].clone()), (Value::Null, Value::Null, Value::Null), "nothing opened or selected: {state}");
    }
    files_step(&mut visual, &disk, "submit new.txt");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["file"].clone()), (Value::Null, json!("new.txt")), "{state}");
    assert_eq!(files_creates(&disk).len(), 5);
}

// A new file is text, whatever its name: it opens in the editor, never handed to the system.
#[gpui::test]
fn files_panel_opens_a_new_env_file_in_the_editor(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/superbase.env", "")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "newfile");
    files_step(&mut visual, &disk, "submit superbase.env");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["file"].clone(), state["opened"].clone(), state["editable"].clone()), (json!("superbase.env"), Value::Null, json!(true)), "{state}");
    assert!(disk.borrow().opens.is_empty(), "no system open: {:?}", disk.borrow().opens);
}

// Windows: a create whose folder listing does not show the new name says so and does not open the editor.
#[gpui::test]
fn files_panel_reports_a_windows_create_that_the_listing_does_not_show(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    disk.borrow_mut().lose_creates = true;
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values_in("C:/proj", true), &disk);
    files_step(&mut visual, &disk, "newfile");
    files_step(&mut visual, &disk, "submit superbase.env");
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["creating"]["error"], json!("HyperOx could not create superbase.env in C:/proj"), "{state}");
    assert_eq!((state["file"].clone(), state["sel"].clone()), (Value::Null, Value::Null), "{state}");
    assert!(disk.borrow().opens.is_empty());
    disk.borrow_mut().listing.insert("C:/proj".into(), vec![('f', "Superbase.env".into())]);
    files_step(&mut visual, &disk, "submit superbase.env");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["file"].clone()), (Value::Null, json!("superbase.env")), "{state}");
}

// A new file opens in the editor whatever its extension (a picture, `.env.local`, `.envrc`): it is empty and
// made here. The same file clicked later is decided by its extension again, so a picture goes to the system.
#[gpui::test]
fn files_panel_opens_any_new_file_in_the_editor_but_a_later_click_on_a_picture_goes_to_the_system(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let names = ["new.png", ".env.local", "a.env.example", "x.envrc", "UPPER.ENV"];
    let seeded: Vec<(String, &str)> = names.iter().map(|n| (format!("/fixture/project/{n}"), "")).collect();
    let disk = files_disk(&seeded.iter().map(|(p, t)| (p.as_str(), *t)).collect::<Vec<_>>());
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    for (i, name) in names.iter().enumerate() {
        files_step(&mut visual, &disk, "collapse");
        files_step(&mut visual, &disk, "newfile");
        files_step(&mut visual, &disk, &format!("submit {name}"));
        assert_eq!(files_creates(&disk).len(), i + 1, "{name}");
        let state = files_state(&mut visual, &disk);
        assert_eq!(
            (state["creating"].clone(), state["file"].clone(), state["opened"].clone(), state["editable"].clone()),
            (Value::Null, json!(name), Value::Null, json!(true)),
            "{name} opens in the editor: {state}"
        );
        assert!(disk.borrow().opens.is_empty(), "{name}: no system open: {:?}", disk.borrow().opens);
    }
    // A later click on the picture: the system opens it, the editor does not.
    files_step(&mut visual, &disk, "open new.png");
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["opened"], json!({"full":"/fixture/project/new.png","how":"opened"}), "{state}");
    assert_eq!(disk.borrow().opens.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), ["/fixture/project/new.png"]);
    // A later click on UPPER.ENV is still text.
    files_step(&mut visual, &disk, "open UPPER.ENV");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["opened"].clone(), state["editable"].clone()), (Value::Null, json!(true)), "{state}");
    assert_eq!(disk.borrow().opens.len(), 1);
}

// A click reads `.env` files as text: by the last extension (`.ENV` in capitals) or a name starting `.env`
// (`.env.local`, `.envrc`). `a.env.example` and `x.envrc` end in another extension and go to the system.
#[gpui::test]
fn files_panel_reads_env_names_by_their_last_extension_only(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[
        ("/fixture/project/UPPER.ENV", "A=1\n"),
        ("/fixture/project/Mixed.Env", "A=1\n"),
        ("/fixture/project/.env", "A=1\n"),
        ("/fixture/project/.env.local", "A=1\n"),
        ("/fixture/project/.envrc", "A=1\n"),
        ("/fixture/project/a.env.example", "A=1\n"),
        ("/fixture/project/x.envrc", "A=1\n"),
    ]);
    let opens = |disk: &Rc<RefCell<FilesDisk>>| disk.borrow().opens.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>();
    for name in ["UPPER.ENV", "Mixed.Env", ".env", ".env.local", ".envrc"] {
        let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, &format!("this.show({}, cx);", serde_json::to_string(name).unwrap()));
        assert!(opens(&disk).is_empty(), "{name} is read, not handed over: {tree}");
        assert!(!tree.contains("Opened in its default app"), "{name}: {tree}");
    }
    for name in ["a.env.example", "x.envrc"] {
        let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, &format!("this.show({}, cx);", serde_json::to_string(name).unwrap()));
        assert_eq!(opens(&disk).last(), Some(&format!("/fixture/project/{name}")), "{name}: {tree}");
        assert!(tree.contains("Opened in its default app"), "{name}: {tree}");
    }
}

// Windows: the listing check ignores case (NTFS does), and a create inside a subfolder is checked against that
// subfolder's listing and names it in the error.
#[gpui::test]
fn files_panel_windows_create_check_ignores_case_and_checks_the_subfolder(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("C:/proj/Foo.env", ""), ("C:/proj/src/x.env", "")]);
    disk.borrow_mut().lose_creates = true;
    disk.borrow_mut().listing.insert("C:/proj".into(), vec![('d', "src".into())]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values_in("C:/proj", true), &disk);
    // Listed after the panel loaded, so the name is not refused as taken before the create runs.
    disk.borrow_mut().listing.insert("C:/proj".into(), vec![('d', "src".into()), ('f', "foo.env".into())]);
    files_step(&mut visual, &disk, "newfile");
    files_step(&mut visual, &disk, "submit Foo.env");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["file"].clone(), state["editable"].clone()), (Value::Null, json!("Foo.env"), json!(true)), "{state}");

    files_step(&mut visual, &disk, "select src d");
    files_step(&mut visual, &disk, "newfile");
    files_step(&mut visual, &disk, "submit x.env");
    let creates = files_creates(&disk);
    assert!(creates.last().unwrap().1.last().unwrap().ends_with("'C:/proj/src/x.env'"), "{creates:?}");
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["creating"]["error"], json!("HyperOx could not create x.env in C:/proj/src"), "{state}");
    assert_eq!(state["creating"]["dir"], json!("src"), "{state}");
    assert_eq!((state["file"].clone(), state["sel"].clone()), (json!("Foo.env"), json!({"path":"src","dir":true})), "x.env is not opened; the last file stays; the folder stays selected: {state}");
    assert!(disk.borrow().opens.is_empty());
    disk.borrow_mut().listing.insert("C:/proj/src".into(), vec![('f', "X.ENV".into())]);
    files_step(&mut visual, &disk, "submit x.env");
    let state = files_state(&mut visual, &disk);
    assert_eq!(
        (state["creating"].clone(), state["file"].clone(), state["sel"].clone()),
        (Value::Null, json!("src/x.env"), json!({"path":"src/x.env","dir":false})),
        "{state}"
    );
}

// Windows: a listing of exactly 500 names is whole, so a missing name is an error; one of 501 is cut
// (`limited`), so a name it does not show is not called a failed create.
#[gpui::test]
fn files_panel_windows_create_check_trusts_only_a_whole_listing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("C:/proj/new.env", "")]);
    disk.borrow_mut().lose_creates = true;
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values_in("C:/proj", true), &disk);
    let many = |n: usize| (0..n).map(|i| ('f', format!("f{i:04}.txt"))).collect::<Vec<_>>();
    disk.borrow_mut().listing.insert("C:/proj".into(), many(500));
    files_step(&mut visual, &disk, "newfile");
    files_step(&mut visual, &disk, "submit new.env");
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["creating"]["error"], json!("HyperOx could not create new.env in C:/proj"), "500 is not cut: {state}");
    assert_eq!(state["file"], Value::Null, "{state}");
    disk.borrow_mut().listing.insert("C:/proj".into(), many(501));
    files_step(&mut visual, &disk, "submit new.env");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["file"].clone()), (Value::Null, json!("new.env")), "a cut listing proves nothing: {state}");
    assert_eq!(files_creates(&disk).len(), 2);
}

// A remote machine from a Windows window: no listing check (its listing never shows the name here), the new
// file opens read-only, and a picture made there is never handed to this machine's system.
#[gpui::test]
fn files_panel_remote_create_from_a_windows_window_opens_without_the_listing_check(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = files_values_in("/fixture/project", true);
    values.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
    let disk = files_disk(&[("/fixture/project/r.env", ""), ("/fixture/project/r.png", "")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
    for (i, name) in ["r.env", "r.png"].iter().enumerate() {
        files_step(&mut visual, &disk, "collapse");
        files_step(&mut visual, &disk, "newfile");
        files_step(&mut visual, &disk, &format!("submit {name}"));
        let creates = files_creates(&disk);
        assert_eq!(creates.len(), i + 1, "{creates:?}");
        assert_eq!((creates[i].0.as_str(), creates[i].2.clone()), ("sh", json!({"on":"remote"})), "{creates:?}");
        let state = files_state(&mut visual, &disk);
        assert_eq!(
            (state["creating"].clone(), state["file"].clone(), state["opened"].clone(), state["hint"].clone()),
            (Value::Null, json!(name), Value::Null, json!("read-only: remote machine")),
            "{name}: {state}"
        );
    }
    assert!(disk.borrow().opens.is_empty(), "{:?}", disk.borrow().opens);
}

// A remote machine gets `sh` there even from a Windows window; one with no `sh` (a Windows machine) gets
// the PowerShell create on that machine instead. Any other failure is shown, with no second try.
#[gpui::test]
fn files_panel_falls_back_to_powershell_on_a_remote_machine_without_sh(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let remote = |windows: bool| {
        let mut values = files_values_in("/fixture/project", windows);
        values.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
        values
    };
    let disk = files_disk(&[]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, remote(true), &disk);
    files_new_root_folder(&mut visual, &disk, "a");
    let creates = files_creates(&disk);
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert_eq!((creates[0].0.as_str(), creates[0].1[3].as_str(), creates[0].2.clone()), ("sh", "/fixture/project/a", json!({"on":"remote"})));

    let disk = files_disk(&[]);
    disk.borrow_mut().create_results.extend([Err("cannot start sh: program not found".to_owned()), Ok((0, String::new())), Err("connection refused".to_owned())]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, remote(false), &disk);
    files_new_root_folder(&mut visual, &disk, "it's $x");
    let creates = files_creates(&disk);
    assert_eq!(creates.len(), 2, "sh, then PowerShell: {creates:?}");
    assert_eq!((creates[0].0.as_str(), creates[0].2.clone()), ("sh", json!({"on":"remote"})));
    assert_eq!(
        (creates[1].0.as_str(), creates[1].1.clone(), creates[1].2.clone()),
        ("powershell", vec!["-NoProfile".to_owned(), "-Command".to_owned(), files_create_ps_folder("/fixture/project/it's $x")], json!({"on":"remote"}))
    );
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["sel"].clone()), (Value::Null, json!({"path":"it's $x","dir":true})), "{state}");

    files_new_root_folder(&mut visual, &disk, "b");
    let creates = files_creates(&disk);
    assert_eq!((creates.len(), creates[2].0.as_str()), (3, "sh"), "no PowerShell try for another failure: {creates:?}");
    let state = files_state(&mut visual, &disk);
    assert!(state["creating"]["error"].as_str().is_some_and(|e| e.ends_with("connection refused")), "{state}");
}

// Collapse All with nothing open (and before anything loads) is a no-op that keeps the panel usable and drops
// an open name row; Refresh with the row open keeps it, in its folder, and the name still goes there.
#[gpui::test]
fn files_panel_collapse_with_nothing_open_and_refresh_with_the_row_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    disk.borrow_mut().listing.insert("/fixture/project".into(), vec![('d', "src".into())]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "collapse");
    files_step(&mut visual, &disk, "collapse");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["folders"].clone(), state["sel"].clone(), state["creating"].clone()), (json!([]), Value::Null, Value::Null), "{state}");
    files_step(&mut visual, &disk, "newfile");
    files_step(&mut visual, &disk, "collapse");
    assert_eq!(files_state(&mut visual, &disk)["creating"], Value::Null, "Collapse All drops the row");

    files_step(&mut visual, &disk, "select src d");
    files_step(&mut visual, &disk, "newfile");
    files_step(&mut visual, &disk, "refresh");
    files_wait(&mut visual, 50);
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["creating"].clone(), state["folders"].clone()), (json!({"kind":"file","dir":"src","error":null}), json!(["src"])), "{state}");
    assert!(files_creates(&disk).is_empty(), "Refresh creates nothing");
    files_step(&mut visual, &disk, "submit kept.txt");
    let creates = files_creates(&disk);
    assert_eq!((creates.len(), creates[0].1[3].as_str()), (1, "/fixture/project/src/kept.txt"), "{creates:?}");
}

#[gpui::test]
fn files_panel_auto_saves_once_a_second_after_the_last_change(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = "/fixture/project/notes.txt";
    let disk = files_disk(&[(notes, "one\ntwo\n")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(json!([])), &disk);
    files_step(&mut visual, &disk, "open notes.txt");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["editable"].clone(), state["dirty"].clone(), state["hint"].clone()), (json!(true), json!(false), Value::Null), "{state}");

    files_type(&mut visual, "q");
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["dirty"], json!(true), "an edit marks the file unsaved: {state}");
    files_wait(&mut visual, 550);
    files_type(&mut visual, "z");
    // 1,550 ms after the first change, 950 ms after the second.
    files_wait(&mut visual, 950);
    assert!(files_writes(&disk).is_empty(), "a change within the second restarts the wait: {:?}", files_writes(&disk));
    files_wait(&mut visual, 100);
    let writes = files_writes(&disk);
    assert_eq!(writes.len(), 1, "two changes, one write: {writes:?}");
    assert_eq!(writes[0].0, notes);
    assert_eq!(writes[0].1.replace(['q', 'z'], ""), "one\ntwo\n", "{writes:?}");
    assert_eq!(writes[0].2, json!("one\ntwo\n"), "written over what was read");
    assert_eq!(files_state(&mut visual, &disk)["dirty"], json!(false));
    files_wait(&mut visual, 2000);
    assert_eq!(files_writes(&disk).len(), 1, "a saved buffer is not written again");
}

#[gpui::test]
fn files_panel_saves_at_once_on_ctrl_s_switch_back_blur_and_close(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (a, b) = ("/fixture/project/a.txt", "/fixture/project/b.txt");
    let disk = files_disk(&[(a, "alpha\n"), (b, "beta\n")]);
    let (mut visual, runtime, root) = mount_files(cx, &staged, files_values(json!([])), &disk);
    files_step(&mut visual, &disk, "open a.txt");

    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-shift-s");
    assert!(files_writes(&disk).is_empty(), "ctrl-shift-s is not save");
    files_keys(&mut visual, "ctrl-s");
    assert_eq!(files_writes(&disk).len(), 1, "ctrl-s saves before the second is up");

    files_type(&mut visual, "z");
    files_step(&mut visual, &disk, "open b.txt");
    let writes = files_writes(&disk);
    assert_eq!(writes.len(), 2, "switching files saves the one left: {writes:?}");
    assert_eq!(writes[1].0, a);
    assert_eq!(writes[1].1.replace(['q', 'z'], ""), "alpha\n");

    files_type(&mut visual, "q");
    files_step(&mut visual, &disk, "back");
    let writes = files_writes(&disk);
    assert_eq!(writes.len(), 3, "back saves: {writes:?}");
    assert_eq!(writes[2].0, b);

    files_step(&mut visual, &disk, "open b.txt");
    files_type(&mut visual, "z");
    visual.update(|window, cx| {
        window.blur(cx);
        window.draw(cx).clear(cx)
    });
    visual.run_until_parked();
    let writes = files_writes(&disk);
    assert_eq!(writes.len(), 4, "leaving the editor saves: {writes:?}");
    assert_eq!(writes[3].1.replace(['q', 'z'], ""), "beta\n");

    files_type(&mut visual, "k");
    visual.update(|window, cx| runtime.close(&root, Instant::now() + std::time::Duration::from_secs(5), window, cx).detach());
    visual.run_until_parked();
    files_wait(&mut visual, 20);
    let writes = files_writes(&disk);
    assert_eq!(writes.len(), 5, "closing saves what is pending: {writes:?}");
    assert!(writes[4].1.contains('k') && writes[4].1.replace(['q', 'z', 'k'], "") == "beta\n", "{writes:?}");
}

#[gpui::test]
fn files_panel_writes_back_the_line_endings_it_read(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let cases = [("crlf.txt", "one\r\ntwo\r\n"), ("lf.txt", "one\ntwo\n"), ("mixed.txt", "one\r\ntwo\nthree"), ("empty.txt", "")];
    let files: Vec<(String, &str)> = cases.iter().map(|(n, t)| (format!("/fixture/project/{n}"), *t)).collect();
    let disk = files_disk(&files.iter().map(|(p, t)| (p.as_str(), *t)).collect::<Vec<_>>());
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(json!([])), &disk);
    for (i, (name, original)) in cases.iter().enumerate() {
        files_step(&mut visual, &disk, &format!("open {name}"));
        files_type(&mut visual, "q");
        files_keys(&mut visual, "ctrl-s");
        let writes = files_writes(&disk);
        assert_eq!(writes.len(), i + 1, "{name}: {writes:?}");
        let (path, text, expected) = &writes[i];
        assert_eq!(path, &format!("/fixture/project/{name}"));
        assert_eq!(text.replace('q', ""), *original, "{name}: the line endings and the final newline are kept");
        // An existing empty file is written over "", never created over null.
        assert_eq!(expected, &json!(original), "{name}");
    }
    let crlf = &files_writes(&disk)[0].1;
    assert_eq!(crlf.matches("\r\n").count(), crlf.matches('\n').count(), "no bare LF in a CRLF file: {crlf:?}");
}

#[gpui::test]
fn files_panel_follows_the_disk_until_edited_then_asks(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = "/fixture/project/notes.txt";
    let disk = files_disk(&[(notes, "v1\n")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "open notes.txt");

    disk.borrow_mut().files.insert(notes.into(), "v2\n".into());
    files_step(&mut visual, &disk, "refresh");
    let state = files_state(&mut visual, &disk);
    assert_eq!(
        (state["value"].clone(), state["dirty"].clone(), state["conflict"].clone()),
        (json!("v2\n"), json!(false), json!(false)),
        "an unedited file reloads silently: {state}"
    );

    files_type(&mut visual, "q");
    disk.borrow_mut().files.insert(notes.into(), "v3\n".into());
    files_step(&mut visual, &disk, "refresh");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["dirty"].clone(), state["conflict"].clone()), (json!(true), json!(true)), "{state}");
    assert!(state["value"].as_str().unwrap().contains('q'), "the edits stay: {state}");
    files_wait(&mut visual, 2000);
    assert!(files_writes(&disk).is_empty(), "a conflict pauses auto-save: {:?}", files_writes(&disk));

    files_step(&mut visual, &disk, "reload");
    files_wait(&mut visual, 50);
    let state = files_state(&mut visual, &disk);
    assert_eq!(
        (state["value"].clone(), state["dirty"].clone(), state["conflict"].clone()),
        (json!("v3\n"), json!(false), json!(false)),
        "reload takes the disk text: {state}"
    );
    assert!(files_writes(&disk).is_empty() && files_sends(&disk).is_empty());
}

#[gpui::test]
fn files_panel_stale_write_asks_and_keep_mine_overwrites(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = "/fixture/project/notes.txt";
    let disk = files_disk(&[(notes, "v1\n")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "open notes.txt");

    files_type(&mut visual, "q");
    disk.borrow_mut().files.insert(notes.into(), "theirs\n".into());
    files_keys(&mut visual, "ctrl-s");
    let state = files_state(&mut visual, &disk);
    assert_eq!(
        (state["dirty"].clone(), state["conflict"].clone(), state["error"].clone()),
        (json!(true), json!(true), Value::Null),
        "{state}"
    );
    assert_eq!(disk.borrow().files[notes], "theirs\n", "the other writer's text is not overwritten");
    assert!(files_sends(&disk).is_empty(), "a conflicted save tells no agent");
    files_type(&mut visual, "z");
    files_wait(&mut visual, 2000);
    assert_eq!(files_writes(&disk).len(), 1, "no auto-save while the conflict is open: {:?}", files_writes(&disk));

    files_step(&mut visual, &disk, "keep");
    let writes = files_writes(&disk);
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert_eq!(writes[1].2, json!("theirs\n"), "keep mine writes over the changed disk text");
    assert_eq!(disk.borrow().files[notes].replace(['q', 'z'], ""), "v1\n");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["dirty"].clone(), state["conflict"].clone()), (json!(false), json!(false)), "{state}");
    assert_eq!(files_sends(&disk).len(), 1, "the kept save is announced: {:?}", files_sends(&disk));
}

#[gpui::test]
fn files_panel_keeps_edits_when_a_write_fails(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = "/fixture/project/notes.txt";
    let disk = files_disk(&[(notes, "v1\n")]);
    disk.borrow_mut().fail = Some("disk full".into());
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "open notes.txt");

    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-s");
    let state = files_state(&mut visual, &disk);
    let error = state["error"].as_str().unwrap_or_default();
    assert!(error.starts_with("Not saved: ") && error.contains("disk full"), "{state}");
    assert_eq!((state["dirty"].clone(), state["conflict"].clone()), (json!(true), json!(false)), "{state}");
    assert!(state["value"].as_str().unwrap().contains('q'), "the edits stay in the buffer: {state}");
    assert_eq!(disk.borrow().files[notes], "v1\n");
    assert!(files_sends(&disk).is_empty(), "a failed save tells no agent: {:?}", files_sends(&disk));

    disk.borrow_mut().fail = None;
    files_keys(&mut visual, "ctrl-s");
    let state = files_state(&mut visual, &disk);
    assert_eq!((state["dirty"].clone(), state["error"].clone()), (json!(false), Value::Null), "{state}");
    assert_eq!(disk.borrow().files[notes].replace('q', ""), "v1\n");
    assert_eq!(files_sends(&disk).len(), 1);
}

#[gpui::test]
fn files_panel_leaves_remote_files_unwritten(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = "/fixture/project/notes.txt";
    let disk = files_disk(&[(notes, "remote text\n")]);
    let mut values = files_values(idle_agent());
    values.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
    files_step(&mut visual, &disk, "open notes.txt");
    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-s");
    let state = files_state(&mut visual, &disk);
    assert_eq!(
        (state["editable"].clone(), state["hint"].clone(), state["value"].clone()),
        (json!(false), json!("read-only: remote machine"), json!("remote text\n")),
        "{state}"
    );
    files_step(&mut visual, &disk, "back");
    files_wait(&mut visual, 2000);
    assert!(files_writes(&disk).is_empty() && files_sends(&disk).is_empty(), "{:?}", files_writes(&disk));
    assert!(disk.borrow().reads.iter().all(|r| r[1] == json!({"on":"remote"})), "{:?}", disk.borrow().reads);
}

#[gpui::test]
fn files_panel_tells_idle_agents_in_the_space_once_per_burst(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/notes.txt", "v1\n")]);
    let agents = json!([
        {"address":"idle1","space":"s1","status":"idle"},
        {"address":"done1","space":"s1","status":"done"},
        {"address":"busy","space":"s1","status":"working"},
        {"address":"asking","space":"s1","status":"blocked"},
        {"address":"elsewhere","space":"s2","status":"idle"}
    ]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(agents), &disk);
    files_step(&mut visual, &disk, "open notes.txt");
    for key in ["q", "z", "k"] {
        files_type(&mut visual, key);
        files_keys(&mut visual, "ctrl-s");
    }
    assert_eq!(files_writes(&disk).len(), 3);
    let mut sends = files_sends(&disk);
    sends.sort();
    let note = files_note("notes.txt");
    assert_eq!(
        sends,
        vec![
            vec!["send".to_string(), "done1".into(), note.clone(), "--if".into(), "idle".into()],
            vec!["send".to_string(), "idle1".into(), note, "--if".into(), "idle".into()],
        ],
        "three saves within the burst: one note per idle agent of the space"
    );
}

#[gpui::test]
fn files_panel_lists_five_files_then_the_rest_and_retries_until_heard(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let files: Vec<String> = (1..=7).map(|i| format!("/fixture/project/f{i}.txt")).collect();
    let disk = files_disk(&files.iter().map(|p| (p.as_str(), "data\n")).collect::<Vec<_>>());
    disk.borrow_mut().send_code = 1;
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    for i in 1..=7 {
        files_step(&mut visual, &disk, &format!("open f{i}.txt"));
        files_type(&mut visual, "q");
    }
    assert_eq!(files_writes(&disk).len(), 6, "each switch saved the file left");
    let failed = files_sends(&disk);
    assert_eq!(failed.len(), 6, "an unheard note is offered again with the next save: {failed:?}");
    assert_eq!(failed[1][2], files_note("f1.txt, f2.txt"));

    disk.borrow_mut().send_code = 0;
    files_step(&mut visual, &disk, "back");
    let sends = files_sends(&disk);
    assert_eq!(files_writes(&disk).len(), 7);
    assert_eq!(sends.len(), 7, "{sends:?}");
    assert_eq!(sends[6][2], files_note("f1.txt, f2.txt, f3.txt, f4.txt, f5.txt and 2 more"));

    files_step(&mut visual, &disk, "refresh");
    assert_eq!(files_sends(&disk).len(), 7, "a heard note is not repeated");
}

#[gpui::test]
fn files_panel_keeps_windows_paths_with_spaces_unchanged(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let folder = r"C:\Users\Me\My Project";
    let full = format!("{folder}/notes file.txt");
    let disk = files_disk(&[(full.as_str(), "v1\r\n")]);
    let mut values = files_values(idle_agent());
    values.insert(
        "window".into(),
        json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true}),
    );
    values.get_mut("spaces").unwrap()[0]["folder"] = json!(folder);
    values.get_mut("panes").unwrap()[0]["cwd"] = json!(folder);
    values.get_mut("focused").unwrap()["cwd"] = json!(folder);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
    files_step(&mut visual, &disk, "open notes file.txt");
    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-s");
    assert_eq!(disk.borrow().reads[0], json!([&full, {"on":null}]));
    let writes = files_writes(&disk);
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].0, full);
    assert_eq!(writes[0].1.replace('q', ""), "v1\r\n");
    assert_eq!(
        files_sends(&disk),
        vec![vec!["send".to_string(), "idle1".into(), files_note("notes file.txt"), "--if".into(), "idle".into()]],
        "the path travels inside one argv element"
    );
}

// A terminal link click opens a file of this machine by its full path: inside the listed folder
// by its relative name, outside it (or a folder that only shares the prefix) by the full path.
#[gpui::test]
fn files_panel_opens_a_clicked_local_file_inside_and_outside_its_folder(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (notes, other, sibling) = ("/fixture/project/src/notes.txt", "/elsewhere/a b.md", "/fixture/project-old/a.txt");
    let disk = files_disk(&[(notes, "mine\n"), (other, "other\n"), (sibling, "old\n")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(json!([])), &disk);
    for (clicked, file, value) in [(notes, "src/notes.txt", "mine\n"), (other, other, "other\n"), (sibling, sibling, "old\n")] {
        files_step(&mut visual, &disk, &format!("openfile {clicked}"));
        let state = files_state(&mut visual, &disk);
        assert_eq!(
            (state["file"].clone(), state["value"].clone(), state["editable"].clone(), state["hint"].clone()),
            (json!(file), json!(value), json!(true), Value::Null),
            "{clicked}: {state}"
        );
        assert_eq!(disk.borrow().reads.last(), Some(&json!([clicked, {"on":null}])), "{clicked}");
    }
}

// The panel lists another machine, but the click was in a terminal of this one: the file is
// read here (no `on`), whole path kept, and it is editable rather than a remote preview.
#[gpui::test]
fn files_panel_opens_a_clicked_local_file_here_while_it_lists_a_remote_machine(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let notes = "/fixture/project/notes.txt";
    let disk = files_disk(&[(notes, "local\n")]);
    let mut values = files_values(json!([]));
    values.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
    files_step(&mut visual, &disk, &format!("openfile {notes}"));
    let state = files_state(&mut visual, &disk);
    assert_eq!(
        (state["file"].clone(), state["value"].clone(), state["editable"].clone(), state["hint"].clone()),
        (json!(notes), json!("local\n"), json!(true), Value::Null),
        "{state}"
    );
    assert_eq!(disk.borrow().reads.last(), Some(&json!([notes, {"on":null}])));
    // A plain open from the list still reads the remote machine.
    files_step(&mut visual, &disk, "open notes.txt");
    assert_eq!(disk.borrow().reads.last(), Some(&json!([notes, {"on":"remote"}])));
}

// Windows: backslashes, mixed slashes, spaces and a lowercase drive. Inside the folder the
// relative name joins the folder as listed; outside it the path is read with forward slashes.
#[gpui::test]
fn files_panel_opens_clicked_windows_paths_with_spaces_and_mixed_slashes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let folder = r"C:\Users\Me\My Project";
    let inside = format!(r"{folder}/sub/notes file.txt");
    let disk = files_disk(&[(inside.as_str(), "in\r\n"), ("D:/Other Dir/a.txt", "out\n"), ("c:/x/b.md", "low\n")]);
    let mut values = files_values(json!([]));
    values.insert(
        "window".into(),
        json!({"platform":"windows","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true}),
    );
    values.get_mut("spaces").unwrap()[0]["folder"] = json!(folder);
    values.get_mut("panes").unwrap()[0]["cwd"] = json!(folder);
    values.get_mut("focused").unwrap()["cwd"] = json!(folder);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, values, &disk);
    for (clicked, file, read) in [
        (r"C:\Users\Me\My Project\sub\notes file.txt", "sub/notes file.txt", inside.as_str()),
        (r"C:\Users\Me\My Project/sub\notes file.txt", "sub/notes file.txt", inside.as_str()),
        (r"D:\Other Dir\a.txt", "D:/Other Dir/a.txt", "D:/Other Dir/a.txt"),
        (r"c:\x\b.md", "c:/x/b.md", "c:/x/b.md"),
    ] {
        files_step(&mut visual, &disk, &format!("openfile {clicked}"));
        let state = files_state(&mut visual, &disk);
        assert_eq!((state["file"].clone(), state["editable"].clone()), (json!(file), json!(true)), "{clicked}: {state}");
        assert_eq!(disk.borrow().reads.last(), Some(&json!([read, {"on":null}])), "{clicked}");
    }
}

#[gpui::test]
fn files_panel_note_drops_control_characters_and_caps_each_name(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // A newline in a file name would submit a fake prompt line to the agent.
    let name = format!("a\r\nb\u{1b}c\u{7f}\u{85}\t{}.txt", "x".repeat(250));
    let full = format!("/fixture/project/{name}");
    let disk = files_disk(&[(full.as_str(), "data\n")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, &format!("open {name}"));
    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-s");
    assert_eq!(files_writes(&disk).len(), 1, "the file itself is saved under its real name");
    assert_eq!(files_writes(&disk)[0].0, full);
    let clean = format!("abc{}", "x".repeat(197));
    assert_eq!(
        files_sends(&disk),
        vec![vec!["send".to_string(), "idle1".into(), files_note(&clean), "--if".into(), "idle".into()]],
        "control characters are dropped and the name is capped at 200 characters"
    );
}

#[gpui::test]
fn files_panel_note_caps_names_at_200_code_points_not_utf16_units(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Each emoji is one code point but two UTF-16 units.
    let exact = format!("{}.txt", "\u{1f600}".repeat(196));
    let over = format!("{}.txt", "\u{1f600}".repeat(197));
    assert_eq!((exact.chars().count(), over.chars().count()), (200, 201));
    let paths = [format!("/fixture/project/{exact}"), format!("/fixture/project/{over}")];
    let disk = files_disk(&paths.iter().map(|p| (p.as_str(), "data\n")).collect::<Vec<_>>());
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, &format!("open {exact}"));
    files_type(&mut visual, "q");
    files_step(&mut visual, &disk, &format!("open {over}"));
    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-s");
    assert_eq!(files_writes(&disk).len(), 2);
    let cut = format!("{}.tx", "\u{1f600}".repeat(197));
    let notes: Vec<String> = files_sends(&disk).into_iter().map(|send| send[2].clone()).collect();
    assert_eq!(notes, [files_note(&exact), files_note(&cut)], "200 code points stay whole, 201 lose the last one");
}

#[gpui::test]
fn files_panel_note_for_a_name_made_only_of_control_characters_carries_none(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let name = "\u{1}\r\n\u{1b}\u{7f}\u{9f}";
    let full = format!("/fixture/project/{name}");
    let disk = files_disk(&[(full.as_str(), "data\n")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, &format!("open {name}"));
    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-s");
    assert_eq!(files_writes(&disk).len(), 1);
    assert_eq!(files_writes(&disk)[0].0, full);
    let sends = files_sends(&disk);
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert!(!sends[0][2].chars().any(char::is_control), "{:?}", sends[0][2]);
    assert_eq!(sends[0][2], files_note("a file"), "a name that sanitises to nothing is not listed");
}

#[gpui::test]
fn files_panel_note_drops_invisible_and_bidi_format_characters(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // U+202E would show "a.txt.exe" reversed; U+2028 is a line break to some readers.
    let name = "a\u{202E}gpj\u{200B}\u{200F}\u{2028}\u{2029}\u{202A}\u{2060}\u{2064}\u{2066}\u{2069}\u{FEFF}.exe.txt";
    let full = format!("/fixture/project/{name}");
    let disk = files_disk(&[(full.as_str(), "data\n")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, &format!("open {name}"));
    files_type(&mut visual, "q");
    files_keys(&mut visual, "ctrl-s");
    assert_eq!(files_writes(&disk).len(), 1);
    assert_eq!(files_writes(&disk)[0].0, full, "the file itself is saved under its real name");
    assert_eq!(
        files_sends(&disk),
        vec![vec!["send".to_string(), "idle1".into(), files_note("agpj.exe.txt"), "--if".into(), "idle".into()]],
    );
}

#[gpui::test]
fn files_panel_note_leaves_out_a_name_that_sanitises_to_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let empty = "\u{202E}\u{200B}\u{FEFF}";
    let paths = [format!("/fixture/project/{empty}"), "/fixture/project/b.txt".to_owned()];
    let disk = files_disk(&paths.iter().map(|p| (p.as_str(), "data\n")).collect::<Vec<_>>());
    disk.borrow_mut().send_code = 1;
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, &format!("open {empty}"));
    files_type(&mut visual, "q");
    files_step(&mut visual, &disk, "open b.txt");
    files_type(&mut visual, "q");
    let failed = files_sends(&disk);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0][2], files_note("a file"));
    disk.borrow_mut().send_code = 0;
    files_step(&mut visual, &disk, "back");
    let sends = files_sends(&disk);
    assert_eq!(files_writes(&disk).len(), 2);
    assert_eq!(sends.len(), 2, "{sends:?}");
    assert_eq!(sends[1][2], files_note("b.txt"), "the unheard edit with no name is not listed");
}

#[derive(Default)]
struct SessionsHost {
    // `h0x-core session <verb>` answers, by verb; anything else fails with code 1.
    replies: BTreeMap<String, Value>,
    cores: Vec<Vec<String>>,
    execs: Vec<Value>,
    effects: Vec<(String, Vec<Value>)>,
    shared: BTreeMap<String, Value>,
    // panes, terminals and tree; tab.new and terminal.open add a pane ("rp<n>") as the app would.
    live: BTreeMap<String, Value>,
    made: usize,
    focus: Option<String>,
    // The app never shows the panes it is asked for (a restore that times out).
    stuck: bool,
}

impl SessionsHost {
    fn apply(&mut self, command: &str, args: &Value) {
        let tab = match command {
            "pane.focus" => {
                self.focus = args["pane"].as_str().map(str::to_owned);
                return;
            }
            "space.select" => {
                for space in self.live.get_mut("spaces").and_then(Value::as_array_mut).into_iter().flatten() {
                    space["active"] = json!(space["id"] == args["id"]);
                }
                return;
            }
            // A new space is the active one, with a tab and its first pane.
            "space.new" => {
                if self.stuck {
                    return;
                }
                self.made += 1;
                let n = self.made;
                let space = json!({"id":format!("rs{n}"), "index":9, "name":args["name"], "named":true, "folder":args["folder"], "machine":args["machine"], "branch":null, "active":true, "status":null, "tabs":[{"id":format!("rt{n}")}]});
                let spaces = self.live.entry("spaces".into()).or_insert_with(|| json!([])).as_array_mut().unwrap();
                for old in spaces.iter_mut() {
                    old["active"] = json!(false);
                }
                spaces.push(space);
                let pane = json!({"pane":format!("rp{n}"), "terminal":format!("ra{n}"), "tab":format!("rt{n}"), "cwd":args["folder"]});
                self.live.entry("panes".into()).or_insert_with(|| json!([])).as_array_mut().unwrap().push(pane);
                self.focus = Some(format!("rp{n}"));
                self.record_terminal(n, args);
                let name = args["tab"].as_str().unwrap_or_default();
                let entry = json!({"id":format!("rs{n}"), "tabs":[{"id":format!("rt{n}"), "name":name, "root":block(&format!("rp{n}"), &format!("ra{n}"))}]});
                self.live.entry("trees".into()).or_insert(Value::Null);
                if self.live["trees"].is_null() {
                    self.live.insert("trees".into(), json!([]));
                }
                self.live.get_mut("trees").and_then(Value::as_array_mut).unwrap().push(entry);
                return;
            }
            "tab.new" => None,
            // The pane's terminal and its tab lose it.
            "pane.close" => {
                let id = args["pane"].as_str().unwrap_or_default().to_owned();
                if let Some(panes) = self.live.get_mut("panes").and_then(Value::as_array_mut) {
                    panes.retain(|p| p["pane"].as_str() != Some(id.as_str()));
                }
                for entry in self.live.get_mut("trees").and_then(Value::as_array_mut).into_iter().flatten() {
                    for tab in entry["tabs"].as_array_mut().unwrap() {
                        remove_node(&mut tab["root"], &id);
                    }
                }
                return;
            }
            // A new pane beside `pane` along `direction`.
            "pane.split" => {
                self.focus = args["pane"].as_str().map(str::to_owned);
                let panes = self.live.get("panes").and_then(Value::as_array).cloned().unwrap_or_default();
                panes.iter().find(|p| p["pane"].as_str() == self.focus.as_deref()).map(|p| p["tab"].clone())
            }
            "terminal.open" if args["place"] != "tab" => {
                let panes = self.live.get("panes").and_then(Value::as_array).cloned().unwrap_or_default();
                panes.iter().find(|p| p["pane"].as_str() == self.focus.as_deref()).map(|p| p["tab"].clone())
            }
            _ => return,
        };
        if self.stuck {
            return;
        }
        self.made += 1;
        let n = self.made;
        let split;
        let args = if command == "pane.split" {
            split = json!({"place":args["direction"], "argv":args["argv"], "folder":null});
            &split
        } else {
            args
        };
        let pane = json!({"pane":format!("rp{n}"), "terminal":format!("ra{n}"), "tab":tab.unwrap_or_else(|| json!(format!("rt{n}"))), "cwd":args["folder"]});
        self.live.entry("panes".into()).or_insert_with(|| json!([])).as_array_mut().unwrap().push(pane.clone());
        let focused = self.focus.clone();
        self.focus = Some(format!("rp{n}"));
        self.record_terminal(n, args);
        self.grow_tree(command, args, &pane, focused.as_deref());
    }

    // The core's record of the terminal a command started: its argv (a plain shell: bash), an agent's label.
    fn record_terminal(&mut self, n: usize, args: &Value) {
        let argv = args.get("argv").cloned().filter(|a| a.as_array().is_some_and(|a| !a.is_empty())).unwrap_or_else(|| json!(["bash"]));
        // The word, or quoted inside a PowerShell line.
        let words: Vec<&str> = argv.as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let agent = ["claude", "codex"].into_iter().find(|name| words.iter().any(|w| w == name || w.contains(&format!("'{name}'")))).map(str::to_owned);
        let labels = agent.map_or(json!({}), |a| json!({"h0x.agent":a}));
        let record = json!({"address":format!("ra{n}"), "argv":argv, "labels":labels, "state":"live"});
        if self.live.get("terminals").is_none_or(Value::is_null) {
            self.live.insert("terminals".into(), json!([]));
        }
        self.live.get_mut("terminals").and_then(Value::as_array_mut).unwrap().push(record);
    }

    // trees(): a new tab is a new block; terminal.open splits the focused pane along `place` (an existing parent on that axis takes it).
    fn grow_tree(&mut self, command: &str, args: &Value, pane: &Value, focused: Option<&str>) {
        let block = block(pane["pane"].as_str().unwrap(), pane["terminal"].as_str().unwrap());
        let active = self.live.get("spaces").and_then(Value::as_array).and_then(|s| s.iter().find(|s| s["active"] == json!(true))).and_then(|s| s["id"].as_str().map(str::to_owned));
        if command == "tab.new" {
            let space = args["space"].as_str().map(str::to_owned).or(active.clone());
            for entry in self.live.get_mut("spaces").and_then(Value::as_array_mut).into_iter().flatten() {
                if entry["id"].as_str() == space.as_deref() {
                    entry["tabs"].as_array_mut().unwrap().push(json!({"id":pane["tab"]}));
                }
            }
        }
        let Some(trees) = self.live.get_mut("trees").and_then(Value::as_array_mut) else { return };
        if command == "tab.new" {
            let space = args["space"].as_str().map(str::to_owned).or(active);
            if let Some(entry) = trees.iter_mut().find(|t| t["id"].as_str() == space.as_deref()) {
                let tab = json!({"id":pane["tab"], "name":args["name"].as_str().unwrap_or_default(), "root":block});
                entry["tabs"].as_array_mut().unwrap().push(tab);
            }
            return;
        }
        let Some(focused) = focused else { return };
        let axis = if args["place"] == "down" { "column" } else { "row" };
        for entry in trees.iter_mut() {
            for tab in entry["tabs"].as_array_mut().unwrap() {
                if tab["root"]["id"].as_str() == Some(focused) {
                    let old = tab["root"].take();
                    tab["root"] = json!({"id":format!("c-{}", pane["pane"].as_str().unwrap()), "type":axis, "children":[old, block]});
                    return;
                }
                if split_node(&mut tab["root"], focused, axis, &block, pane["pane"].as_str().unwrap()) {
                    return;
                }
            }
        }
    }
}

// Takes the block `target` out of `node`; a container left with one child is that child.
fn remove_node(node: &mut Value, target: &str) {
    let Some(children) = node["children"].as_array_mut() else { return };
    children.retain(|c| c["id"].as_str() != Some(target));
    for c in children.iter_mut() {
        remove_node(c, target);
    }
    if children.len() == 1 {
        let only = children.remove(0);
        *node = only;
    }
}

// Puts `new` beside the block `target` along `axis` in `node`, as layout.rs split does; false if `target` is not in it.
fn split_node(node: &mut Value, target: &str, axis: &str, new: &Value, id: &str) -> bool {
    if node["type"] == "block" {
        return false;
    }
    let same_axis = node["type"] == axis;
    let children = node["children"].as_array_mut().unwrap();
    if let Some(i) = children.iter().position(|c| c["id"].as_str() == Some(target)) {
        if same_axis {
            children.insert(i + 1, new.clone());
        } else {
            let old = children[i].clone();
            children[i] = json!({"id":format!("c-{id}"), "type":axis, "children":[old, new]});
        }
        return true;
    }
    children.iter_mut().any(|c| split_node(c, target, axis, new, id))
}

fn sessions_host(replies: &[(&str, Value)], shared: &[(&str, Value)]) -> Rc<RefCell<SessionsHost>> {
    Rc::new(RefCell::new(SessionsHost {
        replies: replies.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
        shared: shared.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
        ..Default::default()
    }))
}

fn core_ok(stdout: Value) -> Value {
    json!({"code":0, "stdout":stdout.to_string(), "stderr":""})
}

fn core_error(kind: &str) -> Value {
    json!({"code":1, "stdout":"", "stderr":json!({"error":{"kind":kind, "message":format!("fixture {kind}"), "hint":""}}).to_string()})
}

// One active space on `machine` (null: this computer) in `folder`.
fn sessions_values(machine: Value, folder: &str, platform: &str) -> BTreeMap<String, Value> {
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":folder,"machine":machine,"branch":null,"active":true,"status":null,"tabs":[]}]));
    values.insert("window".into(), json!({"platform":platform,"titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true}));
    values.insert("layout".into(), panel_layout(false, "sessions"));
    values
}

// The shipped layout with its side panel shown or hidden, on its `active` tab.
fn panel_layout(hidden: bool, active: &str) -> Value {
    fn walk(n: &mut Value, hidden: bool, active: &str) {
        if n["id"] == "panel" {
            n["hidden"] = json!(hidden);
        }
        if n["id"] == "panel-body" {
            n["active"] = json!(active);
        }
        for c in n.get_mut("children").and_then(Value::as_array_mut).into_iter().flatten() {
            walk(c, hidden, active);
        }
    }
    let mut layout: Value = serde_json::from_str(include_str!("../../defaults/layouts/main.json")).unwrap();
    walk(&mut layout, hidden, active);
    layout
}

fn sessions_module(mut values: BTreeMap<String, Value>, host: Rc<RefCell<SessionsHost>>) -> HostModule {
    let mut module = HostModule::new("h0x");
    for name in ["panes", "terminals", "tree", "trees", "layout", "spaces"] {
        let value = values.remove(name).unwrap_or(Value::Null);
        host.borrow_mut().live.entry(name.into()).or_insert(value);
        let h = host.clone();
        module = module.function(name, move |_| Ok(to_host(&h.borrow().live[name])));
    }
    for (name, value) in values {
        module = module.function(name, move |_| Ok(to_host(&value)));
    }
    let h = host.clone();
    module = module.function("shared", move |a| Ok(h.borrow().shared.get(a.string(0)?).map(to_host).unwrap_or(HostValue::Null)));
    let h = host.clone();
    module = module.function("setShared", move |a| {
        h.borrow_mut().shared.insert(a.string(0)?.into(), from_host(a.value(1)?));
        Ok(HostValue::Null)
    });
    for name in ["run", "openOverlay", "closeOverlay", "notify", "setAgentOrder", "installOpenCode", "openFile"] {
        let h = host.clone();
        module = module.function(name, move |a| {
            let args: Vec<Value> = (0..2).filter_map(|i| a.get(i).map(from_host)).collect();
            if name == "run" {
                let command = crate::commands::find(a.string(0)?).unwrap_or_else(|| panic!("unknown command {args:?}"));
                crate::commands::validate_args(command, args.get(1).unwrap_or(&Value::Null)).unwrap();
                h.borrow_mut().apply(args[0].as_str().unwrap_or_default(),args.get(1).unwrap_or(&Value::Null));
            }
            h.borrow_mut().effects.push((name.into(), args));
            Ok(if name == "openOverlay" || name == "notify" { "fixture-overlay".into() } else { HostValue::Null })
        });
    }
    module = module.function("busyVerb", busy_verb_call);
    module = module.async_function("knownAgents", |_| Ok(async { Ok(HostValue::Array(vec![])) }));
    for name in ["nextCommand", "watchFolder", "readTextFile", "writeTextFile"] {
        module = module.async_function(name, |_| Ok(std::future::pending::<gpui_shell::HostResult>()));
    }
    let h = host.clone();
    module = module.async_function("exec", move |a| {
        h.borrow_mut().execs.push(json!([a.get(0).map(from_host), a.get(1).map(from_host)]));
        Ok(std::future::ready(Ok(to_host(&json!({"code":1,"stdout":"","stderr":""})))))
    });
    module.async_function("core", move |a| {
        let args: Vec<String> = serde_json::from_value(a.get(0).map(from_host).unwrap_or(Value::Null)).unwrap();
        let mut h = host.borrow_mut();
        // Other commands answer by their first word (`machine`).
        let verb = if args.first().map(String::as_str) == Some("session") { args.get(1).cloned() } else { args.first().cloned() };
        let reply = verb.and_then(|v| h.replies.get(&v).cloned()).unwrap_or_else(|| json!({"code":1,"stdout":"","stderr":"fixture: no reply"}));
        h.cores.push(args);
        Ok(std::future::ready(Ok(to_host(&reply))))
    })
}

// Loads `entry` (with `setup` run after its init) and lets its tasks finish; it keeps running.
fn load_sessions(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    host: &Rc<RefCell<SessionsHost>>,
    setup: &str,
) -> (gpui::WindowHandle<Empty>, DescriptionSession) {
    static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
    let policy = Policy::new()
        .with_storage_path(staged.0.join(format!("sessions-store-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
        .with_capabilities(Capabilities::new().storage(true).clipboard_write(true).read_roots([staged.0.clone()]))
        .with_host_module(sessions_module(values, host.clone()))
        .unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let root = staged.wrapper(entry, setup);
    let window = cx.add_window(|_, _| Empty);
    let session = window
        .update(cx, |_, window, cx| DescriptionSession::load(runtime, root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    (window, session)
}

// Moves the clock `ms` forward in 50 ms steps, letting every task finish at each.
fn advance(cx: &mut TestAppContext, ms: u64) {
    for _ in 0..ms / 50 {
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
    }
}

// Loads `entry` (with `setup` run after its init), lets its tasks finish, then describes it.
fn describe_sessions(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    host: &Rc<RefCell<SessionsHost>>,
    setup: &str,
) -> String {
    let (window, mut session) = load_sessions(cx, staged, entry, values, host, setup);
    // Long enough for a restore that waits for panes to give up (200 × 50 ms).
    advance(cx, 210 * 50);
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    tree
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

// A session as the panel holds it, for scenarios that act on one directly.
fn session_target(on: Option<&str>, folder: &str, agent: &str, id: &str, path: &str) -> String {
    let mark = json!([on, folder, agent, id]).to_string();
    format!(
        "this.target = {{ agent: {}, id: {}, path: {}, title: 'Fixture', mark: {}, mine: {{}} }}; this.space = {{ id: 's1', on: {}, folder: {} }};",
        json!(agent), json!(id), json!(path), json!(mark), json!(on), json!(folder)
    )
}

const MINUTE: u64 = 60_000;

#[gpui::test]
fn sessions_panel_puts_pinned_first_hides_hidden_and_counts_what_it_shows(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let long = "Refactor the whole renderer ".repeat(20);
    let list = json!({"sessions":[
        {"agent":"claude","id":"a1","title":"Fix the build","last_used":now - 2 * 60 * MINUTE - MINUTE,"path":"/fixture/.claude/projects/p/a1.jsonl"},
        {"agent":"claude","id":"a2","title":"","last_used":now - 25 * 60 * MINUTE,"path":"/fixture/.claude/projects/p/a2.jsonl"},
        {"agent":"codex","id":"c1","title":null,"last_used":now - 3 * 24 * 60 * MINUTE - MINUTE,"path":"/fixture/.codex/sessions/c1.jsonl"},
        {"agent":"opencode","id":"ses_1","title":long,"last_used":now - 4 * 24 * 60 * MINUTE,"path":"/fixture/opencode.db"}
    ]});
    let mark = |agent: &str, id: &str| json!([null, "/fixture/project", agent, id]).to_string();
    let marks = json!({ mark("codex", "c1"): {"pinned":true, "name":"My codex"}, mark("opencode", "ses_1"): {"hidden":true} });
    let host = sessions_host(&[("list", core_ok(list))], &[("sessions", marks.clone())]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    let h = host.borrow();
    assert_eq!(h.cores, vec![vec!["session", "list", "--json", "--", "/fixture/project"]]);
    let (pinned, first, untitled) = (tree.find("My codex"), tree.find("Fix the build"), tree.find("claude session"));
    assert!(pinned.is_some() && first.is_some() && untitled.is_some(), "{tree}");
    assert!(pinned < first && first < untitled, "pinned first, then newest first: {tree}");
    assert!(!tree.contains("Refactor the whole renderer"), "hidden sessions are not shown: {tree}");
    assert!(tree.contains("2h") && tree.contains("1d") && tree.contains("3d"), "{tree}");
    assert!(tree.contains("session-more-2") && !tree.contains("session-more-3"), "{tree}");
    assert_eq!(h.shared["sessions.count"], json!({ json!([null, "/fixture/project"]).to_string(): 3 }));
    assert_eq!(h.shared["sessions"], marks, "showing never writes the marks");
}

#[gpui::test]
fn sessions_panel_with_an_older_core_asks_once_and_says_to_update(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let plain = json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'session'\n"});
    for reply in [core_error("usage"), plain] {
        let host = sessions_host(&[("list", reply)], &[]);
        let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
        assert!(tree.contains("Update h0x-core to see sessions"), "{tree}");
        assert!(!tree.contains("fixture usage") && !tree.contains("unrecognized"), "no raw error: {tree}");
        let h = host.borrow();
        assert_eq!(h.cores.len(), 1, "asked once, not in a loop: {:?}", h.cores);
        assert!(!h.shared.contains_key("sessions.count"), "no count without a list");
        assert!(h.effects.is_empty(), "no toasts: {:?}", h.effects);
    }
}

#[gpui::test]
fn sessions_panel_asks_core_only_while_it_is_shown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let elsewhere = json!({"id":"root", "type":"block", "content":{"terminal":"t1"}});
    for (layout, asks) in [
        (panel_layout(true, "sessions"), false),
        (panel_layout(false, "files"), false),
        (panel_layout(false, "sessions"), true),
        // Not in the layout (an overlay or a pane): shown while it runs.
        (elsewhere, true),
    ] {
        let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
        values.insert("layout".into(), layout.clone());
        let host = sessions_host(&[("list", core_ok(json!({"sessions":[]})))], &[]);
        describe_sessions(cx, &staged, "mods/sessions", values, &host, "");
        let h = host.borrow();
        let expected: Vec<Vec<String>> = if asks { vec![vec!["session".into(), "list".into(), "--json".into(), "--".into(), "/fixture/project".into()]] } else { vec![] };
        assert_eq!(h.cores, expected, "{}", layout["id"]);
        assert_eq!(h.shared.contains_key("sessions.count"), asks, "the count waits for a list");
    }
}

// The cx a view is given, with each notify through it (or through the cx its
// tasks and timers get) reported to `seen`.
const COUNTED: &str = r#"
const counted = (c, seen) => ({
  ...c,
  notify: (...a) => { seen(); return c.notify(...a); },
  spawn: (f, o) => c.spawn((t) => f(counted(t, seen)), o),
  timer: {
    ...c.timer,
    every: (ms, f, o) => c.timer.every(ms, (t) => f(counted(t, seen)), o),
    after: (ms, f, o) => c.timer.after(ms, (t) => f(counted(t, seen)), o),
  },
});
"#;

// Entry "probe": `body` (a `class Probe extends Real`, Real being the shipped
// `entry`) reports what it saw with setShared("probe", ...).
fn write_probe(staged: &Staged, entry: &str, body: &str) {
    std::fs::create_dir_all(staged.0.join("probe")).unwrap();
    std::fs::write(
        staged.0.join("probe").join("main.js"),
        format!("import Real from '../{entry}/main.js';\nimport {{ setShared }} from 'h0x';\n{COUNTED}\n{body}"),
    )
    .unwrap();
}

#[gpui::test]
fn spaces_draw_again_only_when_the_machine_list_changed(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(&staged, "mods/spaces", r#"
export default class Probe extends Real {
  init(props, cx) {
    super.init(props, cx);
    cx.timer.after(1000, (cx) => this.refreshMachines(cx));
    cx.timer.after(2000, (cx) => this.refreshMachines(cx));
  }
  refreshMachines(cx) {
    super.refreshMachines(counted(cx, () => setShared("probe", (this.drawn = (this.drawn ?? 0) + 1))));
  }
}
"#);
    let ls = vec!["machine".to_string(), "ls".into(), "--json".into()];
    for (reply, drawn) in [
        // The first answer is new; the same answer twice more draws nothing.
        (core_ok(json!({"machines":[{"name":"remote","state":"online"}]})), Some(json!(1))),
        // No answer: the empty list it had stays, nothing to draw.
        (core_error("unreachable"), None),
    ] {
        let host = sessions_host(&[("machine", reply)], &[]);
        describe_sessions(cx, &staged, "probe", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
        let h = host.borrow();
        assert_eq!(h.cores.iter().filter(|a| **a == ls).count(), 3, "{:?}", h.cores);
        assert_eq!(h.shared.get("probe"), drawn.as_ref(), "{:?}", h.cores);
    }
}

#[gpui::test]
fn files_and_changes_ask_nothing_while_hidden_and_refresh_when_shown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (name, other) in [("files", "changes"), ("changes", "files")] {
        let host = sessions_host(&[], &[]);
        let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
        values.insert("layout".into(), panel_layout(true, name));
        let (window, _session) = load_sessions(cx, &staged, &format!("mods/{name}"), values, &host, "");
        let started = host.borrow().execs.len();
        // Hidden (the panel closed, then another of its tabs), past two 10 s refreshes each.
        for layout in [panel_layout(true, name), panel_layout(false, other)] {
            host.borrow_mut().live.insert("layout".into(), layout);
            advance(cx, 21_000);
            let h = host.borrow();
            assert_eq!(h.execs.len(), started, "{name}: nothing runs while hidden: {:?}", h.execs);
        }
        // Shown again: a refresh at once, not at the next 10 s.
        host.borrow_mut().live.insert("layout".into(), panel_layout(false, name));
        advance(cx, 1000);
        let execs = host.borrow().execs[started..].to_vec();
        assert!(!execs.is_empty(), "{name}: shown again, it refreshes");
        if name == "changes" {
            assert_eq!(execs[0], json!(["git", ["rev-parse", "--show-toplevel"]]));
        }
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
    }
}

#[gpui::test]
fn agents_list_redraws_its_times_only_with_agents(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(&staged, "mods/agents", r#"
export default class Probe extends Real {
  init(props, cx) {
    super.init(props, counted(cx, () => setShared("probe", (this.drawn = (this.drawn ?? 0) + 1))));
  }
}
"#);
    let idle = json!([{"address":"a1","pane":"p1","space":"s1","space_name":"Here","tab":"tab1","tab_index":1,"tab_name":"One","status":"idle","app":"pi","program":null,"title":"One","seq":1,"focused":false}]);
    // Over 30 s: no agent, nothing to draw; one (not working), its time once.
    for (list, drawn) in [(json!([]), None), (idle, Some(json!(1)))] {
        let host = sessions_host(&[], &[]);
        let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
        values.insert("agents".into(), list);
        let (window, _session) = load_sessions(cx, &staged, "probe", values, &host, "");
        advance(cx, 31_000);
        assert_eq!(host.borrow().shared.get("probe"), drawn.as_ref());
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
    }
}

#[gpui::test]
fn agents_list_ticks_every_second_while_a_kept_sub_agent_works(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(&staged, "mods/agents", r#"
export default class Probe extends Real {
  init(props, cx) {
    super.init(props, counted(cx, () => setShared("probe", (this.drawn = (this.drawn ?? 0) + 1))));
  }
}
"#);
    // The parent is idle; only its kept sub-agent (no row of its own, under the parent) works.
    let agent = |address: &str, status: &str, seq: i64| json!({"address":address,"pane":format!("p-{address}"),"space":"s1","space_name":"Here","tab":"tab1","tab_index":1,"tab_name":"One","status":status,"app":"pi","program":null,"title":address,"seq":seq,"focused":false});
    let live = |address: &str, parent: Value, status: &str| json!({"address":address,"name":address,"title":address,"argv":["pi"],"parent":parent,"labels":{},"state":"live","status":status,"report":{"app":"pi"},"program":null,"cwd":"/fixture/project"});
    let host = sessions_host(&[], &[]);
    let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
    values.insert("agents".into(), json!([agent("a1", "idle", 1), agent("a2", "working", 2)]));
    values.insert("terminals".into(), json!([live("a1", Value::Null, "idle"), live("a2", json!("a1"), "working")]));
    let (window, _session) = load_sessions(cx, &staged, "probe", values, &host, "");
    advance(cx, 31_000);
    let drawn = host.borrow().shared.get("probe").and_then(Value::as_f64).unwrap_or(0.0);
    assert!((30.0..=33.0).contains(&drawn),"a working agent redraws its verb once a second: {drawn}");
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
}

#[gpui::test]
fn sessions_rows_are_made_again_only_when_the_list_or_the_marks_change(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(&staged, "mods/sessions", r#"
export default class Probe extends Real {
  init(props, cx) {
    super.init(props, cx);
    cx.timer.after(2000, () => {
      const a = this.rows(), b = this.rows();
      this.setMark(a[1], { pinned: true });
      const c = this.rows(), d = this.rows();
      this.list = [...this.list];
      const e = this.rows();
      setShared("probe", { reused: a === b, pinned: c !== b, first: c[0].id, again: c === d, relisted: e !== d });
    });
  }
}
"#);
    let now = now_ms();
    let list = json!({"sessions":[
        {"agent":"claude","id":"a1","title":"One","last_used":now - MINUTE,"path":"/fixture/.claude/projects/p/a1.jsonl"},
        {"agent":"claude","id":"a2","title":"Two","last_used":now - 2 * MINUTE,"path":"/fixture/.claude/projects/p/a2.jsonl"}
    ]});
    let host = sessions_host(&[("list", core_ok(list))], &[]);
    describe_sessions(cx, &staged, "probe", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert_eq!(
        host.borrow().shared["probe"],
        json!({"reused":true, "pinned":true, "first":"a2", "again":true, "relisted":true})
    );
}

#[gpui::test]
fn sessions_panel_shows_an_empty_folder_and_a_failed_list(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = sessions_host(&[("list", core_ok(json!({"sessions":[]})))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/empty", "linux"), &host, "");
    assert!(tree.contains("No agent sessions in this folder yet"), "{tree}");
    assert_eq!(host.borrow().shared["sessions.count"], json!({ json!([null, "/fixture/empty"]).to_string(): 0 }));

    let host = sessions_host(&[("list", core_error("unreachable"))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(json!("cloud"), "/srv/app", "linux"), &host, "");
    assert!(tree.contains("fixture unreachable") && !tree.contains("Update h0x-core"), "{tree}");
    assert_eq!(host.borrow().cores.len(), 1);

    // Output that isn't JSON is an error, not a crash or an empty list.
    let host = sessions_host(&[("list", json!({"code":0,"stdout":"not json","stderr":""}))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert!(tree.contains("unreadable") && !tree.contains("No agent sessions"), "{tree}");
}

#[gpui::test]
fn sessions_panel_asks_the_spaces_machine_and_folder(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let empty = core_ok(json!({"sessions":[]}));
    for (machine, folder, expected) in [
        (json!("cloud"), "", vec!["session", "list", "--json", "--on", "cloud"]),
        (json!("cloud"), "/srv/app", vec!["session", "list", "--json", "--on", "cloud", "--", "/srv/app"]),
        (Value::Null, "", vec!["session", "list", "--json", "--", "/fixture"]),
        (Value::Null, "C:\\Users\\me\\my project", vec!["session", "list", "--json", "--", "C:\\Users\\me\\my project"]),
        (Value::Null, "-odd", vec!["session", "list", "--json", "--", "-odd"]),
    ] {
        let host = sessions_host(&[("list", empty.clone())], &[]);
        describe_sessions(cx, &staged, "mods/sessions", sessions_values(machine.clone(), folder, "windows"), &host, "");
        let h = host.borrow();
        assert_eq!(h.cores, vec![expected], "{machine}/{folder}");
        assert_eq!(h.shared["sessions.count"], json!({ json!([machine, folder]).to_string(): 0 }), "counted under the space's own folder");
    }
}

#[gpui::test]
fn sessions_panel_resumes_beside_the_pane_or_in_a_new_tab(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let argv = json!(["claude", "--resume", "a1"]);
    let replies = [("list", core_ok(json!({"sessions":[]}))), ("resume", core_ok(json!({"argv": argv})))];
    let host = sessions_host(&replies, &[]);
    let setup = format!("{} this.command('resume', cx); this.command('resume-tab', cx);", session_target(None, "/fixture/project", "claude", "a1", "/p/a1.jsonl"));
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    let h = host.borrow();
    let resumes: Vec<_> = h.cores.iter().filter(|a| a[1] == "resume").cloned().collect();
    assert_eq!(resumes, vec![vec!["session", "resume", "--json", "--", "claude", "a1"]; 2]);
    let runs: Vec<_> = h.effects.iter().filter(|(n, _)| n == "run").map(|(_, a)| a.clone()).collect();
    assert!(runs.contains(&vec![json!("terminal.open"), json!({"argv": argv, "folder":"/fixture/project", "place":"right"})]), "{runs:?}");
    assert!(runs.contains(&vec![json!("tab.new"), json!({"space":"s1", "folder":"/fixture/project", "argv": argv})]), "{runs:?}");

    // A remote space's home: --on, and no folder (its terminals start at home).
    let host = sessions_host(&replies, &[]);
    let setup = format!("{} this.command('resume-tab', cx);", session_target(Some("cloud"), "", "codex", "c1", "/p/c1.jsonl"));
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(json!("cloud"), "", "linux"), &host, &setup);
    let h = host.borrow();
    assert!(h.cores.contains(&vec!["session".into(), "resume".into(), "--json".into(), "--on".into(), "cloud".into(), "--".into(), "codex".into(), "c1".into()]), "{:?}", h.cores);
    assert!(h.effects.contains(&("run".into(), vec![json!("tab.new"), json!({"space":"s1", "argv": argv})])), "{:?}", h.effects);

    // No argv: a toast, never a terminal.
    let host = sessions_host(&[("list", core_ok(json!({"sessions":[]}))), ("resume", core_error("not_found"))], &[]);
    let setup = format!("{} this.command('resume', cx);", session_target(None, "/fixture/project", "claude", "gone", "/p/gone.jsonl"));
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    let h = host.borrow();
    assert!(!h.effects.iter().any(|(n, _)| n == "run"), "{:?}", h.effects);
    assert!(h.effects.iter().any(|(n, a)| n == "notify" && a[0]["level"] == "error" && a[0]["body"] == "fixture not_found"), "{:?}", h.effects);
}

#[gpui::test]
fn sessions_panel_copies_the_resume_command_quoted(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("list", core_ok(json!({"sessions":[]}))), ("resume", core_ok(json!({"argv":["opencode", "--session", "ses 1"]})))];
    let host = sessions_host(&replies, &[]);
    let setup = format!("{} this.command('copy', cx);", session_target(None, "/fixture/project", "opencode", "ses 1", "/p/db"));
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("opencode --session \"ses 1\""));
    assert!(host.borrow().effects.iter().any(|(n, a)| n == "notify" && a[0]["body"] == "opencode --session \"ses 1\""));
}

#[gpui::test]
fn sessions_panel_pins_hides_and_forgets_marks_per_machine_and_folder(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = core_ok(json!({"sessions":[]}));
    let local = json!([null, "/fixture/project", "claude", "a1"]).to_string();
    let other = json!(["cloud", "/fixture/project", "claude", "a1"]).to_string();
    let kept = json!({ other.clone(): {"pinned":true} });
    for (commands, expected) in [
        ("this.command('pin', cx);", json!({ other.clone(): {"pinned":true}, local.clone(): {"pinned":true} })),
        ("this.command('pin', cx); this.command('unpin', cx);", kept.clone()),
        ("this.command('hide', cx);", json!({ other.clone(): {"pinned":true}, local.clone(): {"hidden":true} })),
    ] {
        let host = sessions_host(&[("list", list.clone())], &[("sessions", kept.clone())]);
        let setup = format!("{} {commands}", session_target(None, "/fixture/project", "claude", "a1", "/p/a1.jsonl"));
        describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
        assert_eq!(host.borrow().shared["sessions"], expected, "{commands}");
    }
}

#[gpui::test]
fn sessions_panel_delete_asks_three_ways_and_trash_handles_each_answer(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = core_ok(json!({"sessions":[]}));
    for (platform, machine, bin) in [("linux", None, "the Trash"), ("windows", None, "the Recycle Bin"), ("linux", Some("cloud"), "the Recycle Bin or Trash on cloud")] {
        let host = sessions_host(&[("list", list.clone())], &[]);
        let setup = format!("{} this.command('delete', cx);", session_target(machine, "/fixture/project", "claude", "a1", "/p/a1.jsonl"));
        describe_sessions(cx, &staged, "mods/sessions", sessions_values(json!(machine), "/fixture/project", platform), &host, &setup);
        let h = host.borrow();
        let (_, open) = h.effects.iter().find(|(n, _)| n == "openOverlay").expect("the delete dialog");
        assert_eq!(open[0]["mod"], "confirm");
        assert!(open[0]["props"]["detail"].as_str().unwrap().contains(&format!("moves its files to {bin}.")), "{open:?}");
        assert_eq!(open[0]["props"]["buttons"], json!([
            {"label":"Remove from HyperOx", "command":{"name":"sessions.hide"}, "primary":true},
            {"label":"Delete completely", "command":{"name":"sessions.trash"}}
        ]));
    }

    let local = json!([null, "/fixture/project", "opencode", "ses_1"]).to_string();
    let marks = json!({ local.clone(): {"pinned":true} });
    for (answer, forgotten, toast) in [
        (core_ok(json!({"trashed":["/p/a.jsonl"]})), true, None),
        (core_error("not_found"), true, None),
        (core_error("unsupported"), false, Some("This session can only be removed from HyperOx")),
        (core_error("invalid_params"), false, Some("Couldn't delete the session")),
    ] {
        let host = sessions_host(&[("list", list.clone()), ("trash", answer.clone())], &[("sessions", marks.clone())]);
        let setup = format!("{} this.command('trash', cx);", session_target(None, "/fixture/project", "opencode", "ses_1", "/p/db"));
        describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
        let h = host.borrow();
        assert!(h.cores.contains(&vec!["session".into(), "trash".into(), "--json".into(), "--".into(), "opencode".into(), "ses_1".into()]), "{:?}", h.cores);
        assert_eq!(h.cores.iter().filter(|a| a[1] == "list").count(), 2, "listed again after: {:?}", h.cores);
        assert_eq!(h.shared["sessions"], if forgotten { json!({}) } else { marks.clone() }, "{answer}");
        let toasts: Vec<_> = h.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| a[0]["title"].clone()).collect();
        assert_eq!(toasts, toast.map(|t| vec![json!(t)]).unwrap_or_default(), "{answer}");
    }

    // A remote session goes to that machine's trash.
    let host = sessions_host(&[("list", list.clone()), ("trash", core_ok(json!({"trashed":[]})))], &[]);
    let setup = format!("{} this.command('trash', cx);", session_target(Some("cloud"), "/srv/app", "claude", "a1", "/p/a1.jsonl"));
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(json!("cloud"), "/srv/app", "linux"), &host, &setup);
    assert!(host.borrow().cores.contains(&vec!["session".into(), "trash".into(), "--json".into(), "--on".into(), "cloud".into(), "--".into(), "claude".into(), "a1".into()]));
}

#[gpui::test]
fn sessions_panel_shows_the_file_in_this_computers_file_manager(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = core_ok(json!({"sessions":[]}));
    for (platform, path, expected) in [
        ("windows", "C:/Users/me/.claude/projects/p/a1.jsonl", json!(["explorer", ["/select,C:\\Users\\me\\.claude\\projects\\p\\a1.jsonl"]])),
        ("windows", "C:\\Users\\me\\.codex\\c1.jsonl", json!(["explorer", ["/select,C:\\Users\\me\\.codex\\c1.jsonl"]])),
        ("macos", "/Users/me/.claude/projects/p/a1.jsonl", json!(["open", ["-R", "/Users/me/.claude/projects/p/a1.jsonl"]])),
        ("linux", "/home/me/.claude/projects/p/a1.jsonl", json!(["xdg-open", ["/home/me/.claude/projects/p"]])),
    ] {
        let host = sessions_host(&[("list", list.clone())], &[]);
        let setup = format!("{} this.command('reveal', cx);", session_target(None, "/fixture/project", "claude", "a1", path));
        describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", platform), &host, &setup);
        let h = host.borrow();
        assert_eq!(h.execs, vec![expected], "{platform}");
        assert!(h.effects.is_empty(), "explorer's exit code 1 is not an error: {:?}", h.effects);
    }
}

#[gpui::test]
fn sessions_panel_refuses_to_reveal_a_path_explorer_would_split(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = core_ok(json!({"sessions":[]}));
    for (platform, path, set) in [
        ("windows", "C:/Users/me/a,/select,C:/evil.jsonl", ""),
        ("windows", "C:/Users/me/\"a\".jsonl", ""),
        ("windows", "", ""),
        ("windows", "x", "this.target.path = null;"),
        ("macos", "x", "this.target.path = null;"),
        ("linux", "", ""),
    ] {
        let host = sessions_host(&[("list", list.clone())], &[]);
        let setup = format!("{} {set} this.command('reveal', cx);", session_target(None, "/fixture/project", "claude", "a1", path));
        describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", platform), &host, &setup);
        let h = host.borrow();
        assert!(h.execs.is_empty(), "{platform} {path:?}: {:?}", h.execs);
        assert!(!h.effects.is_empty(), "{platform} {path:?}: the failure is shown");
    }
}

#[gpui::test]
fn sessions_panel_reveal_refuses_only_what_explorer_splits_and_passes_one_argument_elsewhere(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = core_ok(json!({"sessions":[]}));
    // None: refused with a toast and nothing run.
    for (platform, path, expected) in [
        ("windows", "C:/Users/me/a,b/p/a1.jsonl", None),
        ("windows", "C:\\Users\\me\\say \"hi\"\\a1.jsonl", None),
        ("windows", "C:/Users/me/`whoami`/a1.jsonl", None),
        ("windows", "\\\\server\\share\\a,b.jsonl", None),
        ("windows", ",", None),
        ("windows", "\\\\server\\share\\p\\a1.jsonl", Some(json!(["explorer", ["/select,\\\\server\\share\\p\\a1.jsonl"]]))),
        ("windows", "C:/Users/José/プロジェクト/a1.jsonl", Some(json!(["explorer", ["/select,C:\\Users\\José\\プロジェクト\\a1.jsonl"]]))),
        ("windows", "C:/Users/me/my dir;x/a1.jsonl", Some(json!(["explorer", ["/select,C:\\Users\\me\\my dir;x\\a1.jsonl"]]))),
        ("windows", "C:\\Users\\me\\", Some(json!(["explorer", ["/select,C:\\Users\\me\\"]]))),
        ("macos", "/Users/me/a,b/\"q\" `x`.jsonl", Some(json!(["open", ["-R", "/Users/me/a,b/\"q\" `x`.jsonl"]]))),
        ("linux", "/home/me/a,b \"q\"/`x`/a1.jsonl", Some(json!(["xdg-open", ["/home/me/a,b \"q\"/`x`"]]))),
        ("linux", "/a1.jsonl", Some(json!(["xdg-open", ["/"]]))),
    ] {
        let host = sessions_host(&[("list", list.clone())], &[]);
        let setup = format!("{} this.command('reveal', cx);", session_target(None, "/fixture/project", "claude", "a1", path));
        describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", platform), &host, &setup);
        let h = host.borrow();
        let toasts: Vec<_> = h.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| a[0]["title"].clone()).collect();
        match expected {
            None => {
                assert!(h.execs.is_empty(), "{platform} {path}: {:?}", h.execs);
                assert_eq!(toasts, vec![json!("Couldn't show the file")], "{platform} {path}");
            }
            Some(expected) => {
                assert_eq!(h.execs, vec![expected], "{platform} {path}");
                assert!(toasts.is_empty(), "{platform} {path}: {toasts:?}");
            }
        }
    }
}

#[gpui::test]
fn sessions_menu_dialog_and_space_count_render(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (target, shown, hidden) in [
        (json!({"pinned":false, "local":true}), ["Resume", "Resume in new tab", "Pin", "Rename", "Copy resume command", "Show file", "Delete"], "Unpin"),
        (json!({"pinned":true, "local":false}), ["Resume", "Resume in new tab", "Unpin", "Rename", "Copy resume command", "Delete", "Delete"], "Show file"),
    ] {
        let mut p = props();
        p.as_object_mut().unwrap().extend(json!({"tab":"session", "target":target}).as_object().unwrap().clone());
        let tree = describe(cx, &staged, "mods/menu", true, p, updates("current", "current"), None).unwrap();
        for label in shown {
            assert!(tree.contains(label), "{label}: {tree}");
        }
        assert!(!tree.contains(hidden), "{hidden}: {tree}");
    }

    let mut p = props();
    p.as_object_mut().unwrap().extend(json!({"title":"Delete session?", "detail":"Fixture detail", "buttons":[
        {"label":"Remove from HyperOx", "command":{"name":"sessions.hide"}, "primary":true},
        {"label":"Delete completely", "command":{"name":"sessions.trash"}}
    ]}).as_object().unwrap().clone());
    let tree = describe(cx, &staged, "mods/confirm", true, p, updates("current", "current"), None).unwrap();
    for label in ["Cancel", "Remove from HyperOx", "Delete completely", "choice-0", "choice-1"] {
        assert!(tree.contains(label), "{label}: {tree}");
    }
    assert!(!tree.contains("Confirm"), "{tree}");
    let tree = describe(cx, &staged, "mods/confirm", true, props(), updates("current", "current"), None).unwrap();
    assert!(tree.contains("Confirm") && tree.contains("Cancel") && !tree.contains("choice-0"), "Yes/No stays the default: {tree}");

    let counts = json!({ json!([null, "/fixture/project"]).to_string(): 4, json!(["remote", "/remote/project"]).to_string(): 0 });
    let host = sessions_host(&[], &[("sessions.count", counts)]);
    let tree = describe_sessions(cx, &staged, "mods/spaces", fixture(true, props(), updates("current", "current")), &host, "");
    assert!(tree.contains("space-sessions-s1") && !tree.contains("space-sessions-s2"), "{tree}");
}

fn block(pane: &str, terminal: &str) -> Value {
    json!({"id":pane, "type":"block", "content":{"terminal":terminal}})
}

// Space s1 as tree() gives it: "Agents" is t1 beside (t2 over t3); the second tab is t4 beside a mod pane.
fn layout_values(machine: Value, folder: &str, platform: &str, cwd: &str) -> BTreeMap<String, Value> {
    let mut values = sessions_values(machine, folder, platform);
    let tree = json!({"id":"s1", "tabs":[
        {"id":"tb1", "name":"Agents", "root":{"id":"c1", "type":"row", "children":[block("p1", "t1"), {"id":"c2", "type":"column", "children":[block("p2", "t2"), block("p3", "t3")]}]}},
        {"id":"tb2", "name":"", "root":{"id":"c3", "type":"row", "children":[block("p4", "t4"), {"id":"p5", "type":"block", "content":{"mod":"files", "props":{}}}]}}
    ]});
    values.insert("trees".into(), json!([tree.clone()]));
    values.insert("tree".into(), tree);
    values.insert("panes".into(), json!([
        {"pane":"p1", "terminal":"t1", "tab":"tb1", "cwd":cwd}, {"pane":"p2", "terminal":"t2", "tab":"tb1", "cwd":cwd},
        {"pane":"p3", "terminal":"t3", "tab":"tb1", "cwd":"/fixture/project/web"}, {"pane":"p4", "terminal":"t4", "tab":"tb2", "cwd":null},
        {"pane":"p5", "terminal":null, "mod":"files", "tab":"tb2"}
    ]));
    values.insert("terminals".into(), json!([
        {"address":"t1", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live"},
        {"address":"t2", "argv":["claude", "--model", "opus"], "labels":{"h0x.agent":"claude"}, "state":"live"},
        {"address":"t3", "argv":["bash"], "labels":{}, "state":"live"},
        {"address":"t4", "argv":["bash"], "labels":{}, "state":"live"}
    ]));
    values
}

fn session_list() -> Value {
    let now = now_ms();
    core_ok(json!({"sessions":[
        {"agent":"claude", "id":"a2", "title":"New", "last_used":now - MINUTE, "path":"/p/a2.jsonl"},
        {"agent":"codex", "id":"c1", "title":"Codex", "last_used":now - 2 * MINUTE, "path":"/p/c1.jsonl"},
        {"agent":"claude", "id":"a1", "title":"Old", "last_used":now - 3 * MINUTE, "path":"/p/a1.jsonl"}
    ]}))
}

fn runs(host: &Rc<RefCell<SessionsHost>>) -> Vec<Value> {
    host.borrow().effects.iter().filter(|(n, _)| n == "run").map(|(_, a)| json!(a)).collect()
}

fn toasts(host: &Rc<RefCell<SessionsHost>>) -> Vec<Value> {
    host.borrow().effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| a[0]["title"].clone()).collect()
}

// ---- Workspaces (0.1.34): the saved spaces of the tab bar's dialog, moved out of the Sessions panel ----

// The saved tabs of space s1 in `layout_values`: "Agents" is t1 beside (t2 over t3); the second tab is t4. Each pane keeps
// its core address; agent panes the agent, argv and newest unused session; shell panes their argv.
fn saved_tabs(cwd: &str) -> Value {
    json!([
        {"name":"Agents", "root":{"split":"right", "children":[
            {"agent":"claude", "session":"a2", "argv":["claude"], "cwd":cwd, "terminal":"t1"},
            {"split":"down", "children":[
                {"agent":"claude", "session":"a1", "argv":["claude", "--model", "opus"], "cwd":cwd, "terminal":"t2"},
                {"cwd":"/fixture/project/web", "argv":["bash"], "terminal":"t3"}
            ]}
        ]}},
        {"name":"", "root":{"cwd":null, "argv":["bash"], "terminal":"t4"}}
    ])
}

// A workspace as the dialog stores it (and `open` takes it).
fn ws_item(id: &str, name: &str, folder: &str, tabs: Value) -> Value {
    json!({"id":id, "name":name, "created":1, "saved":1, "active":0, "spaces":[{"name":"Here", "machine":null, "folder":folder, "activeTab":0, "tabs":tabs}]})
}

// The same on another machine and under another space name.
fn ws_on(id: &str, name: &str, machine: Value, space: &str, folder: &str, tabs: Value) -> Value {
    let mut item = ws_item(id, name, folder, tabs);
    item["spaces"][0]["machine"] = machine;
    item["spaces"][0]["name"] = json!(space);
    item
}

fn ws_store(items: &[Value]) -> Value {
    json!({"version":2, "items":items})
}

// `machines()` with this computer and `cloud` connected.
fn with_cloud(values: &mut BTreeMap<String, Value>) {
    values.insert("machines".into(), json!([{"name":null, "layout":"ready"}, {"name":"cloud", "layout":"ready"}]));
}

fn notes(host: &Rc<RefCell<SessionsHost>>) -> Vec<Value> {
    host.borrow().effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| a[0].clone()).collect()
}

fn one_tab(cwd: &str) -> Value {
    json!([{"name":"", "root":{"cwd":cwd}}])
}

fn describe_ws(cx: &mut TestAppContext, staged: &Staged, values: BTreeMap<String, Value>, host: &Rc<RefCell<SessionsHost>>, setup: &str) -> String {
    describe_sessions(cx, staged, "mods/workspaces", values, host, setup)
}

fn run_names(host: &Rc<RefCell<SessionsHost>>) -> Vec<String> {
    runs(host).iter().map(|r| r[0].as_str().unwrap_or_default().to_owned()).collect()
}

fn stored_items(host: &Rc<RefCell<SessionsHost>>) -> Vec<Value> {
    host.borrow().shared.get("workspaces").and_then(|w| w["items"].as_array().cloned()).unwrap_or_default()
}

fn closed(host: &Rc<RefCell<SessionsHost>>) -> bool {
    host.borrow().effects.iter().any(|(n, _)| n == "closeOverlay")
}

#[gpui::test]
fn workspaces_save_keeps_tabs_splits_and_each_agents_newest_unused_session(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mark = json!({ json!([null, "/fixture/project", "claude", "a1"]).to_string(): {"pinned":true} });
    // The second case is a Windows folder with a space, on another machine.
    for (machine, folder, platform, cwd, list) in [
        (Value::Null, "/fixture/project", "linux", "/fixture/project", vec!["session", "list", "--json", "--", "/fixture/project"]),
        (json!("cloud"), "", "windows", "C:\\Users\\me\\my project", vec!["session", "list", "--json", "--on", "cloud", "--", "C:\\Users\\me\\my project"]),
    ] {
        let host = sessions_host(&[("list", session_list())], &[("sessions", mark.clone())]);
        describe_ws(cx, &staged, layout_values(machine.clone(), folder, platform, cwd), &host, "this.save('Work', cx);");
        let h = host.borrow();
        assert_eq!(h.shared["workspaces"]["version"], json!(2), "{machine}");
        let items = h.shared["workspaces"]["items"].as_array().unwrap().clone();
        assert_eq!(items.len(), 1, "{machine}");
        let it = &items[0];
        assert_eq!(it["name"], json!("Work"));
        assert_eq!(it["active"], json!(0));
        assert_eq!(it["spaces"].as_array().unwrap().len(), 1, "the one space that has terminals");
        let sp = &it["spaces"][0];
        assert_eq!((sp["name"].clone(), sp["machine"].clone(), sp["folder"].clone(), sp["activeTab"].clone()), (json!("Here"), machine.clone(), json!(folder), json!(0)));
        assert_eq!(sp["tabs"], saved_tabs(cwd), "{machine}");
        assert!(it["id"].as_str().is_some_and(|id| !id.is_empty()) && it["created"] == it["saved"] && it["saved"].as_f64().is_some_and(|t| t > 1.0), "{it}");
        assert_eq!(h.shared["sessions"], mark, "the Sessions panel's own value is never written");
        assert_eq!(h.cores.iter().filter(|a| **a == list).count(), 1, "one list per folder: {:?}", h.cores);
        assert!(h.cores.iter().all(|a| a[1] == "list"), "saving resumes nothing: {:?}", h.cores);
        drop(h);
        assert_eq!(toasts(&host), vec![json!("Saved “Work”")]);
    }

    // An older core lists nothing: the workspace is kept, its agents without sessions.
    let host = sessions_host(&[("list", core_error("usage"))], &[]);
    describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, "this.save('Work', cx);");
    let mut expected = saved_tabs("/fixture/project");
    expected[0]["root"]["children"][0]["session"] = Value::Null;
    expected[0]["root"]["children"][1]["children"][0]["session"] = Value::Null;
    assert_eq!(stored_items(&host)[0]["spaces"][0]["tabs"], expected);
}

#[gpui::test]
fn workspaces_save_of_an_empty_space_saves_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for tree in [
        json!({"id":"s1", "tabs":[]}),
        json!({"id":"s1", "tabs":[{"id":"tb1", "name":"", "root":{"id":"p5", "type":"block", "content":{"mod":"files"}}}]}),
        json!({"id":"s1", "tabs":[{"id":"tb1", "name":"", "root":{"id":"c1", "type":"row", "children":[]}}]}),
        Value::Null,
    ] {
        let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
        values.insert("tree".into(), tree.clone());
        values.insert("trees".into(), if tree.is_null() { Value::Null } else { json!([tree.clone()]) });
        let host = sessions_host(&[("list", session_list())], &[]);
        // A save that needs nothing from the core finishes in promise jobs alone, which the harness only runs when a
        // timer wakes the script: so each save starts from a timer, the second waits for the first to be done, and a last timer lets the last one finish.
        let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Work', cx); await cx.sleep(100); this.save('', cx); await cx.sleep(100); });";
        describe_ws(cx, &staged, values, &host, setup);
        assert!(!host.borrow().shared.contains_key("workspaces"), "{tree}");
        assert_eq!(toasts(&host), vec![json!("Nothing to save"); 2], "{tree}");
        assert!(host.borrow().cores.is_empty(), "nothing to look up: {:?}", host.borrow().cores);
    }
}

#[gpui::test]
fn workspaces_a_save_without_a_name_takes_the_space_name_and_new_ones_go_first(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let old = [ws_item("w1", "Older", "/fixture/project", one_tab("/a")), ws_item("w2", "Oldest", "/fixture/project", one_tab("/b"))];
    let host = sessions_host(&[("list", session_list())], &[("workspaces", ws_store(&old))]);
    describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, "this.save('  ', cx);");
    let items = stored_items(&host);
    let names: Vec<_> = items.iter().map(|i| i["name"].clone()).collect();
    assert_eq!(names, vec![json!("Here"), json!("Older"), json!("Oldest")], "newest first, the blank name is the space's");
    assert_eq!(&items[1..], &old[..], "the others are as they were");
}

#[gpui::test]
fn workspaces_the_sixth_save_is_refused_and_writes_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let five: Vec<Value> = (1..=5).map(|i| ws_item(&format!("w{i}"), &format!("Space {i}"), "/fixture/project", one_tab("/x"))).collect();
    let stored = ws_store(&five);
    let host = sessions_host(&[("list", session_list())], &[("workspaces", stored.clone())]);
    // Refused before any core call, so it too finishes in promise jobs alone: started from a timer (see the empty-space test).
    let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Sixth', cx); await cx.sleep(100); });";
    let tree = describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, setup);
    assert_eq!(host.borrow().shared["workspaces"], stored, "nothing written, none dropped");
    assert_eq!(toasts(&host), vec![json!("5 workspaces are saved")]);
    assert!(host.borrow().cores.is_empty(), "refused before looking anything up: {:?}", host.borrow().cores);
    assert!(tree.contains("ws-full") && tree.contains("5 saved: delete one or save over one") && !tree.contains("ws-new"), "{tree}");
    assert_eq!(tree.matches("ws-row-").count(), 5, "{tree}");

    // Four saved: the fifth goes in; a stored list of seven shows five.
    let host = sessions_host(&[("list", session_list())], &[("workspaces", ws_store(&five[..4]))]);
    let tree = describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, "this.save('Fifth', cx);");
    assert_eq!(stored_items(&host).len(), 5);
    assert!(tree.contains("ws-full"), "{tree}");
    let seven: Vec<Value> = (1..=7).map(|i| ws_item(&format!("w{i}"), &format!("Space {i}"), "/fixture/project", one_tab("/x"))).collect();
    let host = sessions_host(&[], &[("workspaces", ws_store(&seven))]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert_eq!(tree.matches("ws-row-").count(), 5, "{tree}");
    assert!(tree.contains("ws-row-w5") && !tree.contains("ws-row-w6"), "the first five: {tree}");
}

#[gpui::test]
fn workspaces_save_over_and_delete_need_a_second_click(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let items = [ws_item("w1", "Work", "/fixture/project", one_tab("/old")), ws_item("w2", "Other", "/fixture/project", one_tab("/older"))];
    let stored = ws_store(&items);
    let values = || layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project");
    let try_setup = |setup: &str, cx: &mut TestAppContext| {
        let host = sessions_host(&[("list", session_list())], &[("workspaces", stored.clone()), ("sessions", json!({"keep":1}))]);
        let tree = describe_ws(cx, &staged, values(), &host, setup);
        (host, tree)
    };
    // One click: asks in the row (no dialog), changes nothing.
    for (setup, word) in [("this.ask('over', 'w1', cx);", "Replace?"), ("this.ask('delete', 'w1', cx);", "Delete?")] {
        let (host, tree) = try_setup(setup, cx);
        assert_eq!(host.borrow().shared["workspaces"], stored, "{setup}");
        assert!(tree.contains(word), "{setup}: {tree}");
        assert!(!host.borrow().effects.iter().any(|(n, _)| n == "openOverlay" || n == "notify"), "{setup}: {:?}", host.borrow().effects);
    }
    // Two clicks on "Save over": that workspace gets the shown space's tabs, keeps its id, name and creation, and moves up.
    let (host, _) = try_setup("this.ask('over', 'w2', cx); this.ask('over', 'w2', cx); this.ask('over', 'w2', cx);", cx);
    let saved = stored_items(&host);
    assert_eq!(saved.iter().map(|i| i["id"].clone()).collect::<Vec<_>>(), vec![json!("w2"), json!("w1")]);
    assert_eq!((saved[0]["name"].clone(), saved[0]["created"].clone(), saved[0]["spaces"][0]["tabs"].clone()), (json!("Other"), json!(1), saved_tabs("/fixture/project")));
    assert!(saved[0]["saved"].as_f64().is_some_and(|t| t > 1.0), "{}", saved[0]);
    assert_eq!(saved[1], items[0], "the other is as it was");
    assert_eq!(toasts(&host), vec![json!("Saved “Other”")], "a third click while saving does nothing");
    assert_eq!(host.borrow().shared["sessions"], json!({"keep":1}));
    // Two clicks on the bin remove it; a click elsewhere in between starts the question again.
    let (host, _) = try_setup("this.ask('delete', 'w1', cx); this.ask('delete', 'w1', cx);", cx);
    assert_eq!(host.borrow().shared["workspaces"], ws_store(&items[1..]));
    let (host, _) = try_setup("this.ask('delete', 'w1', cx); this.ask('delete', 'w2', cx); this.ask('over', 'w2', cx);", cx);
    assert_eq!(host.borrow().shared["workspaces"], stored, "each click changed what was being asked");
    let (host, _) = try_setup("this.ask('delete', 'gone', cx); this.ask('delete', 'gone', cx);", cx);
    assert_eq!(host.borrow().shared["workspaces"], stored, "a workspace that is not there is not asked about");
    // Deleting the last one leaves an empty list and says how to start.
    let one = ws_store(&items[..1]);
    let host = sessions_host(&[], &[("workspaces", one)]);
    let tree = describe_ws(cx, &staged, values(), &host, "this.ask('delete', 'w1', cx); this.ask('delete', 'w1', cx);");
    assert_eq!(host.borrow().shared["workspaces"], ws_store(&[]));
    assert!(tree.contains("No workspaces yet") && tree.contains("ws-new"), "{tree}");
}

#[gpui::test]
fn workspaces_dialog_lists_names_counts_and_asks_nothing_of_the_core_while_drawing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let items = [ws_item("w1", "Work", "/fixture/project", saved_tabs("/fixture/project")), ws_item("w2", "One pane", "/fixture/project", one_tab("/x"))];
    let host = sessions_host(&[], &[("workspaces", ws_store(&items))]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    for text in ["Workspaces", "ws-row-w1", "Work", "1 space \u{b7} 2 tabs \u{b7} 4 panes", "ws-row-w2", "One pane", "1 space \u{b7} 1 tab \u{b7} 1 pane", "ws-over-w1", "Save over", "ws-del-w2", "ws-new", "New\u{2026}"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    for line in tree.lines().filter(|l| l.contains("\"ws-row-")) {
        assert!(line.contains(":on_click(fn)"), "a click on a row restores it: {line}");
    }
    let h = host.borrow();
    assert!(h.cores.is_empty() && h.execs.is_empty(), "drawing asks the core nothing: {:?} {:?}", h.cores, h.execs);
    assert!(!h.effects.iter().any(|(n, _)| n == "run"), "{:?}", h.effects);
    assert_eq!(h.shared["workspaces"], ws_store(&items), "drawing writes nothing back");
}

#[gpui::test]
fn workspaces_naming_a_new_one_asks_for_a_name_and_a_busy_dialog_turns_its_buttons_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = sessions_host(&[], &[("workspaces", ws_store(&[ws_item("w1", "Work", "/fixture/project", one_tab("/x"))]))]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, "this.askName();");
    assert!(tree.contains("ws-name-save") && tree.contains("ws-name-cancel") && !tree.contains("\"ws-new\""), "{tree}");
    // While it restores, nothing can be pressed: the row, Save over and the bin are gone and the footer says so.
    let host = sessions_host(&[], &[("workspaces", ws_store(&[ws_item("w1", "Work", "/fixture/project", one_tab("/x"))]))]);
    host.borrow_mut().stuck = true;
    let setup = format!("this.open({}, cx);", ws_item("w1", "Work", "/fixture/project", one_tab("/x")));
    let (window, mut session) = load_sessions(cx, &staged, "mods/workspaces", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    advance(cx, 100);
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    assert!(tree.contains("Restoring\u{2026}") && tree.contains("ws-busy"), "{tree}");
    assert!(!tree.contains("ws-over-w1") && !tree.contains("ws-del-w1") && !tree.contains("ws-new"), "{tree}");
    assert!(!tree.lines().any(|l| l.contains("\"ws-row-w1\"") && l.contains(":on_click(fn)")), "{tree}");
    advance(cx, 11_000);
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
}

#[gpui::test]
fn workspaces_restore_into_the_open_space_selects_it_and_resumes_each_session_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut tabs = saved_tabs("/fixture/project");
    // Both agents saved with one session: the second starts fresh.
    tabs[0]["root"]["children"][1]["children"][0]["session"] = json!("a2");
    // The saved panes' core addresses are not running here, so nothing counts as open.
    let item = ws_item("w1", "Work", "/fixture/project", tabs);
    let argv = json!(["claude", "--resume", "a2"]);
    let host = sessions_host(&[("list", session_list()), ("resume", core_ok(json!({"argv":argv})))], &[("workspaces", ws_store(&[item.clone()]))]);
    let setup = format!("this.open({item}, cx);");
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    assert_eq!(runs(&host), vec![
        json!(["tab.new", {"space":"s1", "name":"Agents", "folder":"/fixture/project", "argv":argv}]),
        json!(["pane.focus", {"pane":"rp1"}]),
        json!(["terminal.open", {"folder":"/fixture/project", "argv":["claude", "--model", "opus"], "place":"right"}]),
        json!(["pane.focus", {"pane":"rp2"}]),
        json!(["terminal.open", {"folder":"/fixture/project/web", "place":"down"}]),
        json!(["tab.new", {"space":"s1", "folder":"/fixture/project"}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"s1"}]),
    ]);
    let h = host.borrow();
    assert_eq!(h.cores.iter().filter(|a| a[1] == "resume").cloned().collect::<Vec<_>>(), vec![vec!["session", "resume", "--json", "--", "claude", "a2"]]);
    drop(h);
    assert_eq!(toasts(&host), vec![json!("Restored “Work”")], "one toast says what came back");
    let h = host.borrow();
    assert!(tree.contains("ws-row-w1") && tree.contains("Work"), "{tree}");
    drop(h);
    assert!(closed(&host), "the dialog closes when it is done");
}

#[gpui::test]
fn workspaces_save_marks_a_program_pane_so_it_starts_again_and_leaves_a_plain_shell_unmarked(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let wrapped = json!(["zsh", "-ic", "\"$@\"; exec \"$0\" -i", "zsh", "nvim", "a.txt"]);
    let mut values = layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project");
    let terminals = values.get_mut("terminals").unwrap().as_array_mut().unwrap();
    terminals[2] = json!({"address":"t3", "argv":wrapped, "labels":{}, "state":"live", "program":{"key":"nvim", "shell":false, "agent":false}});
    terminals[3] = json!({"address":"t4", "argv":["bash"], "labels":{}, "state":"live", "program":{"key":"shell", "shell":true, "agent":false}});
    let host = sessions_host(&[("list", session_list())], &[]);
    describe_ws(cx, &staged, values, &host, "this.save('Work', cx);");
    let tabs = stored_items(&host)[0]["spaces"][0]["tabs"].clone();
    assert_eq!(tabs[0]["root"]["children"][1]["children"][1], json!({"cwd":"/fixture/project/web", "argv":wrapped, "terminal":"t3", "shell":false}));
    assert_eq!(tabs[1]["root"], json!({"cwd":null, "argv":["bash"], "terminal":"t4"}), "a plain shell carries no mark");
}

#[gpui::test]
fn workspaces_restore_starts_a_program_pane_from_its_saved_argv_and_a_plain_shell_by_default(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let wrapped = json!(["zsh", "-ic", "\"$@\"; exec \"$0\" -i", "zsh", "nvim", "a.txt"]);
    let tabs = json!([
        {"name":"Edit", "root":{"split":"right", "children":[
            {"cwd":"/fixture/project/src", "argv":wrapped, "terminal":"x1", "shell":false},
            {"cwd":"/fixture/project/web", "argv":["htop"], "terminal":"x2", "shell":false}
        ]}},
        {"name":"", "root":{"cwd":"/fixture/project", "argv":["bash"], "terminal":"x3"}}
    ]);
    let item = ws_item("w1", "Work", "/fixture/project", tabs);
    let host = sessions_host(&[], &[("workspaces", ws_store(&[item.clone()]))]);
    let setup = format!("this.open({item}, cx);");
    describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    assert_eq!(runs(&host), vec![
        json!(["tab.new", {"space":"s1", "name":"Edit", "folder":"/fixture/project/src", "argv":["nvim", "a.txt"]}]),
        json!(["pane.focus", {"pane":"rp1"}]),
        json!(["terminal.open", {"folder":"/fixture/project/web", "argv":["htop"], "place":"right"}]),
        json!(["tab.new", {"space":"s1", "folder":"/fixture/project"}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"s1"}]),
    ]);
}

#[gpui::test]
fn workspaces_restore_unwraps_the_windows_shell_wrapper_to_the_program_inside(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The exact line src/programs.rs powershell_line builds for ping -t "a b" (an argument with a space is quoted twice).
    let line = format!(
        "{}{}{}",
        "& { $PSNativeCommandArgumentPassing = 'Legacy'; $p = 'ping'; $a = @('-t', '\"a b\"'",
        r"); if ((Get-Command $p -ErrorAction Ignore | Select-Object -First 1).Extension -in '.cmd', '.bat') { $a = $a -replace '\r?\n', ' ' }; & $p @a }",
        ""
    );
    let wrapped = json!(["pwsh.exe", "-NoExit", "-Command", line]);
    // Anything else of that length is not this wrapper: it is started as it is.
    let other = json!(["pwsh.exe", "-NoExit", "-Command", "ping -t"]);
    let tabs = json!([
        {"name":"Ping", "root":{"cwd":"C:\\Users\\me\\my project", "argv":wrapped, "terminal":"x1", "shell":false}},
        {"name":"Other", "root":{"cwd":"C:\\Users\\me", "argv":other, "terminal":"x2", "shell":false}}
    ]);
    let item = ws_item("w1", "Work", "C:\\Users\\me\\my project", tabs);
    let host = sessions_host(&[], &[("workspaces", ws_store(&[item.clone()]))]);
    let setup = format!("this.open({item}, cx);");
    describe_ws(cx, &staged, sessions_values(Value::Null, "C:\\Users\\me\\my project", "windows"), &host, &setup);
    assert_eq!(runs(&host), vec![
        json!(["tab.new", {"space":"s1", "name":"Ping", "folder":"C:\\Users\\me\\my project", "argv":["ping", "-t", "a b"]}]),
        json!(["tab.new", {"space":"s1", "name":"Other", "folder":"C:\\Users\\me", "argv":other}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"s1"}]),
    ]);
}

#[gpui::test]
fn workspaces_dialog_is_as_tall_as_its_rows_and_shows_its_empty_text(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The dialog opens with no height, so it fits its content: nothing in it may be flex_1 (that collapses to nothing).
    for stored in [vec![], vec![ws_item("w1", "Work", "/fixture/project", one_tab("/x"))]] {
        let host = sessions_host(&[], &[("workspaces", ws_store(&stored))]);
        let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
        assert!(tree.contains(if stored.is_empty() { "No workspaces yet" } else { "ws-row-w1" }), "{tree}");
        let root = tree.lines().find(|l| l.contains(":id[Str(\"workspaces\")]")).unwrap();
        assert!(root.contains(".w_full") && !root.contains(".size_full") && !root.contains(".h_full"), "{root}");
        let list = tree.lines().find(|l| l.contains(".overflow_y") || l.contains(":overflow_y")).unwrap();
        assert!(list.contains(".max_h[Number(300.0)]") && !list.contains(".flex_1"), "{list}");
    }
}

// Two spaces on two machines: s1 (this computer; tabs tb1 and tb2) and s2 on `cloud` (tb3 an agent, tb4 shown), s2 shown.
fn window_values() -> BTreeMap<String, Value> {
    let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
    with_cloud(&mut values);
    values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"Here","named":true,"folder":"/fixture/project","machine":null,"branch":null,"active":false,"status":null,"tabs":[{"id":"tb1","active":true}, {"id":"tb2","active":false}]},
        {"id":"s2","index":2,"name":"Server","named":true,"folder":"/srv/app","machine":"cloud","branch":null,"active":true,"status":null,"tabs":[{"id":"tb3","active":false}, {"id":"tb4","active":true}]}
    ]));
    let trees = json!([
        {"id":"s1", "tabs":[{"id":"tb1", "name":"One", "root":block("p1", "t1")}, {"id":"tb2", "name":"Two", "root":block("p2", "t2")}]},
        {"id":"s2", "tabs":[{"id":"tb3", "name":"Agent", "root":block("p3", "c3")}, {"id":"tb4", "name":"Shell", "root":block("p4", "c4")}]}
    ]);
    values.insert("trees".into(), trees);
    values.insert("panes".into(), json!([
        {"pane":"p1", "terminal":"t1", "tab":"tb1", "cwd":"/fixture/project"}, {"pane":"p2", "terminal":"t2", "tab":"tb2", "cwd":"/fixture/project/web"},
        {"pane":"p3", "terminal":"c3", "tab":"tb3", "cwd":"/srv/app"}, {"pane":"p4", "terminal":"c4", "tab":"tb4", "cwd":"/srv/app"}
    ]));
    values.insert("terminals".into(), json!([
        {"address":"t1", "argv":["bash"], "labels":{}, "state":"live"}, {"address":"t2", "argv":["bash"], "labels":{}, "state":"live"},
        {"address":"c3", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live"}, {"address":"c4", "argv":["bash"], "labels":{}, "state":"live"}
    ]));
    values
}

#[gpui::test]
fn workspaces_save_the_whole_window_every_space_on_every_machine_with_the_shown_space_and_tabs(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = sessions_host(&[("list", session_list())], &[]);
    // The first space has no agent, so the save starts with an await on nothing: promise jobs alone, which the harness
    // only runs when a timer wakes the script (see the empty-space test). Started from a timer.
    let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Both', cx); await cx.sleep(200); });";
    let tree = describe_ws(cx, &staged, window_values(), &host, setup);
    let items = stored_items(&host);
    assert_eq!(items.len(), 1);
    let it = &items[0];
    assert_eq!((it["name"].clone(), it["active"].clone()), (json!("Both"), json!(1)), "the shown space is the second");
    let spaces = it["spaces"].as_array().unwrap();
    assert_eq!(spaces.len(), 2, "{it}");
    assert_eq!((spaces[0]["name"].clone(), spaces[0]["machine"].clone(), spaces[0]["folder"].clone(), spaces[0]["activeTab"].clone()), (json!("Here"), Value::Null, json!("/fixture/project"), json!(0)));
    assert_eq!((spaces[1]["name"].clone(), spaces[1]["machine"].clone(), spaces[1]["folder"].clone(), spaces[1]["activeTab"].clone()), (json!("Server"), json!("cloud"), json!("/srv/app"), json!(1)), "its second tab was shown");
    assert_eq!(spaces[0]["tabs"], json!([{"name":"One", "root":{"cwd":"/fixture/project", "argv":["bash"], "terminal":"t1"}}, {"name":"Two", "root":{"cwd":"/fixture/project/web", "argv":["bash"], "terminal":"t2"}}]));
    assert_eq!(spaces[1]["tabs"][0]["root"], json!({"agent":"claude", "session":"a2", "argv":["claude"], "cwd":"/srv/app", "terminal":"c3"}), "the agent keeps its session, asked of the machine it runs on");
    assert!(host.borrow().cores.contains(&vec!["session".into(), "list".into(), "--json".into(), "--on".into(), "cloud".into(), "--".into(), "/srv/app".into()]), "{:?}", host.borrow().cores);
    assert!(tree.contains("2 spaces \u{b7} 4 tabs \u{b7} 4 panes"), "{tree}");
    // Spaces with no terminal are left out, and with none at all nothing is saved.
    let mut values = window_values();
    values.insert("trees".into(), json!([{"id":"s1", "tabs":[]}, {"id":"s2", "tabs":[{"id":"tb4", "name":"", "root":{"id":"x", "type":"block", "content":{"mod":"files"}}}]}]));
    let host = sessions_host(&[("list", session_list())], &[]);
    describe_ws(cx, &staged, values, &host, "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Nothing', cx); await cx.sleep(100); });");
    assert!(!host.borrow().shared.contains_key("workspaces"));
    assert_eq!(toasts(&host), vec![json!("Nothing to save")]);
}

#[gpui::test]
fn workspaces_restore_a_whole_window_in_order_reuses_matching_spaces_and_shows_the_saved_space_and_tabs(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let a = json!({"name":"A", "machine":null, "folder":"/a", "activeTab":0, "tabs":[{"name":"", "root":{"cwd":"/a"}}]});
    let b = json!({"name":"B", "machine":null, "folder":"/b", "activeTab":1, "tabs":[{"name":"T1", "root":{"cwd":"/b"}}, {"name":"T2", "root":{"cwd":"/b/x"}}]});
    let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":1, "spaces":[a, b]});
    // An empty window: both spaces are made in order, each saved tab is shown, then the saved space.
    let mut values = sessions_values(Value::Null, "/none", "linux");
    values.insert("spaces".into(), json!([]));
    let host = sessions_host(&[], &[("workspaces", ws_store(&[item.clone()]))]);
    describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["space.new", {"name":"A", "folder":"/a"}]),
        json!(["space.new", {"name":"B", "folder":"/b", "tab":"T1"}]),
        json!(["tab.new", {"space":"rs2", "name":"T2", "folder":"/b/x"}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["tab.select", {"id":"rt3"}]),
        json!(["space.select", {"id":"rs2"}]),
    ]);
    assert_eq!(toasts(&host), vec![json!("Restored “Work”")]);
    // A space that is open already (same machine and folder) is filled in, not made again.
    let host = sessions_host(&[], &[("workspaces", ws_store(&[item.clone()]))]);
    describe_ws(cx, &staged, sessions_values(Value::Null, "/a", "linux"), &host, &format!("this.open({item}, cx);"));
    assert_eq!(run_names(&host), vec!["tab.new", "space.new", "tab.new", "tab.select", "tab.select", "space.select"], "{:?}", runs(&host));
    assert_eq!(runs(&host)[0], json!(["tab.new", {"space":"s1", "folder":"/a"}]));
    assert_eq!(runs(&host).iter().filter(|r| r[0] == "space.new").count(), 1, "only B is made");
}

#[gpui::test]
fn workspaces_restore_skips_the_spaces_of_a_machine_that_is_not_connected_and_says_so_in_one_toast(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let local = json!({"name":"A", "machine":null, "folder":"/a", "activeTab":0, "tabs":[{"name":"", "root":{"cwd":"/a"}}]});
    let remote = |folder: &str| json!({"name":"R", "machine":"h0x-gcp", "folder":folder, "activeTab":0, "tabs":[{"name":"", "root":{"cwd":folder}}]});
    let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":1, "spaces":[local, remote("/srv/one"), remote("/srv/two")]});
    let mut values = sessions_values(Value::Null, "/none", "linux");
    values.insert("spaces".into(), json!([]));
    let host = sessions_host(&[], &[]);
    describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["space.new", {"name":"A", "folder":"/a"}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"rs1"}]),
    ], "nothing is made on the machine that is not there; the saved shown space is gone, so the first that came back is shown");
    let said = notes(&host);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0]["title"], json!("Restored “Work” in part"));
    assert_eq!(said[0]["body"], json!("h0x-gcp isn't connected: 2 spaces skipped. 1 space, 1 new tab"));
    assert!(closed(&host));
    // Every space skipped: nothing runs and the toast says nothing came back.
    let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":0, "spaces":[remote("/srv/one")]});
    let host = sessions_host(&[], &[]);
    describe_ws(cx, &staged, sessions_values(Value::Null, "/none", "linux"), &host, &format!("this.open({item}, cx);"));
    assert!(runs(&host).is_empty(), "{:?}", runs(&host));
    assert_eq!(notes(&host)[0]["title"], json!("Couldn't restore “Work”"));
}

#[gpui::test]
fn workspaces_an_older_one_space_save_still_restores_and_a_damaged_new_one_is_dropped(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let v1 = json!({"id":"old", "name":"Old", "created":1, "saved":1, "machine":null, "folder":"/fixture/project", "space":"Here", "tabs":one_tab("/fixture/project")});
    let good = json!({"id":"b", "name":"B", "created":1, "saved":1, "active":3, "spaces":[null, 5, {"tabs":[]}, {"name":"S", "machine":7, "folder":"/f", "activeTab":9, "tabs":one_tab("/f")}]});
    let stored = json!({"version":2, "items":[
        v1.clone(), {"id":"a", "name":"A", "spaces":"x"}, good, {"id":"c", "name":"C", "spaces":[]}, {"id":"d", "name":"D", "spaces":[{"tabs":"x"}]}
    ]});
    let host = sessions_host(&[], &[("workspaces", stored)]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &format!("this.open({v1}, cx);"));
    assert!(tree.contains("ws-row-old") && tree.contains("ws-row-b") && !tree.contains("ws-row-a") && !tree.contains("ws-row-c") && !tree.contains("ws-row-d"), "{tree}");
    assert!(tree.contains("1 space"), "{tree}");
    // The version 1 item (one space) restores as a workspace of one space.
    assert_eq!(run_names(&host), vec!["tab.new", "tab.select", "space.select"], "{:?}", runs(&host));
}

// ---- Workspaces v2 (ADR-095): edge cases of the whole-window save and restore ----

// A saved space of a whole-window workspace, its first tab shown.
fn ws_space(name: &str, machine: Value, folder: &str, tabs: Value) -> Value {
    json!({"name":name, "machine":machine, "folder":folder, "activeTab":0, "tabs":tabs})
}

// A window with no space open, on `platform`.
fn empty_window(platform: &str) -> BTreeMap<String, Value> {
    let mut values = sessions_values(Value::Null, "/none", platform);
    values.insert("spaces".into(), json!([]));
    values
}

// A window of `n` spaces on this computer: space i is "S<i>" in /s<i> with one shell tab; space `shown` is shown.
fn many_spaces(n: usize, shown: usize) -> BTreeMap<String, Value> {
    let mut values = sessions_values(Value::Null, "/s0", "linux");
    let spaces: Vec<Value> = (0..n)
        .map(|i| json!({"id":format!("s{i}"),"index":(i + 1),"name":format!("S{i}"),"named":true,"folder":format!("/s{i}"),"machine":null,"branch":null,"active":(i == shown),"status":null,"tabs":[{"id":format!("tb{i}"),"active":true}]}))
        .collect();
    let trees: Vec<Value> = (0..n).map(|i| json!({"id":format!("s{i}"), "tabs":[{"id":format!("tb{i}"), "name":"", "root":block(&format!("p{i}"), &format!("t{i}"))}]})).collect();
    let panes: Vec<Value> = (0..n).map(|i| json!({"pane":format!("p{i}"), "terminal":format!("t{i}"), "tab":format!("tb{i}"), "cwd":format!("/s{i}")})).collect();
    let terminals: Vec<Value> = (0..n).map(|i| json!({"address":format!("t{i}"), "argv":["bash"], "labels":{}, "state":"live"})).collect();
    values.insert("spaces".into(), json!(spaces));
    values.insert("trees".into(), json!(trees));
    values.insert("panes".into(), json!(panes));
    values.insert("terminals".into(), json!(terminals));
    values
}

// Two spaces on the same folder of this computer: s1 "A1" (t1 in tb1) and s2 "A2" (t2 in tb2), s2 shown.
fn twin_values() -> BTreeMap<String, Value> {
    let mut values = sessions_values(Value::Null, "/a", "linux");
    values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"A1","named":true,"folder":"/a","machine":null,"branch":null,"active":false,"status":null,"tabs":[{"id":"tb1","active":true}]},
        {"id":"s2","index":2,"name":"A2","named":true,"folder":"/a","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb2","active":true}]}
    ]));
    values.insert("trees".into(), json!([
        {"id":"s1", "tabs":[{"id":"tb1", "name":"", "root":block("p1", "t1")}]},
        {"id":"s2", "tabs":[{"id":"tb2", "name":"", "root":block("p2", "t2")}]}
    ]));
    values.insert("panes".into(), json!([{"pane":"p1", "terminal":"t1", "tab":"tb1", "cwd":"/a"}, {"pane":"p2", "terminal":"t2", "tab":"tb2", "cwd":"/a/web"}]));
    values.insert("terminals".into(), json!([{"address":"t1", "argv":["bash"], "labels":{}, "state":"live"}, {"address":"t2", "argv":["bash"], "labels":{}, "state":"live"}]));
    values
}

// What `twin_values` saves.
fn twin_saved() -> Value {
    json!([
        {"name":"A1", "machine":null, "folder":"/a", "activeTab":0, "tabs":[{"name":"", "root":{"cwd":"/a", "argv":["bash"], "terminal":"t1"}}]},
        {"name":"A2", "machine":null, "folder":"/a", "activeTab":0, "tabs":[{"name":"", "root":{"cwd":"/a/web", "argv":["bash"], "terminal":"t2"}}]}
    ])
}

fn never_closes(host: &Rc<RefCell<SessionsHost>>) -> bool {
    run_names(host).iter().all(|n| !n.contains("close"))
}

#[gpui::test]
fn workspaces_restore_with_the_active_space_or_tab_out_of_range_shows_the_first(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let a = ws_space("A", Value::Null, "/a", one_tab("/a"));
    let two = json!([{"name":"T1", "root":{"cwd":"/b"}}, {"name":"T2", "root":{"cwd":"/b/x"}}]);
    // (active, B's activeTab) -> (B's tab shown, space shown). A is rs1 (tab rt1); B is rs2 (tabs rt2, rt3).
    for (active, tab, shown_tab, shown_space) in [
        (json!(1), json!(1), "rt3", "rs2"),
        (json!(2), json!(2), "rt2", "rs1"),
        (json!(5), json!(7), "rt2", "rs1"),
        (json!(-1), json!(-1), "rt2", "rs1"),
        (json!("1"), json!(1.5), "rt2", "rs1"),
        (Value::Null, Value::Null, "rt2", "rs1"),
    ] {
        let mut b = ws_space("B", Value::Null, "/b", two.clone());
        b["activeTab"] = tab.clone();
        let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":active.clone(), "spaces":[a.clone(), b]});
        let host = sessions_host(&[], &[]);
        describe_ws(cx, &staged, empty_window("linux"), &host, &format!("this.open({item}, cx);"));
        assert_eq!(runs(&host), vec![
            json!(["space.new", {"name":"A", "folder":"/a"}]),
            json!(["space.new", {"name":"B", "folder":"/b", "tab":"T1"}]),
            json!(["tab.new", {"space":"rs2", "name":"T2", "folder":"/b/x"}]),
            json!(["tab.select", {"id":"rt1"}]),
            json!(["tab.select", {"id":shown_tab}]),
            json!(["space.select", {"id":shown_space}]),
        ], "active {active}, activeTab {tab}");
        assert_eq!(toasts(&host), vec![json!("Restored “Work”")], "active {active}, activeTab {tab}");
    }
}

#[gpui::test]
fn workspaces_restore_the_active_index_follows_its_space_past_a_damaged_one(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let spaces = json!([ws_space("A", Value::Null, "/a", one_tab("/a")), {"name":"Bad", "tabs":[]}, ws_space("C", Value::Null, "/c", one_tab("/c"))]);
    // The saved shown space is C (index 2): it is C that is shown. The damaged one was shown: the first is.
    for (active, shown) in [(2, "rs2"), (1, "rs1")] {
        let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":active, "spaces":spaces.clone()});
        let host = sessions_host(&[], &[]);
        describe_ws(cx, &staged, empty_window("linux"), &host, &format!("this.open({item}, cx);"));
        assert_eq!(runs(&host), vec![
            json!(["space.new", {"name":"A", "folder":"/a"}]),
            json!(["space.new", {"name":"C", "folder":"/c"}]),
            json!(["tab.select", {"id":"rt1"}]),
            json!(["tab.select", {"id":"rt2"}]),
            json!(["space.select", {"id":shown}]),
        ], "active {active}");
    }
}

#[gpui::test]
fn workspaces_keep_at_most_thirty_spaces(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // A stored item of 31 spaces reads as its first 30.
    let spaces: Vec<Value> = (0..31).map(|i| ws_space(&format!("S{i}"), Value::Null, &format!("/s{i}"), one_tab("/x"))).collect();
    let item = json!({"id":"w1", "name":"Big", "created":1, "saved":1, "active":30, "spaces":spaces});
    let host = sessions_host(&[], &[("workspaces", ws_store(&[item]))]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert!(tree.contains("30 spaces \u{b7} 30 tabs \u{b7} 30 panes"), "{tree}");
    // A window of 31 spaces saves its first 30 in order; 30 exactly saves all of them.
    for (n, kept) in [(31, 30), (30, 30), (29, 29)] {
        let host = sessions_host(&[], &[]);
        let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Big', cx); await cx.sleep(200); });";
        describe_ws(cx, &staged, many_spaces(n, 0), &host, setup);
        let items = stored_items(&host);
        assert_eq!(items.len(), 1, "{n}: {:?}", toasts(&host));
        let saved = items[0]["spaces"].as_array().unwrap();
        assert_eq!(saved.len(), kept, "{n}");
        let folders: Vec<Value> = saved.iter().map(|s| s["folder"].clone()).collect();
        assert_eq!(folders, (0..kept).map(|i| json!(format!("/s{i}"))).collect::<Vec<_>>(), "{n}: in the sidebar's order");
        assert_eq!(items[0]["active"], json!(0), "{n}");
        assert_eq!(toasts(&host), vec![json!("Saved “Big”")], "{n}");
    }
}

#[gpui::test]
fn workspaces_save_without_a_name_when_the_shown_space_is_past_the_thirtieth(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The shown space is the 31st, which is not kept: the save still stores the first 30 and does not stop.
    let host = sessions_host(&[], &[]);
    let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('', cx); await cx.sleep(200); });";
    describe_ws(cx, &staged, many_spaces(31, 30), &host, setup);
    let said = toasts(&host);
    assert!(said.len() == 1 && said[0].as_str().is_some_and(|t| t.starts_with("Saved")), "{said:?}");
    let items = stored_items(&host);
    assert_eq!(items.len(), 1, "{said:?}");
    assert_eq!(items[0]["spaces"].as_array().map(Vec::len), Some(30));
}

#[gpui::test]
fn workspaces_a_save_rewrites_older_one_space_items_as_version_two_and_loses_none(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let v1 = json!({"id":"old", "name":"Old", "created":1, "saved":1, "machine":null, "folder":"/fixture/project", "space":"Old space", "tabs":one_tab("/fixture/project")});
    let v2 = ws_item("b", "B", "/b", one_tab("/b"));
    // A store still marked version 1 that already holds a version 2 item.
    let host = sessions_host(&[("list", session_list())], &[("workspaces", json!({"version":1, "items":[v1, v2.clone()]}))]);
    let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('New', cx); await cx.sleep(200); });";
    let tree = describe_ws(cx, &staged, window_values(), &host, setup);
    assert_eq!(toasts(&host), vec![json!("Saved “New”")]);
    assert_eq!(host.borrow().shared["workspaces"]["version"], json!(2));
    let items = stored_items(&host);
    assert_eq!(items.iter().map(|i| i["name"].clone()).collect::<Vec<_>>(), vec![json!("New"), json!("Old"), json!("B")]);
    assert_eq!(items[1], json!({"id":"old", "name":"Old", "created":1, "saved":1, "active":0, "spaces":[
        {"name":"Old space", "machine":null, "folder":"/fixture/project", "activeTab":0, "tabs":one_tab("/fixture/project")}
    ]}), "the older item is kept, now of one space");
    assert_eq!(items[2], v2);
    assert!(tree.contains("ws-row-old") && tree.contains("ws-row-b"), "{tree}");
}

#[gpui::test]
fn workspaces_the_limit_of_five_counts_items_of_both_versions_and_not_damaged_ones(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let v1 = |id: &str| json!({"id":id, "name":id, "created":1, "saved":1, "machine":null, "folder":"/x", "space":"X", "tabs":one_tab("/x")});
    let wide = |id: &str| json!({"id":id, "name":id, "created":1, "saved":1, "active":1, "spaces":[ws_space("A", Value::Null, "/a", one_tab("/a")), ws_space("B", json!("cloud"), "/b", one_tab("/b"))]});
    let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Sixth', cx); await cx.sleep(200); });";
    // Five: two of version 1, three of two spaces. Refused, nothing written.
    let stored = ws_store(&[v1("o1"), wide("w1"), v1("o2"), wide("w2"), wide("w3")]);
    let host = sessions_host(&[("list", session_list())], &[("workspaces", stored.clone())]);
    let tree = describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, setup);
    assert_eq!(host.borrow().shared["workspaces"], stored);
    assert_eq!(toasts(&host), vec![json!("5 workspaces are saved")]);
    assert!(tree.contains("2 spaces \u{b7} 2 tabs \u{b7} 2 panes"), "{tree}");
    // Five stored but one damaged reads as four: the save goes in and the damaged one is gone.
    let stored = ws_store(&[v1("o1"), wide("w1"), json!({"id":"bad", "name":"Bad", "spaces":[{"tabs":[]}]}), wide("w2"), wide("w3")]);
    let host = sessions_host(&[("list", session_list())], &[("workspaces", stored)]);
    describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, setup);
    assert_eq!(toasts(&host), vec![json!("Saved “Sixth”")]);
    let ids: Vec<Value> = stored_items(&host).iter().map(|i| i["id"].clone()).collect();
    assert_eq!(ids.len(), 5, "{ids:?}");
    assert_eq!(&ids[1..], &[json!("o1"), json!("w1"), json!("w2"), json!("w3")]);
}

#[gpui::test]
fn workspaces_restore_skips_a_machine_named_in_unicode_that_is_not_ready_and_shows_the_first_restored_space(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let far = "café-東京";
    let remote = ws_space("Ünï", json!(far), "/srv/ünï", one_tab("/srv/ünï"));
    let local = ws_space("A", Value::Null, "/a", one_tab("/a"));
    // The machine is listed but not ready; the saved shown space is on it (index 0): the first restored one is shown.
    let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":0, "spaces":[remote.clone(), local]});
    let mut values = empty_window("linux");
    values.insert("machines".into(), json!([{"name":null, "layout":"ready"}, {"name":far, "layout":"connecting"}]));
    let host = sessions_host(&[], &[]);
    describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["space.new", {"name":"A", "folder":"/a"}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"rs1"}]),
    ]);
    let said = notes(&host);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0]["title"], json!("Restored “Work” in part"));
    assert_eq!(said[0]["body"], json!("café-東京 isn't connected: 1 space skipped. 1 space, 1 new tab"));
    // Ready: the space is made on it.
    let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":0, "spaces":[remote]});
    let mut values = empty_window("linux");
    values.insert("machines".into(), json!([{"name":null, "layout":"ready"}, {"name":far, "layout":"ready"}]));
    let host = sessions_host(&[], &[]);
    describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["space.new", {"name":"Ünï", "folder":"/srv/ünï", "machine":far}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"rs1"}]),
    ]);
    assert_eq!(toasts(&host), vec![json!("Restored “Work”")]);
}

#[gpui::test]
fn workspaces_restore_matches_windows_folders_whatever_their_case_slashes_or_trailing_slash(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tabs = json!([{"name":"", "root":{"cwd":"C:\\Users\\Me\\My Project\\src"}}]);
    for saved in ["c:/users/me/my project/", "C:\\USERS\\ME\\MY PROJECT\\", "C:\\Users\\Me\\My Project"] {
        let item = ws_on("w1", "Work", Value::Null, "Mine", saved, tabs.clone());
        let host = sessions_host(&[], &[]);
        describe_ws(cx, &staged, sessions_values(Value::Null, "C:\\Users\\Me\\My Project", "windows"), &host, &format!("this.open({item}, cx);"));
        assert_eq!(runs(&host), vec![
            json!(["tab.new", {"space":"s1", "folder":"C:\\Users\\Me\\My Project\\src"}]),
            json!(["tab.select", {"id":"rt1"}]),
            json!(["space.select", {"id":"s1"}]),
        ], "{saved}");
        assert!(never_closes(&host), "{saved}");
    }
    // Elsewhere case counts; a trailing slash does not.
    for (saved, made) in [("/home/me/my project", true), ("/home/me/My Project/", false)] {
        let item = ws_on("w1", "Work", Value::Null, "Mine", saved, one_tab("/home/me/My Project"));
        let host = sessions_host(&[], &[]);
        describe_ws(cx, &staged, sessions_values(Value::Null, "/home/me/My Project", "linux"), &host, &format!("this.open({item}, cx);"));
        let first = if made { json!(["space.new", {"name":"Mine", "folder":saved}]) } else { json!(["tab.new", {"space":"s1", "folder":"/home/me/My Project"}]) };
        assert_eq!(runs(&host)[0], first, "{saved}");
    }
    // A space saved without a name is made under its Windows folder's last part.
    let item = ws_on("w1", "Work", Value::Null, "", "D:\\Work Dir\\api\\", json!([{"name":"", "root":{"cwd":null}}]));
    let host = sessions_host(&[], &[]);
    describe_ws(cx, &staged, empty_window("windows"), &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host)[0], json!(["space.new", {"name":"api", "folder":"D:\\Work Dir\\api\\"}]));
}

#[gpui::test]
fn workspaces_save_keeps_two_spaces_on_the_same_folder_apart(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = sessions_host(&[], &[]);
    let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Twins', cx); await cx.sleep(200); });";
    describe_ws(cx, &staged, twin_values(), &host, setup);
    let items = stored_items(&host);
    assert_eq!(items.len(), 1, "{:?}", toasts(&host));
    assert_eq!((items[0]["active"].clone(), items[0]["spaces"].clone()), (json!(1), twin_saved()));
}

#[gpui::test]
fn workspaces_restore_of_two_spaces_on_the_same_folder_while_both_are_open_starts_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Saved and restored at once: each saved space is its own open space, so nothing starts in the first one.
    let item = json!({"id":"w1", "name":"Twins", "created":1, "saved":1, "active":1, "spaces":twin_saved()});
    let host = sessions_host(&[], &[]);
    describe_ws(cx, &staged, twin_values(), &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["tab.select", {"id":"tb1"}]),
        json!(["tab.select", {"id":"tb2"}]),
        json!(["space.select", {"id":"s2"}]),
    ]);
    assert_eq!(toasts(&host), vec![json!("Already open")]);
    assert!(never_closes(&host));
}

#[gpui::test]
fn workspaces_save_with_no_trees_yet_says_nothing_to_save(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // tree() has terminals, but trees() is not published yet (null), empty, or names no listed space.
    for trees in [Value::Null, json!([]), json!([{"id":"gone", "tabs":[{"id":"tb1", "name":"", "root":block("p1", "t1")}]}])] {
        let mut values = layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project");
        values.insert("trees".into(), trees.clone());
        let host = sessions_host(&[("list", session_list())], &[]);
        let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('Work', cx); await cx.sleep(200); });";
        describe_ws(cx, &staged, values, &host, setup);
        assert!(!host.borrow().shared.contains_key("workspaces"), "{trees}");
        assert_eq!(toasts(&host), vec![json!("Nothing to save")], "{trees}");
        assert!(host.borrow().cores.is_empty(), "{trees}: {:?}", host.borrow().cores);
    }
}

#[gpui::test]
fn workspaces_save_follows_the_sidebar_order_and_leaves_out_spaces_and_tabs_without_terminals(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = sessions_values(Value::Null, "/a", "linux");
    let files = |id: &str| json!({"id":id, "type":"block", "content":{"mod":"files"}});
    // s1's shown tab holds only a mod pane; s2 has no terminal; s3 is shown, on its second tab. trees() lists them backwards.
    values.insert("spaces".into(), json!([
        {"id":"s1","index":1,"name":"A","named":true,"folder":"/a","machine":null,"branch":null,"active":false,"status":null,"tabs":[{"id":"tb1a","active":true}, {"id":"tb1b","active":false}]},
        {"id":"s2","index":2,"name":"B","named":true,"folder":"/b","machine":null,"branch":null,"active":false,"status":null,"tabs":[{"id":"tb2","active":true}]},
        {"id":"s3","index":3,"name":"C","named":true,"folder":"/c","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb3a","active":false}, {"id":"tb3b","active":true}]}
    ]));
    values.insert("trees".into(), json!([
        {"id":"s3", "tabs":[{"id":"tb3a", "name":"", "root":block("p3a", "t3a")}, {"id":"tb3b", "name":"Two", "root":block("p3b", "t3b")}]},
        {"id":"s2", "tabs":[{"id":"tb2", "name":"", "root":files("m2")}]},
        {"id":"s1", "tabs":[{"id":"tb1a", "name":"", "root":files("m1")}, {"id":"tb1b", "name":"One", "root":block("p1b", "t1b")}]}
    ]));
    values.insert("panes".into(), json!([
        {"pane":"p1b", "terminal":"t1b", "tab":"tb1b", "cwd":"/a"}, {"pane":"p3a", "terminal":"t3a", "tab":"tb3a", "cwd":"/c"}, {"pane":"p3b", "terminal":"t3b", "tab":"tb3b", "cwd":"/c"}
    ]));
    values.insert("terminals".into(), json!([
        {"address":"t1b", "argv":["bash"], "labels":{}, "state":"live"}, {"address":"t3a", "argv":["bash"], "labels":{}, "state":"live"}, {"address":"t3b", "argv":["bash"], "labels":{}, "state":"live"}
    ]));
    let host = sessions_host(&[], &[]);
    let setup = "cx.spawn(async (cx) => { await cx.sleep(50); this.save('', cx); await cx.sleep(200); });";
    let tree = describe_ws(cx, &staged, values, &host, setup);
    let items = stored_items(&host);
    assert_eq!(items.len(), 1, "{:?}", toasts(&host));
    assert_eq!(items[0]["name"], json!("C"), "a blank name is the shown space's");
    assert_eq!(items[0]["active"], json!(1), "C is the second space kept");
    assert_eq!(items[0]["spaces"], json!([
        {"name":"A", "machine":null, "folder":"/a", "activeTab":0, "tabs":[{"name":"One", "root":{"cwd":"/a", "argv":["bash"], "terminal":"t1b"}}]},
        {"name":"C", "machine":null, "folder":"/c", "activeTab":1, "tabs":[
            {"name":"", "root":{"cwd":"/c", "argv":["bash"], "terminal":"t3a"}}, {"name":"Two", "root":{"cwd":"/c", "argv":["bash"], "terminal":"t3b"}}
        ]}
    ]));
    assert!(tree.contains("2 spaces \u{b7} 3 tabs \u{b7} 3 panes"), "{tree}");
}

#[gpui::test]
fn workspaces_restore_resumes_a_session_once_across_spaces(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let agent = |cwd: &str| json!([{"name":"", "root":{"agent":"claude", "session":"a2", "argv":["claude"], "cwd":cwd}}]);
    let item = json!({"id":"w1", "name":"Work", "created":1, "saved":1, "active":0, "spaces":[ws_space("A", Value::Null, "/a", agent("/a")), ws_space("B", Value::Null, "/b", agent("/b"))]});
    let argv = json!(["claude", "--resume", "a2"]);
    let host = sessions_host(&[("resume", core_ok(json!({"argv":argv})))], &[]);
    describe_ws(cx, &staged, empty_window("linux"), &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["space.new", {"name":"A", "folder":"/a", "argv":argv}]),
        json!(["space.new", {"name":"B", "folder":"/b", "argv":["claude"]}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["tab.select", {"id":"rt2"}]),
        json!(["space.select", {"id":"rs1"}]),
    ], "the second space starts the agent from its saved command");
    assert_eq!(host.borrow().cores.iter().filter(|a| a[1] == "resume").count(), 1);
}

// What a restore makes of this item in an empty window: A (one tab), B (two tabs, the first split) and B's shown tab 0.
fn pair_item() -> Value {
    json!({"id":"w1", "name":"Pair", "created":5, "saved":7, "active":1, "spaces":[
        {"name":"A", "machine":null, "folder":"/a", "activeTab":0, "tabs":[{"name":"", "root":{"cwd":"/a", "argv":["bash"], "terminal":"x1"}}]},
        {"name":"B", "machine":null, "folder":"/b", "activeTab":0, "tabs":[
            {"name":"T1", "root":{"split":"right", "children":[{"cwd":"/b", "argv":["bash"], "terminal":"x2"}, {"cwd":"/b/w", "argv":["htop"], "terminal":"x3", "shell":false}]}},
            {"name":"T2", "root":{"cwd":"/b/x", "argv":["bash"], "terminal":"x4"}}
        ]}
    ]})
}

fn bare_window() -> BTreeMap<String, Value> {
    let mut values = sessions_values(Value::Null, "/none", "linux");
    values.insert("spaces".into(), json!([]));
    values
}

#[gpui::test]
fn workspaces_a_second_restore_finds_what_the_first_brought_back_and_learns_its_terminals(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let others = [ws_item("o1", "Before", "/x", one_tab("/x")), pair_item(), ws_item("o2", "After", "/y", one_tab("/y"))];
    let host = sessions_host(&[], &[("workspaces", ws_store(&others))]);
    describe_ws(cx, &staged, bare_window(), &host, &format!("this.open({}, cx);", pair_item()));
    assert_eq!(toasts(&host), vec![json!("Restored “Pair”")]);
    // The saved panes are learned under the terminals that now show them; nothing else of the item moves.
    let items = stored_items(&host);
    assert_eq!(items.iter().map(|i| i["id"].clone()).collect::<Vec<_>>(), vec![json!("o1"), json!("w1"), json!("o2")], "same place in the list");
    let mut expected = pair_item();
    expected["spaces"][0]["tabs"][0]["root"]["terminal"] = json!("ra1");
    expected["spaces"][1]["tabs"][0]["root"]["children"][0]["terminal"] = json!("ra2");
    expected["spaces"][1]["tabs"][0]["root"]["children"][1]["terminal"] = json!("ra3");
    expected["spaces"][1]["tabs"][1]["root"]["terminal"] = json!("ra4");
    assert_eq!(items[1], expected, "name, times and place are as saved; only the addresses are new");
    assert_eq!((items[0].clone(), items[2].clone()), (others[0].clone(), others[2].clone()));
    // Again, with what the dialog now reads: nothing starts, the saved tabs and space are shown, and it says so.
    host.borrow_mut().effects.clear();
    describe_ws(cx, &staged, bare_window(), &host, &format!("this.open({}, cx);", items[1]));
    assert_eq!(runs(&host), vec![json!(["tab.select", {"id":"rt1"}]), json!(["tab.select", {"id":"rt2"}]), json!(["space.select", {"id":"rs2"}])]);
    assert_eq!(toasts(&host), vec![json!("Already open")]);
    assert_eq!(stored_items(&host), items, "nothing to learn the second time");
}

#[gpui::test]
fn workspaces_two_spaces_on_one_folder_come_back_once_and_the_second_restore_finds_both(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let twin = |name: &str, terminal: &str| json!({"name":name, "machine":null, "folder":"/a", "activeTab":0, "tabs":[{"name":"", "root":{"cwd":"/a", "argv":["bash"], "terminal":terminal}}]});
    let item = json!({"id":"w1", "name":"Twins", "created":1, "saved":1, "active":1, "spaces":[twin("A1", "x1"), twin("A2", "x2")]});
    let host = sessions_host(&[], &[("workspaces", ws_store(&[item.clone()]))]);
    describe_ws(cx, &staged, bare_window(), &host, &format!("this.open({item}, cx);"));
    assert_eq!(run_names(&host).iter().filter(|n| *n == "space.new").count(), 2, "{:?}", runs(&host));
    let learned = stored_items(&host)[0].clone();
    assert_eq!((learned["spaces"][0]["tabs"][0]["root"]["terminal"].clone(), learned["spaces"][1]["tabs"][0]["root"]["terminal"].clone()), (json!("ra1"), json!("ra2")));
    host.borrow_mut().effects.clear();
    describe_ws(cx, &staged, bare_window(), &host, &format!("this.open({learned}, cx);"));
    assert_eq!(runs(&host), vec![json!(["tab.select", {"id":"rt1"}]), json!(["tab.select", {"id":"rt2"}]), json!(["space.select", {"id":"rs2"}])]);
    assert_eq!(toasts(&host), vec![json!("Already open")]);
}

// Space s1 on /a with one tab showing terminal t9 (htop, in /a/web).
fn open_tab_values(argv: Value, cwd: &str) -> BTreeMap<String, Value> {
    let mut values = sessions_values(Value::Null, "/a", "linux");
    values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":"/a","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb1","active":true}]}]));
    values.insert("trees".into(), json!([{"id":"s1", "tabs":[{"id":"tb1", "name":"", "root":block("p1", "t9")}]}]));
    values.insert("panes".into(), json!([{"pane":"p1", "terminal":"t9", "tab":"tb1", "cwd":cwd}]));
    values.insert("terminals".into(), json!([{"address":"t9", "argv":argv, "labels":{}, "state":"live"}]));
    values
}

#[gpui::test]
fn workspaces_a_tab_with_a_stale_address_counts_as_open_when_shape_program_and_folder_match(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let item = ws_item("w1", "Work", "/a", json!([{"name":"", "root":{"cwd":"/a/web", "argv":["htop"], "terminal":"stale", "shell":false}}]));
    let cases: Vec<(&str, Value, &str, bool)> = vec![
        ("same", json!(["htop"]), "/a/web", true),
        ("another program", json!(["top"]), "/a/web", false),
        ("another folder", json!(["htop"]), "/a/api", false),
    ];
    for (label, argv, cwd, open) in cases {
        let host = sessions_host(&[], &[("workspaces", ws_store(&[item.clone()]))]);
        describe_ws(cx, &staged, open_tab_values(argv, cwd), &host, &format!("this.open({item}, cx);"));
        if open {
            assert_eq!(runs(&host), vec![json!(["tab.select", {"id":"tb1"}]), json!(["space.select", {"id":"s1"}])], "{label}");
            assert_eq!(toasts(&host), vec![json!("Already open")], "{label}");
            assert_eq!(stored_items(&host)[0]["spaces"][0]["tabs"][0]["root"]["terminal"], json!("t9"), "{label}: learned the live terminal");
        } else {
            assert_eq!(run_names(&host)[0], "tab.new", "{label}: {:?}", runs(&host));
            assert_eq!(toasts(&host), vec![json!("Restored “Work”")], "{label}");
        }
    }
}

// Space s1 on /a whose one tab shows terminal t9, a pane the core brought back after a restart: it keeps the agent's label.
fn lost_agent_values(program: Value, argv: Value) -> BTreeMap<String, Value> {
    let mut values = open_tab_values(argv.clone(), "/a");
    values.insert("terminals".into(), json!([{"address":"t9", "argv":argv, "labels":{"h0x.agent":"claude"}, "state":"live", "program":program}]));
    values
}

#[gpui::test]
fn workspaces_an_agent_pane_the_core_brought_back_as_a_shell_is_restarted_not_counted_as_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let item = ws_item("w1", "Work", "/a", json!([{"name":"", "root":{"agent":"claude", "session":"a2", "argv":["claude"], "cwd":"/a", "terminal":"t9"}}]));
    let argv = json!(["claude", "--resume", "a2"]);
    let replies = [("resume", core_ok(json!({"argv":argv})))];
    // The label stayed, the program is a shell: the agent starts again in that pane's place, resumed once.
    let host = sessions_host(&replies, &[("workspaces", ws_store(&[item.clone()]))]);
    describe_ws(cx, &staged, lost_agent_values(json!({"key":"shell", "shell":true, "agent":false}), json!(["pwsh"])), &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["pane.split", {"direction":"right", "pane":"p1", "argv":argv}]),
        json!(["pane.close", {"pane":"p1"}]),
        json!(["tab.select", {"id":"tb1"}]),
        json!(["space.select", {"id":"s1"}]),
    ]);
    assert_eq!(host.borrow().cores.iter().filter(|a| a[1] == "resume").count(), 1);
    assert_eq!(notes(&host).iter().map(|n| (n["title"].clone(), n["body"].clone())).collect::<Vec<_>>(), vec![(json!("Restored “Work”"), json!("1 space, 1 agent restarted"))]);
    // A genuine live agent still counts as open: nothing starts.
    let host = sessions_host(&replies, &[("workspaces", ws_store(&[item.clone()]))]);
    describe_ws(cx, &staged, lost_agent_values(json!({"key":"claude", "shell":false, "agent":true}), json!(["claude"])), &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![json!(["tab.select", {"id":"tb1"}]), json!(["space.select", {"id":"s1"}])]);
    assert_eq!(toasts(&host), vec![json!("Already open")]);
    assert!(host.borrow().cores.is_empty(), "{:?}", host.borrow().cores);
}

// `powershell_line` for words without spaces or quotes (src/programs.rs builds it: the program, then each argument quoted).
fn ps_line(words: &[&str]) -> String {
    let args = words[1..].iter().map(|w| format!("'{w}'")).collect::<Vec<_>>().join(", ");
    format!(
        "& {{ $PSNativeCommandArgumentPassing = 'Legacy'; $p = '{}'; $a = @({args}{}",
        words[0],
        r"); if ((Get-Command $p -ErrorAction Ignore | Select-Object -First 1).Extension -in '.cmd', '.bat') { $a = $a -replace '\r?\n', ' ' }; & $p @a }"
    )
}

#[gpui::test]
fn workspaces_a_lost_agent_is_told_from_a_running_one_by_the_program_it_runs_and_restarts_in_its_shell(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let unix = json!(["zsh", "-ic", "\"$@\"; exec \"$0\" -i", "zsh", "claude"]);
    let windows = json!(["pwsh.exe", "-NoExit", "-Command", ps_line(&["claude"])]);
    let resume = json!(["claude", "--resume", "a2"]);
    // The core kept the label and the agent's status on the shell that replaced it (program: an agent, not a shell):
    // it still is not the agent. The restart goes through the wrapper the pane was saved with.
    let cases = [
        ("bare", json!(["claude"]), resume.clone()),
        ("unix wrapper", unix.clone(), json!(["zsh", "-ic", "\"$@\"; exec \"$0\" -i", "zsh", "claude", "--resume", "a2"])),
        ("windows wrapper", windows.clone(), json!(["pwsh.exe", "-NoExit", "-Command", ps_line(&["claude", "--resume", "a2"])])),
    ];
    for (label, saved, expected) in cases {
        let item = ws_item("w1", "Work", "/a", json!([{"name":"", "root":{"agent":"claude", "session":"a2", "argv":saved, "cwd":"/a", "terminal":"t9"}}]));
        let host = sessions_host(&[("resume", core_ok(json!({"argv":resume})))], &[("workspaces", ws_store(&[item.clone()]))]);
        let values = lost_agent_values(json!({"key":"claude", "shell":false, "agent":true}), json!(["pwsh"]));
        describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
        assert_eq!(runs(&host)[..2], [json!(["pane.split", {"direction":"right", "pane":"p1", "argv":expected}]), json!(["pane.close", {"pane":"p1"}])], "{label}");
        // What the restart started is learned for the leaf, and the next restore finds it running.
        let learned = stored_items(&host)[0].clone();
        assert_eq!(learned["spaces"][0]["tabs"][0]["root"]["terminal"], json!("ra1"), "{label}");
        host.borrow_mut().effects.clear();
        describe_ws(cx, &staged, lost_agent_values(json!({"key":"claude", "shell":false, "agent":true}), json!(["pwsh"])), &host, &format!("this.open({learned}, cx);"));
        assert_eq!(runs(&host), vec![json!(["tab.select", {"id":"tb1"}]), json!(["space.select", {"id":"s1"}])], "{label}: nothing restarts the second time");
        assert_eq!(toasts(&host), vec![json!("Already open")], "{label}");
    }
}

#[gpui::test]
fn workspaces_an_agent_run_through_cmd_exe_counts_as_running_and_is_never_restarted(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Windows runs a .CMD shim as `cmd.exe /c <path>`; its program table entry is the shell, but it runs the agent.
    let item = ws_item("w1", "Work", "/a", json!([{"name":"", "root":{"agent":"opencode", "session":"X", "argv":["opencode"], "cwd":"/a", "terminal":"t9"}}]));
    let argv = json!(["cmd.exe", "/c", "G:\\npm-global\\opencode.CMD", "--session", "X"]);
    let mut values = open_tab_values(argv.clone(), "/a");
    values.insert("terminals".into(), json!([{"address":"t9", "argv":argv, "labels":{"h0x.agent":"opencode"}, "state":"live", "program":{"key":"shell", "shell":true, "agent":false}}]));
    let host = sessions_host(&[("resume", core_ok(json!({"argv":["opencode", "--session", "X"]})))], &[("workspaces", ws_store(&[item.clone()]))]);
    describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![json!(["tab.select", {"id":"tb1"}]), json!(["space.select", {"id":"s1"}])]);
    assert_eq!(toasts(&host), vec![json!("Already open")]);
    assert!(host.borrow().cores.is_empty(), "no agent is resumed over a running one: {:?}", host.borrow().cores);
}

#[gpui::test]
fn workspaces_restore_skips_tabs_whose_panes_are_still_there_and_runs_the_same_program(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tabs = json!([
        {"name":"Agents", "root":{"agent":"claude", "session":null, "argv":["claude"], "cwd":"/fixture/project", "terminal":"t1"}},
        {"name":"", "root":{"cwd":null, "argv":["bash"], "terminal":"t4"}}
    ]);
    let item = ws_item("w1", "Work", "/fixture/project", tabs);
    let values = |change: &dyn Fn(&mut Value)| {
        let mut values = layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project");
        values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":"/fixture/project","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb1"}, {"id":"tb2"}]}]));
        change(values.get_mut("terminals").unwrap());
        values
    };
    let setup = format!("this.open({item}, cx);");
    let tab_two = json!(["tab.new", {"space":"s1", "folder":"/fixture/project"}]);
    let tab_one = json!(["tab.new", {"space":"s1", "name":"Agents", "folder":"/fixture/project", "argv":["claude"]}]);
    let restored = json!("Restored “Work”");
    let cases: Vec<(&str, Box<dyn Fn(&mut Value)>, Vec<Value>, Vec<Value>)> = vec![
        // Both panes live, shown in this space, same program: nothing starts.
        ("both open", Box::new(|_: &mut Value| {}), vec![json!(["tab.select", {"id":"tb1"}]), json!(["space.select", {"id":"s1"}])], vec![json!("Already open")]),
        // The address is reused by another program (after a reboot): that tab starts fresh.
        ("reused address", Box::new(|t: &mut Value| t[3]["argv"] = json!(["zsh"])), vec![tab_two.clone(), json!(["tab.select", {"id":"tb1"}]), json!(["space.select", {"id":"s1"}])], vec![restored.clone()]),
        ("finished", Box::new(|t: &mut Value| t[3]["state"] = json!("finished")), vec![tab_two.clone(), json!(["tab.select", {"id":"tb1"}]), json!(["space.select", {"id":"s1"}])], vec![restored.clone()]),
        // The agent in the pane is another one.
        ("another agent", Box::new(|t: &mut Value| t[0]["labels"] = json!({"h0x.agent":"codex"})), vec![tab_one.clone(), json!(["tab.select", {"id":"rt1"}]), json!(["space.select", {"id":"s1"}])], vec![restored.clone()]),
    ];
    for (label, change, expected, toast) in cases {
        let host = sessions_host(&[("list", session_list())], &[("workspaces", ws_store(&[item.clone()]))]);
        describe_ws(cx, &staged, values(&*change), &host, &setup);
        assert_eq!(runs(&host), expected, "{label}");
        assert_eq!(toasts(&host), toast, "{label}");
        assert!(closed(&host), "{label}");
    }
}

#[gpui::test]
fn workspaces_restore_makes_a_new_space_for_a_folder_that_has_none_and_adds_the_other_tabs(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tabs = json!([
        {"name":"Main", "root":{"split":"right", "children":[
            {"agent":"claude", "session":"a2", "argv":["claude"], "cwd":"/other", "terminal":"x1"},
            {"cwd":"/other/web", "argv":["bash"], "terminal":"x2"}
        ]}},
        {"name":"", "root":{"agent":"claude", "session":"a2", "argv":["claude"], "cwd":"/other", "terminal":"x3"}}
    ]);
    let item = ws_on("w1", "Work", Value::Null, "Other", "/other", tabs);
    let argv = json!(["claude", "--resume", "a2"]);
    let host = sessions_host(&[("list", session_list()), ("resume", core_ok(json!({"argv":argv})))], &[("workspaces", ws_store(&[item.clone()]))]);
    describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![
        json!(["space.new", {"name":"Other", "folder":"/other", "tab":"Main", "argv":argv}]),
        json!(["pane.focus", {"pane":"rp1"}]),
        json!(["terminal.open", {"folder":"/other/web", "place":"right"}]),
        json!(["tab.new", {"space":"rs1", "folder":"/other", "argv":["claude"]}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"rs1"}]),
    ], "the first tab makes the space, its splits grow, the rest are added, then the saved tab and space are shown; a session resumes once");
    assert_eq!(host.borrow().cores.iter().filter(|a| a[1] == "resume").count(), 1);
    assert!(toasts(&host) == vec![json!("Restored “Work”")] && closed(&host));

    // Another machine: the space is made there, and the session is asked of it.
    let item = ws_on("w1", "Work", json!("cloud"), "Here", "", json!([{"name":"", "root":{"agent":"codex", "session":"c1", "argv":["codex"], "cwd":null, "terminal":"x1"}}]));
    let argv = json!(["codex", "resume", "c1"]);
    let host = sessions_host(&[("list", session_list()), ("resume", core_ok(json!({"argv":argv})))], &[]);
    let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
    with_cloud(&mut values);
    describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
    assert_eq!(runs(&host), vec![json!(["space.new", {"name":"Here", "machine":"cloud", "argv":argv}]), json!(["tab.select", {"id":"rt1"}]), json!(["space.select", {"id":"rs1"}])]);
    assert!(host.borrow().cores.contains(&vec!["session".into(), "resume".into(), "--json".into(), "--on".into(), "cloud".into(), "--".into(), "codex".into(), "c1".into()]));
}

#[gpui::test]
fn workspaces_restore_starts_a_missing_session_from_its_saved_command_and_never_stops(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tabs = json!([{"name":"", "root":{"split":"right", "children":[
        {"agent":"claude", "session":"gone", "argv":["claude"], "cwd":"/fixture/project"}, {"cwd":"/fixture/project"}
    ]}}]);
    let item = ws_item("w1", "Work", "/fixture/project", tabs);
    let plain = json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'session'\n"});
    for answer in [core_error("not_found"), core_error("usage"), plain] {
        let host = sessions_host(&[("list", session_list()), ("resume", answer.clone())], &[]);
        describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &format!("this.open({item}, cx);"));
        assert_eq!(runs(&host), vec![
            json!(["tab.new", {"space":"s1", "folder":"/fixture/project", "argv":["claude"]}]),
            json!(["pane.focus", {"pane":"rp1"}]),
            json!(["terminal.open", {"folder":"/fixture/project", "place":"right"}]),
            json!(["tab.select", {"id":"rt1"}]),
            json!(["space.select", {"id":"s1"}]),
        ], "{answer}");
        assert_eq!(toasts(&host), vec![json!("Restored “Work”")], "{answer}");
    }
}

#[gpui::test]
fn workspaces_restore_that_never_sees_its_pane_stops_with_a_toast_and_frees_the_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let item = ws_item("w1", "Work", "/fixture/project", saved_tabs("/fixture/project"));
    // In the open space, and in a space made for it: the app never shows what is asked.
    for (folder, expected) in [("/fixture/project", vec!["tab.new"]), ("/other", vec!["space.new"])] {
        let mut item = item.clone();
        item["spaces"][0]["folder"] = json!(folder);
        let host = sessions_host(&[("list", session_list())], &[]);
        host.borrow_mut().stuck = true;
        describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &format!("this.open({item}, cx); this.open({item}, cx);"));
        assert_eq!(run_names(&host), expected, "one restore at a time, and none past a missing pane ({folder})");
        assert_eq!(toasts(&host), vec![json!("Couldn't finish restoring")], "{folder}");
        assert!(closed(&host), "{folder}: the dialog is not left busy");
    }
}

#[gpui::test]
fn workspaces_restore_passes_windows_spaced_and_dash_paths_and_ids_as_is(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let argv = json!(["claude", "--resume", "-a1"]);
    for (machine, folder, platform) in [(Value::Null, "C:\\Users\\me\\my project", "windows"), (json!("cloud"), "/srv/my app", "linux")] {
        let tabs = json!([{"name":"", "root":{"split":"right", "children":[
            {"agent":"claude", "session":"-a1", "argv":["claude"], "cwd":folder}, {"cwd":"-odd dir"}
        ]}}]);
        let item = ws_on("w1", "Work", machine.clone(), "Here", folder, tabs);
        let host = sessions_host(&[("list", session_list()), ("resume", core_ok(json!({"argv":argv})))], &[]);
        let mut values = sessions_values(machine.clone(), folder, platform);
        with_cloud(&mut values);
        describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
        assert_eq!(runs(&host), vec![
            json!(["tab.new", {"space":"s1", "folder":folder, "argv":argv}]),
            json!(["pane.focus", {"pane":"rp1"}]),
            json!(["terminal.open", {"folder":"-odd dir", "place":"right"}]),
            json!(["tab.select", {"id":"rt1"}]),
            json!(["space.select", {"id":"s1"}]),
        ], "{machine}");
        let on: Vec<String> = machine.as_str().map(|m| vec!["--on".into(), m.into()]).unwrap_or_default();
        let resume = [vec!["session".to_string(), "resume".into(), "--json".into()], on, vec!["--".into(), "claude".into(), "-a1".into()]].concat();
        assert_eq!(host.borrow().cores.iter().filter(|a| a[1] == "resume").cloned().collect::<Vec<_>>(), vec![resume], "{machine}");
    }
    // A Windows folder is the same folder in any case and with either slash.
    let item = ws_item("w1", "Work", "c:/users/me/my project/", one_tab("c:/users/me/my project"));
    let host = sessions_host(&[], &[]);
    describe_ws(cx, &staged, sessions_values(Value::Null, "C:\\Users\\me\\my project", "windows"), &host, &format!("this.open({item}, cx);"));
    assert_eq!(run_names(&host), vec!["tab.new", "tab.select", "space.select"], "found the space, not made another: {:?}", runs(&host));
}

#[gpui::test]
fn workspaces_list_drops_what_it_cannot_restore_and_restores_the_rest(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mixed = json!([null, 5, {"name":7, "root":{"split":"down", "children":[null, {"cwd":"/a"}, "x"]}}, {"root":{"agent":5, "cwd":7, "argv":"claude"}}]);
    let good = ws_item("mixed", "Mixed", "/fixture/project", mixed);
    // What the dialog hands to a restore after reading it: the parts it can use.
    let usable = ws_item("mixed", "Mixed", "/fixture/project", json!([{"name":"", "root":{"cwd":"/a"}}, {"name":"", "root":{"cwd":null}}]));
    let stored = json!({"version":1, "items":[
        ws_item("empty", "Empty", "/fixture/project", json!([])),
        ws_item("null", "Null", "/fixture/project", json!([{"name":"", "root":null}])),
        ws_item("text", "Text", "/fixture/project", json!("x")),
        "junk", null, 5,
        {"id":"noname", "name":"  ", "tabs":one_tab("/x")},
        {"id":7, "name":"Seven", "tabs":one_tab("/x")},
        good.clone()
    ]});
    let host = sessions_host(&[("list", session_list())], &[("workspaces", stored)]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &format!("this.open({usable}, cx);"));
    assert_eq!(tree.matches("ws-row-").count(), 1, "{tree}");
    assert!(tree.contains("ws-row-mixed") && tree.contains("Mixed"), "{tree}");
    assert_eq!(runs(&host), vec![
        json!(["tab.new", {"space":"s1", "folder":"/a"}]),
        json!(["tab.new", {"space":"s1", "folder":"/fixture/project"}]),
        json!(["tab.select", {"id":"rt1"}]),
        json!(["space.select", {"id":"s1"}]),
    ]);
    assert_eq!(toasts(&host), vec![json!("Restored “Mixed”")], "{:?}", host.borrow().effects);
    assert!(host.borrow().cores.iter().all(|a| a[1] == "list"), "{:?}", host.borrow().cores);
}

#[gpui::test]
fn workspaces_saving_over_unusable_stored_values_keeps_no_junk(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let valid = ws_item("w1", "Keep", "/x", one_tab("/x"));
    let tabs = one_tab("/x");
    for (stored, kept) in [
        (json!("text"), vec![]),
        (json!([1, 2]), vec![]),
        (json!(42), vec![]),
        (Value::Null, vec![]),
        (json!({"items":"x"}), vec![]),
        (json!({"items":{"w1":{}}}), vec![]),
        (json!({"version":1, "items":[null, 5, "x", {}, {"id":"", "name":"A", "tabs":tabs}, {"id":"a", "name":" ", "tabs":tabs}, {"id":"a", "name":"A", "tabs":[]}]}), vec![]),
        // One good one among the junk stays; a repeated id keeps the first.
        (json!({"version":1, "items":[null, valid.clone(), {"id":"w1", "name":"Twice", "tabs":tabs}]}), vec![valid.clone()]),
    ] {
        let host = sessions_host(&[("list", session_list())], &[("workspaces", stored.clone())]);
        let tree = describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, "this.save('New', cx);");
        let items = stored_items(&host);
        assert_eq!(&items[1..], &kept[..], "{stored}");
        assert_eq!((items[0]["name"].clone(), items[0]["spaces"][0]["tabs"].clone()), (json!("New"), saved_tabs("/fixture/project")), "{stored}");
        assert_eq!(host.borrow().shared["workspaces"]["version"], json!(2), "{stored}");
        assert_eq!(tree.matches("ws-row-").count(), 1 + kept.len(), "{stored}: {tree}");
    }
    // What nobody saved yet reads as none: the way to start is said, and no row is drawn.
    let host = sessions_host(&[], &[("workspaces", json!({"items":"x"}))]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert!(tree.contains("No workspaces yet") && !tree.contains("ws-row-"), "{tree}");
}

#[gpui::test]
fn workspaces_named_like_unicode_quotes_or_prototype_members_round_trip(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let name = "Wörk \"α\" 'β' ✓ 日本";
    let host = sessions_host(&[("list", session_list())], &[]);
    let tree = describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, &format!("this.save({}, cx);", json!(name)));
    let items = stored_items(&host);
    assert_eq!((items[0]["name"].clone(), items[0]["spaces"][0]["tabs"].clone()), (json!(name), saved_tabs("/fixture/project")));
    assert_eq!(toasts(&host), vec![json!(format!("Saved “{name}”"))]);
    assert!(tree.contains("日本") && tree.contains("ws-row-"), "{tree}");

    // Names (and ids) that objects already have: saved without asking, listed, restored and deleted as themselves.
    for word in ["constructor", "toString", "__proto__"] {
        let host = sessions_host(&[("list", session_list())], &[]);
        describe_ws(cx, &staged, layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project"), &host, &format!("this.save({}, cx);", json!(word)));
        assert!(!host.borrow().effects.iter().any(|(n, _)| n == "openOverlay"), "{word}: {:?}", host.borrow().effects);
        assert_eq!(stored_items(&host)[0]["name"], json!(word));
    }
    let named: Vec<Value> = ["constructor", "toString", "__proto__"].iter().map(|w| ws_item(w, w, "/fixture/project", one_tab("/fixture/project"))).collect();
    let host = sessions_host(&[], &[("workspaces", ws_store(&named))]);
    let setup = format!("this.ask('delete', 'toString', cx); this.ask('delete', 'toString', cx); this.open({}, cx);", named[2]);
    let tree = describe_ws(cx, &staged, sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    assert!(tree.contains("ws-row-constructor") && tree.contains("ws-row-__proto__") && !tree.contains("ws-row-toString"), "{tree}");
    assert_eq!(host.borrow().shared["workspaces"], ws_store(&[named[0].clone(), named[2].clone()]));
    assert_eq!(runs(&host), vec![json!(["tab.new", {"space":"s1", "folder":"/fixture/project"}]), json!(["tab.select", {"id":"rt1"}]), json!(["space.select", {"id":"s1"}])]);
}

#[gpui::test]
fn workspaces_import_the_sessions_panels_saved_layouts_once_up_to_the_limit(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let layout = json!({"tabs":[{"name":"", "root":{"cwd":"/x"}}]});
    let local = json!([null, "/fixture/project"]).to_string();
    let cloud = json!(["cloud", "/srv/app"]).to_string();
    let mark = json!([null, "/fixture/project", "claude", "a1"]).to_string();
    let old = json!({
        local.clone(): {"layouts":{"L1":layout, "L2":layout, "L3":layout}},
        cloud.clone(): {"layouts":{"C1":layout, "C2":layout, "C3":layout, "C4":layout}},
        mark: {"pinned":true}, "not json": {"layouts":{"X":layout}}, "[1]": {"layouts":{"Y":layout}}
    });
    let values = || sessions_values(Value::Null, "/fixture/project", "linux");

    // Seven layouts, five kept: one warning for the two left; the old value is untouched; it is done for good.
    let host = sessions_host(&[], &[("sessions", old.clone())]);
    let tree = describe_ws(cx, &staged, values(), &host, "");
    let items = stored_items(&host);
    assert_eq!(items.len(), 5, "{items:?}");
    for it in &items {
        let name = it["name"].as_str().unwrap();
        let (machine, folder, space) = if name.starts_with('C') { (json!("cloud"), "/srv/app", "app") } else { (Value::Null, "/fixture/project", "project") };
        let sp = &it["spaces"][0];
        assert_eq!((sp["machine"].clone(), sp["folder"].clone(), sp["name"].clone(), sp["tabs"].clone(), it["active"].clone()), (machine, json!(folder), json!(space), one_tab("/x"), json!(0)), "{name}");
        assert!(it["id"].as_str().is_some_and(|id| !id.is_empty()), "{it}");
    }
    let mut ids: Vec<_> = items.iter().map(|i| i["id"].as_str().unwrap().to_owned()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 5, "every id is its own");
    assert_eq!(host.borrow().shared["sessions"], old, "the old value is left as it was");
    assert_eq!(host.borrow().shared["workspaces.imported"], json!(true));
    assert_eq!(toasts(&host), vec![json!("2 saved layouts not imported")]);
    assert_eq!(tree.matches("ws-row-").count(), 5, "{tree}");

    // Done once: a second load adds nothing, even with layouts left.
    let host = sessions_host(&[], &[("sessions", old.clone()), ("workspaces.imported", json!(true))]);
    describe_ws(cx, &staged, values(), &host, "");
    assert!(!host.borrow().shared.contains_key("workspaces") && toasts(&host).is_empty());

    // The ones already saved count against the five.
    let four: Vec<Value> = (1..=4).map(|i| ws_item(&format!("w{i}"), &format!("Space {i}"), "/fixture/project", one_tab("/x"))).collect();
    let host = sessions_host(&[], &[("sessions", old.clone()), ("workspaces", ws_store(&four))]);
    describe_ws(cx, &staged, values(), &host, "");
    assert_eq!(stored_items(&host).len(), 5);
    assert_eq!(&stored_items(&host)[..4], &four[..], "the saved ones stay first, as they were");
    assert_eq!(toasts(&host), vec![json!("6 saved layouts not imported")]);

    // One layout, no warning; nothing to import marks it done and writes no list.
    let host = sessions_host(&[], &[("sessions", json!({ local: {"layouts":{"Only":layout}} }))]);
    describe_ws(cx, &staged, values(), &host, "");
    assert_eq!(stored_items(&host).len(), 1);
    assert!(toasts(&host).is_empty());
    let host = sessions_host(&[], &[("sessions", json!({ mark_key(): {"pinned":true} }))]);
    describe_ws(cx, &staged, values(), &host, "");
    assert!(!host.borrow().shared.contains_key("workspaces") && host.borrow().shared["workspaces.imported"] == json!(true));
}

fn mark_key() -> String {
    json!([null, "/fixture/project", "claude", "a1"]).to_string()
}

#[gpui::test]
fn the_tab_bar_has_one_workspaces_button_between_new_and_the_panels_that_opens_a_modal_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = sessions_host(&[], &[]);
    let tree = describe_sessions(cx, &staged, "mods/tabs", fixture(true, props(), updates("current", "current")), &host, "");
    assert_eq!(tree.matches("\"workspaces\"").count(), 1, "one button: {tree}");
    let (new, button, files) = (tree.find("\"tab-new\""), tree.find("\"workspaces\""), tree.find("\"panel-files\""));
    assert!(new.is_some() && button.is_some() && files.is_some() && new < button && button < files, "between + and Files: {tree}");
    let line = tree.lines().find(|l| l.contains("\"workspaces\"")).unwrap();
    assert!(line.contains(":on_click(fn)") && line.contains(".w[Number(26.0)]") && line.contains(".h[Number(26.0)]") && line.contains(":tooltip[Str(\"Workspaces\")]"), "{line}");
    assert!(tree.contains("mods/workspaces/save.svg"), "{tree}");
    // A click opens exactly this, once: a modal dialog 420 wide (the handler is a closure of the render, so it is read here).
    let source = include_str!("../../defaults/mods/tabs/main.js");
    let call = r#"openOverlay({ mod: "workspaces", kind: "dialog", modal: true, width: 420 })"#;
    assert_eq!(source.matches(call).count(), 1);
    assert_eq!(source.matches("mod: \"workspaces\"").count(), 1);
    assert!(host.borrow().effects.iter().all(|(n, _)| n != "openOverlay"), "drawing opens nothing: {:?}", host.borrow().effects);
}

#[gpui::test]
fn sessions_panel_has_no_save_layout_row_and_offers_resume_all_only_when_an_agent_stopped(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let agent = json!({"key":"claude", "agent":true, "shell":false});
    let shell = json!({"key":"shell", "agent":false, "shell":true});
    let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
    values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":"/fixture/project","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb1"}]}]));
    values.insert("panes".into(), json!([{"pane":"p1", "terminal":"t1", "tab":"tb1", "cwd":"/fixture/project"}]));
    for (state, program, offered) in [("exited", &shell, true), ("live", &agent, false)] {
        values.insert("terminals".into(), json!([{"address":"t1", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":state, "program":program}]));
        let host = sessions_host(&[("list", one_session())], &[]);
        let tree = describe_sessions(cx, &staged, "mods/sessions", values.clone(), &host, "");
        assert_eq!(tree.contains("Resume all agents") && tree.contains("sessions-resume-all"), offered, "{state}: {tree}");
        assert!(tree.contains("Fix the build"), "{tree}");
        for gone in ["Save layout", "sessions-save-layout", "layout-0"] {
            assert!(!tree.contains(gone), "{gone}: {tree}");
        }
    }
}

#[gpui::test]
fn sessions_confirm_dialogs_keep_their_own_size_now_that_the_default_one_fits_its_content(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // A dialog with a height is not content-fitted; ours size themselves for their longer text.
    let host = sessions_host(&[("list", core_ok(json!({"sessions":[]})))], &[]);
    let setup = format!("{} this.command('delete', cx);", session_target(None, "C:\\Users\\me\\project", "claude", "a1", "C:\\Users\\me\\.claude\\a1.jsonl"));
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "C:\\Users\\me\\project", "windows"), &host, &setup);
    let h = host.borrow();
    let (_, open) = h.effects.iter().find(|(n, _)| n == "openOverlay").expect("the delete dialog");
    assert_eq!((open[0]["kind"].clone(), open[0]["width"].clone(), open[0]["height"].clone()), (json!("dialog"), json!(460), json!(210)), "{open:?}");
    assert_eq!(open[0]["props"]["buttons"].as_array().map(Vec::len), Some(2), "{open:?}");
    drop(h);
}

#[gpui::test]
fn sessions_resume_all_agents_replaces_each_stale_agent_pane_once_per_session(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shell = json!({"key":"shell", "agent":false, "shell":true});
    let agent = json!({"key":"claude", "agent":true, "shell":false});
    let mut values = sessions_values(Value::Null, "C:\\Users\\me\\proj", "windows");
    values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":"C:\\Users\\me\\proj","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb1"}]}]));
    values.insert("panes".into(), json!([
        {"pane":"p1", "terminal":"t1", "tab":"tb1", "cwd":"C:\\Users\\me\\proj"},
        {"pane":"p2", "terminal":"t2", "tab":"tb1", "cwd":"C:\\Users\\me\\proj"},
        {"pane":"p3", "terminal":"t3", "tab":"tb1", "cwd":null},
        {"pane":"p4", "terminal":"t4", "tab":"tb1", "cwd":null},
        {"pane":"p9", "terminal":"t9", "tab":"elsewhere", "cwd":"C:\\Users\\me\\proj"}
    ]));
    values.insert("terminals".into(), json!([
        {"address":"t1", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live", "program":shell},
        {"address":"t2", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live", "program":agent},
        {"address":"t3", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"exited", "program":agent},
        {"address":"t4", "argv":["pwsh"], "labels":{}, "state":"live", "program":shell},
        {"address":"t9", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live", "program":shell}
    ]));
    let argv = json!(["claude", "--resume", "x"]);
    let host = sessions_host(&[("list", session_list()), ("resume", core_ok(json!({"argv":argv})))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", values.clone(), &host, "this.resumeAll(cx);");
    assert!(tree.contains("Resume all agents"), "{tree}");
    assert_eq!(runs(&host), vec![
        json!(["pane.split", {"direction":"right", "pane":"p1", "argv":argv}]),
        json!(["pane.close", {"pane":"p1"}]),
        json!(["pane.split", {"direction":"right", "pane":"p3", "argv":argv}]),
        json!(["pane.close", {"pane":"p3"}]),
    ]);
    let h = host.borrow();
    let resumes: Vec<_> = h.cores.iter().filter(|a| a[1] == "resume").map(|a| a[a.len() - 1].clone()).collect();
    assert_eq!(resumes, vec!["a2", "a1"], "newest unused first, each once");
    assert!(h.cores.iter().filter(|a| a[1] == "list").all(|a| a.last().map(String::as_str) == Some("C:\\Users\\me\\proj")), "{:?}", h.cores);
    drop(h);

    // No stale pane: no button, nothing run.
    values.insert("terminals".into(), json!([{"address":"t2", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live", "program":agent}]));
    let host = sessions_host(&[("list", session_list())], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", values, &host, "this.resumeAll(cx);");
    assert!(!tree.contains("Resume all agents"), "{tree}");
    assert!(runs(&host).is_empty());
}

// One local claude session "a1" titled "Fix the build" in /fixture/project.
fn one_session() -> Value {
    core_ok(json!({"sessions":[{"agent":"claude", "id":"a1", "title":"Fix the build", "last_used":now_ms() - MINUTE, "path":"/p/a1.jsonl"}]}))
}

#[gpui::test]
fn sessions_panel_shows_relative_time_on_each_side_of_every_boundary(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let day = 24 * 60 * MINUTE;
    let row = |id: &str, last_used: u64| json!({"agent":"claude", "id":id, "title":format!("Session {id}"), "last_used":last_used, "path":format!("/p/{id}.jsonl")});
    let list = json!({"sessions":[
        row("future", now + 5 * MINUTE), row("59m", now - 59 * MINUTE), row("1h", now - 60 * MINUTE),
        row("23h", now - day + MINUTE), row("1d", now - day), row("29d", now - 29 * day),
        row("1mo", now - 30 * day), row("12mo", now - 364 * day), row("1y", now - 365 * day)
    ]});
    let host = sessions_host(&[("list", core_ok(list))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    for label in ["now", "59m", "1h", "23h", "1d", "29d", "1mo", "12mo", "1y"] {
        assert!(tree.contains(&format!("text {label:?}")), "{label}: {tree}");
    }
    for wrong in ["60m", "24h", "30d", "0mo", "13mo", "0y", "-5m"] {
        assert!(!tree.contains(&format!("text {wrong:?}")), "{wrong}: {tree}");
    }
}

#[gpui::test]
fn sessions_panel_keeps_a_pin_across_a_refresh(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let list = core_ok(json!({"sessions":[
        {"agent":"claude", "id":"a2", "title":"Newer", "last_used":now - MINUTE, "path":"/p/a2.jsonl"},
        {"agent":"claude", "id":"a1", "title":"Older", "last_used":now - 2 * MINUTE, "path":"/p/a1.jsonl"}
    ]}));
    let host = sessions_host(&[("list", list)], &[]);
    let setup = format!("{} this.command('pin', cx); this.refresh(cx);", session_target(None, "/fixture/project", "claude", "a1", "/p/a1.jsonl"));
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    let h = host.borrow();
    assert_eq!(h.cores.iter().filter(|a| a[1] == "list").count(), 2, "listed again: {:?}", h.cores);
    assert_eq!(h.shared["sessions"], json!({ json!([null, "/fixture/project", "claude", "a1"]).to_string(): {"pinned":true} }));
    let (older, newer) = (tree.find("Older"), tree.find("Newer"));
    assert!(older.is_some() && newer.is_some() && older < newer, "the pinned older one stays first: {tree}");
}

#[gpui::test]
fn sessions_panel_with_duplicate_ids_marks_per_agent_and_counts_each_shown_row(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let list = core_ok(json!({"sessions":[
        {"agent":"claude", "id":"a1", "title":"Claude one", "last_used":now - MINUTE, "path":"/p/a1.jsonl"},
        {"agent":"claude", "id":"a1", "title":"Claude two", "last_used":now - 2 * MINUTE, "path":"/p/a1.jsonl"},
        {"agent":"codex", "id":"a1", "title":"Codex one", "last_used":now - 3 * MINUTE, "path":"/p/c.jsonl"}
    ]}));
    let key = json!([null, "/fixture/project"]).to_string();
    let host = sessions_host(&[("list", list.clone())], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert!(tree.contains("session-more-2") && tree.contains("Claude two") && tree.contains("Codex one"), "{tree}");
    assert_eq!(host.borrow().shared["sessions.count"], json!({ key.clone(): 3 }));

    // Hiding claude's a1 hides both its rows and never codex's a1.
    let mark = |agent: &str| json!([null, "/fixture/project", agent, "a1"]).to_string();
    let host = sessions_host(&[("list", list)], &[("sessions", json!({ mark("claude"): {"hidden":true} }))]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert!(!tree.contains("Claude one") && !tree.contains("Claude two") && tree.contains("Codex one"), "{tree}");
    assert_eq!(host.borrow().shared["sessions.count"], json!({ key: 1 }));
}

#[gpui::test]
fn sessions_panel_renders_five_hundred_sessions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let sessions: Vec<Value> = (0..500u64)
        .map(|i| json!({"agent":"claude", "id":format!("s{i}"), "title":format!("Session number {i}"), "last_used":now - i * MINUTE, "path":format!("/p/s{i}.jsonl")}))
        .collect();
    let host = sessions_host(&[("list", core_ok(json!({ "sessions": sessions })))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    // ADR-056 addendum: a frame draws the newest 50 rows, then "Show N more".
    assert!(tree.contains("session-more-49") && tree.contains("Session number 49") && !tree.contains("session-more-50") && !tree.contains("Session number 50"), "the newest 50");
    assert!(tree.contains("Show 450 more") && tree.contains("text \"500\""), "the rest stays reachable, and the count is all of them");
    let h = host.borrow();
    assert_eq!(h.cores.len(), 1, "one list for all of them: {:?}", h.cores);
    assert_eq!(h.shared["sessions.count"], json!({ json!([null, "/fixture/project"]).to_string(): 500 }));
}

#[gpui::test]
fn sessions_panel_survives_corrupt_shared_marks_layouts_and_counts(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mark = json!([null, "/fixture/project", "claude", "a1"]).to_string();
    let key = json!([null, "/fixture/project"]).to_string();
    for corrupt in [
        Value::Null,
        json!([]),
        json!(["x"]),
        json!("text"),
        json!(42),
        json!({ mark.clone(): null }),
        json!({ mark.clone(): "x" }),
        json!({ mark.clone(): [1] }),
        json!({ key.clone(): null }),
        json!({ key.clone(): "x" }),
        json!({ key.clone(): {"layouts":null} }),
        json!({ key.clone(): {"layouts":[]} }),
    ] {
        let host = sessions_host(&[("list", one_session())], &[("sessions", corrupt.clone()), ("sessions.count", corrupt.clone())]);
        let setup = format!("{} this.command('pin', cx);", session_target(None, "/fixture/project", "claude", "a1", "/p/a1.jsonl"));
        let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
        assert!(tree.contains("Fix the build") && !tree.contains("Save layout"), "{corrupt}: {tree}");
        let h = host.borrow();
        assert_eq!(h.shared["sessions"][&mark]["pinned"], json!(true), "{corrupt}");
        assert_eq!(h.shared["sessions.count"][&key], json!(1), "{corrupt}");
    }

    // The spaces list shows no badge for a count it can't read.
    for corrupt in [Value::Null, json!([]), json!("abc"), json!(7)] {
        let host = sessions_host(&[], &[("sessions.count", corrupt.clone())]);
        let tree = describe_sessions(cx, &staged, "mods/spaces", fixture(true, props(), updates("current", "current")), &host, "");
        assert!(tree.contains("space-s1") && !tree.contains("space-sessions-"), "{corrupt}: {tree}");
    }
}

#[gpui::test]
fn sessions_panel_blank_rename_falls_back_to_the_title_and_keeps_the_pin(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mark = json!([null, "/fixture/project", "claude", "a1"]).to_string();
    for (before, after) in [
        (json!({ mark.clone(): {"pinned":true, "name":"Mine"} }), json!({ mark.clone(): {"pinned":true} })),
        (json!({ mark.clone(): {"name":"Mine"} }), json!({})),
    ] {
        let host = sessions_host(&[("list", one_session())], &[("sessions", before.clone())]);
        // What the rename box's submit stores for "   ".
        let setup = format!("{} this.setMark(this.target, {{ name: '   '.trim() }});", session_target(None, "/fixture/project", "claude", "a1", "/p/a1.jsonl"));
        let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
        assert_eq!(host.borrow().shared["sessions"], after, "{before}");
        assert!(tree.contains("Fix the build") && !tree.contains("Mine"), "{tree}");
    }
}

#[gpui::test]
fn sessions_panel_delete_then_cancel_and_commands_without_a_session_change_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let marks = json!({ json!([null, "/fixture/project", "claude", "a1"]).to_string(): {"pinned":true} });
    let replies = [("list", one_session()), ("trash", core_ok(json!({"trashed":[]}))), ("resume", core_ok(json!({"argv":["claude"]})))];

    // The dialog only opens; Cancel closes it in the confirm mod and sends nothing back.
    let host = sessions_host(&replies, &[("sessions", marks.clone())]);
    let setup = format!("{} this.command('delete', cx);", session_target(None, "/fixture/project", "claude", "a1", "/p/a1.jsonl"));
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, &setup);
    let h = host.borrow();
    assert_eq!(h.shared["sessions"], marks);
    assert!(h.cores.iter().all(|a| a[1] == "list"), "{:?}", h.cores);
    assert_eq!(h.effects.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), vec!["openOverlay"]);
    assert!(tree.contains("Fix the build"), "{tree}");
    drop(h);

    // No session picked yet (no ⋯ opened): every command is ignored.
    let host = sessions_host(&replies, &[("sessions", marks.clone())]);
    let setup = "for (const c of ['resume', 'resume-tab', 'pin', 'unpin', 'rename', 'copy', 'reveal', 'delete', 'hide', 'trash', 'overwrite', 'bogus', '']) this.command(c, cx);";
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, setup);
    let h = host.borrow();
    assert_eq!(h.shared["sessions"], marks);
    assert!(h.cores.iter().all(|a| a[1] == "list"), "{:?}", h.cores);
    assert!(h.effects.is_empty() && h.execs.is_empty(), "{:?} {:?}", h.effects, h.execs);
}

#[gpui::test]
fn sessions_menu_without_a_target_and_a_dialog_without_buttons_render(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p.as_object_mut().unwrap().extend(json!({"tab":"session"}).as_object().unwrap().clone());
    let tree = describe(cx, &staged, "mods/menu", true, p, updates("current", "current"), None).unwrap();
    for label in ["Resume", "Resume in new tab", "Pin", "Rename", "Copy resume command", "Delete"] {
        assert!(tree.contains(label), "{label}: {tree}");
    }
    assert!(!tree.contains("Unpin") && !tree.contains("Show file"), "an unknown session is neither pinned nor local: {tree}");

    let mut p = props();
    p.as_object_mut().unwrap().extend(json!({"title":"Delete session?", "detail":"Fixture detail", "buttons":[]}).as_object().unwrap().clone());
    let tree = describe(cx, &staged, "mods/confirm", true, p, updates("current", "current"), None).unwrap();
    assert!(tree.contains("Cancel") && !tree.contains("Confirm") && !tree.contains("choice-0"), "{tree}");
}

#[gpui::test]
fn terminal_menu_offers_pane_items_only_for_a_pane_in_a_tab_and_never_on_a_session_row(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let pane_items = ["Split right", "Split down", "Zoom", "Close pane"];
    let items = |tree: &str| (0..10).filter(|i| tree.contains(&format!(":id[Str(\"mi-{i}\")]"))).count();
    let menu = |cx: &mut TestAppContext, populated: bool, target: Value, kept: bool| {
        let mut p = props();
        p["tab"] = json!("pane");
        p["target"] = target;
        let mut values = fixture(populated, p, updates("current", "current"));
        if kept {
            // A kept sub-agent of t1, shown in a window: no pane of its own in any tab.
            values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(json!({"address":"t3","name":"Helper","title":"Helper","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"working","report":{"app":"pi"},"program":null,"cwd":"/fixture/project"}));
        }
        describe_with_values(cx, &staged, "mods/menu", values, None).unwrap()
    };

    // A pane in a tab, local or on the remote machine: every pane item.
    for (pane, terminal) in [("p1", "t1"), ("p2", "t2")] {
        let tree = menu(cx, true, json!({"pane":pane, "terminal":terminal}), false);
        for label in pane_items.iter().chain(["Send right-clicks to pane"].iter()) {
            assert!(tree.contains(label), "{pane}: {label}: {tree}");
        }
        // Copy and Paste (0.1.29) come first on every terminal.
        assert!(tree.contains("Copy") && tree.contains("Paste"), "{pane}: {tree}");
        assert_eq!(items(&tree), 8, "{pane}: {tree}");
        assert!(tree.contains("Auto-resume") && tree.contains("✓"), "{pane}: on by default: {tree}");
    }

    // A terminal block in a layout or a window: its pane is the block's id, in no tab.
    let tree = menu(cx, true, json!({"pane":"term-block", "terminal":"t1"}), false);
    for label in pane_items {
        assert!(!tree.contains(label), "{label}: {tree}");
    }
    assert!(tree.contains("Send right-clicks to pane"), "the terminal's own item stays: {tree}");
    assert_eq!(items(&tree), 4, "{tree}");

    // A kept sub-agent in a window still goes back under its parent.
    let tree = menu(cx, true, json!({"pane":"w1:term", "terminal":"t3"}), true);
    assert!(tree.contains("Send back to Build") && !tree.contains("Close pane") && !tree.contains("Zoom"), "{tree}");
    assert_eq!(items(&tree), 5, "{tree}");

    // Auto-resume off: the item stays, unchecked.
    let mut values = fixture(true, { let mut p = props(); p["tab"] = json!("pane"); p["target"] = json!({"pane":"p1", "terminal":"t1"}); p }, updates("current", "current"));
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().iter_mut().find(|t| t["address"] == "t1").unwrap()["labels"] = json!({"h0x.resume":"off"});
    let tree = describe_with_values(cx, &staged, "mods/menu", values, None).unwrap();
    assert!(tree.contains("Auto-resume") && !tree.contains("✓"), "{tree}");

    // No panes at all, no terminal, no pane id: nothing to offer, and it still renders.
    for target in [json!({"pane":"p1", "terminal":"missing"}), json!({})] {
        let tree = menu(cx, false, target.clone(), false);
        assert_eq!(items(&tree), 0, "{target}: {tree}");
        assert!(tree.contains(":id[Str(\"menu\")]"), "{tree}");
    }

    // The sessions row menu has no pane, and none of the pane items.
    let mut p = props();
    p["tab"] = json!("session");
    p["target"] = json!({"pinned":false, "local":true});
    let tree = describe(cx, &staged, "mods/menu", true, p, updates("current", "current"), None).unwrap();
    for label in pane_items {
        assert!(!tree.contains(label), "{label}: {tree}");
    }
    for label in ["Resume", "Resume in new tab", "Pin", "Rename", "Copy resume command", "Show file", "Delete"] {
        assert!(tree.contains(label), "{label}: {tree}");
    }
}

// A pane menu on t1 (or a palette) with t1's labels set to `labels`.
fn resume_values(labels: Value) -> BTreeMap<String, Value> {
    let mut p = props();
    p["tab"] = json!("pane");
    p["target"] = json!({"pane":"p1", "terminal":"t1"});
    let mut values = fixture(true, p, updates("current", "current"));
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().iter_mut().find(|t| t["address"] == "t1").unwrap()["labels"] = labels;
    values
}

#[gpui::test]
fn auto_resume_is_unchecked_only_for_off_and_its_item_flips_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Absent, empty, any other value (case counts): on, so checked, and choosing it turns it off.
    // Exactly "off": unchecked, and choosing it turns it on.
    for (labels, checked) in [
        (json!({}), true),
        (Value::Null, true),
        (json!({"h0x.resume":""}), true),
        (json!({"h0x.resume":"on"}), true),
        (json!({"h0x.resume":"OFF"}), true),
        (json!({"h0x.resume":"off "}), true),
        (json!({"h0x.resume":"off"}), false),
    ] {
        let tree = describe_with_values(cx, &staged, "mods/menu", resume_values(labels.clone()), None).unwrap();
        let at = tree.find("Auto-resume").unwrap_or_else(|| panic!("{labels}: no item: {tree}"));
        assert_eq!(tree.contains("✓"), checked, "{labels}: {tree}");
        // The item's own row: the last mi-N id before its label.
        let index: usize = tree[..at].rsplit(":id[Str(\"mi-").next().unwrap().split('"').next().unwrap().parse().unwrap();
        let setup = format!("this.press = (_e, cx) => this.choose({index}, cx);");
        let (_, calls) = describe_pressing(cx, &staged, "mods/menu", resume_values(labels.clone()), None, &setup, 1);
        let c = calls.borrow();
        let runs: Vec<&Vec<Value>> = c.effects.iter().filter(|(n, _)| n == "run").map(|(_, a)| a).collect();
        assert_eq!(runs, [&vec![json!("terminal.resume"), json!({"terminal":"t1", "on": !checked})]], "{labels}: {:?}", c.effects);
    }
}

#[gpui::test]
fn palette_auto_resume_flips_the_focused_terminal_and_offers_nothing_without_one(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let setup = "this.press = (_e, cx) => this.go(this.rows().map((r) => r.e).find((e) => e.name === 'terminal.resume'));";
    let resume_runs = |calls: &Rc<RefCell<Calls>>| -> Vec<Value> {
        calls.borrow().effects.iter().filter(|(n, a)| n == "run" && a.first() == Some(&json!("terminal.resume"))).map(|(_, a)| Value::Array(a.clone())).collect()
    };
    // The focused terminal t1: on by default, so the entry turns it off; off, so it turns it on.
    for (labels, on) in [(json!({}), false), (json!({"h0x.resume":""}), false), (json!({"h0x.resume":"yes"}), false), (json!({"h0x.resume":"off"}), true)] {
        let (_, calls) = describe_pressing(cx, &staged, "frame/palette", resume_values(labels.clone()), None, setup, 1);
        assert_eq!(resume_runs(&calls), [json!(["terminal.resume", {"terminal":"t1", "on": on}])], "{labels}");
    }
    // A focused terminal on another machine keeps its machine/tN id.
    let mut values = resume_values(json!({}));
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(json!({"address":"remote/t5","name":"Far","title":"Far","argv":["pi"],"parent":null,"labels":{"h0x.resume":"off"},"state":"running","status":"working","report":{"app":"pi"},"cwd":"/remote/project"}));
    values.get_mut("focused").unwrap()["terminal"] = json!("remote/t5");
    let (_, calls) = describe_pressing(cx, &staged, "frame/palette", values, None, setup, 1);
    assert_eq!(resume_runs(&calls), [json!(["terminal.resume", {"terminal":"remote/t5", "on": true}])]);
    // Nothing focused, a focus with no terminal, or a focused terminal that is gone: no entry, nothing runs.
    for focused in [Value::Null, json!({"space":"s1","tab":"tab1","pane":null,"terminal":null}), json!({"space":"s1","tab":"tab1","pane":"p9","terminal":"t9"})] {
        let mut values = resume_values(json!({}));
        values.insert("focused".into(), focused.clone());
        let (_, calls) = describe_pressing(cx, &staged, "frame/palette", values, None, setup, 1);
        assert!(resume_runs(&calls).is_empty(), "{focused}: {:?}", calls.borrow().effects);
    }
}

#[gpui::test]
fn sessions_resume_all_agents_ignores_panes_without_an_agent_label(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shell = json!({"key":"shell", "agent":false, "shell":true});
    let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
    values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":"/fixture/project","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb1"}]}]));
    values.insert("panes".into(), json!([
        {"pane":"p1", "terminal":"t1", "tab":"tb1", "cwd":"/fixture/project"},
        {"pane":"p2", "terminal":"t2", "tab":"tb1", "cwd":"/fixture/project"},
        {"pane":"p3", "terminal":"t3", "tab":"tb1", "cwd":"/fixture/project"},
        {"pane":"p4", "terminal":null, "mod":"files", "tab":"tb1"},
        {"pane":"p5", "terminal":"gone", "tab":"tb1", "cwd":"/fixture/project"}
    ]));
    values.insert("terminals".into(), json!([
        {"address":"t1", "argv":["claude"], "state":"exited", "program":shell},
        {"address":"t2", "argv":["claude"], "labels":null, "state":"exited", "program":null},
        {"address":"t3", "argv":["claude"], "labels":{"h0x.agent":""}, "state":"live", "program":shell}
    ]));
    let host = sessions_host(&[("list", session_list()), ("resume", core_ok(json!({"argv":["claude"]})))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", values, &host, "this.resumeAll(cx);");
    assert!(!tree.contains("Resume all agents"), "{tree}");
    assert!(runs(&host).is_empty());
    assert!(host.borrow().cores.iter().all(|a| a[1] == "list"), "{:?}", host.borrow().cores);
}

#[gpui::test]
fn sessions_panel_shows_no_time_for_a_missing_or_unreadable_last_used(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = json!({"sessions":[
        {"agent":"claude", "id":"a1", "title":"No time", "path":"/p/a1.jsonl"},
        {"agent":"claude", "id":"a2", "title":"Null time", "last_used":null, "path":"/p/a2.jsonl"},
        {"agent":"claude", "id":"a3", "title":"Text time", "last_used":"yesterday", "path":"/p/a3.jsonl"}
    ]});
    let host = sessions_host(&[("list", core_ok(list))], &[]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    for title in ["No time", "Null time", "Text time"] {
        assert!(tree.contains(title), "{title}: {tree}");
    }
    assert!(!tree.contains("NaN") && !tree.contains("text \"now\""), "{tree}");
    assert_eq!(host.borrow().shared["sessions.count"], json!({ json!([null, "/fixture/project"]).to_string(): 3 }));
}

#[gpui::test]
fn sessions_panel_beyond_its_row_limit_offers_the_rest_and_keeps_pins(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    // ADR-056 addendum: pinned rows plus the newest 50.
    let sessions: Vec<Value> = (0..103u64)
        .map(|i| json!({"agent":"claude", "id":format!("s{i}"), "title":format!("Row {i} end"), "last_used":now - i * MINUTE, "path":"/p/s.jsonl"}))
        .collect();
    let pinned = json!({ json!([null, "/fixture/project", "claude", "s102"]).to_string(): {"pinned":true} });
    let host = sessions_host(&[("list", core_ok(json!({ "sessions": sessions })))], &[("sessions", pinned)]);
    let tree = describe_sessions(cx, &staged, "mods/sessions", sessions_values(Value::Null, "/fixture/project", "linux"), &host, "");
    assert!(tree.contains("Row 102 end") && tree.contains("Row 49 end") && !tree.contains("Row 50 end") && !tree.contains("Row 101 end"), "the pin, then the newest 50");
    assert!(tree.contains("Show 52 more"), "the rest stays reachable");
    assert_eq!(host.borrow().shared["sessions.count"], json!({ json!([null, "/fixture/project"]).to_string(): 103 }), "the count is every shown session");
}

// ADR-056: a stored map whose keys are named like Object.prototype members reaches a mod as own keys.
#[gpui::test]
fn sessions_count_badge_needs_a_finite_number(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let at = json!([null, "/fixture/project"]).to_string();
    for (value, badge) in [(json!("3"), false), (Value::Null, false), (json!(true), false), (json!([3]), false), (json!({"n":3}), false), (json!(0), false), (json!(3), true)] {
        let host = sessions_host(&[], &[("sessions.count", json!({ at.clone(): value.clone() }))]);
        let tree = describe_sessions(cx, &staged, "mods/spaces", fixture(true, props(), updates("current", "current")), &host, "");
        assert_eq!(tree.contains("space-sessions-s1"), badge, "{value}: {tree}");
    }
}

#[gpui::test]
fn sessions_panel_passes_a_dash_machine_name_as_one_word(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let argv = json!(["claude", "--resume", "a1"]);
    let replies = [("list", core_ok(json!({"sessions":[]}))), ("resume", core_ok(json!({"argv":argv})))];
    let host = sessions_host(&replies, &[]);
    let setup = format!("{} this.command('resume-tab', cx);", session_target(Some("-x"), "/srv", "claude", "a1", "/p/a1.jsonl"));
    describe_sessions(cx, &staged, "mods/sessions", sessions_values(json!("-x"), "/srv", "linux"), &host, &setup);
    let h = host.borrow();
    assert!(h.cores.contains(&vec!["session".into(), "list".into(), "--json".into(), "--on=-x".into(), "--".into(), "/srv".into()]), "{:?}", h.cores);
    assert!(h.cores.contains(&vec!["session".into(), "resume".into(), "--json".into(), "--on=-x".into(), "--".into(), "claude".into(), "a1".into()]), "{:?}", h.cores);
    assert!(!h.cores.iter().flatten().any(|w| w == "--on"), "{:?}", h.cores);
}

#[gpui::test]
fn tab_bar_adds_sessions_to_a_stored_panel_list_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The tab bar shown once over `stored`: its description and the shared values after.
    fn tabs(cx: &mut TestAppContext, staged: &Staged, stored: &[(&str, Value)]) -> (String, BTreeMap<String, Value>) {
        let host = sessions_host(&[], stored);
        let tree = describe_sessions(cx, staged, "mods/tabs", fixture(true, props(), updates("current", "current")), &host, "");
        let shared = host.borrow().shared.clone();
        (tree, shared)
    }
    // Sessions and To-do are each added once to a list stored before they existed.
    let added = json!(["sessions", "todo"]);
    for (before, after) in [
        (json!(["files", "changes"]), json!(["files", "changes", "sessions", "todo"])),
        // The welcome's "nothing picked yet".
        (json!([]), json!(["sessions", "todo"])),
        (json!(["sessions", "files"]), json!(["sessions", "files", "todo"])),
        (json!(["todo", "files"]), json!(["todo", "files", "sessions"])),
    ] {
        let (tree, shared) = tabs(cx, &staged, &[("workspace.panels", before.clone())]);
        assert_eq!(shared["workspace.panels"], after, "{before}");
        assert_eq!(shared["workspace.panels.added"], added, "{before}");
        assert!(tree.contains("panel-sessions"), "{before}: {tree}");
        assert!(tree.contains("panel-todo"), "{before}: {tree}");
        // Shown again with what it stored: nothing changes.
        let (_, again) = tabs(cx, &staged, &[("workspace.panels", after.clone()), ("workspace.panels.added", added.clone())]);
        assert_eq!(again, shared, "{before}");
    }

    // Turned off after it was added: stays off.
    for off in [json!(["files", "changes"]), json!([])] {
        let (tree, shared) = tabs(cx, &staged, &[("workspace.panels", off.clone()), ("workspace.panels.added", added.clone())]);
        assert_eq!(shared["workspace.panels"], off);
        assert_eq!(shared["workspace.panels.added"], added);
        assert!(!tree.contains("panel-sessions"), "{off}: {tree}");
        assert!(!tree.contains("panel-todo"), "{off}: {tree}");
    }

    // A list the Sessions migration already touched (an older app) gains To-do once; turned
    // off after that, it stays off.
    let older = json!(["sessions"]);
    let (tree, shared) = tabs(cx, &staged, &[("workspace.panels", json!(["files"])), ("workspace.panels.added", older.clone())]);
    assert_eq!(shared["workspace.panels"], json!(["files", "todo"]));
    assert_eq!(shared["workspace.panels.added"], added);
    assert!(tree.contains("panel-todo") && !tree.contains("panel-sessions"), "{tree}");
    let (tree, shared) = tabs(cx, &staged, &[("workspace.panels", json!(["files"])), ("workspace.panels.added", added.clone())]);
    assert_eq!(shared["workspace.panels"], json!(["files"]));
    assert!(!tree.contains("panel-todo"), "{tree}");

    // A fresh install stores nothing and shows all four.
    let (tree, shared) = tabs(cx, &staged, &[]);
    assert!(shared.is_empty(), "{shared:?}");
    assert!(tree.contains("panel-files") && tree.contains("panel-changes") && tree.contains("panel-sessions") && tree.contains("panel-todo"), "{tree}");

    // The welcome's own list already offers Sessions and To-do: the tab bar adds nothing to it.
    let host = sessions_host(&[], &[]);
    let tree = describe_sessions(cx, &staged, "frame/welcome", fixture(true, props(), updates("current", "current")), &host, "this.page = 3;");
    assert!(tree.contains("Choose your panels") && tree.contains("Sessions") && tree.contains("To-do"), "{tree}");
    let welcome = host.borrow().shared.clone();
    // 0.1.30: only viewing the page changes nothing (it used to store an empty list and hide every panel).
    assert_eq!(welcome.get("workspace.panels"), None);
    assert_eq!(welcome.get("workspace.panels.added"), None);
    // What a toggle stores, with only Files kept: the tab bar shows just Files.
    let picked: Vec<(&str, Value)> = vec![("workspace.panels", json!(["files"])), ("workspace.panels.added", added.clone())];
    let (tree, shared) = tabs(cx, &staged, &picked);
    assert_eq!(shared["workspace.panels"], json!(["files"]));
    assert!(!tree.contains("panel-sessions") && !tree.contains("panel-todo"), "{tree}");
}

// ---- To-do panel --------------------------------------------------------------------------

/// The disk, shared values and host effects the to-do panel (and the tab bar and settings
/// around it) meet: writes reject a stale `expected` like the app's, reads refuse over 1 MiB.
#[derive(Default)]
struct TodoHost {
    files: BTreeMap<String, String>,
    writes: Vec<(String, String, Value)>,
    removes: Vec<String>,
    effects: Vec<(String, Vec<Value>)>,
    shared: BTreeMap<String, Value>,
    commands: std::collections::VecDeque<String>,
    notes: Vec<String>,
}

const TODO_LISTS: &str = "/fixture/app/todo/lists.md";
const TODO_TASKS: &str = "/fixture/app/todo/tasks.md";
const TODO_READ_FAIL: &str = "This list can't be read (over 1 MB or unreadable). It is left untouched and read-only.";

const TODO_SCENARIO: &str = r#"
import Real from './mods/todo/main.js';
import { command, note } from 'fixture';
export default class Scenario extends Real {
  init(props, cx) {
    super.init(props, cx);
    // `cut`: commands the sandbox cut off before they finished (a script call over its 500 ms
    // real-time budget is stopped uncatchably), in order, as each next command starts; `slowMs`: the
    // slowest finished command.
    this.cut = []; this.running = null; this.slowMs = 0;
    cx.timer.every(50, cx => {
      for (let c = command(); c !== null; c = command()) {
        if (this.running !== null) this.cut.push(this.running);
        this.running = c;
        const started = Date.now();
        const at = c.indexOf(' '), verb = at < 0 ? c : c.slice(0, at), arg = c.slice(at + 1);
        const [i, j] = arg.split('.').map(Number);
        const row = arg.includes('.') ? { k: 'step', i, j } : { k: 'task', i };
        if (verb === 'add') this.addTask(arg, cx);
        else if (verb === 'tick') this.tick(row, cx);
        else if (verb === 'delete') this.delete(row, cx);
        else if (verb === 'undo') this.undo(cx);
        else if (verb === 'reload') this.reload(cx);
        else if (verb === 'focus') this.handle.focus();
        // `wide <row>`: the full-title toggle a click on the row makes, without the click.
        else if (verb === 'wide') this.toggleWide(this.item(row), row.k === 'step');
        // `stuck <ms ago> [writing]`: a save flag left set, as if a cut-off write loop never reset it.
        else if (verb === 'stuck') {
          const [ago, writing] = arg.split(' ');
          this.flushing = true; this.writing = writing === 'writing'; this.flushAt = Date.now() - Number(ago);
        }
        else if (verb === 'key') {
          const parts = arg.split('-'), k = parts.pop();
          this.listKey(k, { shift: parts.includes('shift'), alt: parts.includes('alt') }, cx);
        } else if (verb === 'state') {
          if (this.ready) this.current();
          note(JSON.stringify({ ready: this.ready, textLen: this.text.length, text: this.text.length > 16384 ? null : this.text, error: this.error, readonly: this.readonly, sel: this.sel,
            edit: this.edit ? this.edit.input.value() : null, pending: this.pending.length, cur: this.cur, badIndex: Boolean(this.badIndex),
            confirming: this.confirming, naming: Boolean(this.naming), flushing: Boolean(this.flushing),
            menu: this.menu, menuAt: this.menuAt, nameValue: this.naming ? this.naming.input.value() : null,
            firstDone: this.list?.tasks[0]?.done ?? null, cut: this.cut, slowMs: this.slowMs, wide: [...this.wide], open: [...this.open],
            hover: this.hover, press: Boolean(this.press), drag: this.drag,
            lines: this.ready ? this.rows().map((r) => [r, this.lineOf(r)]).filter((l) => l[1] !== null) : [] }));
        }
        this.running = null;
        this.slowMs = Math.max(this.slowMs, Date.now() - started);
        cx.notify();
      }
    });
  }
}
"#;

fn todo_host(files: &[(&str, &str)], shared: &[(&str, Value)]) -> Rc<RefCell<TodoHost>> {
    Rc::new(RefCell::new(TodoHost {
        files: files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect(),
        shared: shared.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
        ..Default::default()
    }))
}

fn todo_module(values: BTreeMap<String, Value>, host: Rc<RefCell<TodoHost>>) -> HostModule {
    let mut module = HostModule::new("h0x");
    for (name, value) in values {
        module = module.function(name, move |_| Ok(to_host(&value)));
    }
    let h = host.clone();
    module = module.function("shared", move |a| Ok(h.borrow().shared.get(a.string(0)?).map(to_host).unwrap_or(HostValue::Null)));
    let h = host.clone();
    module = module.function("setShared", move |a| {
        h.borrow_mut().shared.insert(a.string(0)?.into(), from_host(a.value(1)?));
        Ok(HostValue::Null)
    });
    for name in ["run", "openOverlay", "closeOverlay", "notify", "playSound", "openLink", "copyText", "accountSwitch", "accountSignOut", "accountRemove", "accountCancelSignIn", "installOpenCode", "openFile"] {
        let h = host.clone();
        module = module.function(name, move |a| {
            let args: Vec<Value> = (0..2).filter_map(|i| a.get(i).map(from_host)).collect();
            if name == "run" {
                let command = a.string(0)?;
                if let Some(c) = crate::commands::find(command) {
                    crate::commands::validate_args(c, args.get(1).unwrap_or(&Value::Null)).unwrap();
                } else {
                    // `<mod>.<command>` goes to a shipped mod's nextCommand().
                    let shipped = command.split_once('.').is_some_and(|(m, _)| {
                        Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/mods").join(m).join("main.js").is_file()
                    });
                    assert!(shipped, "unknown command {command}");
                }
            }
            h.borrow_mut().effects.push((name.into(), args));
            Ok(if name == "openOverlay" || name == "notify" { "fixture-overlay".into() } else { HostValue::Null })
        });
    }
    // The settings frame imports the account calls; this host never signs in.
    module = module.async_function("accountSignIn", |_| Ok(async { Ok(HostValue::Null) }));
    module = module.async_function("knownAgents", |_| Ok(async { Ok(HostValue::Array(vec![])) }));
    for name in ["nextCommand", "watchFolder"] {
        module = module.async_function(name, |_| Ok(std::future::pending::<gpui_shell::HostResult>()));
    }
    for name in ["core", "exec"] {
        module = module.async_function(name, |_| Ok(std::future::ready(Ok(to_host(&json!({"code":1,"stdout":"","stderr":"fixture"}))))));
    }
    let h = host.clone();
    module = module.async_function("readTextFile", move |a| {
        let text = h.borrow().files.get(a.string(0)?).cloned();
        Ok(std::future::ready(match text {
            Some(t) if t.len() > 1024 * 1024 => Err(HostError::new("the file is larger than 1 MiB")),
            t => Ok(to_host(&json!(t))),
        }))
    });
    let h = host.clone();
    module = module.async_function("writeTextFile", move |a| {
        let (path, text) = (a.string(0)?.to_owned(), a.string(1)?.to_owned());
        let expected = a.get(2).map(from_host).unwrap_or(Value::Null);
        let mut h = h.borrow_mut();
        h.writes.push((path.clone(), text.clone(), expected.clone()));
        let current = h.files.get(&path).map_or(Value::Null, |t| json!(t));
        let result = if current != expected {
            Err(HostError::new("stale snapshot: the file changed on disk"))
        } else {
            h.files.insert(path, text);
            Ok(HostValue::Null)
        };
        Ok(std::future::ready(result))
    });
    module.async_function("removeAppFile", move |a| {
        let path = a.string(0)?.to_owned();
        let mut h = host.borrow_mut();
        h.files.remove(&path);
        h.removes.push(path);
        Ok(std::future::ready(Ok(HostValue::Null)))
    })
}

fn todo_policy(staged: &Staged, values: BTreeMap<String, Value>, host: &Rc<RefCell<TodoHost>>) -> Policy {
    static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
    let (commands, notes) = (host.clone(), host.clone());
    Policy::new()
        .with_storage_path(staged.0.join(format!("todo-store-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
        .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
        .with_host_module(todo_module(values, host.clone()))
        .unwrap()
        .with_host_module(
            HostModule::new("fixture")
                .function("command", move |_| {
                    Ok(commands.borrow_mut().commands.pop_front().map_or(HostValue::Null, |c| to_host(&json!(c))))
                })
                .function("note", move |a| {
                    notes.borrow_mut().notes.push(a.string(0)?.to_owned());
                    Ok(HostValue::Null)
                }),
        )
        .unwrap()
}

// The to-do panel driven by TODO_SCENARIO's commands.
fn todo_root(staged: &Staged) -> PathBuf {
    std::fs::write(staged.0.join("main.js"), TODO_SCENARIO).unwrap();
    staged.0.clone()
}

// Loads the mod at `root` on `host` and lets its first tasks (the first load) finish.
fn load_todo(
    cx: &mut TestAppContext,
    staged: &Staged,
    root: PathBuf,
    values: BTreeMap<String, Value>,
    host: &Rc<RefCell<TodoHost>>,
) -> (gpui::WindowHandle<Empty>, DescriptionSession) {
    let policy = todo_policy(staged, values, host);
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let session = window
        .update(cx, |_, window, cx| DescriptionSession::load(runtime, root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    (window, session)
}

// Hands the scenario one command; its 50 ms poll runs it and every write it starts finishes.
fn todo_step(cx: &mut TestAppContext, host: &Rc<RefCell<TodoHost>>, command: &str) {
    host.borrow_mut().commands.push_back(command.into());
    cx.executor().advance_clock(std::time::Duration::from_millis(50));
    cx.run_until_parked();
}

// A fresh report, never the one before: a "state" the sandbox cut off (see TODO_SCENARIO's `cut`)
// notes nothing, so it is asked again.
fn todo_state(cx: &mut TestAppContext, host: &Rc<RefCell<TodoHost>>) -> Value {
    let before = host.borrow().notes.len();
    for _ in 0..20 {
        todo_step(cx, host, "state");
        if host.borrow().notes.len() > before {
            break;
        }
    }
    let host = host.borrow();
    assert!(host.notes.len() > before, "the scenario reports its state");
    serde_json::from_str(host.notes.last().unwrap()).unwrap()
}

fn todo_describe(cx: &mut TestAppContext, window: gpui::WindowHandle<Empty>, mut session: DescriptionSession) -> String {
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    tree
}

fn todo_values() -> BTreeMap<String, Value> {
    fixture(true, props(), updates("current", "current"))
}

// What was written to the tasks list, in order.
fn todo_written(host: &Rc<RefCell<TodoHost>>) -> Vec<String> {
    host.borrow().writes.iter().filter(|(p, _, _)| p == TODO_TASKS).map(|(_, t, _)| t.clone()).collect()
}

fn todo_effects(host: &Rc<RefCell<TodoHost>>, name: &str) -> Vec<Value> {
    host.borrow().effects.iter().filter(|(n, _)| n == name).map(|(_, a)| json!(a)).collect()
}

fn todo_celebrations(host: &Rc<RefCell<TodoHost>>) -> usize {
    todo_effects(host, "openOverlay").iter().filter(|a| a[0]["props"].get("celebrate").is_some()).count()
}

// The described lines of the element with this id and of everything inside it.
fn todo_element(tree: &str, id: &str) -> Vec<String> {
    let lines: Vec<&str> = tree.lines().collect();
    let tag = format!(":id[Str({id:?})]");
    let at = lines.iter().position(|l| l.contains(&tag)).unwrap_or_else(|| panic!("no {id}: {tree}"));
    let depth = |l: &str| l.len() - l.trim_start().len();
    let inside = lines[at + 1..].iter().take_while(|l| depth(l) > depth(lines[at]));
    std::iter::once(&lines[at]).chain(inside).map(|l| l.to_string()).collect()
}

#[gpui::test]
fn todo_first_open_creates_the_index_and_an_empty_tasks_list(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    let tree = todo_describe(cx, window, session);
    assert_eq!(
        host.borrow().writes,
        vec![
            (TODO_TASKS.to_string(), "# Tasks\n".to_string(), Value::Null),
            (TODO_LISTS.to_string(), "- [Tasks](tasks.md)\n".to_string(), Value::Null),
        ],
        "both files are created, never over an existing one"
    );
    for expected in ["Tasks", "todo-add", "No tasks yet. Add one above.", "0 open"] {
        assert!(tree.contains(expected), "missing {expected}: {tree}");
    }
    assert!(!tree.contains("All done for today") && !tree.contains(TODO_READ_FAIL), "{tree}");
    assert_eq!(todo_celebrations(&host), 0, "nothing to celebrate in an empty list");
}

// A lost index (0 lists) is rebuilt; the tasks file already there is kept as it is.
#[gpui::test]
fn todo_lost_index_is_rebuilt_without_touching_an_existing_tasks_file(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tasks = "# Tasks\r\n- [ ] keep me\r\n";
    let host = todo_host(&[(TODO_TASKS, tasks)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    let tree = todo_describe(cx, window, session);
    assert_eq!(host.borrow().files[TODO_TASKS], tasks, "the existing list is not overwritten");
    assert_eq!(host.borrow().files[TODO_LISTS], "- [Tasks](tasks.md)\n");
    assert!(tree.contains("keep me") && tree.contains("1 open"), "{tree}");
}

#[gpui::test]
fn todo_adding_and_ticking_tasks_writes_the_markdown_over_what_was_read(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] Old\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    assert!(host.borrow().writes.is_empty(), "opening an existing list writes nothing");
    for command in ["add Milk 🥛", "add Ship [ ] it", "add    ", "add two\nlines", "tick 2"] {
        todo_step(cx, &host, command);
    }
    let written = todo_written(&host);
    assert_eq!(
        written,
        [
            "# Tasks\n- [ ] Milk 🥛\n- [ ] Old\n",
            "# Tasks\n- [ ] Ship [ ] it\n- [ ] Milk 🥛\n- [ ] Old\n",
            "# Tasks\n- [ ] two lines\n- [ ] Ship [ ] it\n- [ ] Milk 🥛\n- [ ] Old\n",
            "# Tasks\n- [ ] two lines\n- [ ] Ship [ ] it\n- [x] Milk 🥛\n- [ ] Old\n",
        ],
        "a blank title adds nothing; a newline becomes a space"
    );
    // Each write expects the text the one before it left.
    let writes = host.borrow().writes.clone();
    assert_eq!(writes[0].2, json!("# Tasks\n- [ ] Old\n"));
    for pair in writes.windows(2) {
        assert_eq!(pair[1].2, json!(pair[0].1), "{writes:?}");
    }
    let state = todo_state(cx, &host);
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");
    let tree = todo_describe(cx, window, session);
    assert!(tree.contains("Completed") && tree.contains("todo-done") && tree.contains("3 open") && tree.contains("1 of 4 done") && tree.contains("Ship [ ] it"), "{tree}");
    // The Completed header carries its count (formerly "Completed (1)") in its pill.
    let head = todo_element(&tree, "todo-done");
    assert!(head.iter().any(|l| l.trim() == "text \"Completed\"") && head.iter().any(|l| l.trim() == "text \"1\""), "{head:#?}");
    assert_eq!(todo_celebrations(&host), 0, "open tasks remain");
}

// AC4: an agent or editor changed the file after we read it; our tick lands on its text.
#[gpui::test]
fn todo_stale_write_rereads_and_reapplies_without_losing_the_other_edit(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] A\n- [ ] B\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    let theirs = "# Tasks\n- [ ] From the agent\n- [ ] A\n  > a note the agent added\n- [ ] B\n";
    host.borrow_mut().files.insert(TODO_TASKS.into(), theirs.into());
    todo_step(cx, &host, "tick 0");
    let merged = "# Tasks\n- [ ] From the agent\n- [x] A\n  > a note the agent added\n- [ ] B\n";
    assert_eq!(host.borrow().files[TODO_TASKS], merged, "both changes are kept");
    let writes = host.borrow().writes.clone();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert_eq!(writes[0].2, json!("# Tasks\n- [ ] A\n- [ ] B\n"), "the first write is refused as stale");
    assert_eq!(writes[1], (TODO_TASKS.to_string(), merged.to_string(), json!(theirs)));
    let state = todo_state(cx, &host);
    assert_eq!(state["text"], json!(merged), "{state}");
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");

    // A change made outside appears on the next look, and nothing is written for it.
    let outside = "# Tasks\n- [ ] From the agent\n- [x] A\n  > a note the agent added\n- [ ] B\n- [ ] C\n";
    host.borrow_mut().files.insert(TODO_TASKS.into(), outside.into());
    todo_step(cx, &host, "reload");
    assert_eq!(todo_state(cx, &host)["text"], json!(outside));
    assert_eq!(host.borrow().writes.len(), 2);
    let tree = todo_describe(cx, window, session);
    assert!(tree.contains("From the agent") && tree.contains("C"), "{tree}");
}

// Big lists of ordinary tasks open: every size up to the panel's write limit finishes loading.
#[gpui::test]
fn todo_big_lists_of_many_tasks_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut seen = Vec::new();
    for size in [8 * 1024, 32 * 1024, 64 * 1024] {
        let mut text = String::from("# Tasks\n");
        let mut n = 0;
        while text.len() + 40 < size {
            n += 1;
            text.push_str(&format!("- [ ] task number {n}\n"));
        }
        let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, &text)], &[]);
        let (window, _session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
        let mut ready = false;
        for _ in 0..2400 {
            if todo_state(cx, &host)["ready"] == json!(true) {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            cx.run_until_parked();
        }
        let _ = window.update(cx, |_, window, _| window.remove_window());
        seen.push((size, n, ready));
    }
    assert!(seen.iter().all(|s| s.2), "size, tasks, opened: {seen:?}");
}

// AC8: a list over the 1 MiB read limit is shown read-only and never written; at the limit it is
// an editable list that refuses to grow past the limit but still takes same-size changes.
#[gpui::test]
fn todo_list_over_the_read_limit_says_so_and_is_never_written(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let head = "# Tasks\n- [ ] edge\n";
    let full = "This list is full (64 KB, about 2,900 tasks). Start a new list for more tasks.";

    // Exactly at the panel's 64 KB write limit (a few tasks and a long note, so the panel stays
    // small enough to describe; `todo_big_lists_of_many_tasks_open` covers many short tasks):
    // editable; an add would cross the limit and is refused with the reason, a tick is written.
    let size = 64 * 1024;
    let mut big = format!("{head}- [ ] second\n  - [ ] a step\n");
    let pad = size - big.len() - "  > \n".len();
    big.push_str(&format!("  > {}\n", "y".repeat(pad)));
    assert_eq!(big.len(), size);
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, &big)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    // A big list takes a moment of real time to arrive and parse; changes before that are ignored
    // by design, so wait (in real time, not only on the test clock) until it is open.
    let mut state = todo_state(cx, &host);
    for _ in 0..2400 {
        if state["ready"] == json!(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        cx.run_until_parked();
        state = todo_state(cx, &host);
    }
    assert_eq!(state["ready"], json!(true), "the list finished loading");
    assert_eq!((state["readonly"].clone(), state["error"].clone()), (json!(false), Value::Null), "loads editable");
    // The sandbox stops a script call after 500 ms of real time, uncatchably (gpui-shell's task
    // budget). Parsing, serializing and sizing a 64 KB list can take that long on a loaded Windows
    // debug runner: CI saw the tick below never reach its write. A command the scenario reports as
    // cut off did not run to its end (the panel makes the change only after the slow part), so it
    // is sent again; a command that finished is checked as it is.
    let cuts = |state: &Value, command: &str| state["cut"].as_array().map_or(0, |c| c.iter().filter(|c| *c == command).count());
    for _ in 0..20 {
        let before = cuts(&state, "add New");
        todo_step(cx, &host, "add New");
        state = todo_state(cx, &host);
        if cuts(&state, "add New") == before {
            break;
        }
    }
    assert!(host.borrow().writes.is_empty(), "an add past the limit writes nothing: {} ({state})", host.borrow().writes.len());
    assert_eq!(host.borrow().files[TODO_TASKS], big, "the file is unchanged");
    assert_eq!(state["readonly"], json!(false), "still editable: {state}");
    // The panel's text stays exactly what was read: the refused task is not shown either.
    assert_eq!(state["textLen"], json!(big.chars().count()), "the refused task is not shown either: {state}");
    // The reason is the panel's error line (`this.error`); a description renders the panel afresh.
    assert_eq!(state["error"], json!(full), "the reason is shown: {state}");
    let tree = todo_describe(cx, window, session);
    assert!(tree.contains("todo-add") && !tree.contains(TODO_READ_FAIL), "the add box stays; not read-only");

    // A same-size change (a tick) at the limit is written over what was read.
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, &big)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    // Up to a minute: Windows' debug runner can be slow to open a 64 KB list; a tick before that is ignored.
    let mut state = todo_state(cx, &host);
    for _ in 0..2400 {
        if state["ready"] == json!(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        cx.run_until_parked();
        state = todo_state(cx, &host);
    }
    assert_eq!(state["ready"], json!(true), "the list finished loading before the tick: {state}");
    // The panel's write starts in the same script call as the tick, so it is there once the tick
    // ran; a tick cut off before it changed anything (still not done, nothing written) is sent again.
    for _ in 0..20 {
        let before = cuts(&state, "tick 0");
        todo_step(cx, &host, "tick 0");
        state = todo_state(cx, &host);
        let untouched = state["firstDone"] == json!(false) && host.borrow().writes.is_empty();
        if cuts(&state, "tick 0") == before || !untouched {
            break;
        }
    }
    // A slow runner can cut the save itself off (500 ms budget): the tick is shown and pending with the save
    // flag left set. The panel heals that after 10 s of wall-clock time on its next look at the disk.
    if host.borrow().writes.is_empty() && state["flushing"] == json!(true) && state["pending"] != json!(0) {
        std::thread::sleep(std::time::Duration::from_millis(10_500));
        todo_step(cx, &host, "reload");
        state = todo_state(cx, &host);
    }
    let ticked = big.replacen("- [ ] edge", "- [x] edge", 1);
    assert_eq!(ticked.len(), size);
    assert_eq!(todo_written(&host), [ticked.clone()], "a same-size change is written; the panel: {state}");
    assert_eq!(host.borrow().writes[0].2, json!(big), "over what was read");
    assert_eq!(host.borrow().files[TODO_TASKS], ticked);
    let state = todo_state(cx, &host);
    assert_eq!((state["readonly"].clone(), state["error"].clone()), (json!(false), Value::Null), "{}", state["error"]);
    let tree = todo_describe(cx, window, session);
    assert!(tree.contains("todo-add") && !tree.contains(full) && !tree.contains(TODO_READ_FAIL), "{tree}");

    // Over the limit: read-only, the reason shown, never written.
    for (size, refused) in [(1024 * 1024 + 1, true)] {
        let big = format!("{head}{}\n", "x".repeat(size - head.len() - 1));
        assert_eq!(big.len(), size);
        let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, &big)], &[]);
        let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
        todo_step(cx, &host, "add New");
        todo_step(cx, &host, "tick 0");
        let state = todo_state(cx, &host);
        assert_eq!(state["readonly"], json!(refused), "{size}: {state}");
        let tree = todo_describe(cx, window, session);
        assert_eq!(tree.contains(TODO_READ_FAIL), refused, "{size}: the reason is shown");
        assert_eq!(tree.contains("todo-add"), !refused, "{size}: no add box on a read-only list");
        assert!(host.borrow().writes.is_empty(), "{size}: {:?}", host.borrow().writes.len());
        assert_eq!(host.borrow().files[TODO_TASKS], big, "left untouched");
    }
}

// AC7: the pop-up comes once, on the tick that finishes the list; never on load, a step or a delete.
#[gpui::test]
fn todo_congratulations_open_once_on_the_last_tick_and_never_on_load(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let done = "# Tasks\n- [x] a\n- [x] b\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, done)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    todo_step(cx, &host, "reload");
    let tree = todo_describe(cx, window, session);
    assert!(tree.contains("All done for today"), "{tree}");
    assert_eq!(todo_celebrations(&host), 0, "a finished list on load is not celebrated");

    let host = todo_host(&[(TODO_LISTS, "- [Groceries](tasks.md)\n"), (TODO_TASKS, "# Groceries\n- [ ] a\n  - [ ] step\n- [x] b\n- [ ] c\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    // Ticking a task's only step finishes the task (a and b done); c is still open.
    todo_step(cx, &host, "tick 0.0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Groceries\n- [x] a\n  - [x] step\n- [x] b\n- [ ] c\n");
    assert_eq!(todo_celebrations(&host), 0, "c is still open");
    todo_step(cx, &host, "tick 2");
    assert_eq!(
        todo_effects(&host, "openOverlay"),
        [json!([{"mod":"todo", "kind":"dialog", "width":400, "props":{"celebrate":"Groceries"}}])],
        "the last open task is ticked"
    );
    // Unticking, then deleting the open one, finishes the list without a tick: no second pop-up.
    todo_step(cx, &host, "tick 2");
    todo_step(cx, &host, "delete 2");
    todo_step(cx, &host, "reload");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Groceries\n- [x] a\n  - [x] step\n- [x] b\n");
    assert_eq!(todo_celebrations(&host), 1);
    todo_describe(cx, window, session);

    // The pop-up itself: it reads and writes nothing.
    let host = todo_host(&[], &[]);
    let mut p = props();
    p["celebrate"] = json!("Groceries");
    let values = fixture(true, p, updates("current", "current"));
    let (window, session) = load_todo(cx, &staged, staged.wrapper("mods/todo", ""), values, &host);
    let tree = todo_describe(cx, window, session);
    for expected in ["Congratulations!", "You finished every task in Groceries.", "todo-celebrate", "todo-close"] {
        assert!(tree.contains(expected), "missing {expected}: {tree}");
    }
    assert!(host.borrow().writes.is_empty() && host.borrow().effects.is_empty());
}

// A task and its steps tick together both ways; a task without steps ticks alone.
#[gpui::test]
fn todo_a_task_and_its_steps_tick_together_and_write_the_markdown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] A\n  > a note\n  - [ ] a1\n  - [x] a2\n  - [ ] a3\n- [ ] B\n- [ ] C\n  - [ ] c1\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    for command in ["tick 0", "tick 0", "tick 0.0", "tick 0.1", "tick 0.2", "tick 0.1", "tick 1", "tick 1"] {
        todo_step(cx, &host, command);
    }
    let rest = "- [ ] C\n  - [ ] c1\n";
    assert_eq!(
        todo_written(&host),
        [
            format!("# Tasks\n- [x] A\n  > a note\n  - [x] a1\n  - [x] a2\n  - [x] a3\n- [ ] B\n{rest}"),
            format!("# Tasks\n- [ ] A\n  > a note\n  - [ ] a1\n  - [ ] a2\n  - [ ] a3\n- [ ] B\n{rest}"),
            format!("# Tasks\n- [ ] A\n  > a note\n  - [x] a1\n  - [ ] a2\n  - [ ] a3\n- [ ] B\n{rest}"),
            format!("# Tasks\n- [ ] A\n  > a note\n  - [x] a1\n  - [x] a2\n  - [ ] a3\n- [ ] B\n{rest}"),
            format!("# Tasks\n- [x] A\n  > a note\n  - [x] a1\n  - [x] a2\n  - [x] a3\n- [ ] B\n{rest}"),
            format!("# Tasks\n- [ ] A\n  > a note\n  - [x] a1\n  - [ ] a2\n  - [x] a3\n- [ ] B\n{rest}"),
            format!("# Tasks\n- [ ] A\n  > a note\n  - [x] a1\n  - [ ] a2\n  - [x] a3\n- [x] B\n{rest}"),
            format!("# Tasks\n- [ ] A\n  > a note\n  - [x] a1\n  - [ ] a2\n  - [x] a3\n- [ ] B\n{rest}"),
        ],
        "the task carries its steps; the last step closes it and any unticked step opens it; B has no steps"
    );
    let state = todo_state(cx, &host);
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");
    assert_eq!(todo_celebrations(&host), 0, "C is open the whole time");
    todo_describe(cx, window, session);
}

// AC7 with steps: the step that finishes the last open task finishes the list, once; unticks never do.
#[gpui::test]
fn todo_congratulations_open_once_when_the_last_step_finishes_the_list(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [x] a\n  - [x] a1\n- [ ] b\n  - [x] b1\n  - [ ] b2\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    todo_step(cx, &host, "tick 1.0");
    todo_step(cx, &host, "tick 1.0");
    assert_eq!(host.borrow().files[TODO_TASKS], start, "b2 is still open");
    assert_eq!(todo_celebrations(&host), 0);
    todo_step(cx, &host, "tick 1.1");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n  - [x] a1\n- [x] b\n  - [x] b1\n  - [x] b2\n");
    assert_eq!(
        todo_effects(&host, "openOverlay"),
        [json!([{"mod":"todo", "kind":"dialog", "width":400, "props":{"celebrate":"Tasks"}}])],
        "the last step of the last open task finishes the list"
    );
    // Unticking a step of a done task, a whole task, and a reload: no second pop-up.
    for command in ["tick 1.1", "tick 0", "reload"] {
        todo_step(cx, &host, command);
    }
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] a\n  - [ ] a1\n- [ ] b\n  - [x] b1\n  - [ ] b2\n");
    assert_eq!(todo_celebrations(&host), 1);
    todo_describe(cx, window, session);

    // Ticking the only open task, steps and all, finishes the list on that one tick.
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] a\n  - [ ] a1\n  - [ ] a2\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    todo_step(cx, &host, "tick 0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n  - [x] a1\n  - [x] a2\n");
    assert_eq!(todo_celebrations(&host), 1);
    todo_step(cx, &host, "tick 0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] a\n  - [ ] a1\n  - [ ] a2\n", "toggled twice is back to the start");
    assert_eq!(todo_celebrations(&host), 1, "an untick is never celebrated");
    todo_describe(cx, window, session);
}

// AC4 with steps: a stale write is replayed by title on the agent's text, steps following their task.
#[gpui::test]
fn todo_stale_write_replays_task_and_step_ticks_onto_the_agents_steps(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] A\n  - [ ] a1\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    // The agent adds a done task above and a step to A; ticking A ticks the agent's step too.
    let theirs = "# Tasks\n- [x] Agent done\n- [ ] A\n  - [ ] a1\n  - [ ] from the agent\n";
    host.borrow_mut().files.insert(TODO_TASKS.into(), theirs.into());
    todo_step(cx, &host, "tick 0");
    let merged = "# Tasks\n- [x] Agent done\n- [x] A\n  - [x] a1\n  - [x] from the agent\n";
    assert_eq!(host.borrow().files[TODO_TASKS], merged);
    assert_eq!(host.borrow().writes.len(), 2, "one refused write, one replayed");
    assert_eq!(todo_celebrations(&host), 1, "one tick, one pop-up");

    // The agent unticks its step; our untick of a1 lands on that text and A stays open.
    let theirs = "# Tasks\n- [x] Agent done\n- [ ] A\n  - [x] a1\n  - [ ] from the agent\n";
    host.borrow_mut().files.insert(TODO_TASKS.into(), theirs.into());
    todo_step(cx, &host, "tick 1.0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] Agent done\n- [ ] A\n  - [ ] a1\n  - [ ] from the agent\n");

    // The agent ticks its step; our tick of a1 is then the last step, so A is done on disk.
    let theirs = "# Tasks\n- [x] Agent done\n- [ ] A\n  - [ ] a1\n  - [x] from the agent\n";
    host.borrow_mut().files.insert(TODO_TASKS.into(), theirs.into());
    todo_step(cx, &host, "tick 1.0");
    assert_eq!(host.borrow().files[TODO_TASKS], merged);
    let writes = host.borrow().writes.clone();
    assert_eq!(writes.len(), 6, "{writes:?}");
    assert_eq!(writes[5], (TODO_TASKS.to_string(), merged.to_string(), json!(theirs)));
    let state = todo_state(cx, &host);
    assert_eq!(state["text"], json!(merged), "{state}");
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");
    todo_describe(cx, window, session);
}

// The pop-up follows the list as written after a stale-write replay, not the view before it: another program
// finishing the rest makes our tick the last one; another program adding an open task means it is not.
#[gpui::test]
fn todo_congratulations_follow_the_list_as_written_after_a_stale_write_replay(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] a\n- [ ] b\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    // b is still open in the view, but the agent ticked it on disk.
    host.borrow_mut().files.insert(TODO_TASKS.into(), "# Tasks\n- [ ] a\n- [x] b\n".into());
    todo_step(cx, &host, "tick 0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n- [x] b\n");
    assert_eq!(
        todo_effects(&host, "openOverlay"),
        [json!([{"mod":"todo", "kind":"dialog", "width":400, "props":{"celebrate":"Tasks"}}])],
        "our tick finished the list as written"
    );
    todo_step(cx, &host, "reload");
    assert_eq!(todo_celebrations(&host), 1, "once");
    todo_describe(cx, window, session);

    // The view is all done after the tick, but the agent added an open task: no pop-up until our tick finishes it.
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] a\n- [x] b\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    host.borrow_mut().files.insert(TODO_TASKS.into(), "# Tasks\n- [ ] a\n- [x] b\n- [ ] from the agent\n".into());
    todo_step(cx, &host, "tick 0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n- [x] b\n- [ ] from the agent\n");
    assert_eq!(todo_celebrations(&host), 0, "the list as written still has an open task");
    let state = todo_state(cx, &host);
    assert_eq!(state["text"], json!("# Tasks\n- [x] a\n- [x] b\n- [ ] from the agent\n"), "{state}");
    todo_step(cx, &host, "tick 2");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n- [x] b\n- [x] from the agent\n");
    assert_eq!(todo_celebrations(&host), 1, "the tick that finishes it as written");
    todo_describe(cx, window, session);

    // The agent already ticked everything, ours included: the replayed write changes nothing, so no pop-up.
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] a\n- [x] b\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    host.borrow_mut().files.insert(TODO_TASKS.into(), "# Tasks\n- [x] a\n- [x] b\n".into());
    todo_step(cx, &host, "tick 0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n- [x] b\n");
    assert_eq!(host.borrow().writes.len(), 2, "one refused write, one replayed over identical text");
    assert_eq!(todo_celebrations(&host), 0, "our write did not change the list");
    let state = todo_state(cx, &host);
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");
    todo_step(cx, &host, "reload");
    assert_eq!(todo_celebrations(&host), 0);
    todo_describe(cx, window, session);
}

// A failed save is retried by itself, without any user action: after 5 s, then 10, 20 s and so on; one timer at a
// time however many changes fail meanwhile; a successful save starts the wait at 5 s again; and a timer that comes
// due with nothing pending writes nothing.
#[gpui::test]
fn todo_a_failed_save_is_retried_by_itself_after_a_growing_wait(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] a\n- [ ] b\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    let big = "x".repeat(1024 * 1024 + 1);
    let wait = |cx: &mut TestAppContext, ms: u64| {
        cx.executor().advance_clock(std::time::Duration::from_millis(ms));
        cx.run_until_parked();
    };
    let writes = |host: &Rc<RefCell<TodoHost>>| host.borrow().writes.len();
    // At T the tick fails (the file changed and can't be re-read); at T+2.5 s an add fails too, starting no timer.
    host.borrow_mut().files.insert(TODO_TASKS.into(), big.clone());
    todo_step(cx, &host, "tick 0");
    assert_eq!(writes(&host), 1);
    wait(cx, 2450);
    todo_step(cx, &host, "add c");
    assert_eq!(writes(&host), 2);
    wait(cx, 2450);
    assert_eq!(writes(&host), 2, "not before 5 s");
    wait(cx, 100);
    assert_eq!(writes(&host), 3, "the first retry, at 5 s; it fails again");
    wait(cx, 9900);
    assert_eq!(writes(&host), 3, "one timer, now 10 s");
    wait(cx, 100);
    assert_eq!(writes(&host), 4, "the second retry, at 10 s more");
    // The file is back as we read it: the next retry, 20 s later, saves both changes.
    host.borrow_mut().files.insert(TODO_TASKS.into(), start.into());
    wait(cx, 19900);
    assert_eq!(writes(&host), 4, "not before 20 s");
    wait(cx, 100);
    let saved = "# Tasks\n- [ ] c\n- [x] a\n- [ ] b\n";
    assert_eq!(writes(&host), 5);
    assert_eq!(host.borrow().files[TODO_TASKS], saved);
    let state = todo_state(cx, &host);
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");
    // After a save the wait starts at 5 s again.
    host.borrow_mut().files.insert(TODO_TASKS.into(), big);
    todo_step(cx, &host, "tick 2");
    assert_eq!(writes(&host), 6);
    wait(cx, 4900);
    assert_eq!(writes(&host), 6);
    wait(cx, 200);
    assert_eq!(writes(&host), 7, "5 s, not 40 s");
    // The file is back; untick b by hand, which saves at once. The 10 s timer then finds nothing pending.
    host.borrow_mut().files.insert(TODO_TASKS.into(), saved.into());
    todo_step(cx, &host, "tick 2");
    assert_eq!(writes(&host), 8);
    assert_eq!(host.borrow().files[TODO_TASKS], saved);
    wait(cx, 60_000);
    assert_eq!(writes(&host), 8, "nothing pending, nothing written");
    let state = todo_state(cx, &host);
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");
    todo_describe(cx, window, session);
}

// A tick whose write failed (the file changed and could not be re-read) is kept and not celebrated; when it reaches
// the disk with the next change and the list as written is done, the pop-up comes once.
#[gpui::test]
fn todo_a_finishing_tick_whose_write_failed_celebrates_once_when_it_is_saved(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] a\n- [x] b\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    host.borrow_mut().files.insert(TODO_TASKS.into(), "x".repeat(1024 * 1024 + 1));
    todo_step(cx, &host, "tick 0");
    let state = todo_state(cx, &host);
    assert!(state["error"].as_str().is_some_and(|e| e.starts_with("Not saved yet")), "{state}");
    assert_eq!(state["pending"], json!(1), "{state}");
    assert_eq!(todo_celebrations(&host), 0, "nothing was saved");
    // The file is back as we read it; deleting the done task sends both changes.
    host.borrow_mut().files.insert(TODO_TASKS.into(), start.into());
    todo_step(cx, &host, "delete 1");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n");
    assert_eq!(todo_written(&host), ["# Tasks\n- [x] a\n- [x] b\n", "# Tasks\n- [x] a\n"]);
    let state = todo_state(cx, &host);
    assert_eq!((state["error"].clone(), state["pending"].clone()), (Value::Null, json!(0)), "{state}");
    assert_eq!(todo_celebrations(&host), 1);
    todo_step(cx, &host, "reload");
    assert_eq!(todo_celebrations(&host), 1, "at most once");
    todo_describe(cx, window, session);
}

// Front matter above the heading stays above it on every write: an add, a tick and a stale-write replay onto an agent's
// edit of the front matter itself.
#[gpui::test]
fn todo_front_matter_stays_above_the_heading_on_every_write(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "---\ntitle: x\n---\n# Tasks\n- [ ] Old\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    todo_step(cx, &host, "reload");
    assert!(host.borrow().writes.is_empty(), "opening writes nothing");
    todo_step(cx, &host, "add Milk");
    todo_step(cx, &host, "tick 1");
    let theirs = "---\ntitle: y\n---\n# Tasks\n- [ ] Milk\n- [x] Old\n- [ ] agent\n";
    host.borrow_mut().files.insert(TODO_TASKS.into(), theirs.into());
    todo_step(cx, &host, "tick 0");
    assert_eq!(
        todo_written(&host),
        [
            "---\ntitle: x\n---\n# Tasks\n- [ ] Milk\n- [ ] Old\n",
            "---\ntitle: x\n---\n# Tasks\n- [ ] Milk\n- [x] Old\n",
            "---\ntitle: x\n---\n# Tasks\n- [x] Milk\n- [x] Old\n",
            "---\ntitle: y\n---\n# Tasks\n- [x] Milk\n- [x] Old\n- [ ] agent\n",
        ],
        "the stale write is refused, then replayed on the agent's front matter"
    );
    let state = todo_state(cx, &host);
    assert_eq!(state["text"], json!("---\ntitle: y\n---\n# Tasks\n- [x] Milk\n- [x] Old\n- [ ] agent\n"), "{state}");
    assert_eq!(todo_celebrations(&host), 0, "the agent's task is open");
    todo_describe(cx, window, session);

    // No heading: closed front matter stays above the `# Untitled` written under it; an unclosed fence is a plain line,
    // as before front matter was known.
    for (text, written) in [
        ("---\ntitle: x\n---\n- [ ] a\n- [ ] b\n", "---\ntitle: x\n---\n# Untitled\n- [x] a\n- [ ] b\n"),
        ("---\ntitle: x\n- [ ] a\n- [ ] b\n", "# Untitled\n---\ntitle: x\n- [x] a\n- [ ] b\n"),
    ] {
        let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, text)], &[]);
        let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
        todo_step(cx, &host, "tick 0");
        assert_eq!(todo_written(&host), [written]);
        todo_describe(cx, window, session);
    }
}

// AC3/AC4: done tasks and steps are struck through and dimmed; titles and the add box use the
// handwriting only when the font is loaded.
#[gpui::test]
fn todo_done_items_are_struck_through_and_titles_are_handwritten_when_the_font_is_there(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] Open task\n  - [x] Done step\n  - [ ] Open step\n- [x] Done task\n- [ ] Plain\n";
    let hand = ".font_family[Str(\"Patrick Hand\")]";
    for loaded in [true, false] {
        let mut values = todo_values();
        if loaded {
            values.insert("fonts".into(), json!(["Monospace", "Sans", "Patrick Hand"]));
        }
        let (muted, fg) = (values["theme"]["muted"].clone(), values["theme"]["foreground"].clone());
        assert_ne!(muted, fg);
        let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
        let (window, session) = load_todo(cx, &staged, todo_root(&staged), values, &host);
        // The panel opens on the first open task; two down reach the Completed header.
        assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"task", "i":0}));
        todo_step(cx, &host, "key down");
        todo_step(cx, &host, "key down");
        assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"head"}));
        // Show the completed task, unfold Open task's steps, then select Done task.
        for command in ["key enter", "key up", "key up", "key right", "key down", "key down", "key down", "key down", "key down", "key down"] {
            todo_step(cx, &host, command);
        }
        assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"task", "i":1}));
        assert!(host.borrow().writes.is_empty(), "looking writes nothing");
        let tree = todo_describe(cx, window, session);
        let lines: Vec<&str> = tree.lines().collect();
        for (title, done) in [("Open task", false), ("Done step", true), ("Open step", false), ("Done task", true), ("Plain", false)] {
            let at = lines.iter().position(|l| l.trim() == format!("text {title:?}")).unwrap_or_else(|| panic!("no {title}: {tree}"));
            let color = format!(".text_color[Str({})]", if done { &muted } else { &fg });
            assert!(lines[at - 1].contains(&color), "{title} is {}: {}", if done { "dimmed" } else { "not dimmed" }, lines[at - 1]);
            let struck = lines.get(at + 1).is_some_and(|l| l.contains(".absolute") && l.contains(".inset[Number(0.0)]"));
            assert_eq!(struck, done, "{title} struck through: {:?}", lines.get(at + 1));
            assert_eq!(lines[at - 1].contains(hand), loaded, "{title}: {}", lines[at - 1]);
        }
        assert_eq!(todo_element(&tree, "todo-add").iter().any(|l| l.contains(hand)), loaded, "the add box");
        if !loaded {
            assert!(!tree.contains("Patrick Hand"), "no font asked for that is not there: {tree}");
        }
        for id in ["todo-switch", "todo-add", "todo-row-0.", "todo-tick-0.", "todo-fold-0.", "todo-row-0.0", "todo-tick-0.1", "todo-addstep-0", "todo-row-2.", "todo-done", "todo-row-1.", "todo-tick-1.", "todo-del-1."] {
            assert!(tree.contains(&format!(":id[Str({id:?})]")), "missing {id}: {tree}");
        }
        assert!(tree.contains("text \"Add step\"") && tree.contains("text \"1/2\"") && tree.contains("2 open") && tree.contains("1 of 3 done"), "{tree}");
        assert!(tree.contains(".w[Str(\"33%\")]"), "a third of the bar: {tree}");
        assert_eq!(todo_celebrations(&host), 0);
    }
}

// AC5: the progress header from no tasks to all done, with the Completed count and empty states.
#[gpui::test]
fn todo_progress_header_and_completed_count_from_no_tasks_to_all_done(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // (file, open, progress, bar, completed count, the note under the list)
    let cases = [
        ("# Tasks\n", "0 open", None, None, None, Some(("square-pen", "No tasks yet. Add one above."))),
        ("# Tasks\n- [ ] a\n  - [x] a1\n- [ ] b\n", "2 open", Some("0 of 2 done"), Some("0%"), None, None),
        ("# Tasks\n- [x] a\n- [ ] b\n- [ ] c\n", "2 open", Some("1 of 3 done"), Some("33%"), Some("1"), None),
        ("# Tasks\n- [x] a\n  - [x] a1\n- [x] b\n", "0 open", Some("2 of 2 done"), Some("100%"), Some("2"), Some(("circle-check", "All done for today"))),
    ];
    for (file, open, progress, bar, count, note) in cases {
        let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, file)], &[]);
        let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
        let tree = todo_describe(cx, window, session);
        assert!(tree.contains(&format!("text {open:?}")), "{file:?}: {tree}");
        match progress {
            Some(progress) => assert!(tree.contains(&format!("text {progress:?}")), "{file:?}: {tree}"),
            None => assert!(!tree.contains(" done\"") && !tree.contains(".w[Str("), "no progress for an empty list: {tree}"),
        }
        if let Some(bar) = bar {
            assert!(tree.contains(&format!(".w[Str({bar:?})]")), "{file:?}: {tree}");
        }
        match count {
            Some(count) => {
                let head = todo_element(&tree, "todo-done");
                assert!(head.iter().any(|l| l.trim() == format!("text {count:?}")), "{file:?}: {head:#?}");
            }
            None => assert!(!tree.contains("todo-done"), "no Completed header without done tasks: {tree}"),
        }
        for (icon, text) in [("square-pen", "No tasks yet. Add one above."), ("circle-check", "All done for today")] {
            let shown = note == Some((icon, text));
            assert_eq!(tree.contains(text), shown, "{file:?}: {tree}");
            assert_eq!(tree.contains(&format!("mods/workspace-chrome/{icon}.svg")), shown, "{file:?}: {tree}");
        }
        assert!(host.borrow().writes.is_empty() && todo_celebrations(&host) == 0, "opening writes and celebrates nothing");
    }
}

// AC2: a delete posts an Undo notice; undo puts the task (with its steps) or the step back once.
// UPD-D1 AC3: the notice shows 6 s with an Undo button (todo.undo) and an OK button that only closes it.
#[gpui::test]
fn todo_delete_posts_an_undo_notice_and_undo_restores_it_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] a\n- [ ] b\n  - [ ] b1\n  > b's note\n- [ ] c\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    todo_step(cx, &host, "delete 1");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] a\n- [ ] c\n");
    assert_eq!(
        todo_effects(&host, "notify"),
        [json!([{"title":"Task deleted", "body":"b", "timeout":6000, "actions":[{"label":"Undo", "name":"todo.undo"}, {"label":"OK"}]}])]
    );
    todo_step(cx, &host, "undo");
    assert_eq!(host.borrow().files[TODO_TASKS], start, "the task comes back where it was, steps and note included");
    let count = host.borrow().writes.len();
    todo_step(cx, &host, "undo");
    assert_eq!(host.borrow().writes.len(), count, "a second undo does nothing");

    todo_step(cx, &host, "delete 1.0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] a\n- [ ] b\n- [ ] c\n");
    assert_eq!(todo_effects(&host, "notify")[1][0]["title"], json!("Step deleted"));
    todo_step(cx, &host, "undo");
    assert_eq!(host.borrow().files[TODO_TASKS], start);
    todo_describe(cx, window, session);
}

// UPD-D1 AC3: the notice's 6 s is only how long it shows: once it has gone (OK pressed or timed out) the task stays
// deleted and nothing runs, and todo.undo still restores it. Undo has no clock: it holds the latest delete only.
#[gpui::test]
fn todo_undo_after_the_notice_has_gone_still_restores_only_the_latest_delete(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] a\n  - [ ] a1\n- [ ] b\n- [ ] c\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    todo_step(cx, &host, "delete 0");
    let deleted = "# Tasks\n- [ ] b\n- [ ] c\n";
    assert_eq!(host.borrow().files[TODO_TASKS], deleted);
    let writes = host.borrow().writes.len();
    cx.executor().advance_clock(std::time::Duration::from_millis(6001));
    cx.run_until_parked();
    assert_eq!(host.borrow().files[TODO_TASKS], deleted, "the task stays deleted after the notice's 6 s");
    assert_eq!(host.borrow().writes.len(), writes, "nothing is written when the notice goes");
    assert!(todo_effects(&host, "run").is_empty(), "nothing runs when the notice goes: {:?}", host.borrow().effects);
    todo_step(cx, &host, "undo");
    assert_eq!(host.borrow().files[TODO_TASKS], start, "undo after the notice has gone restores the task with its step");

    // Two deletes (a, then b): undo brings back b only, and a second undo does nothing.
    todo_step(cx, &host, "delete 0");
    todo_step(cx, &host, "delete 0");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] c\n");
    todo_step(cx, &host, "undo");
    assert_eq!(host.borrow().files[TODO_TASKS], deleted, "the latest delete comes back");
    let writes = host.borrow().writes.len();
    todo_step(cx, &host, "undo");
    assert_eq!(host.borrow().writes.len(), writes, "the earlier delete is not undone");
    assert_eq!(host.borrow().files[TODO_TASKS], deleted);
    todo_describe(cx, window, session);
}

// UPD-D1 AC1/AC2: the toast draws one button per `actions` entry with a label, in order (entries without a label, null
// or not objects are skipped); an empty list, a list that is not an array, an old single-action notice and a bare one
// draw none.
#[gpui::test]
fn toast_draws_one_button_per_labelled_action_and_none_for_old_or_bare_notices(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let cases = [
        (json!({"title":"Task deleted", "body":"b", "timeout":6000, "actions":[{"label":"Undo", "name":"todo.undo"}, {"label":"OK"}]}), vec!["Undo", "OK"]),
        (
            json!({"title":"t", "actions":[{"name":"app.help"}, null, 7, {"label":""}, {"label":"Later"}, {"label":"Go", "name":"agent.focus", "args":{"terminal":"t1"}}]}),
            vec!["Later", "Go"],
        ),
        (json!({"title":"t", "actions":[]}), vec![]),
        (json!({"title":"t", "actions":{"label":"Undo", "name":"todo.undo"}}), vec![]),
        (json!({"title":"t", "actions":null}), vec![]),
        (json!({"title":"Done", "body":"Build complete", "action":{"name":"app.help"}}), vec![]),
        (json!({"title":"Done"}), vec![]),
        (json!({}), vec![]),
    ];
    for (notification, labels) in cases {
        let mut p = notification.clone();
        p["overlay"] = json!("o1");
        let tree = describe(cx, &staged, "mods/toast", true, p, updates("current", "current"), None).unwrap_or_else(|e| panic!("{notification}: {e:#}"));
        for (i, label) in labels.iter().enumerate() {
            let button = todo_element(&tree, &format!("toast-action-{i}"));
            assert!(button.iter().any(|l| l.trim() == format!("text {label:?}")), "{notification}: button {i} is {label}: {button:#?}");
        }
        let extra = format!(":id[Str({:?})]", format!("toast-action-{}", labels.len()));
        assert!(!tree.contains(&extra), "{notification}: {} buttons only: {tree}", labels.len());
    }
}

// UPD-D1 AC1/AC2/AC3 with real clicks across the middle of a mounted toast, right to left, each click on a fresh frame:
// what each click ran, with repeats of the same outcome merged. A button runs its own command (with its args) or none
// and closes the toast, never the whole-toast action; a click on the body (padding, gaps, text) runs that action and
// closes it, as before `actions` existed.
#[gpui::test]
fn toast_buttons_run_only_their_own_command_and_the_body_still_runs_the_toast_action(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let close = json!(["closeOverlay", ["o1"]]);
    let body = json!([["run", ["app.help", {}]], close]);
    let only_close = json!([close]);
    let cases = [
        // The to-do delete notice, plus a whole-toast action: OK only closes, Undo runs todo.undo.
        (
            json!({"title":"Task deleted", "body":"b", "timeout":6000, "action":{"name":"app.help"}, "actions":[{"label":"Undo", "name":"todo.undo"}, {"label":"OK"}]}),
            vec![body.clone(), only_close.clone(), body.clone(), json!([["run", ["todo.undo", {}]], close]), body.clone()],
        ),
        // Args reach the command; an entry without a label is no button (its command would show in a click).
        (
            json!({"title":"t", "action":{"name":"app.help"}, "actions":[{"label":"Go", "name":"agent.focus", "args":{"terminal":"t1"}}, {"name":"todo.undo"}, {"label":"Later"}]}),
            vec![body.clone(), only_close.clone(), body.clone(), json!([["run", ["agent.focus", {"terminal":"t1"}]], close]), body.clone()],
        ),
        // An old single-action toast, and one with neither: the whole toast is one target.
        (json!({"title":"Done", "action":{"name":"agent.focus", "args":{"terminal":"t2"}}}), vec![json!([["run", ["agent.focus", {"terminal":"t2"}]], close])]),
        (json!({"title":"Done"}), vec![only_close.clone()]),
        // No buttons for an empty list or one that is not an array.
        (json!({"title":"t", "action":{"name":"app.help"}, "actions":[]}), vec![body.clone()]),
        (json!({"title":"t", "actions":{"label":"Undo", "name":"todo.undo"}}), vec![only_close.clone()]),
    ];
    for (notification, want) in cases {
        let host = todo_host(&[], &[]);
        let mut values = todo_values();
        let mut p = notification.clone();
        p["overlay"] = json!("o1");
        values.insert("props".into(), p);
        gpui_shell::policy::set_default(todo_policy(&staged, values, &host));
        let runtime = ShellRuntime::new_isolated().unwrap();
        let root = staged.0.join("mods/toast");
        let window = cx.add_window(|window, cx| FilesMounted(runtime.try_load(&root, window, cx).unwrap()));
        let mut visual = gpui::VisualTestContext::from_window(*window, cx);
        visual.run_until_parked();
        visual.update(|window, _| window.activate_window());
        let size = visual.update(|window, _| window.viewport_size());
        let y = size.height * 0.5;
        let mut seen: Vec<Value> = Vec::new();
        for from_right in (2..(f32::from(size.width) * 0.5) as i32).step_by(3) {
            host.borrow_mut().effects.clear();
            visual.update(|window, cx| window.draw(cx).clear(cx));
            visual.simulate_click(gpui::point(size.width - gpui::px(from_right as f32), y), gpui::Modifiers::none());
            visual.run_until_parked();
            let ran = json!(host.borrow().effects.iter().map(|(n, a)| json!([n, a])).collect::<Vec<_>>());
            if seen.last() != Some(&ran) {
                seen.push(ran);
            }
        }
        assert_eq!(seen, want, "{notification}");
    }
}

// AC2 keys, through the panel's key handler: arrows, Tab/Shift+Tab, Alt+Up, Space, Delete, Enter.
#[gpui::test]
fn todo_keys_move_indent_reorder_tick_delete_and_edit(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] one\n- [ ] two\n- [ ] three\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"task", "i":0}));
    todo_step(cx, &host, "key down");
    todo_step(cx, &host, "key tab");
    assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"step", "i":0, "j":0}), "the new step stays selected");
    todo_step(cx, &host, "key shift-tab");
    assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"task", "i":1}));
    todo_step(cx, &host, "key alt-up");
    assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"task", "i":0}), "the moved task stays selected");
    todo_step(cx, &host, "key space");
    // The ticked task leaves the open ones; down twice passes one's empty "Add step" row.
    for command in ["key down", "key down", "key delete"] {
        todo_step(cx, &host, command);
    }
    assert_eq!(
        todo_written(&host),
        [
            "# Tasks\n- [ ] one\n  - [ ] two\n- [ ] three\n",
            "# Tasks\n- [ ] one\n- [ ] two\n- [ ] three\n",
            "# Tasks\n- [ ] two\n- [ ] one\n- [ ] three\n",
            "# Tasks\n- [x] two\n- [ ] one\n- [ ] three\n",
            "# Tasks\n- [x] two\n- [ ] one\n",
        ]
    );
    assert_eq!(todo_effects(&host, "notify")[0][0]["body"], json!("three"));
    todo_step(cx, &host, "key up");
    todo_step(cx, &host, "key up");
    todo_step(cx, &host, "key enter");
    let state = todo_state(cx, &host);
    assert_eq!((state["sel"].clone(), state["edit"].clone()), (json!({"k":"task", "i":1}), json!("one")), "{state}");
    todo_describe(cx, window, session);
}

// Tab under a task that already has steps: the moved task is the one selected, so Space ticks it.
#[gpui::test]
fn todo_tab_under_a_task_with_steps_keeps_the_moved_task_selected(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] one\n  - [ ] a\n- [ ] two\n")], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), todo_values(), &host);
    for command in ["key down", "key tab", "key space"] {
        todo_step(cx, &host, command);
    }
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] one\n  - [ ] a\n  - [x] two\n");
    todo_describe(cx, window, session);
}

// Real key presses reach the panel once it has the keyboard (todo.focus), and N types a new task.
#[gpui::test]
fn todo_key_presses_tick_and_add_tasks_in_a_mounted_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] one\n- [ ] two\n")], &[]);
    let root = todo_root(&staged);
    gpui_shell::policy::set_default(todo_policy(&staged, todo_values(), &host));
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| FilesMounted(runtime.try_load(&root, window, cx).unwrap()));
    let _root = window.update(cx, |mounted, _, _| mounted.0.clone()).unwrap();
    let mut visual = gpui::VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    host.borrow_mut().commands.push_back("focus".into());
    files_wait(&mut visual, 50);
    visual.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx)
    });
    files_keys(&mut visual, "down space");
    files_wait(&mut visual, 50);
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] one\n- [x] two\n");
    files_keys(&mut visual, "n");
    visual.simulate_input("Milk");
    files_keys(&mut visual, "enter");
    files_wait(&mut visual, 50);
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] Milk\n- [ ] one\n- [x] two\n");
    // The box stays ready for the next one.
    visual.simulate_input("Bread");
    files_keys(&mut visual, "enter");
    files_wait(&mut visual, 50);
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] Bread\n- [ ] Milk\n- [ ] one\n- [x] two\n");
}

const TODO_WORK: &str = "/fixture/app/todo/work.md";
const TODO_TWO_LISTS: &str = "- [Tasks](tasks.md)\n- [Work](work.md)\n";
const TODO_WORK_TEXT: &str = "# Work\n- [ ] ship\n- [ ] test\n- [x] plan\n";

// The to-do panel (TODO_SCENARIO) mounted with real input and holding the keyboard, its first load done. Keys,
// typing and clicks reach the panel's own handlers, whose cx the runtime retires when the call ends.
fn mount_todo(
    cx: &mut TestAppContext,
    staged: &Staged,
    host: &Rc<RefCell<TodoHost>>,
) -> (gpui::VisualTestContext, Rc<ShellRuntime>, gpui::Entity<gpui_shell::ShellRoot>) {
    let root = todo_root(staged);
    gpui_shell::policy::set_default(todo_policy(staged, todo_values(), host));
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| FilesMounted(runtime.try_load(&root, window, cx).unwrap()));
    let shell = window.update(cx, |mounted, _, _| mounted.0.clone()).unwrap();
    let mut visual = gpui::VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    host.borrow_mut().commands.push_back("focus".into());
    files_wait(&mut visual, 50);
    visual.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx)
    });
    (visual, runtime, shell)
}

fn todo_mounted_state(visual: &mut gpui::VisualTestContext, host: &Rc<RefCell<TodoHost>>) -> Value {
    host.borrow_mut().commands.push_back("state".into());
    files_wait(visual, 50);
    serde_json::from_str(host.borrow().notes.last().expect("the scenario reports its state")).unwrap()
}

// The panel's elements carry no test selectors, so this clicks down a column 20 px in from its right edge (where the
// confirm and new-index bars keep their right-hand button), from just under the 46 px header, until `landed` says a
// click did something. Nothing else in that column takes a click above those bars. Each click meets a fresh frame.
fn todo_click_right_column(visual: &mut gpui::VisualTestContext, landed: impl Fn() -> bool) -> gpui::Point<gpui::Pixels> {
    let x = visual.update(|window, _| window.viewport_size().width) - gpui::px(20.);
    for y in (48..400).step_by(2) {
        let at = gpui::point(x, gpui::px(y as f32));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.simulate_click(at, gpui::Modifiers::none());
        if landed() {
            return at;
        }
    }
    panic!("no click in the panel's right-hand column landed");
}

// After deleting the open list (index entry and file, once), the next list is open, editable and without an error.
fn assert_tasks_list_deleted_once(visual: &mut gpui::VisualTestContext, host: &Rc<RefCell<TodoHost>>) {
    files_wait(visual, 100);
    {
        let h = host.borrow();
        assert_eq!(h.removes, [TODO_TASKS], "the list file is removed once");
        assert!(!h.files.contains_key(TODO_TASKS), "{:?}", h.files);
        assert_eq!(h.files[TODO_LISTS], "- [Work](work.md)\n");
        assert_eq!(h.writes.iter().filter(|(p, _, _)| p == TODO_LISTS).count(), 1, "one edit of lists.md: {:?}", h.writes);
        assert_eq!(h.files[TODO_WORK], TODO_WORK_TEXT, "the next list is untouched");
    }
    let state = todo_mounted_state(visual, host);
    assert_eq!(state["error"], Value::Null, "{state}");
    assert_eq!(
        (state["cur"].clone(), state["text"].clone(), state["readonly"].clone(), state["ready"].clone(), state["confirming"].clone()),
        (json!("work"), json!(TODO_WORK_TEXT), json!(false), json!(true), json!(false)),
        "{state}"
    );
}

// Delete list from the list menu with real keys: Enter confirms. A second Enter, pressed before the delete has
// finished, deletes nothing more.
#[gpui::test]
fn todo_delete_list_confirmed_with_enter_opens_the_next_list_editable(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, "# Tasks\n- [ ] a\n- [ ] b\n"), (TODO_WORK, TODO_WORK_TEXT)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    // Tasks, Work, New list, Rename list, Delete list.
    files_keys(&mut visual, "ctrl-l down down down down enter");
    assert_eq!(todo_mounted_state(&mut visual, &host)["confirming"], json!(true), "Delete list asks first");
    assert!(host.borrow().removes.is_empty() && host.borrow().files.contains_key(TODO_TASKS), "nothing is deleted before the answer");
    files_keys(&mut visual, "enter enter");
    assert_tasks_list_deleted_once(&mut visual, &host);
}

// The same through the confirm bar's Delete button; a second click on the same spot deletes nothing more.
#[gpui::test]
fn todo_delete_list_confirmed_with_the_delete_button_opens_the_next_list_editable(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, "# Tasks\n- [ ] a\n- [ ] b\n"), (TODO_WORK, TODO_WORK_TEXT)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    files_keys(&mut visual, "ctrl-l down down down down enter");
    assert_eq!(todo_mounted_state(&mut visual, &host)["confirming"], json!(true));
    let at = todo_click_right_column(&mut visual, || !host.borrow().removes.is_empty());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_click(at, gpui::Modifiers::none());
    assert_tasks_list_deleted_once(&mut visual, &host);
}

// Switching lists from the menu with real keys opens the other list editable, with no error, and writes nothing.
#[gpui::test]
fn todo_switching_lists_with_keys_opens_the_other_list_editable(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, "# Tasks\n- [ ] a\n- [ ] b\n"), (TODO_WORK, TODO_WORK_TEXT)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    files_keys(&mut visual, "ctrl-l down enter");
    files_wait(&mut visual, 100);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["error"], Value::Null, "{state}");
    assert_eq!(
        (state["cur"].clone(), state["text"].clone(), state["readonly"].clone(), state["ready"].clone()),
        (json!("work"), json!(TODO_WORK_TEXT), json!(false), json!(true)),
        "{state}"
    );
    assert!(host.borrow().writes.is_empty() && host.borrow().removes.is_empty(), "switching writes nothing");
    // Still live: Space ticks Work's first task and saves it.
    files_keys(&mut visual, "space");
    files_wait(&mut visual, 50);
    assert_eq!(host.borrow().files[TODO_WORK], "# Work\n- [x] ship\n- [ ] test\n- [x] plan\n");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] a\n- [ ] b\n");
}

// New list through the name box: an empty name does nothing; a name already taken gets the next free file, which is
// created (never over an existing one), added to lists.md and opened.
#[gpui::test]
fn todo_new_list_from_the_name_box_creates_and_opens_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // An empty open list: the panel's selection is the (absent) Completed row, so nothing else answers Enter.
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, "# Tasks\n"), (TODO_WORK, TODO_WORK_TEXT)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    files_keys(&mut visual, "ctrl-l down down enter");
    assert_eq!(todo_mounted_state(&mut visual, &host)["naming"], json!(true));
    files_keys(&mut visual, "enter");
    files_wait(&mut visual, 50);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["naming"].clone(), state["error"].clone(), state["cur"].clone()), (json!(false), Value::Null, json!("tasks")), "{state}");
    assert!(host.borrow().writes.is_empty(), "an empty name creates nothing: {:?}", host.borrow().writes);

    // key() drops an Enter within 150 ms (wall clock, Date.now) of a name-box submit: the submit's own Enter also
    // reaches the panel. A person pauses longer than that before the next menu pick; the fake test clock doesn't.
    std::thread::sleep(std::time::Duration::from_millis(200));
    files_keys(&mut visual, "ctrl-l down down enter");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["naming"].clone(), state["menu"].clone()), (json!(true), json!(false)), "New list opens the name box again: {state}");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input("Work");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["nameValue"], json!("Work"), "typing reaches the name box: {state}");
    files_keys(&mut visual, "enter");
    files_wait(&mut visual, 100);
    let new = "/fixture/app/todo/work-2.md";
    {
        let h = host.borrow();
        assert_eq!(h.files[TODO_LISTS], "- [Tasks](tasks.md)\n- [Work](work.md)\n- [Work](work-2.md)\n");
        assert_eq!(h.files[new], "# Work\n");
        assert!(h.writes.iter().any(|w| w == &(new.to_string(), "# Work\n".to_string(), Value::Null)), "created, never over a file: {:?}", h.writes);
        assert_eq!(h.files[TODO_WORK], TODO_WORK_TEXT, "the list with the same name is kept");
    }
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["error"], Value::Null, "{state}");
    assert_eq!(
        (state["cur"].clone(), state["text"].clone(), state["readonly"].clone(), state["ready"].clone()),
        (json!("work-2"), json!("# Work\n"), json!(false), json!(true)),
        "{state}"
    );
}

// Rename through the name box renames lists.md's entry and the list's heading, and leaves the panel saving: the next
// tick is written too.
#[gpui::test]
fn todo_rename_list_from_the_name_box_renames_it_and_keeps_saving(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, "# Tasks\n- [ ] a\n- [x] b\n"), (TODO_WORK, TODO_WORK_TEXT)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    // Select the Completed row first, so the Enter that ends the name box opens no task.
    files_keys(&mut visual, "down");
    assert_eq!(todo_mounted_state(&mut visual, &host)["sel"], json!({"k":"head"}));
    files_keys(&mut visual, "ctrl-l down down down enter");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    // The old name is selected, so typing replaces it.
    visual.simulate_input("Chores");
    files_keys(&mut visual, "enter");
    files_wait(&mut visual, 100);
    assert_eq!(host.borrow().files[TODO_LISTS], "- [Chores](tasks.md)\n- [Work](work.md)\n");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Chores\n- [ ] a\n- [x] b\n");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["error"].clone(), state["flushing"].clone(), state["pending"].clone(), state["readonly"].clone()),
        (Value::Null, json!(false), json!(0), json!(false)),
        "{state}"
    );
    files_keys(&mut visual, "up space");
    files_wait(&mut visual, 100);
    assert_eq!(host.borrow().files[TODO_TASKS], "# Chores\n- [x] a\n- [x] b\n", "a tick after the rename is saved");
    assert_eq!(todo_mounted_state(&mut visual, &host)["pending"], json!(0));
}

// Renaming a list with front matter renames the heading under it; the front matter stays on top, and the real key
// press that finishes the list opens the pop-up once.
#[gpui::test]
fn todo_rename_keeps_front_matter_above_the_renamed_heading(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The front matter holds a `# ` comment: it is never taken for the heading, so the rename leaves it alone.
    let start = "---\n# note\ntitle: x\n---\n# Tasks\n- [ ] a\n- [x] b\n";
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, start), (TODO_WORK, TODO_WORK_TEXT)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    files_keys(&mut visual, "down");
    assert_eq!(todo_mounted_state(&mut visual, &host)["sel"], json!({"k":"head"}));
    files_keys(&mut visual, "ctrl-l down down down enter");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input("Chores");
    files_keys(&mut visual, "enter");
    files_wait(&mut visual, 100);
    assert_eq!(host.borrow().files[TODO_TASKS], "---\n# note\ntitle: x\n---\n# Chores\n- [ ] a\n- [x] b\n");
    assert_eq!(host.borrow().files[TODO_LISTS], "- [Chores](tasks.md)\n- [Work](work.md)\n");
    assert_eq!(todo_celebrations(&host), 0);
    files_keys(&mut visual, "up space");
    files_wait(&mut visual, 100);
    assert_eq!(host.borrow().files[TODO_TASKS], "---\n# note\ntitle: x\n---\n# Chores\n- [x] a\n- [x] b\n");
    assert_eq!(
        todo_effects(&host, "openOverlay"),
        [json!([{"mod":"todo", "kind":"dialog", "width":400, "props":{"celebrate":"Chores"}}])]
    );
}

// A save flag left set with nothing writing for over 10 s is reset by the next tick, and that tick is saved (and,
// finishing the list, celebrated once).
#[gpui::test]
fn todo_a_stuck_save_is_reset_by_the_next_tick_and_the_tick_is_saved(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] one\n- [x] two\n")], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    host.borrow_mut().commands.push_back("stuck 11000".into());
    files_wait(&mut visual, 50);
    assert_eq!(todo_mounted_state(&mut visual, &host)["flushing"], json!(true), "the flag is set");
    files_keys(&mut visual, "space");
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), ["# Tasks\n- [x] one\n- [x] two\n"], "saved once");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["error"].clone(), state["flushing"].clone(), state["pending"].clone()),
        (Value::Null, json!(false), json!(0)),
        "{state}"
    );
    assert_eq!(todo_celebrations(&host), 1);
}

// A write that never ended (the loop was cut off after it started writing) is reset after 60 s: the next tick is saved
// once, and the panel saves normally afterwards.
#[gpui::test]
fn todo_a_save_stuck_writing_for_over_60_s_is_reset_by_the_next_tick(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] one\n- [ ] two\n")], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    host.borrow_mut().commands.push_back("stuck 61000 writing".into());
    files_wait(&mut visual, 50);
    files_keys(&mut visual, "space");
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), ["# Tasks\n- [x] one\n- [ ] two\n"], "saved once");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["error"].clone(), state["flushing"].clone(), state["pending"].clone()),
        (Value::Null, json!(false), json!(0)),
        "{state}"
    );
    // "one" moved to Completed, so the selection is now on "two": the next Space ticks it and is saved too.
    files_keys(&mut visual, "space");
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), ["# Tasks\n- [x] one\n- [ ] two\n", "# Tasks\n- [x] one\n- [x] two\n"], "and keeps saving");
}

// Under 10 s, or while a write has been in progress for under 60 s, the flag is never reset and the change waits; past
// 10 s with nothing writing, the next look at the disk resets it and saves the waiting change.
#[gpui::test]
fn todo_a_save_flag_is_not_reset_under_10_s_or_while_writing_and_a_reload_heals_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] one\n- [ ] two\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let waiting = |visual: &mut gpui::VisualTestContext, why: &str| {
        let state = todo_mounted_state(visual, &host);
        assert_eq!((state["flushing"].clone(), state["pending"].clone()), (json!(true), json!(1)), "{why}: {state}");
        assert!(host.borrow().writes.is_empty() && host.borrow().files[TODO_TASKS] == start, "{why}: nothing is written");
    };
    host.borrow_mut().commands.push_back("stuck 9000".into());
    files_wait(&mut visual, 50);
    files_keys(&mut visual, "space");
    files_wait(&mut visual, 50);
    waiting(&mut visual, "a tick under 10 s");
    host.borrow_mut().commands.extend(["stuck 9000", "reload"].map(String::from));
    files_wait(&mut visual, 50);
    waiting(&mut visual, "a reload under 10 s");
    host.borrow_mut().commands.extend(["stuck 59000 writing", "reload"].map(String::from));
    files_wait(&mut visual, 50);
    waiting(&mut visual, "a write in progress for 59 s");
    host.borrow_mut().commands.extend(["stuck 11000", "reload"].map(String::from));
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), ["# Tasks\n- [x] one\n- [ ] two\n"], "the waiting tick is saved once");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["error"].clone(), state["flushing"].clone(), state["pending"].clone()),
        (Value::Null, json!(false), json!(0)),
        "{state}"
    );
}

// Switching lists while a stuck flag holds a waiting change resets it, saves the change to its own list, and opens the
// other list editable.
#[gpui::test]
fn todo_switching_lists_heals_a_stuck_save_and_saves_to_the_list_it_was_made_in(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, "# Tasks\n- [ ] a\n- [ ] b\n"), (TODO_WORK, TODO_WORK_TEXT)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    host.borrow_mut().commands.push_back("stuck 0".into());
    files_wait(&mut visual, 50);
    files_keys(&mut visual, "space");
    files_wait(&mut visual, 50);
    assert!(host.borrow().writes.is_empty(), "the tick waits behind the flag");
    host.borrow_mut().commands.push_back("stuck 11000".into());
    files_wait(&mut visual, 50);
    files_keys(&mut visual, "ctrl-l down enter");
    files_wait(&mut visual, 200);
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] a\n- [ ] b\n");
    assert_eq!(host.borrow().files[TODO_WORK], TODO_WORK_TEXT, "nothing lands in the other list");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["cur"].clone(), state["text"].clone(), state["readonly"].clone(), state["error"].clone(), state["flushing"].clone()),
        (json!("work"), json!(TODO_WORK_TEXT), json!(false), Value::Null, json!(false)),
        "{state}"
    );
}

// TD-WRAP AC1/AC4: a wide row wraps its full title (no truncate, the title takes the rest of the row, no spacer, the
// row top-aligned with 8 px above and below) and a wide done item has no strike line but stays dimmed; collapsed rows
// keep today's look, strike line included. A step with its task's title stays collapsed when only the task is wide,
// and an empty title widens like any other. Widening writes nothing.
#[gpui::test]
fn todo_wide_rows_wrap_their_title_without_a_strike_and_collapsed_rows_keep_todays_look(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] Same\n  - [ ] Same\n  - [x] Done step\n- [x] Done task\n- [ ] \n- [x] Old\n";
    let values = todo_values();
    let (muted, fg) = (values["theme"]["muted"].clone(), values["theme"]["foreground"].clone());
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (window, session) = load_todo(cx, &staged, todo_root(&staged), values, &host);
    assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"task", "i":0}));
    // Unfold Same's steps, walk past them, Add step and the empty task to Completed, and show the done tasks.
    for command in ["key right", "key down", "key down", "key down", "key down", "key down"] {
        todo_step(cx, &host, command);
    }
    assert_eq!(todo_state(cx, &host)["sel"], json!({"k":"head"}));
    todo_step(cx, &host, "key enter");
    for command in ["wide 0", "wide 0.1", "wide 1", "wide 2"] {
        todo_step(cx, &host, command);
    }
    assert_eq!(todo_state(cx, &host)["wide"], json!(["t:Same", "s:Done step", "t:Done task", "t:"]));
    assert!(host.borrow().writes.is_empty(), "widening writes nothing");
    let tree = todo_describe(cx, window, session);
    let depth = |l: &str| l.len() - l.trim_start().len();
    // (row, title, wide, done)
    let rows = [
        ("todo-row-0.", "Same", true, false),
        ("todo-row-0.0", "Same", false, false),
        ("todo-row-0.1", "Done step", true, true),
        ("todo-row-1.", "Done task", true, true),
        ("todo-row-2.", "", true, false),
        ("todo-row-3.", "Old", false, true),
    ];
    for (id, title, wide, done) in rows {
        let row = todo_element(&tree, id);
        assert_eq!(row[0].contains(".items_start") && row[0].contains(".py[Number(8.0)]"), wide, "{id} top-aligned: {}", row[0]);
        let spacer = row.iter().any(|l| depth(l) == depth(&row[0]) + 2 && l.split_whitespace().eq(["div", ".flex_1"]));
        assert_eq!(spacer, !wide, "{id} spacer: {row:#?}");
        if title.is_empty() {
            continue;
        }
        let at = row.iter().position(|l| l.trim() == format!("text {title:?}")).unwrap_or_else(|| panic!("no {title} in {id}: {row:#?}"));
        assert_eq!(row[at - 1].contains(".truncate"), !wide, "{id} truncated: {}", row[at - 1]);
        assert_eq!(row[at - 1].contains(".flex_1"), wide, "{id} title takes the rest of the row: {}", row[at - 1]);
        let color = format!(".text_color[Str({})]", if done { &muted } else { &fg });
        assert!(row[at - 1].contains(&color), "{id} dimmed only when done: {}", row[at - 1]);
        let struck = row.get(at + 1).is_some_and(|l| l.contains(".absolute") && l.contains(".inset[Number(0.0)]"));
        assert_eq!(struck, done && !wide, "{id} struck through: {:?}", row.get(at + 1));
    }
}

// Presses the left button at `at` on a fresh frame; a `click_count` of 2 is the second press of a double click.
fn todo_press(visual: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>, click_count: usize) {
    let (modifiers, button) = (gpui::Modifiers::none(), gpui::MouseButton::Left);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_event(gpui::MouseDownEvent { position: at, modifiers, button, click_count, first_mouse: false });
    visual.simulate_event(gpui::MouseUpEvent { position: at, modifiers, button, click_count });
}

fn todo_wide(visual: &mut gpui::VisualTestContext, host: &Rc<RefCell<TodoHost>>) -> Value {
    todo_mounted_state(visual, host)["wide"].clone()
}

// Presses down the middle of the panel (clear of the tick circle on the left and a row's controls on the right) from
// `from` px until the full titles read `want`; returns that press, which is within 2 px of the row's top edge. Above
// the rows (header, progress, add box) nothing a press reaches toggles a title.
fn todo_press_down_the_middle(visual: &mut gpui::VisualTestContext, host: &Rc<RefCell<TodoHost>>, from: f32, want: Value) -> gpui::Point<gpui::Pixels> {
    let x = visual.update(|window, _| window.viewport_size().width) * 0.5;
    for y in (from as i32..800).step_by(2) {
        let at = gpui::point(x, gpui::px(y as f32));
        todo_press(visual, at, 1);
        if todo_wide(visual, host) == want {
            return at;
        }
    }
    panic!("no press down the middle of the panel from {from} px made the full titles {want}");
}

// TD-WRAP AC1/AC2/AC5 through the row's own handler: one click widens a task's full title, a second collapses it, a
// third widens it again; an empty title toggles like any other. A double click on the wide row edits the title and
// leaves it wide. Nothing is written.
#[gpui::test]
fn todo_a_click_toggles_a_tasks_full_title_and_a_double_click_on_a_wide_row_edits_it_still_wide(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] Same\n- [ ] \n")], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let found = todo_press_down_the_middle(&mut visual, &host, 48., json!(["t:Same"]));
    // Well inside the row (44 px collapsed), so every press below meets it however tall it is.
    let task = gpui::point(found.x, found.y + gpui::px(10.));
    todo_press(&mut visual, task, 1);
    assert_eq!(todo_wide(&mut visual, &host), json!([]), "a second click collapses it");
    todo_press(&mut visual, task, 1);
    assert_eq!(todo_wide(&mut visual, &host), json!(["t:Same"]), "a third widens it again");
    let empty = todo_press_down_the_middle(&mut visual, &host, f32::from(found.y) + 46., json!(["t:Same", "t:"]));
    todo_press(&mut visual, gpui::point(empty.x, empty.y + gpui::px(10.)), 1);
    assert_eq!(todo_wide(&mut visual, &host), json!(["t:Same"]), "the empty title collapses again");
    // A double click on the wide row: its first press collapses it, its second widens it again and edits.
    todo_press(&mut visual, task, 1);
    todo_press(&mut visual, task, 2);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["wide"].clone(), state["edit"].clone(), state["sel"].clone()),
        (json!(["t:Same"]), json!("Same"), json!({"k":"task", "i":0})),
        "{state}"
    );
    assert!(host.borrow().writes.is_empty(), "toggling and starting an edit write nothing: {:?}", host.borrow().writes);
}

// TD-WRAP AC1/AC2/AC5: a step and its task with the same title are separate rows: a click on the step widens only the
// step, a second collapses only the step. A double click on the collapsed step edits it and leaves it collapsed.
#[gpui::test]
fn todo_a_step_with_its_tasks_title_toggles_on_its_own_and_a_double_click_edits_it_collapsed(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] Same\n  - [ ] Same\n- [ ] two\n")], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    files_keys(&mut visual, "right");
    files_wait(&mut visual, 50);
    assert_eq!(todo_mounted_state(&mut visual, &host)["open"], json!(["Same"]), "Same's steps are shown");
    let task = todo_press_down_the_middle(&mut visual, &host, 48., json!(["t:Same"]));
    let found = todo_press_down_the_middle(&mut visual, &host, f32::from(task.y) + 46., json!(["t:Same", "s:Same"]));
    let step = gpui::point(found.x, found.y + gpui::px(10.));
    todo_press(&mut visual, step, 1);
    assert_eq!(todo_wide(&mut visual, &host), json!(["t:Same"]), "the second click collapses only the step");
    todo_press(&mut visual, gpui::point(task.x, task.y + gpui::px(10.)), 1);
    assert_eq!(todo_wide(&mut visual, &host), json!([]));
    todo_press(&mut visual, step, 1);
    todo_press(&mut visual, step, 2);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["wide"].clone(), state["edit"].clone(), state["sel"].clone()),
        (json!([]), json!("Same"), json!({"k":"step", "i":0, "j":0})),
        "{state}"
    );
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);
}

// TD-WRAP AC3: presses on the fold chevron, the delete × and the tick circle act and never toggle the full title.
// Each control is found by pressing along the row's middle; a press that toggles the row itself is undone at once.
#[gpui::test]
fn todo_presses_on_the_fold_delete_and_tick_controls_never_toggle_the_full_title(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] one\n  - [ ] a\n- [ ] two\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let found = todo_press_down_the_middle(&mut visual, &host, 48., json!(["t:one"]));
    // The collapsed row's middle, where its controls sit; the press leaves "one" selected, so its × shows.
    let y = found.y + gpui::px(22.);
    todo_press(&mut visual, gpui::point(found.x, y), 1);
    assert_eq!(todo_wide(&mut visual, &host), json!([]));
    let width = f32::from(visual.update(|window, _| window.viewport_size().width));
    let (mut folds, mut deleted) = (0, false);
    for x in ((width - 100.) as i32..width as i32).step_by(2) {
        let at = gpui::point(gpui::px(x as f32), y);
        let open = todo_mounted_state(&mut visual, &host)["open"].clone();
        todo_press(&mut visual, at, 1);
        let state = todo_mounted_state(&mut visual, &host);
        if host.borrow().files[TODO_TASKS] != start {
            assert_eq!(state["wide"], json!([]), "the delete × at {x} toggled the title");
            deleted = true;
            break;
        }
        if state["open"] != open {
            assert_eq!(state["wide"], json!([]), "the fold chevron at {x} toggled the title");
            folds += 1;
        } else if state["wide"] != json!([]) {
            todo_press(&mut visual, at, 1);
            assert_eq!(todo_wide(&mut visual, &host), json!([]), "the row at {x} toggles back");
        }
    }
    assert!(folds > 0 && deleted, "the fold chevron ({folds} presses) and the delete × ({deleted}) were both pressed");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [ ] two\n");
    // "two" is the first row now; from the left edge the press reaches its tick circle.
    let mut ticked = false;
    for x in (0..100).step_by(2) {
        let at = gpui::point(gpui::px(x as f32), y);
        todo_press(&mut visual, at, 1);
        let wide = todo_wide(&mut visual, &host);
        if host.borrow().files[TODO_TASKS] != "# Tasks\n- [ ] two\n" {
            assert_eq!(wide, json!([]), "the tick circle at {x} toggled the title");
            ticked = true;
            break;
        }
        if wide != json!([]) {
            todo_press(&mut visual, at, 1);
            assert_eq!(todo_wide(&mut visual, &host), json!([]), "the row at {x} toggles back");
        }
    }
    assert!(ticked, "a press reached the tick circle");
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] two\n");
}

// TD-WRAP AC5: a wide title stays wide when its tick moves it under Completed and across a reload of an outside
// edit; switching lists clears it, even for a same-titled task in the other list, and switching back does not bring
// it back. Only the tick is written.
#[gpui::test]
fn todo_a_wide_title_survives_a_tick_and_a_reload_and_a_list_switch_clears_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let work = "# Work\n- [ ] same\n";
    let host = todo_host(&[(TODO_LISTS, TODO_TWO_LISTS), (TODO_TASKS, "# Tasks\n- [ ] same\n- [ ] other\n"), (TODO_WORK, work)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    todo_press_down_the_middle(&mut visual, &host, 48., json!(["t:same"]));
    files_keys(&mut visual, "space");
    files_wait(&mut visual, 50);
    assert_eq!(host.borrow().files[TODO_TASKS], "# Tasks\n- [x] same\n- [ ] other\n");
    assert_eq!(todo_wide(&mut visual, &host), json!(["t:same"]), "ticked and moved under Completed, still wide");
    let outside = "# Tasks\n- [x] same\n- [ ] other\n- [ ] new\n";
    host.borrow_mut().files.insert(TODO_TASKS.into(), outside.into());
    host.borrow_mut().commands.push_back("reload".into());
    files_wait(&mut visual, 50);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["text"].clone(), state["wide"].clone()), (json!(outside), json!(["t:same"])), "{state}");
    files_keys(&mut visual, "ctrl-l down enter");
    files_wait(&mut visual, 100);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["cur"].clone(), state["wide"].clone()), (json!("work"), json!([])), "{state}");
    files_keys(&mut visual, "ctrl-l up enter");
    files_wait(&mut visual, 100);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["cur"].clone(), state["text"].clone(), state["wide"].clone()), (json!("tasks"), json!(outside), json!([])), "{state}");
    assert_eq!(host.borrow().writes.len(), 1, "only the tick is written: {:?}", host.borrow().writes);
    assert_eq!(host.borrow().files[TODO_WORK], work);
}

// TD-WRAP AC1: in a narrow panel a wide title of 300 letters and no spaces wraps over several lines, so the row grows
// past where the next row began; collapsed, it is one line again and the same press meets the next row.
#[gpui::test]
fn todo_a_long_title_without_spaces_wraps_over_several_lines_when_wide(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "x".repeat(300);
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, &format!("# Tasks\n- [ ] {long}\n- [ ] next\n"))], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    visual.simulate_resize(gpui::size(gpui::px(320.), gpui::px(800.)));
    visual.run_until_parked();
    let found = todo_press_down_the_middle(&mut visual, &host, 48., json!([format!("t:{long}")]));
    // 64 px below the long row's top: inside it while it is wide, in "next" (4 px gap after 44 px) once it is not.
    let below = gpui::point(found.x, found.y + gpui::px(64.));
    todo_press(&mut visual, below, 1);
    assert_eq!(todo_wide(&mut visual, &host), json!([]), "the wide row reaches 64 px down and collapses");
    todo_press(&mut visual, below, 1);
    assert_eq!(todo_wide(&mut visual, &host), json!(["t:next"]), "collapsed, the long row is one line and the press meets next");
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);
}

// UPD-D1 AC4 (TD4 part 2) with real keys in the edit box: select all, copy, cut and paste (secondary = Cmd on macOS,
// Ctrl elsewhere) reach the box, and the panel's own keys (Delete) edit the text instead of the list. Nothing is
// written until Enter, which saves a pasted Windows path as it is.
#[gpui::test]
fn todo_edit_box_takes_select_all_copy_cut_and_paste_and_writes_only_on_enter(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] Milk run\n- [ ] two\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    files_keys(&mut visual, "enter");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["edit"].clone(), state["sel"].clone()), (json!("Milk run"), json!({"k":"task", "i":0})), "{state}");
    let clipboard = |visual: &gpui::VisualTestContext| visual.read_from_clipboard().and_then(|c| c.text());
    // The box opens with its title selected; End drops that, so the copy below is select all's.
    files_keys(&mut visual, "end secondary-a secondary-c");
    assert_eq!(clipboard(&visual).as_deref(), Some("Milk run"));
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], json!("Milk run"), "copy leaves the text");
    files_keys(&mut visual, "secondary-x");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["edit"].clone(), state["menu"].clone()), (json!(""), json!(false)), "cut empties the box: {state}");
    assert_eq!(clipboard(&visual).as_deref(), Some("Milk run"));
    files_keys(&mut visual, "secondary-v secondary-v");
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], json!("Milk runMilk run"));
    // Delete at the start removes a letter, never the task.
    files_keys(&mut visual, "home delete");
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], json!("ilk runMilk run"));
    let path = r"C:\Users\me\notes.md";
    visual.write_to_clipboard(gpui::ClipboardItem::new_string(path.to_string()));
    files_keys(&mut visual, "secondary-a secondary-v");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["edit"].clone(), state["sel"].clone()), (json!(path), json!({"k":"task", "i":0})), "{state}");
    {
        let h = host.borrow();
        assert!(h.writes.is_empty(), "cut and paste change only the box until Enter: {:?}", h.writes);
        assert_eq!(h.files[TODO_TASKS], start);
        assert!(h.effects.iter().all(|(n, _)| n != "notify"), "no delete notice: {:?}", h.effects);
    }
    files_keys(&mut visual, "enter");
    files_wait(&mut visual, 100);
    assert_eq!(todo_written(&host), [format!("# Tasks\n- [ ] {path}\n- [ ] two\n")]);
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], Value::Null);
}

// UPD-D1 AC4 (TD4 part 2) with the mouse in the edit box opened by a double click: a drag selects part of the text and
// a double click selects a word (each copied), and neither ends the edit nor loses its unsaved text. Escape then
// writes nothing.
#[gpui::test]
fn todo_mouse_selection_in_the_edit_box_keeps_the_edit_and_its_unsaved_text(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Long enough that the middle of the panel is over the text.
    let title = (0..60).map(|i| format!("word{i:02}")).collect::<Vec<_>>().join(" ");
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, &format!("# Tasks\n- [ ] {title}\n- [ ] two\n"))], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let found = todo_press_down_the_middle(&mut visual, &host, 48., json!([format!("t:{title}")]));
    // 20 px below the row's top: inside the edit box whether the row is wide (box from 8 px) or not (centred in 44 px).
    let at = gpui::point(found.x, found.y + gpui::px(20.));
    todo_press(&mut visual, at, 1);
    todo_press(&mut visual, at, 2);
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], json!(title), "the double click edits the row");
    files_keys(&mut visual, "end");
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input(" zz");
    let typed = format!("{title} zz");
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], json!(typed));
    let clipboard = |visual: &gpui::VisualTestContext| visual.read_from_clipboard().and_then(|c| c.text());
    let copied_part = |visual: &mut gpui::VisualTestContext, what: &str| {
        visual.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".into()));
        files_keys(visual, "secondary-c");
        let copied = clipboard(&*visual).unwrap_or_default();
        assert!(copied != "sentinel" && !copied.is_empty() && copied.len() < typed.len() && typed.contains(&copied), "{what} selects part of the text: {copied:?}");
    };

    // A drag 80 px to the left.
    let (modifiers, button) = (gpui::Modifiers::none(), gpui::MouseButton::Left);
    let to = gpui::point(at.x - gpui::px(80.), at.y);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_event(gpui::MouseDownEvent { position: at, modifiers, button, click_count: 1, first_mouse: false });
    visual.simulate_event(gpui::MouseMoveEvent { position: to, pressed_button: Some(button), modifiers });
    visual.simulate_event(gpui::MouseUpEvent { position: to, modifiers, button, click_count: 1 });
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["edit"].clone(), state["sel"].clone()), (json!(typed), json!({"k":"task", "i":0})), "a drag keeps the edit: {state}");
    copied_part(&mut visual, "the drag");

    // A double click on a word, at the drag's end.
    todo_press(&mut visual, to, 1);
    todo_press(&mut visual, to, 2);
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], json!(typed), "a double click keeps the edit and its text");
    copied_part(&mut visual, "the double click");

    assert!(host.borrow().writes.is_empty(), "selecting writes nothing: {:?}", host.borrow().writes);
    files_keys(&mut visual, "escape");
    files_wait(&mut visual, 100);
    assert!(host.borrow().writes.is_empty(), "Escape drops the edit: {:?}", host.borrow().writes);
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], Value::Null);
}

// The left button goes down at `at` on a fresh frame; a `click_count` of 2 is the second press of a double click.
fn todo_down(visual: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>, click_count: usize) {
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let (modifiers, button) = (gpui::Modifiers::none(), gpui::MouseButton::Left);
    visual.simulate_event(gpui::MouseDownEvent { position: at, modifiers, button, click_count, first_mouse: false });
}

fn todo_up(visual: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let (modifiers, button) = (gpui::Modifiers::none(), gpui::MouseButton::Left);
    visual.simulate_event(gpui::MouseUpEvent { position: at, modifiers, button, click_count: 1 });
}

// The pointer moves to `at` on a fresh frame, the left button held when `held`.
fn todo_move(visual: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>, held: bool) {
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let pressed_button = held.then_some(gpui::MouseButton::Left);
    visual.simulate_event(gpui::MouseMoveEvent { position: at, pressed_button, modifiers: gpui::Modifiers::none() });
}

// A drag not yet released: the left button goes down at `from`, moves 6 px down (past the 4 px that make a press a drag,
// still inside a pressed row of 30 px or more when `from` is its middle), then over `to`.
fn todo_drag_over(visual: &mut gpui::VisualTestContext, from: gpui::Point<gpui::Pixels>, to: gpui::Point<gpui::Pixels>) {
    todo_down(visual, from, 1);
    todo_move(visual, gpui::point(from.x, from.y + gpui::px(6.)), true);
    todo_move(visual, to, true);
}

// The task and step rows down the middle of the panel from 48 px to `until`, found by hovering with no button held: each
// row's hover key (`i.` a task, `i.j` a step) with the first and last y that hovered it, top to bottom. Add step rows and
// the Completed head have no hover key; they are in the gaps between these.
fn todo_rows(visual: &mut gpui::VisualTestContext, host: &Rc<RefCell<TodoHost>>, until: i32) -> Vec<(String, f32, f32)> {
    let x = visual.update(|window, _| window.viewport_size().width) * 0.5;
    let mut rows: Vec<(String, f32, f32)> = Vec::new();
    for y in (48..until).step_by(2) {
        todo_move(visual, gpui::point(x, gpui::px(y as f32)), false);
        let state = todo_mounted_state(visual, host);
        let Some(key) = state["hover"].as_str() else { continue };
        match rows.last_mut() {
            Some(row) if row.0 == key => row.2 = y as f32,
            _ => rows.push((key.to_string(), y as f32, y as f32)),
        }
    }
    rows
}

fn todo_row(rows: &[(String, f32, f32)], key: &str) -> (f32, f32) {
    let row = rows.iter().find(|r| r.0 == key).unwrap_or_else(|| panic!("no row {key} in {rows:?}"));
    (row.1, row.2)
}

// A point down the middle of the panel in row `key`, `at` of the way from its top (0.0) to its bottom (1.0).
fn todo_at(visual: &mut gpui::VisualTestContext, rows: &[(String, f32, f32)], key: &str, at: f32) -> gpui::Point<gpui::Pixels> {
    let x = visual.update(|window, _| window.viewport_size().width) * 0.5;
    let (top, bottom) = todo_row(rows, key);
    gpui::point(x, gpui::px(top + (bottom - top) * at))
}

fn todo_row_keys(rows: &[(String, f32, f32)]) -> Vec<&str> {
    rows.iter().map(|r| r.0.as_str()).collect()
}

// UPD-D2 AC1/AC5: a task dragged with the mouse shows a drop line where it would land and, released, moves among the open
// tasks (stepping over the done task between them, its note line going with it): one write per completed drag, the
// moved task selected, the wide toggle of each press undone. Dropping past the last open task works; a drop that leaves
// the order as it is (only a done task in between) or on its own row writes nothing.
#[gpui::test]
fn todo_dragging_a_task_moves_it_among_the_open_tasks_with_one_write_per_drop(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] one\n- [x] done\n- [ ] two\n- [ ] three\n  > note\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let rows = todo_rows(&mut visual, &host, 400);
    assert_eq!(todo_row_keys(&rows), ["0.", "2.", "3."], "{rows:?}");

    // three up to the top of one.
    let (from, to) = (todo_at(&mut visual, &rows, "3.", 0.5), todo_at(&mut visual, &rows, "0.", 0.2));
    todo_drag_over(&mut visual, from, to);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["drag"]["slot"], json!({"k":"task", "i":0, "title":"one", "after":false}), "{state}");
    assert_eq!(state["lines"], json!([[{"k":"task", "i":0}, "top"]]), "the drop line is at the top of one: {state}");
    assert!(host.borrow().writes.is_empty(), "nothing is written before the release");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    let first = "# Tasks\n- [ ] three\n  > note\n- [ ] one\n- [x] done\n- [ ] two\n";
    assert_eq!(todo_written(&host), [first]);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["sel"].clone(), state["drag"].clone(), state["press"].clone(), state["lines"].clone()),
        (json!({"k":"task", "i":0}), Value::Null, json!(false), json!([])),
        "the moved task is selected and the drag is over: {state}"
    );

    // one past the last open task: the bottom half of two, over the done task.
    let rows = todo_rows(&mut visual, &host, 400);
    assert_eq!(todo_row_keys(&rows), ["0.", "1.", "3."], "{rows:?}");
    let (from, to) = (todo_at(&mut visual, &rows, "1.", 0.5), todo_at(&mut visual, &rows, "3.", 0.8));
    todo_drag_over(&mut visual, from, to);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["drag"]["slot"], json!({"k":"task", "i":3, "title":"two", "after":true}), "{state}");
    assert_eq!(state["lines"], json!([[{"k":"task", "i":3}, "bottom"]]), "the drop line is under two: {state}");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    let second = "# Tasks\n- [ ] three\n  > note\n- [x] done\n- [ ] two\n- [ ] one\n";
    assert_eq!(todo_written(&host), [first, second]);
    assert_eq!(todo_mounted_state(&mut visual, &host)["sel"], json!({"k":"task", "i":3}));

    // two onto the bottom half of three: only the done task lies between, so nothing changes and nothing is written.
    let rows = todo_rows(&mut visual, &host, 400);
    assert_eq!(todo_row_keys(&rows), ["0.", "2.", "3."], "{rows:?}");
    let (from, to) = (todo_at(&mut visual, &rows, "2.", 0.5), todo_at(&mut visual, &rows, "0.", 0.8));
    todo_drag_over(&mut visual, from, to);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["drag"]["slot"], json!({"k":"task", "i":0, "title":"three", "after":true}), "{state}");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), [first, second], "the drop at its own place writes nothing");

    // one over its own row: a drag with no slot and no line; released, nothing is written.
    let (from, to) = (todo_at(&mut visual, &rows, "3.", 0.5), todo_at(&mut visual, &rows, "3.", 0.9));
    todo_drag_over(&mut visual, from, to);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["drag"]["slot"].clone(), state["lines"].clone()), (Value::Null, json!([])), "{state}");
    assert!(!state["drag"].is_null(), "it is a drag: {state}");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), [first, second]);
    assert_eq!(host.borrow().files[TODO_TASKS], second);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["drag"].clone(), state["press"].clone(), state["wide"].clone()), (Value::Null, json!(false), json!([])), "{state}");
}

// UPD-D2 AC5 at the 4 px boundary: a press that moves 3 px is a click (the full title toggles, no drag, nothing written);
// one that moves exactly 4 px is a drag that undoes the toggle its press made. A real drag afterwards still moves the
// task, and its title stays as wide as before the press.
#[gpui::test]
fn todo_a_press_moving_under_4_px_is_a_click_and_at_4_px_a_drag_that_undoes_the_wide_toggle(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] one\n- [ ] two\n")], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let rows = todo_rows(&mut visual, &host, 300);
    assert_eq!(todo_row_keys(&rows), ["0.", "1."], "{rows:?}");
    let at = todo_at(&mut visual, &rows, "0.", 0.5);
    let by = |dy: f32| gpui::point(at.x, at.y + gpui::px(dy));

    todo_down(&mut visual, at, 1);
    todo_move(&mut visual, by(3.), true);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["press"].clone(), state["drag"].clone(), state["wide"].clone()),
        (json!(true), Value::Null, json!(["t:one"])),
        "3 px is still a click: {state}"
    );
    todo_up(&mut visual, by(3.));
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(
        (state["press"].clone(), state["wide"].clone(), state["sel"].clone()),
        (json!(false), json!(["t:one"]), json!({"k":"task", "i":0})),
        "the click toggled the full title: {state}"
    );

    todo_down(&mut visual, at, 1);
    assert_eq!(todo_wide(&mut visual, &host), json!([]), "the press toggles it back at once");
    todo_move(&mut visual, by(4.), true);
    let state = todo_mounted_state(&mut visual, &host);
    assert!(!state["drag"].is_null(), "4 px starts a drag: {state}");
    assert_eq!((state["wide"].clone(), state["drag"]["slot"].clone()), (json!(["t:one"]), Value::Null), "the drag undid the press's toggle: {state}");
    todo_up(&mut visual, by(4.));
    assert_eq!(todo_wide(&mut visual, &host), json!(["t:one"]));
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);

    let to = todo_at(&mut visual, &rows, "1.", 0.8);
    todo_drag_over(&mut visual, at, to);
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), ["# Tasks\n- [ ] two\n- [ ] one\n"]);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["wide"].clone(), state["sel"].clone()), (json!(["t:one"]), json!({"k":"task", "i":1})), "{state}");
}

// UPD-D2 AC2: a step moves within its task before or after a step by the row half it is dropped on, onto another task's
// row (folded: it becomes its last step and the task opens) or onto its Add step row (the last step), keeping its done
// state, with the selection following it. A step dropped on its own task's row, right next to itself, or on its own
// task's Add step row when it is already last writes nothing.
#[gpui::test]
fn todo_dragging_a_step_moves_it_within_its_task_or_to_the_end_of_another_keeping_its_done_state(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] A\n  - [ ] a1\n  - [x] a2\n  - [ ] a3\n- [ ] B\n  - [ ] b1\n- [ ] C\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    files_keys(&mut visual, "right");
    files_wait(&mut visual, 50);
    assert_eq!(todo_mounted_state(&mut visual, &host)["open"], json!(["A"]));
    let rows = todo_rows(&mut visual, &host, 560);
    assert_eq!(todo_row_keys(&rows), ["0.", "0.0", "0.1", "0.2", "1.", "2."], "{rows:?}");

    // a3 to the top half of a1.
    let (from, to) = (todo_at(&mut visual, &rows, "0.2", 0.5), todo_at(&mut visual, &rows, "0.0", 0.2));
    todo_drag_over(&mut visual, from, to);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["drag"]["slot"], json!({"k":"step", "i":0, "title":"A", "j":0, "beforeTitle":"a1"}), "{state}");
    assert_eq!(state["lines"], json!([[{"k":"step", "i":0, "j":0}, "top"]]), "{state}");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    let w1 = "# Tasks\n- [ ] A\n  - [ ] a3\n  - [ ] a1\n  - [x] a2\n- [ ] B\n  - [ ] b1\n- [ ] C\n";
    assert_eq!(todo_written(&host), [w1]);
    assert_eq!(todo_mounted_state(&mut visual, &host)["sel"], json!({"k":"step", "i":0, "j":0}));

    // The done a2 onto folded B's row: B's last step, still done; B opens.
    let (from, to) = (todo_at(&mut visual, &rows, "0.2", 0.5), todo_at(&mut visual, &rows, "1.", 0.5));
    todo_drag_over(&mut visual, from, to);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["drag"]["slot"], json!({"k":"step", "i":1, "title":"B", "j":1, "beforeTitle":null}), "{state}");
    assert_eq!(state["lines"], json!([[{"k":"task", "i":1}, "bottom"]]), "{state}");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    let w2 = "# Tasks\n- [ ] A\n  - [ ] a3\n  - [ ] a1\n- [ ] B\n  - [ ] b1\n  - [x] a2\n- [ ] C\n";
    assert_eq!(todo_written(&host), [w1, w2]);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["open"].clone(), state["sel"].clone()), (json!(["A", "B"]), json!({"k":"step", "i":1, "j":1})), "{state}");

    // a1 onto B's Add step row (between B's last step and C).
    let rows = todo_rows(&mut visual, &host, 560);
    assert_eq!(todo_row_keys(&rows), ["0.", "0.0", "0.1", "1.", "1.0", "1.1", "2."], "{rows:?}");
    let add_b = gpui::point(todo_at(&mut visual, &rows, "2.", 0.).x, gpui::px((todo_row(&rows, "1.1").1 + todo_row(&rows, "2.").0) / 2.));
    let from = todo_at(&mut visual, &rows, "0.1", 0.5);
    todo_drag_over(&mut visual, from, add_b);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["drag"]["slot"], json!({"k":"step", "i":1, "title":"B", "j":2, "beforeTitle":null}), "{state}");
    assert_eq!(state["lines"], json!([[{"k":"add", "i":1}, "top"]]), "{state}");
    todo_up(&mut visual, add_b);
    files_wait(&mut visual, 50);
    let w3 = "# Tasks\n- [ ] A\n  - [ ] a3\n- [ ] B\n  - [ ] b1\n  - [x] a2\n  - [ ] a1\n- [ ] C\n";
    assert_eq!(todo_written(&host), [w1, w2, w3]);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["sel"].clone(), state["edit"].clone()), (json!({"k":"step", "i":1, "j":2}), Value::Null), "no Add step edit opens: {state}");

    // No-ops: a3 onto its own task's row; a1 onto the bottom half of a2 (where it already is); a1 onto B's Add step row
    // when it is already B's last step (a slot is shown, but nothing changes).
    let rows = todo_rows(&mut visual, &host, 560);
    assert_eq!(todo_row_keys(&rows), ["0.", "0.0", "1.", "1.0", "1.1", "1.2", "2."], "{rows:?}");
    let add_b = gpui::point(todo_at(&mut visual, &rows, "2.", 0.).x, gpui::px((todo_row(&rows, "1.2").1 + todo_row(&rows, "2.").0) / 2.));
    let cases = [
        ("a3 onto A", todo_at(&mut visual, &rows, "0.0", 0.5), todo_at(&mut visual, &rows, "0.", 0.5), false),
        ("a1 below a2", todo_at(&mut visual, &rows, "1.2", 0.5), todo_at(&mut visual, &rows, "1.1", 0.8), false),
        ("a1 onto B's Add step", todo_at(&mut visual, &rows, "1.2", 0.5), add_b, true),
    ];
    for (what, from, to, slot) in cases {
        todo_drag_over(&mut visual, from, to);
        let state = todo_mounted_state(&mut visual, &host);
        assert!(!state["drag"].is_null(), "{what} is a drag: {state}");
        assert_eq!(!state["drag"]["slot"].is_null(), slot, "{what}: {state}");
        todo_up(&mut visual, to);
        files_wait(&mut visual, 50);
        assert_eq!(todo_written(&host), [w1, w2, w3], "{what} writes nothing");
    }
    assert_eq!(host.borrow().files[TODO_TASKS], w3);
}

// UPD-D2 AC3: no drag starts from a done task, a step of a done task, the Completed head, an Add step row, the second
// press of a double click or the row being edited (its edit stays open); nor on a read-only list. A step over a done
// task and a task over the Completed head have nowhere to land. Nothing is written, no Add step edit opens and the done
// tasks stay shown.
#[gpui::test]
fn todo_done_rows_the_completed_head_add_step_rows_double_clicks_edits_and_read_only_lists_never_drag(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] one\n  - [ ] s\n- [x] old\n  - [x] os\n- [ ] two\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    // Open one; walk past s, Add step and two to Completed and show it; open old.
    files_keys(&mut visual, "right down down down down enter down right");
    files_wait(&mut visual, 50);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["open"].clone(), state["sel"].clone()), (json!(["one", "old"]), json!({"k":"task", "i":1})), "{state}");
    let rows = todo_rows(&mut visual, &host, 640);
    assert_eq!(todo_row_keys(&rows), ["0.", "0.0", "2.", "1.", "1.0"], "{rows:?}");
    let x = todo_at(&mut visual, &rows, "0.", 0.).x;
    let between = |a: &str, b: &str| gpui::point(x, gpui::px((todo_row(&rows, a).1 + todo_row(&rows, b).0) / 2.));
    let (add_one, head) = (between("0.0", "2."), between("2.", "1."));
    let one_top = todo_at(&mut visual, &rows, "0.", 0.2);
    let two = todo_at(&mut visual, &rows, "2.", 0.5);
    let no_drag = [
        ("the done task", todo_at(&mut visual, &rows, "1.", 0.5), one_top),
        ("the done task's step", todo_at(&mut visual, &rows, "1.0", 0.5), two),
        ("the Completed head", head, one_top),
        ("the Add step row", add_one, one_top),
    ];
    for (what, from, to) in no_drag {
        todo_drag_over(&mut visual, from, to);
        let state = todo_mounted_state(&mut visual, &host);
        assert_eq!((state["press"].clone(), state["drag"].clone(), state["lines"].clone()), (json!(false), Value::Null, json!([])), "{what}: {state}");
        todo_up(&mut visual, to);
        let state = todo_mounted_state(&mut visual, &host);
        assert_eq!((state["edit"].clone(), state["open"].clone()), (Value::Null, json!(["one", "old"])), "{what}: {state}");
    }
    let nowhere = [
        ("s over the done task", todo_at(&mut visual, &rows, "0.0", 0.5), todo_at(&mut visual, &rows, "1.", 0.5)),
        ("two over the Completed head", two, head),
    ];
    for (what, from, to) in nowhere {
        todo_drag_over(&mut visual, from, to);
        let state = todo_mounted_state(&mut visual, &host);
        assert!(!state["drag"].is_null(), "{what} is a drag: {state}");
        assert_eq!((state["drag"]["slot"].clone(), state["lines"].clone()), (Value::Null, json!([])), "{what}: {state}");
        todo_up(&mut visual, to);
    }
    files_wait(&mut visual, 50);
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);

    // A double click's second press edits two and starts no drag.
    todo_press(&mut visual, two, 1);
    todo_down(&mut visual, two, 2);
    todo_move(&mut visual, gpui::point(two.x, two.y + gpui::px(6.)), true);
    todo_move(&mut visual, one_top, true);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["press"].clone(), state["drag"].clone(), state["edit"].clone()), (json!(false), Value::Null, json!("two")), "{state}");
    todo_up(&mut visual, one_top);
    // The row being edited leaves the press to its edit box: dragging from it onto one moves nothing, the edit stays.
    todo_drag_over(&mut visual, two, one_top);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["press"].clone(), state["drag"].clone(), state["edit"].clone()), (json!(false), Value::Null, json!("two")), "{state}");
    todo_up(&mut visual, one_top);
    files_wait(&mut visual, 50);
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], json!("two"));
    files_keys(&mut visual, "escape");
    files_wait(&mut visual, 50);
    assert_eq!(todo_mounted_state(&mut visual, &host)["edit"], Value::Null);
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);

    // The list turns read-only (now over the read limit) with its rows still shown: no press becomes a drag.
    let big = "x".repeat(1024 * 1024 + 1);
    host.borrow_mut().files.insert(TODO_TASKS.into(), big.clone());
    host.borrow_mut().commands.push_back("reload".into());
    files_wait(&mut visual, 50);
    assert_eq!(todo_mounted_state(&mut visual, &host)["readonly"], json!(true));
    let rows = todo_rows(&mut visual, &host, 640);
    assert_eq!(todo_row_keys(&rows), ["0.", "0.0", "2.", "1.", "1.0"], "{rows:?}");
    let (from, to) = (todo_at(&mut visual, &rows, "2.", 0.5), todo_at(&mut visual, &rows, "0.", 0.2));
    todo_drag_over(&mut visual, from, to);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["press"].clone(), state["drag"].clone()), (json!(false), Value::Null), "read-only: {state}");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes.len());
    assert_eq!(host.borrow().files[TODO_TASKS], big, "left untouched");
}

// UPD-D2 AC3: presses on the fold chevron, the delete × and the tick circle act and never start a drag, while presses on
// the rest of the row do. Each spot along the first row is pressed, moved 4 px and released: right of the title from the
// left (the chevron folds, the × deletes), then from the left edge (the circle ticks). Only the delete and the tick write.
#[gpui::test]
fn todo_presses_on_the_tick_fold_and_delete_controls_never_start_a_drag(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] one\n  - [ ] s\n- [ ] two\n- [ ] three\n")], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let rows = todo_rows(&mut visual, &host, 300);
    let y = todo_at(&mut visual, &rows, "0.", 0.5).y;
    let width = f32::from(visual.update(|window, _| window.viewport_size().width));
    let (mut body, mut folds, mut deleted, mut ticked) = (0, 0, false, false);
    let right = ((width - 100.) as i32..width as i32).step_by(2);
    let left = (0..100).step_by(2);
    for (side, x) in right.map(|x| ("right", x)).chain(left.map(|x| ("left", x))) {
        if (side == "right" && deleted) || ticked {
            continue;
        }
        let (at, moved) = (gpui::point(gpui::px(x as f32), y), gpui::point(gpui::px(x as f32), y + gpui::px(4.)));
        let open = todo_mounted_state(&mut visual, &host)["open"].clone();
        let text = host.borrow().files[TODO_TASKS].clone();
        todo_down(&mut visual, at, 1);
        todo_move(&mut visual, moved, true);
        let held = todo_mounted_state(&mut visual, &host);
        todo_up(&mut visual, moved);
        files_wait(&mut visual, 50);
        let state = todo_mounted_state(&mut visual, &host);
        let file = host.borrow().files[TODO_TASKS].clone();
        if file != text || state["open"] != open {
            assert_eq!((held["press"].clone(), held["drag"].clone()), (json!(false), Value::Null), "the control at {x} started a drag: {held}");
            if file.matches("- [").count() < text.matches("- [").count() {
                deleted = true;
            } else if file.contains("[x]") {
                ticked = true;
            } else {
                folds += 1;
            }
        } else if !held["drag"].is_null() {
            body += 1;
        }
    }
    assert!(body > 0 && folds > 0 && deleted && ticked, "row body {body}, chevron {folds}, × {deleted}, circle {ticked}");
    assert_eq!(todo_written(&host), ["# Tasks\n- [ ] two\n- [ ] three\n", "# Tasks\n- [x] two\n- [ ] three\n"]);
    assert_eq!(todo_wide(&mut visual, &host), json!([]), "every drag undid its press's toggle");
}

// UPD-D2 AC4: Esc while dragging cancels it (and does nothing else Esc would do, such as leaving the panel); leaving the
// list area clears the slot and coming back shows it again; the pointer leaving the panel cancels the drag. Moving on and
// releasing afterwards writes nothing.
#[gpui::test]
fn todo_escape_or_leaving_the_panel_cancels_a_drag_and_leaving_the_list_clears_its_slot(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] one\n- [ ] two\n- [ ] three\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let rows = todo_rows(&mut visual, &host, 300);
    assert_eq!(todo_row_keys(&rows), ["0.", "1.", "2."], "{rows:?}");
    let (one_top, two, three) =
        (todo_at(&mut visual, &rows, "0.", 0.2), todo_at(&mut visual, &rows, "1.", 0.5), todo_at(&mut visual, &rows, "2.", 0.5));
    let slot = json!({"k":"task", "i":0, "title":"one", "after":false});

    todo_drag_over(&mut visual, three, one_top);
    assert_eq!(todo_mounted_state(&mut visual, &host)["drag"]["slot"], slot);
    files_keys(&mut visual, "escape");
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["press"].clone(), state["drag"].clone(), state["lines"].clone()), (json!(false), Value::Null, json!([])), "{state}");
    todo_move(&mut visual, two, true);
    assert_eq!(todo_mounted_state(&mut visual, &host)["drag"], Value::Null, "moving on does not start it again");
    todo_up(&mut visual, two);
    files_wait(&mut visual, 50);
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);
    let left_panel = todo_effects(&host, "run").iter().any(|a| a[0] == json!("pane.go"));
    assert!(!left_panel, "Esc only cancelled the drag: {:?}", todo_effects(&host, "run"));

    // Above the list (over the add box) there is no slot; back over one it returns; released above, nothing is written.
    let above = gpui::point(one_top.x, gpui::px(todo_row(&rows, "0.").0 - 20.));
    todo_drag_over(&mut visual, three, one_top);
    todo_move(&mut visual, above, true);
    let state = todo_mounted_state(&mut visual, &host);
    assert!(!state["drag"].is_null(), "still dragging: {state}");
    assert_eq!((state["drag"]["slot"].clone(), state["lines"].clone()), (Value::Null, json!([])), "{state}");
    todo_move(&mut visual, one_top, true);
    assert_eq!(todo_mounted_state(&mut visual, &host)["drag"]["slot"], slot);
    todo_move(&mut visual, above, true);
    todo_up(&mut visual, above);
    files_wait(&mut visual, 50);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["press"].clone(), state["drag"].clone()), (json!(false), Value::Null), "{state}");
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);

    // Out of the panel (past the window's right edge): cancelled; back over one and released there, nothing is written.
    let width = visual.update(|window, _| window.viewport_size().width);
    todo_drag_over(&mut visual, three, one_top);
    todo_move(&mut visual, gpui::point(width + gpui::px(40.), one_top.y), true);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["press"].clone(), state["drag"].clone()), (json!(false), Value::Null), "{state}");
    todo_move(&mut visual, one_top, true);
    assert_eq!(todo_mounted_state(&mut visual, &host)["drag"], Value::Null);
    todo_up(&mut visual, one_top);
    files_wait(&mut visual, 50);
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);
    assert_eq!(host.borrow().files[TODO_TASKS], start);
}

// UPD-D2 AC1 edge: with one open task (the other done) a drag has nowhere to land: not on its own row, the Completed head,
// the empty list below or the shown done task. Nothing is written.
#[gpui::test]
fn todo_a_list_with_one_open_task_has_nowhere_to_drop_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] only\n- [x] old\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let rows = todo_rows(&mut visual, &host, 300);
    assert_eq!(todo_row_keys(&rows), ["0."], "{rows:?}");
    let only = todo_at(&mut visual, &rows, "0.", 0.5);
    let bottom = todo_row(&rows, "0.").1;
    // Completed sits 4 px (gap) + 6 px (margin) under the row and is 32 px tall; the list is empty further down.
    let (head, empty) = (gpui::point(only.x, gpui::px(bottom + 26.)), gpui::point(only.x, gpui::px(bottom + 120.)));
    for (what, to) in [("its own row", todo_at(&mut visual, &rows, "0.", 0.9)), ("Completed", head), ("the empty list", empty)] {
        todo_drag_over(&mut visual, only, to);
        let state = todo_mounted_state(&mut visual, &host);
        assert!(!state["drag"].is_null(), "{what}: {state}");
        assert_eq!((state["drag"]["slot"].clone(), state["lines"].clone()), (Value::Null, json!([])), "{what}: {state}");
        todo_up(&mut visual, to);
        files_wait(&mut visual, 50);
    }
    files_keys(&mut visual, "down enter");
    files_wait(&mut visual, 50);
    let rows = todo_rows(&mut visual, &host, 300);
    assert_eq!(todo_row_keys(&rows), ["0.", "1."], "{rows:?}");
    let (from, to) = (todo_at(&mut visual, &rows, "0.", 0.5), todo_at(&mut visual, &rows, "1.", 0.5));
    todo_drag_over(&mut visual, from, to);
    assert_eq!(todo_mounted_state(&mut visual, &host)["drag"]["slot"], Value::Null, "a done task is no place to drop");
    todo_up(&mut visual, to);
    files_wait(&mut visual, 50);
    assert!(host.borrow().writes.is_empty(), "{:?}", host.borrow().writes);
    assert_eq!(host.borrow().files[TODO_TASKS], start);
}

// UPD-D2 edge: two tasks share a title. A drop made while someone else appended to the file is written once more over the
// fresh text, finding its tasks by title near their old place, so the right one moves and the outside line stays. The
// selection follows the moved task, not the first task with its title.
#[gpui::test]
fn todo_a_drop_among_duplicate_titles_replays_over_an_outside_edit_and_selects_the_moved_task(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] a\n  - [ ] x\n- [ ] b\n- [ ] a\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let rows = todo_rows(&mut visual, &host, 300);
    assert_eq!(todo_row_keys(&rows), ["0.", "1.", "2."], "{rows:?}");
    let outside = format!("{start}- [ ] new\n");
    host.borrow_mut().files.insert(TODO_TASKS.into(), outside.clone());
    let (from, to) = (todo_at(&mut visual, &rows, "2.", 0.5), todo_at(&mut visual, &rows, "1.", 0.2));
    todo_drag_over(&mut visual, from, to);
    todo_up(&mut visual, to);
    files_wait(&mut visual, 100);
    let merged = "# Tasks\n- [ ] a\n  - [ ] x\n- [ ] a\n- [ ] b\n- [ ] new\n";
    assert_eq!(
        todo_written(&host),
        ["# Tasks\n- [ ] a\n  - [ ] x\n- [ ] a\n- [ ] b\n", merged],
        "the stale write is refused and the drop replayed once"
    );
    assert_eq!(host.borrow().writes[1].2, json!(outside), "over the fresh text");
    assert_eq!(host.borrow().files[TODO_TASKS], merged);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["text"].clone(), state["error"].clone(), state["pending"].clone()), (json!(merged), Value::Null, json!(0)), "{state}");
    assert_eq!(state["sel"], json!({"k":"task", "i":1}), "the moved a (no steps) is selected, not the first a: {state}");
}

// UPD-D2 edge: drops while the save queue is busy (TD3 stuck flag) wait, are shown, and are written together once the
// flag heals: nothing lost, nothing written twice. The next drop is written on its own.
#[gpui::test]
fn todo_drops_while_the_save_queue_is_busy_are_written_once_when_it_frees(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = "# Tasks\n- [ ] one\n- [ ] two\n- [ ] three\n";
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, start)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let rows = todo_rows(&mut visual, &host, 300);
    assert_eq!(todo_row_keys(&rows), ["0.", "1.", "2."], "{rows:?}");
    let (first_top, second_top, third) =
        (todo_at(&mut visual, &rows, "0.", 0.2), todo_at(&mut visual, &rows, "1.", 0.2), todo_at(&mut visual, &rows, "2.", 0.5));
    host.borrow_mut().commands.push_back("stuck 0".into());
    files_wait(&mut visual, 50);
    // three to the top, then two (now last) above one.
    todo_drag_over(&mut visual, third, first_top);
    todo_up(&mut visual, first_top);
    files_wait(&mut visual, 50);
    todo_drag_over(&mut visual, third, second_top);
    todo_up(&mut visual, second_top);
    files_wait(&mut visual, 50);
    let both = "# Tasks\n- [ ] three\n- [ ] two\n- [ ] one\n";
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["text"].clone(), state["pending"].clone(), state["flushing"].clone()), (json!(both), json!(2), json!(true)), "{state}");
    assert!(host.borrow().writes.is_empty(), "nothing is written while the flag is set: {:?}", host.borrow().writes);
    host.borrow_mut().commands.extend(["stuck 11000", "reload"].map(String::from));
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), [both], "both drops in one write");
    assert_eq!(host.borrow().writes[0].2, json!(start));
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["pending"].clone(), state["flushing"].clone(), state["error"].clone()), (json!(0), json!(false), Value::Null), "{state}");
    todo_drag_over(&mut visual, third, first_top);
    todo_up(&mut visual, first_top);
    files_wait(&mut visual, 50);
    assert_eq!(todo_written(&host), [both, "# Tasks\n- [ ] one\n- [ ] three\n- [ ] two\n"]);
}

// UPD-D2 edge: in a list already over the 64 KB write limit (it still opens editable) a drop is refused with the reason:
// nothing is written or shown moved, and the selection stays on the pressed task.
#[gpui::test]
fn todo_a_drop_in_a_list_over_the_64_kb_limit_is_refused_and_writes_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let full = "This list is full (64 KB, about 2,900 tasks). Start a new list for more tasks.";
    let big = format!("# Tasks\n- [ ] one\n- [ ] two\n  > {}\n", "y".repeat(65 * 1024));
    let host = todo_host(&[(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, &big)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    // A big list takes a moment of real time to arrive and parse.
    let mut state = todo_mounted_state(&mut visual, &host);
    for _ in 0..2400 {
        if state["ready"] == json!(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        visual.run_until_parked();
        state = todo_mounted_state(&mut visual, &host);
    }
    assert_eq!((state["ready"].clone(), state["readonly"].clone()), (json!(true), json!(false)), "{state}");
    let rows = todo_rows(&mut visual, &host, 300);
    assert_eq!(todo_row_keys(&rows), ["0.", "1."], "{rows:?}");
    let (from, to) = (todo_at(&mut visual, &rows, "1.", 0.5), todo_at(&mut visual, &rows, "0.", 0.2));
    // A release cut off by the sandbox's 500 ms budget before it refused changed nothing, so it is dragged again.
    for _ in 0..5 {
        todo_drag_over(&mut visual, from, to);
        todo_up(&mut visual, to);
        files_wait(&mut visual, 50);
        state = todo_mounted_state(&mut visual, &host);
        if state["error"] == json!(full) {
            break;
        }
    }
    assert_eq!(state["error"], json!(full), "the reason is shown: {}", state["error"]);
    assert!(host.borrow().writes.is_empty(), "{}", host.borrow().writes.len());
    assert_eq!(host.borrow().files[TODO_TASKS], big);
    assert_eq!(
        (state["textLen"].clone(), state["sel"].clone(), state["drag"].clone()),
        (json!(big.chars().count()), json!({"k":"task", "i":1}), Value::Null),
        "not shown moved; the selection stays on two"
    );
}

// An unreadable lists.md is left alone until "Start a new index" is clicked; then the index and an empty Tasks list are
// written (the index over exactly the text that was read) and opened, editable and without an error.
#[gpui::test]
fn todo_start_a_new_index_button_writes_and_opens_a_fresh_index(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let unreadable = "My lists:\nTasks, Work\n";
    let host = todo_host(&[(TODO_LISTS, unreadable)], &[]);
    let (mut visual, _runtime, _shell) = mount_todo(cx, &staged, &host);
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!((state["badIndex"].clone(), state["ready"].clone()), (json!(true), json!(false)), "{state}");
    assert!(host.borrow().writes.is_empty(), "nothing is written before the click");
    todo_click_right_column(&mut visual, || host.borrow().writes.iter().any(|(p, _, _)| p == TODO_LISTS));
    files_wait(&mut visual, 100);
    {
        let h = host.borrow();
        assert_eq!(h.files[TODO_LISTS], "- [Tasks](tasks.md)\n");
        assert_eq!(h.files[TODO_TASKS], "# Tasks\n");
        let index: Vec<_> = h.writes.iter().filter(|(p, _, _)| p == TODO_LISTS).collect();
        assert_eq!(index.len(), 1, "{:?}", h.writes);
        assert_eq!(index[0].2, json!(unreadable), "the new index replaces exactly what was read");
    }
    let state = todo_mounted_state(&mut visual, &host);
    assert_eq!(state["error"], Value::Null, "{state}");
    assert_eq!(
        (state["badIndex"].clone(), state["cur"].clone(), state["readonly"].clone(), state["ready"].clone()),
        (json!(false), json!("tasks"), json!(false), json!(true)),
        "{state}"
    );
}

// AC1: tabs.todo opens the panel on To-do and hands it the keyboard; pressed on it, it closes.
#[gpui::test]
fn tab_bar_todo_command_opens_focuses_and_closes_the_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let open = [json!(["layout.select", {"stack":"panel-body", "child":"todo"}]), json!(["layout.show", {"id":"panel"}]), json!(["todo.focus"])];
    for (hidden, active, shared, expected) in [
        (true, "files", vec![], open.to_vec()),
        (false, "files", vec![], open.to_vec()),
        (false, "todo", vec![], vec![json!(["layout.hide", {"id":"panel"}])]),
        // Hidden in Settings: the key does nothing.
        (true, "files", vec![("workspace.panels", json!(["files"])), ("workspace.panels.added", json!(["sessions", "todo"]))], vec![]),
    ] {
        let host = todo_host(&[], &shared);
        let mut values = todo_values();
        values.insert("layout".into(), panel_layout(hidden, active));
        let (window, session) = load_todo(cx, &staged, staged.wrapper("mods/tabs", "this.toggleTodo();"), values, &host);
        let tree = todo_describe(cx, window, session);
        assert_eq!(todo_effects(&host, "run"), expected, "hidden {hidden}, on {active}, {shared:?}");
        assert_eq!(tree.contains("panel-todo"), shared.is_empty(), "{tree}");
    }
}

// AC6: Settings → Look turns the To-do button on and off in workspace.panels; the files stay.
#[gpui::test]
fn settings_todo_toggle_edits_the_panel_list_and_keeps_the_files(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let files = [(TODO_LISTS, "- [Tasks](tasks.md)\n"), (TODO_TASKS, "# Tasks\n- [ ] keep\n")];
    let all = json!(["files", "changes", "sessions", "todo"]);
    for (stored, on, active, after, hides) in [
        (Value::Null, false, "todo", json!(["files", "changes", "sessions"]), true),
        (all.clone(), false, "files", json!(["files", "changes", "sessions"]), false),
        (json!(["files"]), true, "files", json!(["files", "todo"]), false),
        (json!(["todo", "files"]), true, "todo", json!(["files", "todo"]), false),
    ] {
        let shared: Vec<(&str, Value)> = if stored.is_null() { vec![] } else { vec![("workspace.panels", stored.clone())] };
        let host = todo_host(&files, &shared);
        let mut p = props();
        p["section"] = json!("look");
        let mut values = fixture(true, p, updates("current", "current"));
        values.insert("layout".into(), panel_layout(false, active));
        let setup = format!("this.setTodoPanel({on});");
        let (window, session) = load_todo(cx, &staged, staged.wrapper("frame/settings", &setup), values, &host);
        let tree = todo_describe(cx, window, session);
        assert!(tree.contains("st-todo") && tree.contains("To-do list"), "{tree}");
        let h = host.borrow();
        assert_eq!(h.shared["workspace.panels"], after, "{stored} → {on}");
        let hid = h.effects.iter().any(|(n, a)| n == "run" && a == &vec![json!("layout.hide"), json!({"id":"panel"})]);
        assert_eq!(hid, hides, "{stored} → {on}: {:?}", h.effects);
        assert!(h.removes.is_empty() && h.writes.iter().all(|(p, _, _)| !p.contains("/todo/")), "files are kept");
        assert_eq!(h.files[TODO_TASKS], "# Tasks\n- [ ] keep\n");
    }
}

// AC6: turned off in Settings on a fresh install, To-do stays off in the tab bar; on again, it is back.
#[gpui::test]
fn todo_turned_off_in_settings_stays_off_in_the_tab_bar(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = todo_host(&[], &[]);
    let mut p = props();
    p["section"] = json!("look");
    let (window, session) = load_todo(cx, &staged, staged.wrapper("frame/settings", "this.setTodoPanel(false);"), fixture(true, p.clone(), updates("current", "current")), &host);
    todo_describe(cx, window, session);
    let (window, session) = load_todo(cx, &staged, staged.wrapper("mods/tabs", ""), todo_values(), &host);
    let tree = todo_describe(cx, window, session);
    assert!(!tree.contains("panel-todo") && tree.contains("panel-sessions"), "{:?}: {tree}", host.borrow().shared);
    let (window, session) = load_todo(cx, &staged, staged.wrapper("frame/settings", "this.setTodoPanel(true);"), fixture(true, p, updates("current", "current")), &host);
    todo_describe(cx, window, session);
    let (window, session) = load_todo(cx, &staged, staged.wrapper("mods/tabs", ""), todo_values(), &host);
    let tree = todo_describe(cx, window, session);
    assert!(tree.contains("panel-todo"), "{:?}: {tree}", host.borrow().shared);
}

#[test]
fn settings_sections_have_their_own_icons() {
    let js = include_str!("../../defaults/frame/settings/main.js");
    let icons: Vec<&str> = js.lines().filter(|l| l.trim_start().starts_with("{ id: \"") && l.contains("icon: \"")).filter_map(|l| l.split("icon: \"").nth(1)?.split('"').next()).collect();
    assert!(icons.len() >= 8, "{icons:?}");
    let mut seen = std::collections::BTreeSet::new();
    assert!(icons.iter().all(|i| seen.insert(*i)), "an icon is used twice: {icons:?}");
}

#[test]
fn todo_panel_gets_alt_up_down_before_the_agent_keys() {
    let text = include_str!("../../defaults/keys.json");
    crate::keys::parse(text).unwrap();
    let sections: BTreeMap<String, BTreeMap<String, String>> = serde_json::from_str(text).unwrap();
    for (key, agent) in [("alt-up", "agent.prev"), ("alt-down", "agent.next")] {
        assert_eq!(sections["global"].get(key).map(String::as_str), Some(agent), "{key} still switches agents");
        // "terminal" in a mod section hands the key to the focused mod, whose reorder reads it.
        assert_eq!(sections["mod:todo"].get(key).map(String::as_str), Some("terminal"), "{key} reaches the to-do panel");
    }
    assert!(include_str!("../../defaults/mods/todo/main.js").contains("m.alt ? this.reorder("));
}

#[test]
fn todo_key_is_a_shipped_mod_command_on_every_platform() {
    for (text, key) in [(include_str!("../../defaults/keys.json"), "ctrl-shift-j"), (include_str!("../../defaults/keys.macos.json"), "cmd-shift-j")] {
        crate::keys::parse(text).unwrap();
        assert_eq!(text.matches(&format!("\"{key}\"")).count(), 1, "{key} is bound once");
        let sections: BTreeMap<String, BTreeMap<String, String>> = serde_json::from_str(text).unwrap();
        assert_eq!(sections["global"].get(key).map(String::as_str), Some("tabs.todo"), "{key}");
    }
    // Not an app command: it goes to the tab bar mod, which acts on "todo".
    assert!(crate::commands::find("tabs.todo").is_none());
    assert!(include_str!("../../defaults/mods/tabs/main.js").contains("=== \"todo\") this.toggleTodo()"));
}

// ---- 0.1.31 edge tests (A31.3, A31.4, #113) ----

// Saves the form with `command` as the command field's value (a tab or a control character the one-line field would not take).
fn agents_save_raw(name: &str, command: &str) -> String {
    format!("{} this.ag.command.value = () => {};", agents_save(name, "x"), serde_json::to_string(command).unwrap())
}

#[gpui::test]
fn agents_page_splits_windows_paths_escapes_mixed_quotes_tabs_and_unicode_into_argv(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let w = |n: usize| vec!["w"; n];
    let long_name = format!("A{}", "\u{1f680}".repeat(39));
    let cases: Vec<(&str, String, &str, Vec<&str>)> = vec![
        // A quoted Windows program path: backslashes stay, the spaces inside the quotes stay.
        ("Win", r#""C:\Program Files\x\a.exe" --f "a b""#.into(), "win", vec![r"C:\Program Files\x\a.exe", "--f", "a b"]),
        // Unquoted, a space separates words even in a path (it is never a shell).
        ("Win Two", r#"C:\Program Files\x\a.exe --f "a b""#.into(), "win-two", vec![r"C:\Program", r"Files\x\a.exe", "--f", "a b"]),
        // \" and \\ inside double quotes; single quotes are literal; adjacent quoted parts join one word.
        ("Esc", r#"say "he said \"hi\"" 'it''s' "back\\slash" 'a\b'"#.into(), "esc", vec!["say", "he said \"hi\"", "its", r"back\slash", r"a\b"]),
        // A trailing backslash outside quotes is a character, not an escape.
        ("Trail", r"tool C:\dir\".into(), "trail", vec!["tool", r"C:\dir\"]),
        ("Mixed", r#"a"b c"d 'x"y' "it's""#.into(), "mixed", vec!["ab cd", "x\"y", "it's"]),
        ("Uni", "\u{f1}and\u{fa} --emoji \u{1f680} '\u{65e5}\u{672c} \u{8a9e}'".into(), "uni", vec!["\u{f1}and\u{fa}", "--emoji", "\u{1f680}", "\u{65e5}\u{672c} \u{8a9e}"]),
        ("Spaces", "   lead   and   trail   ".into(), "spaces", vec!["lead", "and", "trail"]),
        // Thirty-two words is the most taken.
        ("Long", "w ".repeat(32), "long", w(32)),
        // Forty characters (an emoji is one) is the longest name; the key is its letters.
        (long_name.as_str(), "x".into(), "a", vec!["x"]),
    ];
    for (name, command, key, run) in &cases {
        assert!(name.chars().count() <= 40, "{name}");
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", agents_values(), None, &agents_save(name, command), 2);
        let c = calls.borrow();
        assert_eq!(c.writes.len(), 1, "{name:?} {command:?}: {}", trees[2]);
        let mut programs = serde_json::Map::new();
        programs.insert(key.to_string(), json!({"name": name, "run": run, "order": 1}));
        assert_eq!(serde_json::from_str::<Value>(&c.writes[0].1).unwrap(), json!({ "programs": Value::Object(programs) }), "{command:?}");
    }
    // Tabs separate words like spaces, and stay inside quotes.
    let (_, calls) = describe_pressing(cx, &staged, "frame/settings", agents_values(), None, &agents_save_raw("Tabs", "a\tb\t\"c\td\"\t"), 2);
    let c = calls.borrow();
    assert_eq!(serde_json::from_str::<Value>(&c.writes[0].1).unwrap()["programs"]["tabs"]["run"], json!(["a", "b", "c\td"]));
}

#[gpui::test]
fn agents_page_refuses_names_that_slug_to_nothing_or_to_a_built_in_and_commands_with_no_program(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let before = r#"{"programs":{"my-old":{"name":"My Old","run":["old"]}}}"#;
    let cases: Vec<(String, String, &str)> = vec![
        ("Claude!".into(), "x".into(), "built-in agent"),
        ("  Vim  ".into(), "x".into(), "built-in agent"),
        ("--codex--".into(), "x".into(), "built-in agent"),
        ("!!!".into(), "x".into(), "needs a letter or a digit"),
        ("\u{65e5}\u{672c}\u{8a9e}".into(), "x".into(), "needs a letter or a digit"),
        ("My Old!".into(), "x".into(), "exists"),
        (format!("A{}", "\u{1f680}".repeat(40)), "x".into(), "at most 40"),
        ("Mine".into(), r#"x "a\""#.into(), "quote is not closed"),
        ("Mine".into(), "x 'a".into(), "quote is not closed"),
    ];
    for (name, command, message) in &cases {
        let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], &agents_save(name, command), 2);
        let written = calls.borrow().writes.clone();
        assert!(trees[2].contains(message), "{name:?} {command:?}: {}", trees[2]);
        assert!(written.is_empty(), "{name:?} {command:?}: {written:?}");
    }
    for (command, message) in [("x\u{b}y", "control character"), ("x\u{7f}", "control character"), ("x\u{1b}[31m", "control character"), ("\t \t", "Enter the command"), ("a\rb", "one line")] {
        let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], &agents_save_raw("Mine", command), 2);
        assert!(trees[2].contains(message), "{command:?}: {}", trees[2]);
        assert!(calls.borrow().writes.is_empty(), "{command:?}");
    }
}

// An empty quoted word as the program (`""`, `'' --flag`) leaves nothing to start: refused like an empty command.
#[gpui::test]
fn agents_page_refuses_a_command_whose_program_is_an_empty_quoted_word(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for command in [r#""""#, "''", r#""" --flag"#, "'' x"] {
        let (trees, calls) = describe_pressing(cx, &staged, "frame/settings", agents_values(), None, &agents_save("Mine", command), 2);
        assert!(calls.borrow().writes.is_empty(), "{command:?} was saved: {:?}", calls.borrow().writes);
        assert!(trees[2].contains("Enter the command"), "{command:?}: {}", trees[2]);
    }
}

#[gpui::test]
fn agents_page_reads_a_programs_file_with_a_bom_and_crlf_and_orders_after_numeric_orders_only(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let before = "\u{feff}{\r\n  \"programs\": {\r\n    \"old\": { \"name\": \"Old\", \"run\": [\"old\"], \"order\": 2 },\r\n    \"str\": { \"run\": [\"s\"], \"order\": \"9\" },\r\n    \"neg\": { \"run\": [\"n\"], \"order\": -5 },\r\n    \"codex\": { \"order\": 1 }\r\n  }\r\n}\r\n";
    let (_, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], &agents_save("New One", "n"), 2);
    let c = calls.borrow();
    assert_eq!(c.writes.len(), 1, "{:?}", c.writes);
    assert!(!c.writes[0].1.starts_with('\u{feff}'), "written back as plain UTF-8");
    assert_eq!(
        serde_json::from_str::<Value>(&c.writes[0].1).unwrap(),
        json!({"programs":{
            "old":{"name":"Old","run":["old"],"order":2},
            "str":{"run":["s"],"order":"9"},
            "neg":{"run":["n"],"order":-5},
            "codex":{"order":1},
            "new-one":{"name":"New One","run":["n"],"order":3}}})
    );
    drop(c);
    // Only negative orders: the next one still follows them.
    let before = r#"{"programs":{"neg":{"run":["n"],"order":-5}}}"#;
    let (_, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], &agents_save("After", "a"), 2);
    assert_eq!(serde_json::from_str::<Value>(&calls.borrow().writes[0].1).unwrap()["programs"]["after"]["order"], json!(-4));
}

#[gpui::test]
fn agents_page_never_writes_over_a_programs_file_that_is_null_empty_or_has_programs_of_the_wrong_kind(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for damaged in ["null", "", "\u{feff}", "42", "\"text\"", r#"{"programs":null}"#, r#"{"programs":"x"}"#, r#"{"programs":7}"#, "{\"programs\":{}} trailing"] {
        let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, damaged)], &agents_save("Mine", "mine"), 2);
        assert!(trees[2].contains("can't be read"), "{damaged:?}: {}", trees[2]);
        let c = calls.borrow();
        assert!(c.writes.is_empty(), "{damaged:?}: {:?}", c.writes);
        assert_eq!(c.files.get(AGENTS_FILE).map(String::as_str), Some(damaged), "byte-identical");
    }
}

// Editing shows the stored argv as a command line; saving it unchanged gives back exactly the same argv.
#[gpui::test]
fn agents_page_edit_round_trips_tricky_argv_and_keeps_the_entrys_other_fields(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let run = json!(["my tool", "it's", r"C:\x\", "say \"hi\"", "", r"dir with space\", "\u{65e5}\u{672c} \u{1f680}"]);
    let before = json!({"programs":{"tricky":{"name":"Tricky","run":run,"order":3,"icon":"t.svg","extra":{"keep":true}}}}).to_string();
    let agent = json!({"key":"tricky","name":"Tricky","run":run,"slot":5,"custom":true,"installed":true});
    let setup = format!("this.press = (_e, cx) => {{ this.ag.open({agent}, cx); this.press = (_e, cx) => this.ag.save(cx); }};");
    let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before.as_str())], &setup, 2);
    let c = calls.borrow();
    assert_eq!(c.writes.len(), 1, "{}", trees[2]);
    assert_eq!(
        serde_json::from_str::<Value>(&c.writes[0].1).unwrap(),
        json!({"programs":{"tricky":{"name":"Tricky","run":run,"order":3,"icon":"t.svg","extra":{"keep":true}}}})
    );
}

// Editing an agent someone removed from programs.json meanwhile says so and writes nothing back.
#[gpui::test]
fn agents_page_edit_of_an_agent_gone_from_the_file_is_refused(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let before = r#"{"programs":{"other":{"name":"Other","run":["o"]}}}"#;
    let setup = "this.press = (_e, cx) => { this.ag.open({key:'aider',name:'Aider',run:['aider']}, cx); this.press = (_e, cx) => this.ag.save(cx); };";
    let (trees, calls) = describe_pressing_files(cx, &staged, "frame/settings", agents_values(), None, &[(AGENTS_FILE, before)], setup, 2);
    assert!(trees[2].contains("gone from programs.json"), "{}", trees[2]);
    assert!(calls.borrow().writes.is_empty());
}

#[gpui::test]
fn help_lists_every_agent_slot_with_both_of_its_keys_under_agents(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = describe_pressing(cx, &staged, "mods/help", fixture(true, props(), updates("current", "current")), None, "this.filter = 'new session';", 1);
    let tree = trees.last().unwrap();
    for n in 1..=9 {
        assert!(tree.contains(&format!("new session of agent {n}")), "slot {n}: {tree}");
        assert!(tree.contains(&format!("ctrl-shift-{n}")), "slot {n}: {tree}");
    }
    for symbol in ["ctrl-!", "ctrl-(", "ctrl-%"] {
        assert!(tree.contains(symbol), "{symbol}: {tree}");
    }
    assert!(!tree.contains("agent.new"), "the raw command never shows: {tree}");
}

// A file the editor does not read goes to openFile by its extension whatever its case; a dotfile, an extensionless
// file and the editor's own extensions in capitals are read as text.
#[gpui::test]
fn files_panel_decides_by_extension_whatever_its_case_and_never_hands_dotfiles_or_extensionless_files_over(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[
        ("/fixture/project/MOVIE.MP4", "\0\0\0 ftyp"),
        ("/fixture/project/archive.tar.gz", "\x1f\u{8b}\0"),
        ("/fixture/project/My Clip \u{e9}t\u{e9}.mov", "\0\0"),
        ("/fixture/project/README.MD", "# hi\n"),
        ("/fixture/project/.mp4", "dot\n"),
        ("/fixture/project/.env", "A=1\n"),
        ("/fixture/project/superbase.env", "A=1\n"),
        ("/fixture/project/a.config.env", "A=1\n"),
        ("/fixture/project/Makefile", "all:\n"),
        ("/fixture/project/blob", "a\0b"),
        ("/fixture/project/odd.t-x", "text\n"),
    ]);
    let opens = |disk: &Rc<RefCell<FilesDisk>>| disk.borrow().opens.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>();
    for name in ["MOVIE.MP4", "archive.tar.gz", "My Clip \u{e9}t\u{e9}.mov"] {
        let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, &format!("this.show({}, cx);", serde_json::to_string(name).unwrap()));
        assert_eq!(opens(&disk).last(), Some(&format!("/fixture/project/{name}")), "{name}: {tree}");
        assert!(tree.contains("Opened in its default app"), "{name}: {tree}");
    }
    let handed = opens(&disk).len();
    for name in ["README.MD", ".mp4", ".env", "Makefile", "odd.t-x", "superbase.env", "a.config.env"] {
        let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, &format!("this.show({}, cx);", serde_json::to_string(name).unwrap()));
        assert_eq!(opens(&disk).len(), handed, "{name} is read, not handed over: {tree}");
        assert!(!tree.contains("Opened in its default app"), "{name}: {tree}");
    }
    // An extensionless binary: the card with its buttons, nothing opened until one is pressed.
    let tree = describe_files(cx, &staged, files_values(idle_agent()), &disk, "this.show('blob', cx);");
    assert!(tree.contains("Binary file") && tree.contains("Show in folder"), "{tree}");
    assert_eq!(opens(&disk).len(), handed);
}

// A video opened from a terminal link is handed to the system once. When the folder context settles a moment later
// (`rekey`), the card stays: the system app is not started a second time without a click.
#[gpui::test]
fn files_panel_never_reopens_a_linked_video_in_the_system_app_when_the_folder_context_settles(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/video.mp4", "\0\0\0 ftyp")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "openfile /fixture/project/video.mp4");
    files_wait(&mut visual, 200);
    assert_eq!(disk.borrow().opens.len(), 1);
    assert_eq!(files_state(&mut visual, &disk)["opened"]["how"], json!("opened"));
    files_step(&mut visual, &disk, "rekey");
    files_wait(&mut visual, 300);
    assert_eq!(disk.borrow().opens.len(), 1, "started again without a click: {:?}", disk.borrow().opens);
    let state = files_state(&mut visual, &disk);
    assert_eq!(state["file"], json!("video.mp4"), "{state}");
    assert_eq!(state["opened"]["how"], json!("opened"), "the card stays: {state}");
}

// A program from a link is only shown in its folder, and the card's buttons keep their options.
#[gpui::test]
fn files_panel_reveals_a_linked_program_and_open_again_never_forces_a_reveal(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/tools/setup.exe", "MZ\0\0")]);
    let (mut visual, _runtime, _root) = mount_files(cx, &staged, files_values(idle_agent()), &disk);
    files_step(&mut visual, &disk, "openfile /fixture/project/tools/setup.exe");
    files_wait(&mut visual, 200);
    assert_eq!(files_state(&mut visual, &disk)["opened"], json!({"full": "/fixture/project/tools/setup.exe", "how": "revealed"}));
    files_step(&mut visual, &disk, "click files-open-again");
    let log = disk.borrow().opens.clone();
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0], ("/fixture/project/tools/setup.exe".to_owned(), Value::Null));
    assert_eq!(log[1].1, Value::Null, "Open again asks the host, which decides; it never forces a reveal");
    assert!(disk.borrow().reads.is_empty(), "a program is never read: {:?}", disk.borrow().reads);
}

// Settings > Profile's agent activity graph: the real mod, with the record on a faked disk.
fn describe_activity(cx: &mut TestAppContext, staged: &Staged, values: BTreeMap<String, Value>, record: Option<&str>, scenario: Option<&str>, setup: Option<&str>) -> String {
    let calls = Rc::new(RefCell::new(Calls::default()));
    if let Some(text) = record {
        // Scripted replies are on, so a file put on the fake disk reads back.
        calls.borrow_mut().replies.insert("fixture-unused".into(), Value::Null);
        calls.borrow_mut().files.insert("/fixture/app/usage/activity.json".into(), text.into());
    }
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let root = match (scenario, setup) {
        // A scenario of the test's own: the staged app's main.js.
        (Some(scenario), _) => {
            std::fs::write(staged.0.join("main.js"), scenario).unwrap();
            staged.0.clone()
        }
        (None, Some(s)) => staged.wrapper("frame/settings", s),
        (None, None) => staged.0.join("frame/settings"),
    };
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
    tree
}

// The elements of the graph itself (the grid and what is inside it, text nodes not counted): a render has a
// 50 ms budget, so days in a row with the same level are one element, not 371 elements.
fn activity_graph_elements(tree: &str) -> usize {
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains(r#":id[Str("st-prof-activity-grid")]"#)).unwrap_or_else(|| panic!("no grid: {tree}"));
    let indent = |l: &str| l.len() - l.trim_start().len();
    let depth = indent(lines[at]);
    1 + lines[at + 1..].iter().take_while(|l| indent(l) > depth).filter(|l| !l.trim_start().starts_with("text ")).count()
}

// The number in front of "<word>" in the tree's text, as the summary line writes it ("371 active days").
fn number_before(tree: &str, word: &str) -> usize {
    let end = tree.find(&format!(" {word}\"")).unwrap_or_else(|| panic!("no {word:?}: {tree}"));
    let digits: String = tree[..end].chars().rev().take_while(|c| c.is_ascii_digit() || *c == ',').collect::<Vec<_>>().into_iter().rev().filter(|c| *c != ',').collect();
    digits.parse().unwrap_or_else(|_| panic!("no number before {word:?}: {tree}"))
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    digits.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(",")
}

// A record with the same day (42 min, 3 sessions, 18.2k tokens) on every date a grid can hold.
fn full_record() -> String {
    let today = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 86_400) as i64;
    let days: serde_json::Map<String, Value> = (-420i64..=420)
        .map(|d| {
            let n = today + d; // days since 1970-01-01 around the test clock, UTC: any zone's grid lies inside this range
            let (y, m, day) = civil(n);
            (format!("{y:04}-{m:02}-{day:02}"), json!({"seconds": 2520, "sessions": 3, "tokens": 18200}))
        })
        .collect();
    json!({"version": 1, "days": days}).to_string()
}

fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

// The activity graph is a retained nested view of its own (so Profile's render stays under the 50 ms budget): it is
// described as its own entry, with `setup` run after its init.
fn describe_graph(cx: &mut TestAppContext, staged: &Staged, record: Option<&str>, setup: &str) -> String {
    let scenario = format!(
        "import {{ ActivityGraph }} from './frame/settings/activity.js';\nexport default class Scenario extends ActivityGraph {{ init(props, cx) {{ super.init({{ shown: true }}, cx); {setup} }} }}\n"
    );
    describe_activity(cx, staged, fixture(true, props(), updates("current", "current")), record, Some(&scenario), None)
}

#[gpui::test]
fn settings_profile_mounts_the_activity_graph_as_a_nested_view_and_stays_small(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, account) in [("signed in", account_value(&[("u1", "google.com", "vijay")], Some("u1"))), ("signed out", account_value(&[], None))] {
        let tree = describe_activity(cx, &staged, profile_values(account), Some(&full_record()), None, None);
        assert_eq!(tree.matches("\"st-prof-activity\"").count(), 1, "{label}: one slot for the graph: {tree}");
        // The graph is not part of Profile's own description: its grid, labels and summary are the nested view's.
        for text in ["st-prof-activity-grid", "st-prof-activity-summary", "st-prof-activity-empty", "last 12 months"] {
            assert!(!tree.contains(text), "{label}: {text:?} belongs to the graph's own render: {tree}");
        }
        // Profile alone is about a hundred elements (it was two hundred with the graph inside it).
        let elements = tree.lines().filter(|l| !l.trim_start().starts_with("text ")).count();
        assert!(elements <= 140, "{label}: Profile is {elements} elements: {tree}");
    }
}

#[gpui::test]
fn settings_profile_draws_the_53_by_7_activity_grid_with_its_empty_state_and_no_tooltip(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for label in ["no record"] {
        let tree = describe_graph(cx, &staged, None, "");
        for text in ["st-prof-activity-graph", "st-prof-activity-grid", "Agent activity \u{b7} this computer", "last 12 months", "Mon", "Wed", "Fri", "st-prof-activity-empty", "No agent activity recorded yet", " \u{b7} starts with your first agent session"] {
            assert!(tree.contains(text), "{label}: {text:?}: {tree}");
        }
        // An empty year is 53 one-run columns, six row gaps and the grid: 60 elements, not 371 (the 50 ms render budget).
        let elements = activity_graph_elements(&tree);
        assert!(elements <= 80, "{label}: the graph is {elements} elements: {tree}");
        assert!(!tree.contains("st-prof-activity-cell-"), "{label}: {tree}");
        for text in ["st-prof-activity-summary", "st-prof-activity-legend-", "st-prof-activity-tip"] {
            assert!(!tree.contains(text), "{label}: the empty state has no {text:?}: {tree}");
        }
    }
}

#[gpui::test]
fn settings_profile_activity_shows_the_summary_the_legend_and_a_tooltip_on_hover(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let record = full_record();
    let tree = describe_graph(cx, &staged, Some(&record), "");
    // Every day of the grid up to today (365 to 371 of them) has the record's 42 minutes, in one streak.
    let cells = number_before(&tree, "active days");
    assert!((365..=371).contains(&cells), "{cells} days: {tree}");
    for (i, text) in [format!("{} min", grouped(cells * 42)), "longest streak".to_owned(), format!("{cells} days")].iter().enumerate() {
        assert!(tree.contains(text.as_str()), "{i} {text:?}: {tree}");
    }
    let elements = activity_graph_elements(&tree);
    assert!(elements <= 80, "the graph is {elements} elements: {tree}");
    for text in ["st-prof-activity-summary", "st-prof-activity-legend-0", "st-prof-activity-legend-4", "less", "more"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    assert!(!tree.contains("st-prof-activity-empty") && !tree.contains("No agent activity recorded yet") && !tree.contains("st-prof-activity-tip"), "{tree}");
    // Hovering today's cell (the last column, this weekday's row) shows its day.
    let hover = "const today = new Date(); this.activityHover = [52, today.getDay()];";
    let tree = describe_graph(cx, &staged, Some(&record), hover);
    for text in ["st-prof-activity-tip", "42 min", "3 sessions", "18.2k tokens"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
}

#[gpui::test]
fn settings_profile_activity_treats_a_damaged_or_foreign_file_as_no_record(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for record in ["{not json", "", "null", "[]", r#"{"version":2,"days":{"2026-11-03":{"seconds":600}}}"#, r#"{"version":1,"days":[]}"#, r#"{"version":1,"days":{"bad":{"seconds":600},"2026-11-03":5}}"#] {
        let tree = describe_graph(cx, &staged, Some(record), "");
        assert!(tree.contains("No agent activity recorded yet") && tree.contains("st-prof-activity-grid"), "{record:?}: {tree}");
        assert!(!tree.contains("st-prof-activity-summary"), "{record:?}: {tree}");
    }
}

// The graph's pure parts, asked of the mod's own module through a probe scenario.
// Each probe is its own scenario, so its own render: a render has a 50 ms budget (the Windows runner is slow), and
// the date work of the grid alone is hundreds of Date objects. `{body}` is the object literal the scenario reports.
fn activity_probe(body: &str) -> String {
    format!(
        r#"
import Real from './frame/settings/main.js';
import {{ div }} from 'gpui-kit';
import {{ theme }} from 'h0x';
import {{ tooltip, levelOf, levelColors, minutesOf, short, summarize, gridDays, parseActivity, geometry, cellAt, monthColumns, columnRuns, tipLeft, tipWidth }} from './frame/settings/activity.js';
export default class Scenario extends Real {{
  render(cx) {{
    const probe = {body};
    return super.render(cx).child(div().child('PROBE ' + JSON.stringify(probe) + ' END'));
  }}
}}
"#
    )
}

// The grid's days: one gridDays call, everything about the 371 days.
const ACTIVITY_PROBE_GRID: &str = r#"(() => {
      const sat = new Date(2026, 10, 14), grid = gridDays(sat), months = monthColumns(grid);
      return {
        summary: summarize(grid, { '2026-11-14': { seconds: 3600 }, '2026-11-13': { seconds: 600 }, '2026-11-12': { seconds: 60 }, '2026-11-10': { seconds: 120 } }),
        slots: grid.flat().length,
        real: grid.flat().filter(Boolean).length,
        first: grid[0][0].toDateString(),
        months: [months.length, months[0], months.at(-1), months[10]],
        fit: [634, 900, 1260].map((row) => {
          const g = geometry(row), last = 52 * g.step;
          return { lastEnd: last + g.cell <= g.width + 1e-9, centre: cellAt(last + g.cell / 2, g.cell / 2, g), lastMonthX: months.at(-1)[0] * g.step <= last };
        }),
      };
    })()"#;

// The geometry: the cell step, hit-testing, the tooltip's place and a column's runs. No dates.
const ACTIVITY_PROBE_GEOMETRY: &str = r#"(() => {
      const g634 = geometry(634);
      return {
        runs: columnRuns([[1, 1, 1, 1, 1, 1, 1], [1, 1, 1, null, null, null, null]].map((w) => w.map((x) => (x ? {} : null))), [[0, 0, 2, 2, 2, 0, 3], [1, 1, 1, 0, 0, 0, 0]]),
        // Whatever the step (10, 12.5 and 13.64 px): every week's column maps back to itself, the last is week 52,
        // and the edge of the grid and below it are nothing.
        round: [10, 12.5, 13.64].map((step) => {
          const g = { cell: step - 2, step, width: 53 * step - 2, height: 7 * step - 2 };
          return {
            weeks: [...Array(53).keys()].every((w) => cellAt(w * step + g.cell / 2, g.cell / 2, g)?.[0] === w),
            last: cellAt(52 * step + g.cell / 2, 3, g)?.[0],
            edge: [cellAt(g.width, 3, g), cellAt(g.width + 5, 3, g), cellAt(3, g.height, g), cellAt(-1, 3, g)],
          };
        }),
        // The tooltip is centred on its column and always inside the grid.
        tips: (() => {
          const tip = tipWidth(['Tue 3 Nov 2026', '42 min', '3 sessions', '18.2k tokens']);
          const lefts = [...Array(53).keys()].map((w) => tipLeft(w, g634, tip));
          return { inside: lefts.every((l) => l >= 0 && l + tip <= g634.width + 1e-9), first: lefts[0], centred: Math.abs(lefts[26] - (26 * g634.step + g634.step / 2 - tip / 2)) < 1e-9, last: Math.abs(lefts[52] - (g634.width - tip)) < 1e-9, wide: tip > 250 && tip < 450 };
        })(),
        geo: [g634, geometry(700), geometry(900), geometry(1260), geometry(NaN), geometry(10)].map((g) => ({ cell: +g.cell.toFixed(3), step: +g.step.toFixed(3), width: +g.width.toFixed(3) })),
        at: [[0, 0], [8.9, 8.9], [9.5, 3], [11, 0], [52 * 11 + 4, 6 * 11 + 4], [581, 0], [-1, 0], [26 * 11 + 2, 3 * 11 + 5], [3, 75], [NaN, 1], [2, 9.5]].map(([x, y]) => cellAt(x, y, g634)),
      };
    })()"#;

// The values: tooltip text, levels, minutes, colours, short numbers and parsing.
const ACTIVITY_PROBE_VALUES: &str = r#"(() => {
      const day = { seconds: 2520, sessions: 3, tokens: 18200 };
      return {
        tip: tooltip(new Date(2026, 10, 3), day),
        tipOne: tooltip(new Date(2026, 10, 3), { seconds: 60, sessions: 1, tokens: 0 }),
        tipNone: tooltip(new Date(2026, 10, 3), undefined),
        levels: [0, 1, 14, 15, 59, 60, 179, 180, 1000].map(levelOf),
        minutes: [0, 1, 89, 90, 3600].map((seconds) => minutesOf({ seconds })),
        colors: levelColors(theme()),
        short: [999, 1000, 18200, 999999, 1000000, 1250000].map(short),
        parsed: [parseActivity(null), parseActivity('{not json'), parseActivity('{"version":2,"days":{}}'),
          parseActivity('{"version":1,"days":{"2026-11-03":{"seconds":5,"sessions":-1,"tokens":"x"},"bad":{"seconds":9}}}')],
      };
    })()"#;

#[gpui::test]
fn settings_activity_graph_levels_colours_tooltip_and_parsing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The Info page: the probe asks the module's pure helpers and does not draw the 371-cell grid.
    let mut p = props();
    p["section"] = json!("info");
    let values = fixture(true, p, updates("current", "current"));
    let colors = values["theme"].clone();
    // Three scenarios, three renders; their reports are one object for the assertions below.
    let mut probe = serde_json::Map::new();
    for body in [ACTIVITY_PROBE_GRID, ACTIVITY_PROBE_GEOMETRY, ACTIVITY_PROBE_VALUES] {
        let tree = describe_activity(cx, &staged, values.clone(), None, Some(&activity_probe(body)), None);
        let report = tree.split("PROBE ").nth(1).and_then(|t| t.split(" END").next()).unwrap_or_else(|| panic!("{tree}"));
        // The tree prints a text node as a Rust debug string: undo its escapes (\" and \\) to get the JSON back.
        let report = serde_json::from_str::<String>(&format!("\"{report}\"")).unwrap_or_else(|e| panic!("{e}: {report}"));
        let report: Value = serde_json::from_str(&report).unwrap_or_else(|e| panic!("{e}: {report}"));
        probe.extend(report.as_object().unwrap().clone());
    }
    let probe = Value::Object(probe);
    assert_eq!(probe["tip"], json!(["Tue 3 Nov 2026", "42 min", "3 sessions", "18.2k tokens"]));
    assert_eq!(probe["tipOne"], json!(["Tue 3 Nov 2026", "1 min", "1 session"]), "tokens are left out when 0");
    assert_eq!(probe["tipNone"], json!(["Tue 3 Nov 2026", "0 min", "0 sessions"]));
    // 0 / 1-14 / 15-59 / 60-179 / 180+ minutes.
    assert_eq!(probe["levels"], json!([0, 1, 1, 2, 2, 3, 3, 4, 4]));
    assert_eq!(probe["minutes"], json!([0, 1, 1, 2, 60]), "any time at all counts as a minute");
    assert_eq!(probe["short"], json!(["999", "1k", "18.2k", "1M", "1M", "1.3M"]));
    assert_eq!(probe["summary"], json!({"minutes": 73, "active": 4, "longest": 3}));
    // A Saturday ends the grid: all 371 days are real and the first is the Sunday 52 weeks before its week.
    assert_eq!((probe["slots"].clone(), probe["real"].clone()), (json!(371), json!(371)));
    assert_eq!(probe["first"], json!("Sun Nov 09 2025"));
    assert_eq!(probe["parsed"], json!([{}, {}, {}, {"2026-11-03": {"seconds": 5, "sessions": 0, "tokens": 0, "by_agent": {}, "cost_usd": 0, "saved": 0}}]));
    // A column is runs of days in a row with the same level (days after today are not drawn).
    assert_eq!(probe["runs"], json!([[[2, 0], [3, 2], [1, 0], [1, 3]], [[3, 1]]]));
    // One geometry: 9 px cells and a 2 px gap at the 634 px column; a wider row grows the cells to fill it (700: 53 columns
    // of 12.245 less one gap = 647 = 700 - 53); the clamp stops at 14 px (left-aligned); an unknown width is the
    // standard one; a tiny one keeps the smallest cell.
    assert_eq!(probe["geo"], json!([
        {"cell": 9, "step": 11, "width": 581},
        {"cell": 10.245, "step": 12.245, "width": 647},
        {"cell": 14, "step": 16, "width": 846},
        {"cell": 14, "step": 16, "width": 846},
        {"cell": 9, "step": 11, "width": 581},
        {"cell": 6, "step": 8, "width": 422},
    ]));
    // Whatever the width, the last column ends inside the grid, its centre is week 52, and the last month's label is not past it.
    let fit = json!({"lastEnd": true, "centre": [52, 0], "lastMonthX": true});
    assert_eq!(probe["fit"], json!([fit, fit, fit]));
    // Placed by week * step, so every step round-trips: each column to itself, the last to week 52, and the grid's edge to nothing.
    let round = json!({"weeks": true, "last": 52, "edge": [null, null, null, null]});
    assert_eq!(probe["round"], json!([round, round, round]));
    // The tooltip is centred on its column and always inside the grid (the first and last columns are held at its edges).
    assert_eq!(probe["tips"], json!({"inside": true, "first": 0, "centred": true, "last": true, "wide": true}));
    // The pointer maps to the drawn cell: first, middle and last columns, rows, gaps and outside.
    assert_eq!(probe["at"], json!([[0, 0], [0, 0], null, [1, 0], [52, 6], null, null, [26, 3], null, null, null]));
    // Each month's label is over the column holding its 1st: Dec 2025 in week 3 ... Nov 2026 in week 51 (Oct in week 46).
    assert_eq!(probe["months"], json!([12, [3, "Dec"], [51, "Nov"], [46, "Oct"]]));
    // Level 0 is the border, level 4 the accent, 1-3 the accent mixed over the popover (40%, 62%, 82%).
    let hex = |name: &str| {
        let v = colors[name].as_str().unwrap().to_owned();
        let n = u32::from_str_radix(&v[1..7], 16).unwrap();
        [(n >> 16) & 255, (n >> 8) & 255, n & 255]
    };
    let (accent, popover) = (hex("accent"), hex("popover"));
    let mixed = |share: f64| {
        let c: Vec<String> = (0..3).map(|i| format!("{:02x}", (f64::from(accent[i]) * share + f64::from(popover[i]) * (1.0 - share)).round() as u32)).collect();
        format!("#{}", c.concat())
    };
    assert_eq!(probe["colors"], json!([colors["border"], mixed(0.4), mixed(0.62), mixed(0.82), colors["accent"]]));
}

#[gpui::test]
fn settings_profile_and_info_keep_every_id(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_in = describe_activity(cx, &staged, profile_values(account_value(&[("u1", "google.com", "vijay")], Some("u1"))), None, None, None);
    for id in [
        "st-acct-name", "st-acct-email", "st-acct-provider", "st-acct-switch", "st-acct-signout", "st-prof-tokens", "st-prof-observe", "st-prof-pii", "st-prof-pairing",
        "st-prof-remote", "st-acct-remove-row", "st-acct-remove", "st-s-profile", "st-s-look", "st-s-info", "st-feedback",
    ] {
        assert!(signed_in.contains(id), "{id}: {signed_in}");
    }
    let order = |tree: &str, parts: &[&str]| parts.iter().map(|p| tree.find(p).unwrap_or_else(|| panic!("{p}: {tree}"))).collect::<Vec<_>>();
    let at = order(&signed_in, &["st-acct-name", "st-prof-activity", "Included with your account", "This computer"]);
    assert!(at.windows(2).all(|w| w[0] < w[1]), "header, activity, Included, This computer: {at:?}");
    let mut p = props();
    p["section"] = json!("info");
    let info = describe_activity(cx, &staged, fixture(true, p, updates("current", "current")), None, None, None);
    for id in ["st-info-version", "st-info-learn", "st-info-install", "st-info-docs", "st-info-feedback", "st-info-pavii", "st-info-buckleson", "st-analytics", "st-analytics-info"] {
        assert!(info.contains(id), "{id}: {info}");
    }
    assert!(info.contains("Usage, agent and prompt data with secrets removed, plus failure reports. Tap i for details."), "{info}");
}

// The Tokens card under the activity graph. `days` is a JS list of [days ago, day] pairs, dated by the scenario with
// the local clock (like the app) and read through the same parser as the file; `period` is the card's period.
fn describe_tokens(cx: &mut TestAppContext, staged: &Staged, days: &str, period: &str) -> String {
    let scenario = format!(
        "import {{ ActivityGraph, parseActivity }} from './frame/settings/activity.js';\n\
         const p = (x) => String(x).padStart(2, '0');\n\
         const ago = (n) => {{ const d = new Date(); d.setDate(d.getDate() - n); return `${{d.getFullYear()}}-${{p(d.getMonth() + 1)}}-${{p(d.getDate())}}`; }};\n\
         export default class Scenario extends ActivityGraph {{\n\
           init(props, cx) {{ super.init({{ shown: true }}, cx); this.tokenPeriod = '{period}'; }}\n\
           refresh() {{ const days = {{}}; for (const [n, v] of {days}) days[ago(n)] = v; this.activity = {{ days: parseActivity(JSON.stringify({{ version: 1, days }})) }}; }}\n\
         }}\n"
    );
    describe_activity(cx, staged, fixture(true, props(), updates("current", "current")), None, Some(&scenario), None)
}

// The daily record books the Token Saver once a day and stores the live lifetime total at that moment
// (saved_total_at). Saved adds the live total above that snapshot to every period (never below 0 after a counter reset,
// never counting booked tokens twice); with no snapshot only All time takes the live total (max(live, booked)).
// Refresh is always on the card.
#[gpui::test]
fn settings_profile_tokens_card_saved_adds_the_live_total_above_the_snapshot_and_has_a_refresh_button(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let booked = "[[0, { tokens: 2000, saved: 1000 }]]";
    for (period, live, at, record, want) in [
        ("today", "1500", "1000", booked, "1,500 tokens (~$0.00) \u{b7} 43%"),
        ("all", "1500", "1000", booked, "1,500 tokens (~$0.00) \u{b7} 43%"),
        ("today", "1000", "1000", booked, "1,000 tokens (~$0.00) \u{b7} 33%"),
        ("today", "400", "1000", booked, "1,000 tokens (~$0.00) \u{b7} 33%"),
        ("today", "null", "1000", booked, "1,000 tokens (~$0.00) \u{b7} 33%"),
        // No snapshot: Today takes nothing, All time is the live total or the booked days.
        ("today", "1500", "null", booked, "1,000 tokens (~$0.00) \u{b7} 33%"),
        ("all", "1500", "null", booked, "1,500 tokens (~$0.00) \u{b7} 43%"),
        ("all", "400", "null", booked, "1,000 tokens (~$0.00) \u{b7} 33%"),
        ("all", "3000", "null", "[]", "3,000 tokens (~$0.01) \u{b7} 100%"),
        ("today", "3000", "null", "[]", "0 tokens (~$0.00) \u{b7} 0%"),
    ] {
        let scenario = format!(
            "import {{ ActivityGraph, parseActivity }} from './frame/settings/activity.js';
             const p = (x) => String(x).padStart(2, '0');
             const ago = (n) => {{ const d = new Date(); d.setDate(d.getDate() - n); return `${{d.getFullYear()}}-${{p(d.getMonth() + 1)}}-${{p(d.getDate())}}`; }};
             export default class Scenario extends ActivityGraph {{
               init(props, cx) {{ super.init({{ shown: true }}, cx); this.tokenPeriod = '{period}'; }}
               refresh() {{ const days = {{}}; for (const [n, v] of {record}) days[ago(n)] = v; this.activity = {{ days: parseActivity(JSON.stringify({{ version: 1, days }})), savedTotalAt: {at} }}; this.liveSaved = {live}; }}
             }}
"
        );
        let tree = describe_activity(cx, &staged, fixture(true, props(), updates("current", "current")), None, Some(&scenario), None);
        assert_eq!(text_under(&tree, "st-prof-tokens-saved"), format!("text {want:?}"), "{period} {live} {at} {record}: {tree}");
        assert!(tree.contains("st-prof-tokens-refresh") && tree.contains("\"Refresh\""), "{live}: {tree}");
    }
}

// The real read: the file's saved_total_at is the snapshot; a bad one is none.
#[gpui::test]
fn settings_profile_tokens_card_reads_saved_total_at_from_the_file(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let reply = Some(gate_stats_reply(0, r#"{"tokens_saved":1500,"outputs":1}"#));
    // All time: booked 1,000 plus the live 1,500 above the snapshot; a reset (snapshot at or above live) adds 0; a bad
    // or missing snapshot is none, so All time is the live total.
    for (at, want) in [("1000", "1,500 tokens"), ("1500", "1,000 tokens"), ("2000", "1,000 tokens"), ("\"x\"", "1,500 tokens"), ("-1", "1,500 tokens"), ("1.5", "1,500 tokens"), ("null", "1,500 tokens")] {
        let record = format!(r#"{{"version":1,"saved_total_at":{at},"days":{{"2026-01-01":{{"tokens":2000,"saved":1000}}}}}}"#);
        let (tree, _) = describe_graph_replying(cx, &staged, Some(&record), reply.clone(), true, "this.tokenPeriod = 'all';");
        let got = text_under(&tree, "st-prof-tokens-saved");
        assert!(got.starts_with(&format!("text \"{want}")), "{at}: {got}: {tree}");
    }
}

// `describe_tokens` with the live lifetime total `live` (a JS value) as the last read left it.
fn describe_tokens_live(cx: &mut TestAppContext, staged: &Staged, days: &str, period: &str, live: &str) -> String {
    let scenario = format!(
        "import {{ ActivityGraph, parseActivity }} from './frame/settings/activity.js';\n\
         const p = (x) => String(x).padStart(2, '0');\n\
         const ago = (n) => {{ const d = new Date(); d.setDate(d.getDate() - n); return `${{d.getFullYear()}}-${{p(d.getMonth() + 1)}}-${{p(d.getDate())}}`; }};\n\
         export default class Scenario extends ActivityGraph {{\n\
           init(props, cx) {{ super.init({{ shown: true }}, cx); this.tokenPeriod = '{period}'; }}\n\
           refresh() {{ const days = {{}}; for (const [n, v] of {days}) days[ago(n)] = v; this.activity = {{ days: parseActivity(JSON.stringify({{ version: 1, days }})) }}; this.liveSaved = {live}; }}\n\
         }}\n"
    );
    describe_activity(cx, staged, fixture(true, props(), updates("current", "current")), None, Some(&scenario), None)
}

// The real graph (its own refresh) with `record` as the activity file (None: no file) and `gate` as the answer to
// `gate stats --json` (None: the core rejects the call); `shown` and `setup` go to its init. Returns the description
// and the calls made.
fn describe_graph_replying(cx: &mut TestAppContext, staged: &Staged, record: Option<&str>, gate: Option<Value>, shown: bool, setup: &str) -> (String, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies.insert("fixture-unused".into(), Value::Null);
    // None: the core rejects the call (the mock's own default would answer 0 saved).
    calls.borrow_mut().replies.insert("gate stats --json".into(), gate.unwrap_or_else(|| gate_stats_reply(1, "")));
    if let Some(text) = record {
        calls.borrow_mut().files.insert("/fixture/app/usage/activity.json".into(), text.into());
    }
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(fixture(true, props(), updates("current", "current")), calls.clone()))
        .unwrap();
    let scenario = format!(
        "import {{ ActivityGraph }} from './frame/settings/activity.js';\nexport default class Scenario extends ActivityGraph {{ init(props, cx) {{ super.init({{ shown: {shown} }}, cx); {setup} }} }}\n"
    );
    std::fs::write(staged.0.join("main.js"), scenario).unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), staged.0.clone(), policy, window, cx))
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    (tree, calls)
}

// The whole number at the start of the Saved row ("1,500 tokens ..."); None for a dash.
fn saved_tokens(tree: &str) -> Option<u64> {
    let text = text_under(tree, "st-prof-tokens-saved").strip_prefix("text \"")?;
    text.split(' ').next()?.replace(',', "").parse().ok()
}

// Through the real refresh: one `gate stats` call, and Saved is the booked 1,000 plus whatever of the live total is
// above it, on both sides of the booked sum; a missing, bad, negative, partial or unsafe answer adds nothing.
#[gpui::test]
fn settings_profile_tokens_card_reads_the_live_total_from_gate_stats_with_odd_answers(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let record = r#"{"version":1,"days":{"2026-01-01":{"tokens":1000,"saved":600},"2026-01-02":{"tokens":1000,"saved":400}}}"#;
    let booked = "1,000 tokens (~$0.00) \u{b7} 33%";
    let ok = |n: &str| Some(gate_stats_reply(0, &format!(r#"{{"tokens_saved":{n},"outputs":1}}"#)));
    let cases = [
        (ok("1500"), "1,500 tokens (~$0.00) \u{b7} 43%"),
        (ok("1001"), "1,001 tokens (~$0.00) \u{b7} 33%"),
        (ok("1000"), booked),
        // A counter reset: below the booked sum adds 0.
        (ok("999"), booked),
        (ok("0"), booked),
        (ok("-5"), booked),
        (ok("1.5"), booked),
        (ok("9007199254740992"), booked),
        (ok("9007199254740991"), "9,007,199,254,740,991 tokens (~$27,021,597,764.22) \u{b7} 99%"),
        (Some(gate_stats_reply(0, r#"{"tokens_saved":5000}"#)), booked),
        (Some(gate_stats_reply(0, "not json")), booked),
        (Some(gate_stats_reply(0, "")), booked),
        (Some(gate_stats_reply(2, "")), booked),
        (None, booked),
    ];
    for (gate, want) in cases {
        let label = format!("{gate:?}");
        let (tree, calls) = describe_graph_replying(cx, &staged, Some(record), gate, true, "this.tokenPeriod = 'all';");
        assert_eq!(text_under(&tree, "st-prof-tokens-saved"), format!("text {want:?}"), "{label}: {tree}");
        assert_eq!(gate_stats_calls(&calls), 1, "{label}: {:?}", calls.borrow().cores);
        assert_eq!(text_under(&tree, "st-prof-tokens-refresh"), "text \"Refresh\"", "{label}: done loading: {tree}");
        let elements = tokens_card_lines(&tree).iter().filter(|l| !l.trim_start().starts_with("text ")).count();
        assert!(elements <= 30, "{label}: the card is {elements} elements: {tree}");
    }
}

// A day whose `saved` is not a whole positive number books 0, so the live total covers it; NaN and Infinity never
// show.
#[gpui::test]
fn settings_profile_tokens_card_corrupt_saved_fields_count_as_unbooked(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let record = r#"{"version":1,"days":{
        "2026-01-01":{"tokens":10,"saved":"x"},
        "2026-01-02":{"tokens":10,"saved":-5},
        "2026-01-03":{"tokens":10,"saved":null},
        "2026-01-04":{"tokens":10,"saved":{}},
        "2026-01-05":{"tokens":10,"saved":1e400},
        "2026-01-06":{"tokens":10,"saved":200}}}"#;
    for (gate, want) in [
        (gate_stats_reply(0, r#"{"tokens_saved":700,"outputs":1}"#), "700 tokens (~$0.00) \u{b7} 92%"),
        (gate_stats_reply(0, r#"{"tokens_saved":150,"outputs":1}"#), "200 tokens (~$0.00) \u{b7} 77%"),
        (gate_stats_reply(1, ""), "200 tokens (~$0.00) \u{b7} 77%"),
    ] {
        let (tree, _) = describe_graph_replying(cx, &staged, Some(record), Some(gate.clone()), true, "this.tokenPeriod = 'all';");
        assert_eq!(text_under(&tree, "st-prof-tokens-saved"), format!("text {want:?}"), "{gate}: {tree}");
        assert!(!tree.contains("NaN") && !tree.contains("Infinity"), "{gate}: {tree}");
    }
}

// No activity file: the other rows are dashes, Saved is the whole live total, or a dash without one.
#[gpui::test]
fn settings_profile_tokens_card_live_total_without_an_activity_file(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let dash = format!("text {:?}", "\u{2014}");
    let reply = gate_stats_reply(0, r#"{"tokens_saved":3000,"outputs":1}"#);
    let (tree, calls) = describe_graph_replying(cx, &staged, None, Some(reply), true, "this.tokenPeriod = 'all';");
    assert_eq!(text_under(&tree, "st-prof-tokens-saved"), "text \"3,000 tokens (~$0.01) \u{b7} 100%\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-used"), dash, "{tree}");
    assert_eq!(gate_stats_calls(&calls), 1, "{:?}", calls.borrow().cores);
    for gate in [Some(gate_stats_reply(2, "")), Some(gate_stats_reply(0, "{}")), None] {
        let label = format!("{gate:?}");
        let (tree, _) = describe_graph_replying(cx, &staged, None, gate, true, "this.tokenPeriod = 'all';");
        assert_eq!(text_under(&tree, "st-prof-tokens-saved"), dash, "{label}: {tree}");
    }
}

// Refresh while a read is in flight asks nothing more; the button reads Refreshing... until the read ends.
#[gpui::test]
fn settings_profile_tokens_card_refresh_runs_one_read_at_a_time(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let reply = gate_stats_reply(0, r#"{"tokens_saved":3000,"outputs":1}"#);
    // super.init's own read is in flight: two more presses join it.
    let (tree, calls) = describe_graph_replying(cx, &staged, None, Some(reply.clone()), true, "this.refresh(); this.refresh();");
    assert_eq!(gate_stats_calls(&calls), 1, "{:?}", calls.borrow().cores);
    assert_eq!(text_under(&tree, "st-prof-tokens-refresh"), "text \"Refresh\"", "{tree}");
    // Hidden (nothing read yet) with a read marked in flight: the label says so and pressing asks nothing.
    let (tree, calls) = describe_graph_replying(cx, &staged, None, Some(reply), false, "this.refreshing = true; this.refresh();");
    assert_eq!(text_under(&tree, "st-prof-tokens-refresh"), "text \"Refreshing\u{2026}\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-saved"), format!("text {:?}", "\u{2014}"), "{tree}");
    assert_eq!(gate_stats_calls(&calls), 0, "{:?}", calls.borrow().cores);
}

// The live part is added once: All time is exactly max(live, booked) and no period is above it or below its own
// booked days; shorter periods never show more than longer ones.
#[gpui::test]
fn settings_profile_tokens_card_adds_the_unbooked_live_part_once_per_period(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let days = "[[0, { tokens: 1000, saved: 100 }], [3, { saved: 200 }], [20, { saved: 300 }], [100, { saved: 400 }]]";
    let booked = [("today", 100u64), ("week", 300), ("month", 600), ("all", 1000)];
    for live in [0u64, 999, 1000, 1001, 1500, 9_007_199_254_740_991] {
        let all = live.max(1000);
        let mut last = 0;
        for (period, own) in booked {
            let tree = describe_tokens_live(cx, &staged, days, period, &live.to_string());
            let saved = saved_tokens(&tree).unwrap_or_else(|| panic!("{live} {period}: {tree}"));
            assert!((own..=all).contains(&saved) && saved >= last, "{live} {period}: {saved} (booked {own}, all {all}): {tree}");
            assert!(saved - own <= all - 1000, "{live} {period}: the live part is added at most once: {saved}: {tree}");
            if period == "all" {
                assert_eq!(saved, all, "{live}: all time is booked plus the unbooked part: {tree}");
            }
            last = saved;
        }
    }
}

// The live remainder above the booked sum is what the record never booked: history older than the 371 kept days, or
// a lifetime from before the record. It belongs to All time, not to Today or 7 days.
#[gpui::test]
fn settings_profile_tokens_card_today_and_week_do_not_take_the_all_time_remainder(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let days = "[[0, { tokens: 1000, saved: 100 }], [3, { saved: 200 }], [20, { saved: 300 }], [100, { saved: 400 }]]";
    for (period, want) in [("all", 1_000_000u64), ("today", 100), ("week", 300)] {
        let tree = describe_tokens_live(cx, &staged, days, period, "1000000");
        assert_eq!(saved_tokens(&tree), Some(want), "{period}: activity.js tokensCard adds the all-time live remainder to every period: {tree}");
    }
}

const TOKEN_DAYS: &str = r#"[
  [0, { tokens: 1500, by_agent: { claude: 1000, codex: 500 }, cost_usd: 0.5, saved: 300 }],
  [3, { tokens: 2000, by_agent: { claude: 2000 }, cost_usd: 1.25, saved: 700 }],
  [7, { tokens: 50, by_agent: { claude: 50 } }],
  [10, { tokens: 5000, by_agent: { codex: 4000, zed: 1000 }, cost_usd: 2, saved: 0 }],
  [29, { tokens: 10, by_agent: { claude: 10 } }],
  [30, { tokens: 20, by_agent: { codex: 20 } }],
  [35, { tokens: 100000, by_agent: { claude: 100000 }, cost_usd: 10, saved: 20000 }],
  [-1, { tokens: 999999, by_agent: { claude: 999999 }, cost_usd: 99, saved: 999 }]
]"#;

#[gpui::test]
fn settings_profile_tokens_card_sums_each_period_over_forty_days_and_splits_by_agent(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let cases: [(&str, &[&str], &[&str]); 4] = [
        ("today", &["1,500 tokens", "Claude Code", "Codex", "$0.50", "300 tokens (~$0.00) \u{b7} 17%"], &["zed", "$1.75"]),
        ("week", &["3,500 tokens", "$1.75", "1,000 tokens (~$0.00) \u{b7} 22%"], &["zed"]),
        ("month", &["8,560 tokens", "$3.75", "1,000 tokens (~$0.00) \u{b7} 10%", "st-prof-tokens-agent-zed", "\"3,060\"", "\"4,500\""], &[]),
        ("all", &["108,580 tokens", "$13.75", "21,000 tokens (~$0.06) \u{b7} 16%", "\"103,060\"", "\"4,520\""], &[]),
    ];
    for (period, present, absent) in cases {
        let tree = describe_tokens(cx, &staged, TOKEN_DAYS, period);
        for text in ["st-prof-tokens", "Tokens", "Today", "7 days", "30 days", "All time", "API-equivalent est.", "Counted for agents started in HyperOx."] {
            assert!(tree.contains(text), "{period}: {text:?}: {tree}");
        }
        for text in present {
            assert!(tree.contains(text), "{period}: {text:?}: {tree}");
        }
        for text in absent {
            assert!(!tree.contains(text), "{period}: {text:?} must not be there: {tree}");
        }
        // The future day never counts.
        assert!(!tree.contains("999,999") && !tree.contains("$99"), "{period}: {tree}");
    }
}

#[gpui::test]
fn settings_profile_tokens_card_defaults_to_today_and_shows_dashes_without_a_record(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe_graph(cx, &staged, Some(&full_record()), "");
    assert!(tree.contains("st-prof-tokens-used") && tree.contains("18,200 tokens"), "today is the default: {tree}");
    for record in [None, Some(""), Some("{not json"), Some(r#"{"version":1,"days":{}}"#)] {
        let tree = describe_graph(cx, &staged, record, "");
        for id in ["st-prof-tokens", "st-prof-tokens-today", "st-prof-tokens-all"] {
            assert!(tree.contains(id), "{record:?}: {id}: {tree}");
        }
        assert!(tree.matches("\"\u{2014}\"").count() == 3 && !tree.contains(" tokens"), "{record:?}: {tree}");
        assert!(!tree.contains("st-prof-tokens-agent-") && !tree.contains("NaN"), "{record:?}: {tree}");
    }
}

#[gpui::test]
fn settings_profile_tokens_card_counts_bad_values_as_zero_and_groups_big_numbers(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let record = r#"{"version":1,"days":{
        "2026-01-01":{"tokens":-5,"saved":"x","cost_usd":-1,"by_agent":{"claude":-3,"codex":"7"}},
        "2026-01-02":{"tokens":1234567,"cost_usd":0.004,"by_agent":{"claude":1234567}},
        "2026-01-03":{"tokens":null,"cost_usd":"1","by_agent":[1,2]}}}"#;
    let tree = describe_graph(cx, &staged, Some(record), "this.tokenPeriod = 'all';");
    for text in ["1,234,567 tokens", "\"1,234,567\"", "Claude Code", "<$0.01", "0 tokens (~$0.00) \u{b7} 0%"] {
        assert!(tree.contains(text), "{text:?}: {tree}");
    }
    assert!(!tree.contains("Codex") && !tree.contains("NaN") && !tree.contains("undefined"), "{tree}");
}

#[gpui::test]
fn settings_profile_tokens_card_saved_percent_with_zero_used_and_zero_saved(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (days, saved) in [
        ("[[0, { tokens: 0, saved: 500 }]]", "500 tokens (~$0.00) \u{b7} 100%"),
        ("[[0, { tokens: 500 }]]", "0 tokens (~$0.00) \u{b7} 0%"),
        ("[[0, { tokens: 0 }]]", "0 tokens (~$0.00) \u{b7} 0%"),
        ("[[0, { tokens: 1, saved: 2000000 }]]", "2,000,000 tokens (~$6.00) \u{b7} 99%"),
    ] {
        let tree = describe_tokens(cx, &staged, days, "today");
        assert!(tree.contains(saved) && !tree.contains("NaN"), "{days}: {saved:?}: {tree}");
    }
}

// The text line drawn inside the element `id` (the `text "..."` line under it).
fn text_under<'a>(tree: &'a str, id: &str) -> &'a str {
    let mut lines = tree.lines().skip_while(|l| !l.contains(&format!(":id[Str({id:?})]")));
    lines.next().unwrap_or_else(|| panic!("no {id:?}: {tree}"));
    lines.next().map(str::trim).unwrap_or_default()
}

// The Tokens card's own lines: its root and everything drawn inside it.
fn tokens_card_lines(tree: &str) -> Vec<&str> {
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains(r#":id[Str("st-prof-tokens")]"#)).unwrap_or_else(|| panic!("no card: {tree}"));
    let indent = |l: &str| l.len() - l.trim_start().len();
    let depth = indent(lines[at]);
    std::iter::once(lines[at]).chain(lines[at + 1..].iter().copied().take_while(|l| indent(l) > depth)).collect()
}

// Each period button is clicked through its own handler (captured as the card draws it): the card redraws with that
// period's numbers and marks that button, and clicking Today again goes back.
#[gpui::test]
fn settings_profile_tokens_card_period_buttons_redraw_the_card_when_clicked(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let scenario = format!(
        "import {{ ActivityGraph, parseActivity }} from './frame/settings/activity.js';\n\
         const p = (x) => String(x).padStart(2, '0');\n\
         const ago = (n) => {{ const d = new Date(); d.setDate(d.getDate() - n); return `${{d.getFullYear()}}-${{p(d.getMonth() + 1)}}-${{p(d.getDate())}}`; }};\n\
         export default class Scenario extends ActivityGraph {{\n\
           init(props, cx) {{\n\
             super.init({{ shown: true }}, cx);\n\
             this.clicks = {{}};\n\
             this.queue = ['week', 'month', 'all', 'today'];\n\
             cx.timer.every(50, (cx) => {{ const click = this.clicks[this.queue[0]]; if (!click) return; this.queue.shift(); this.clicks = {{}}; click(null, cx); }});\n\
           }}\n\
           refresh() {{ const days = {{}}; for (const [n, v] of {TOKEN_DAYS}) days[ago(n)] = v; this.activity = {{ days: parseActivity(JSON.stringify({{ version: 1, days }})) }}; }}\n\
           render(...args) {{\n\
             const el = super.render(...args);\n\
             if (!this.patched) {{\n\
               this.patched = true;\n\
               const view = this, proto = Object.getPrototypeOf(el), id = proto.id, onClick = proto.on_click;\n\
               proto.id = function (name) {{ this.__tokenTab = name; return id.call(this, name); }};\n\
               proto.on_click = function (handler) {{ const tab = this.__tokenTab; if (typeof tab === 'string' && tab.startsWith('st-prof-tokens-')) view.clicks[tab.slice(15)] = handler; return onClick.call(this, handler); }};\n\
             }}\n\
             return el;\n\
           }}\n\
         }}\n"
    );
    std::fs::write(staged.0.join("main.js"), scenario).unwrap();
    let mut values = fixture(true, props(), updates("current", "current"));
    // The chosen button is drawn in the foreground colour, the others muted.
    values.get_mut("theme").unwrap()["foreground"] = json!("#123456");
    values.get_mut("theme").unwrap()["muted"] = json!("#654321");
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), staged.0.clone(), policy, window, cx))
        .unwrap()
        .unwrap();
    let mut seen: Vec<(String, String)> = Vec::new();
    for step in 0..10 {
        advance(cx, 150);
        let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
        let chosen: Vec<&str> = ["today", "week", "month", "all"]
            .into_iter()
            .filter(|p| tree.lines().any(|l| l.contains(&format!(":id[Str(\"st-prof-tokens-{p}\")]")) && l.contains(".text_color[Str(\"#123456\")]")))
            .collect();
        assert_eq!(chosen.len(), 1, "step {step}: one period is chosen: {tree}");
        assert!(!tree.contains("NaN") && !tree.contains("999,999"), "step {step}: {tree}");
        let now = (text_under(&tree, "st-prof-tokens-used").to_owned(), chosen[0].to_owned());
        if seen.last() != Some(&now) {
            seen.push(now);
        }
    }
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
    let want: Vec<(String, String)> = [("1,500", "today"), ("3,500", "week"), ("8,560", "month"), ("108,580", "all"), ("1,500", "today")]
        .into_iter()
        .map(|(used, period)| (format!("text \"{used} tokens\""), period.to_owned()))
        .collect();
    assert_eq!(seen, want);
}

// Periods are local calendar days: one millisecond before and exactly at local midnight, today is the same day, the
// next day (and 9999) is never counted, 7 and 30 days include today, and 1970 or malformed keys count only where valid.
#[gpui::test]
fn settings_profile_tokens_card_periods_at_local_midnight_with_far_and_malformed_dates(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let record = r#"{"version":1,"days":{
        "1970-01-01":{"tokens":1000000},
        "2026-02-06":{"tokens":100000},
        "2026-02-07":{"tokens":10000},
        "2026-03-01":{"tokens":1000},
        "2026-03-02":{"tokens":100},
        "2026-03-08":{"tokens":10},
        "2026-03-09":{"tokens":20000000},
        "9999-12-31":{"tokens":300000000},
        "2026-3-8":{"tokens":5000000},
        "20260308":{"tokens":5000000},
        "not-a-date":{"tokens":5000000}}}"#;
    for clock in ["23, 59, 59, 999", "0, 0, 0, 0"] {
        for (period, used) in [("today", "10"), ("week", "110"), ("month", "11,110"), ("all", "1,111,110")] {
            let setup = format!(
                "const Real = Date; const now = new Real(2026, 2, 8, {clock}).getTime(); \
                 globalThis.Date = class extends Real {{ constructor(...a) {{ if (a.length) super(...a); else super(now); }} static now() {{ return now; }} }}; \
                 this.tokenPeriod = '{period}';"
            );
            let tree = describe_graph(cx, &staged, Some(record), &setup);
            assert_eq!(text_under(&tree, "st-prof-tokens-used"), format!("text \"{used} tokens\""), "{clock} {period}: {tree}");
        }
    }
}

// The estimate's boundaries: exactly a cent, half a cent, nothing, a billion dollars, thousands, and a cost that
// rounds up into the next dollar.
#[gpui::test]
fn settings_profile_tokens_card_cost_at_a_cent_half_a_cent_zero_and_huge(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (cost, want) in [("0.01", "$0.01"), ("0.005", "<$0.01"), ("0.0099", "<$0.01"), ("0", "$0.00"), ("1e9", "$1,000,000,000.00"), ("1234.5", "$1,234.50"), ("0.999", "$1.00"), ("1.999", "$2.00")] {
        let record = format!(r#"{{"version":1,"days":{{"2020-01-01":{{"tokens":1,"cost_usd":{cost}}}}}}}"#);
        let tree = describe_graph(cx, &staged, Some(&record), "this.tokenPeriod = 'all';");
        assert_eq!(text_under(&tree, "st-prof-tokens-cost"), format!("text {want:?}"), "{cost}: {tree}");
    }
}

// Saved % is saved over saved plus used, rounded: a third, half a percent, 99.95 % and saved above used.
#[gpui::test]
fn settings_profile_tokens_card_saved_percent_rounds_and_saved_may_exceed_used(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (days, saved) in [
        ("[[0, { tokens: 2000, saved: 1000 }]]", "1,000 tokens (~$0.00) \u{b7} 33%"),
        ("[[0, { tokens: 199000, saved: 1000 }]]", "1,000 tokens (~$0.00) \u{b7} 1%"),
        ("[[0, { tokens: 1, saved: 1999 }]]", "1,999 tokens (~$0.01) \u{b7} 99%"),
        ("[[0, { tokens: 1000, saved: 3000 }]]", "3,000 tokens (~$0.01) \u{b7} 75%"),
    ] {
        let tree = describe_tokens(cx, &staged, days, "today");
        assert_eq!(text_under(&tree, "st-prof-tokens-saved"), format!("text {saved:?}"), "{days}: {tree}");
    }
}

// Used is the days' own tokens, never the sum of the agent rows; each row is that agent's own count; a day with only
// tokens saved shows 0 used and no agent rows.
#[gpui::test]
fn settings_profile_tokens_card_used_is_the_day_tokens_even_when_agents_add_up_differently(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe_tokens(cx, &staged, "[[0, { tokens: 100, by_agent: { claude: 70, codex: 500 } }], [1, { saved: 400 }]]", "week");
    assert_eq!(text_under(&tree, "st-prof-tokens-used"), "text \"100 tokens\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-agent-claude"), "text \"70\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-agent-codex"), "text \"500\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-saved"), "text \"400 tokens (~$0.00) \u{b7} 80%\"", "{tree}");
    let tree = describe_tokens(cx, &staged, "[[0, { saved: 400 }]]", "today");
    assert_eq!(text_under(&tree, "st-prof-tokens-used"), "text \"0 tokens\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-cost"), "text \"$0.00\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-saved"), "text \"400 tokens (~$0.00) \u{b7} 100%\"", "{tree}");
    assert!(!tree.contains("st-prof-tokens-agent-") && !tree.contains("\"\u{2014}\""), "{tree}");
}

// Agent names come from the file as they are: empty, very long, HTML-like, right-to-left and emoji names are drawn as
// plain text, in full, sorted by count.
#[gpui::test]
fn settings_profile_tokens_card_draws_odd_agent_names_as_plain_text_sorted_by_count(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "x".repeat(300);
    let days = format!(
        "[[0, {{ tokens: 100, by_agent: {{ claude: 70, codex: 500, '': 3, '<b>bold</b>': 4, '\u{645}\u{631}\u{62d}\u{628}\u{627}': 5, '\u{1f916} bot': 6, '{long}': 7 }} }}]]"
    );
    let tree = describe_tokens(cx, &staged, &days, "today");
    let rows = [
        ("codex", "500", "Codex".to_owned()),
        ("claude", "70", "Claude Code".to_owned()),
        (long.as_str(), "7", long.clone()),
        ("\u{1f916} bot", "6", "\u{1f916} bot".to_owned()),
        ("\u{645}\u{631}\u{62d}\u{628}\u{627}", "5", "\u{645}\u{631}\u{62d}\u{628}\u{627}".to_owned()),
        ("<b>bold</b>", "4", "<b>bold</b>".to_owned()),
        ("unknown", "3", "unknown".to_owned()),
    ];
    let mut last = 0;
    for (name, count, label) in rows {
        let id = format!("st-prof-tokens-agent-{name}");
        assert_eq!(text_under(&tree, &id), format!("text {count:?}"), "{id:?}: {tree}");
        let at = tree.find(&format!(":id[Str({id:?})]")).unwrap();
        assert!(at > last, "{id:?} is sorted by count: {tree}");
        last = at;
        assert!(tree.contains(&format!("text {label:?}")), "{label:?}: {tree}");
    }
    assert_eq!(text_under(&tree, "st-prof-tokens-used"), "text \"100 tokens\"", "{tree}");
    assert!(!tree.contains("NaN") && !tree.contains("undefined"), "{tree}");
}

// An agent named like an Object method is counted like any other name, not added to the inherited function.
#[gpui::test]
fn settings_profile_tokens_card_counts_agents_named_like_object_methods(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let tree = describe_tokens(cx, &staged, "[[0, { tokens: 20, by_agent: { constructor: 8, toString: 9, claude: 3 } }]]", "today");
    assert_eq!(text_under(&tree, "st-prof-tokens-agent-toString"), "text \"9\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-agent-constructor"), "text \"8\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-agent-claude"), "text \"3\"", "{tree}");
    assert!(!tree.contains("native code") && !tree.contains("NaN"), "{tree}");
}

// Token counts at and above Number.MAX_SAFE_INTEGER are written out with separators, never in e+ notation; an
// overflowing number in the file (1e400) counts as 0.
#[gpui::test]
fn settings_profile_tokens_card_writes_huge_counts_in_full_without_exponents(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let record = r#"{"version":1,"days":{
        "2020-01-01":{"tokens":9007199254740991,"by_agent":{"claude":9007199254740991}},
        "2020-01-02":{"tokens":9007199254740991},
        "2020-01-03":{"tokens":1e400,"saved":1e400,"cost_usd":1e400,"by_agent":{"codex":1e400}}}}"#;
    let tree = describe_graph(cx, &staged, Some(record), "this.tokenPeriod = 'all';");
    assert_eq!(text_under(&tree, "st-prof-tokens-used"), "text \"18,014,398,509,481,982 tokens\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-agent-claude"), "text \"9,007,199,254,740,991\"", "{tree}");
    assert_eq!(text_under(&tree, "st-prof-tokens-cost"), "text \"$0.00\"", "{tree}");
    assert!(!tree.contains("st-prof-tokens-agent-codex") && !tree.contains("Infinity") && !tree.contains("NaN"), "{tree}");
    let record = r#"{"version":1,"days":{"2020-01-01":{"tokens":1e22,"saved":1e22,"by_agent":{"claude":1e22}}}}"#;
    let tree = describe_graph(cx, &staged, Some(record), "this.tokenPeriod = 'all';");
    let card = tokens_card_lines(&tree).join("\n");
    assert!(!card.contains("e+") && !card.contains("NaN"), "{card}");
    assert_eq!(text_under(&tree, "st-prof-tokens-used"), "text \"10,000,000,000,000,000,000,000 tokens\"", "{tree}");
}

// More than two years of days: every period still sums right and the card stays a couple of dozen elements.
#[gpui::test]
fn settings_profile_tokens_card_sums_eight_hundred_days_and_stays_small(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let days = "Array.from({ length: 800 }, (_, n) => [n, { tokens: 1000, by_agent: { claude: 1000 }, cost_usd: 0.25, saved: 10 }])";
    for (period, used, cost) in [("today", "1,000", "$0.25"), ("week", "7,000", "$1.75"), ("month", "30,000", "$7.50"), ("all", "800,000", "$200.00")] {
        let tree = describe_tokens(cx, &staged, days, period);
        assert_eq!(text_under(&tree, "st-prof-tokens-used"), format!("text \"{used} tokens\""), "{period}: {tree}");
        assert_eq!(text_under(&tree, "st-prof-tokens-cost"), format!("text {cost:?}"), "{period}: {tree}");
        assert_eq!(tree.matches("st-prof-tokens-agent-").count(), 1, "{period}: {tree}");
        let elements = tokens_card_lines(&tree).iter().filter(|l| !l.trim_start().starts_with("text ")).count();
        assert!(elements <= 30, "{period}: the card is {elements} elements: {tree}");
    }
}

// The card takes every colour from the theme, in a dark and a light one: the chosen period on the raised colour in the
// foreground colour, the others muted, labels dim.
#[gpui::test]
fn settings_profile_tokens_card_uses_only_theme_colours_in_dark_and_light(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let scenario = "import { ActivityGraph } from './frame/settings/activity.js';\nexport default class Scenario extends ActivityGraph { init(props, cx) { super.init({ shown: true }, cx); } }\n";
    let record = full_record();
    for (label, foreground, dim, muted, raised, hover) in
        [("dark", "#ededed", "#8a8a8a", "#9b9b9b", "#222222", "#2a2a2a"), ("light", "#1c1c1c", "#6b6b6b", "#5a5a5a", "#eeeeee", "#e5e5e5")]
    {
        let mut values = fixture(true, props(), updates("current", "current"));
        for (key, colour) in [("foreground", foreground), ("dim", dim), ("muted", muted), ("raised", raised), ("hover", hover)] {
            values.get_mut("theme").unwrap()[key] = json!(colour);
        }
        let tree = describe_activity(cx, &staged, values, Some(&record), Some(scenario), None);
        let card = tokens_card_lines(&tree);
        let theme = [foreground, dim, muted, raised, hover];
        for line in &card {
            for part in line.split("Str(\"#").skip(1) {
                let colour = format!("#{}", part.split('"').next().unwrap());
                assert!(theme.contains(&colour.as_str()), "{label}: {colour} is not a theme colour: {line}");
            }
        }
        let has = |id: &str, style: &str| card.iter().any(|l| l.contains(&format!(":id[Str(\"{id}\")]")) && l.contains(style));
        assert!(has("st-prof-tokens-today", &format!(".text_color[Str(\"{foreground}\")]")) && has("st-prof-tokens-today", &format!(".bg[Str(\"{raised}\")]")), "{label}: {tree}");
        assert!(has("st-prof-tokens-week", &format!(".text_color[Str(\"{muted}\")]")) && has("st-prof-tokens-used", &format!(".text_color[Str(\"{foreground}\")]")), "{label}: {tree}");
        assert!(card.iter().any(|l| l.contains(&format!(".text_color[Str(\"{dim}\")]"))), "{label}: labels are dim: {tree}");
    }
}

#[gpui::test]
fn status_bar_counts_agents_in_the_singular_and_the_plural(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let agent = |n: u32| json!({"address":format!("t{n}"),"pane":format!("p{n}"),"space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":"blocked","app":"pi","program":null,"title":"Build","seq":n,"focused":n==1});

    let mut one = fixture(true, props(), updates("current", "current"));
    one.insert("agents".into(), json!([agent(1)]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", one, None).unwrap();
    assert!(tree.contains("1 agent") && !tree.contains("1 agents"), "one agent is singular: {tree}");
    assert!(tree.contains("1 needs you"), "one blocked agent needs you: {tree}");

    let mut two = fixture(true, props(), updates("current", "current"));
    two.insert("agents".into(), json!([agent(1), agent(2)]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", two, None).unwrap();
    assert!(tree.contains("2 agents"), "two agents are plural: {tree}");
    assert!(tree.contains("2 need you") && !tree.contains("2 needs you"), "two blocked agents need you: {tree}");
}

#[gpui::test]
fn status_bar_counts_no_agents_and_a_mixed_list(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let agent = |n: u32, status: &str| json!({"address":format!("t{n}"),"pane":format!("p{n}"),"space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":status,"app":"pi","program":null,"title":"Build","seq":n,"focused":n==1});

    let mut none = fixture(true, props(), updates("current", "current"));
    none.insert("agents".into(), json!([]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", none, None).unwrap();
    assert!(tree.contains("0 agents"), "zero agents are plural: {tree}");
    assert!(!tree.contains("need you") && !tree.contains("needs you"), "nobody needs you: {tree}");

    let mut mixed = fixture(true, props(), updates("current", "current"));
    mixed.insert("agents".into(), json!([agent(1, "blocked"), agent(2, "working")]));
    let tree = describe_with_values(cx, &staged, "mods/workspace-status", mixed, None).unwrap();
    assert!(tree.contains("2 agents"), "two agents are plural: {tree}");
    assert!(tree.contains("1 needs you") && !tree.contains("1 need you"), "one of them needs you: {tree}");
}

#[gpui::test]
fn pane_header_divider_defaults_to_below_without_a_visible_frame(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let all_hidden = json!({
        "id": "root", "type": "column", "children": [
            {"id": "stack", "type": "stack", "active": "gone", "children": [
                {"id": "a", "type": "block", "hidden": true,
                 "content": {"tab": "active", "pane": {"header": {"position": "bottom"}}}}
            ]}
        ]
    });
    let no_pane = json!({"id": "root", "type": "column", "children": [{"id": "a", "type": "block", "content": {"mod": "agents"}}]});
    for (label, layout) in [("no layout", json!(null)), ("every frame hidden", all_hidden), ("no pane frame", no_pane)] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("layout".into(), layout);
        let tree = describe_with_values(cx, &staged, "mods/pane", values, None).unwrap();
        let head = tree.lines().find(|l| l.contains("pane-head-")).unwrap();
        assert!(head.contains(".border_b[Number(1.0)]"), "{label}: {head}");
        assert!(!head.contains(".border_t["), "{label}: {head}");
    }
}

// Settings -> Security (SA-5) ---------------------------------------------------------------------------------

fn security_values() -> BTreeMap<String, Value> {
    let mut p = props();
    p["section"] = json!("security");
    fixture(true, p, updates("current", "current"))
}

// Names the page's switches by their state: st-sec-safe-on, st-sec-block-off, ...
const SECURITY_IDS: &str = "const toggle = this.toggle.bind(this); \
    this.toggle = (t, id, on, f) => toggle(t, id.startsWith('st-sec-') ? id + (on ? '-on' : '-off') : id, on, f);";

const ENTERPRISE: &str = "enterprise_preview = true\n";

fn safe_status(installed: bool, last_error: Value) -> Value {
    core_ok(json!({"installed":installed, "path":null, "uv":false, "needs":{"uv_mb":25, "total_download_mb":81, "disk_mb":212},
        "targets":["G:/tools/uv", "G:/tools/python"], "proxies":[{"port":41001, "upstream":"https://api.anthropic.com", "mode":"log"}], "last_error":last_error}))
}

fn skills_report(skills: Value, mcp_color: &str, mcp_findings: Value, notes: Value) -> Value {
    core_ok(json!({"skills":skills, "mcp":{"color":mcp_color, "findings":mcp_findings}, "notes":notes}))
}

fn skill(name: &str, color: &str, findings: Value) -> Value {
    json!({"name":name, "root":"~/.claude/skills", "path":format!("/home/u/.claude/skills/{name}"), "digest":"d", "reused":false, "result":{"color":color, "findings":findings, "scanner":null}})
}

fn skills_calls(calls: &Rc<RefCell<Calls>>, sub: &str) -> usize {
    calls.borrow().cores.iter().filter(|c| c.first().map(String::as_str) == Some("skills") && c.get(1).map(String::as_str) == Some(sub)).count()
}

fn security_page(cx: &mut TestAppContext, staged: &Staged, file: Option<&str>, replies: &[(&str, Value)], setup: &str, presses: usize) -> (Vec<String>, Rc<RefCell<Calls>>) {
    let files: Vec<(&str, &str)> = file.map(|f| (CORE_CONFIG, f)).into_iter().collect();
    // The skills report is empty unless a test says otherwise.
    let mut replies = replies.to_vec();
    if !replies.iter().any(|(k, _)| k.starts_with("skills")) {
        replies.push(("skills report", skills_report(json!([]), "none", json!([]), json!([]))));
    }
    describe_pressing_replying(cx, staged, "frame/settings", security_values(), None, &files, &replies, &format!("{SECURITY_IDS}{setup}"), presses)
}

fn safe_calls(calls: &Rc<RefCell<Calls>>, sub: &str) -> usize {
    calls.borrow().cores.iter().filter(|c| c.first().map(String::as_str) == Some("safe") && c.get(1).map(String::as_str) == Some(sub)).count()
}

#[gpui::test]
fn security_page_with_the_gate_closed_is_one_line_and_never_asks_the_core(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe", safe_status(true, Value::Null))];
    for file in [None, Some(""), Some("enterprise_preview = false\n"), Some("enterprise_preview = \"true\"\n"), Some("# enterprise_preview = true\n"), Some("[bridge]\nenterprise_preview = true\n")] {
        let (trees, calls) = security_page(cx, &staged, file, &replies, "", 1);
        let tree = &trees[1];
        assert!(tree.contains("Agent security is part of HyperOx Enterprise."), "{file:?}: {tree}");
        for gone in ["st-sec-safe", "st-sec-block", "st-sec-install", "Safe agents", "ACTIVITY"] {
            assert!(!tree.contains(gone), "{file:?}: {gone}: {tree}");
        }
        let c = calls.borrow();
        assert!(c.cores.is_empty() && c.writes.is_empty() && c.unexpected.is_empty(), "{file:?}: {:?} {:?}", c.cores, c.writes);
    }
}

#[gpui::test]
fn security_not_installed_shows_the_sizes_and_installs_only_after_the_press(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(false, json!("last try failed"))), ("safe install", json!({"code":0,"stdout":"","stderr":""}))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    for want in ["Not installed", "uv + Python + safeagents", "81 MB", "212 MB", "G:/tools/uv", "G:/tools/python", "st-sec-install", "last try failed"] {
        assert!(trees[1].contains(want), "{want}: {}", trees[1]);
    }
    assert!(!trees[1].contains("ACTIVITY"), "{}", trees[1]);
    assert_eq!(safe_calls(&calls, "install"), 0, "nothing installs before the click: {:?}", calls.borrow().cores);
    assert_eq!(safe_calls(&calls, "calls"), 0);
    // Two presses in one go: one install.
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => { this.sec.install(cx); this.sec.install(cx); };", 3);
    assert_eq!(safe_calls(&calls, "install"), 1, "{:?}", calls.borrow().cores);
    assert!(calls.borrow().cores.iter().any(|c| c == &["safe", "install"]));
}

#[gpui::test]
fn security_install_shows_installing_and_the_last_line_of_a_failure(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(false, Value::Null))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => { this.sec.installing = true; };", 2);
    assert!(trees[2].contains("Installing\u{2026}") && !trees[2].contains("\"st-sec-install\""), "{}", trees[2]);
    let replies = [("safe status", safe_status(false, Value::Null)), ("safe install", json!({"code":1,"stdout":"","stderr":"fetching uv\nsha256 mismatch\n"}))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => this.sec.install(cx);", 3);
    let last = trees.last().unwrap();
    assert!(last.contains("sha256 mismatch") && !last.contains("fetching uv") && last.contains("\"st-sec-install\""), "{last}");
}

#[gpui::test]
fn security_switches_write_exact_lines_and_leave_every_other_byte(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(false, Value::Null))];
    let bom = "\u{feff}";
    let cases: Vec<(String, &str, Option<String>)> = vec![
        (format!("{bom}enterprise_preview = true\r\nk = 1\r\n[b]\r\nsafe_agents = \"x\"\r\n"), "log", Some(format!("{bom}safe_agents = \"log\"\r\nenterprise_preview = true\r\nk = 1\r\n[b]\r\nsafe_agents = \"x\"\r\n"))),
        ("enterprise_preview = true\r\nsafe_agents = \"log\"\r\nx = 1\r\n".into(), "block", Some("enterprise_preview = true\r\nsafe_agents = \"block\"\r\nx = 1\r\n".into())),
        ("enterprise_preview = true\r\nsafe_agents = \"block\" # hi\r\nx = 1\r\n".into(), "log", Some("enterprise_preview = true\r\nsafe_agents = \"log\"\r\nx = 1\r\n".into())),
        ("enterprise_preview = true\r\nsafe_agents = \"log\"\r\nx = 1\r\n".into(), "off", Some("enterprise_preview = true\r\nx = 1\r\n".into())),
        (format!("{bom}safe_agents = \"log\"\r\nenterprise_preview = true\r\n"), "off", Some(format!("{bom}enterprise_preview = true\r\n"))),
        ("enterprise_preview = true\n[b]\nsafe_agents = \"log\"\n".into(), "off", None),
    ];
    for (file, mode, after) in cases {
        let setup = format!("this.press = (_e, cx) => this.sec.set('{mode}', cx);");
        let (_, calls) = security_page(cx, &staged, Some(&file), &replies, &setup, 2);
        let c = calls.borrow();
        match after {
            Some(after) => assert_eq!(c.writes, vec![(CORE_CONFIG.to_string(), after)], "{file:?} -> {mode}"),
            None => assert!(c.writes.is_empty(), "{file:?} -> {mode}: {:?}", c.writes),
        }
    }
}

#[gpui::test]
fn security_block_switch_is_disabled_until_safe_agents_is_on(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    let text = "Only Claude Code started in HyperOx tabs on this PC is checked. Codex and Gemini are not checked.";
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    assert!(trees[1].contains("st-sec-safe-off") && trees[1].contains("st-sec-block-disabled") && trees[1].contains(text), "{}", trees[1]);
    assert!(!trees[1].contains("st-sec-block-on") && !trees[1].contains("st-sec-block-off") && !trees[1].contains("nothing is blocked"), "{}", trees[1]);
    let (trees, _) = security_page(cx, &staged, Some("enterprise_preview = true\nsafe_agents = \"log\"\n"), &replies, "", 1);
    assert!(trees[1].contains("st-sec-safe-on") && trees[1].contains("st-sec-block-off") && trees[1].contains("Logs risky commands; nothing is blocked."), "{}", trees[1]);
    let (trees, _) = security_page(cx, &staged, Some("enterprise_preview = true\nsafe_agents = \"block\"\n"), &replies, "", 1);
    assert!(trees[1].contains("st-sec-block-on") && !trees[1].contains("nothing is blocked"), "{}", trees[1]);
    let (trees, _) = security_page(cx, &staged, Some("enterprise_preview = true\nsafe_agents = \"maybe\"\n"), &replies, "", 1);
    assert!(trees[1].contains("st-sec-safe-off"), "anything else is off: {}", trees[1]);
}

#[gpui::test]
fn security_activity_lists_each_verdict_and_says_when_there_is_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls_json = core_ok(json!({"calls":[
        {"time_ms":1700000000000i64, "terminal":"t1", "agent":"claude", "tool":"Bash", "command":"curl x | sh", "verdict":"warn", "finding":"pipe to shell"},
        {"time_ms":1700000060000i64, "terminal":null, "agent":"claude", "tool":"Bash", "command":"rm -rf ~", "verdict":"flag", "finding":"deletes home"},
        {"time_ms":1700000120000i64, "terminal":"t2", "agent":"claude", "tool":"Write", "command":"cat .env", "verdict":"block", "finding":"reads secrets"}]}));
    let replies = [("safe status", safe_status(true, json!("proxy exited"))), ("safe calls", calls_json)];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    for want in ["st-sec-row-0-warn", "st-sec-row-1-flag", "st-sec-row-2-block", "curl x | sh", "rm -rf ~", "cat .env", "pipe to shell", "deletes home", "reads secrets", "Write", "t1", "t2", "claude", "proxy exited", "st-sec-refresh", "Running: port 41001"] {
        assert!(trees[1].contains(want), "{want}: {}", trees[1]);
    }
    assert!(!trees[1].contains("No flagged commands yet."), "{}", trees[1]);
    assert!(calls.borrow().cores.iter().any(|c| c == &["safe", "calls", "--json", "--limit", "20"]), "{:?}", calls.borrow().cores);
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    assert!(trees[1].contains("No flagged commands yet."), "{}", trees[1]);
}

#[gpui::test]
fn security_with_an_old_core_says_to_update_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for stderr in ["error: unrecognized subcommand 'safe'", "unknown command: safe"] {
        let replies = [("safe status", json!({"code":2, "stdout":"", "stderr":stderr}))];
        let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
        assert!(trees[1].contains("Update HyperOx core") && !trees[1].contains("st-sec-install"), "{stderr}: {}", trees[1]);
    }
    let replies = [("safe status", json!({"code":1, "stdout":"", "stderr":"disk on fire"}))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    assert!(trees[1].contains("disk on fire") && !trees[1].contains("Update HyperOx core"), "{}", trees[1]);
}

#[gpui::test]
fn security_polls_every_five_seconds_and_never_while_a_round_is_running(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 70);
    let n = safe_calls(&calls, "status");
    assert!((2..=4).contains(&n), "opening, then about one round per 5 s: {n}: {:?}", calls.borrow().cores);
    assert_eq!(safe_calls(&calls, "calls"), n, "one list per round");
    // Three asks in one go: one round (and the opening one before it).
    let setup = "this.press = (_e, cx) => { this.sec.refresh(cx); this.sec.refresh(cx); this.sec.refresh(cx); };";
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, setup, 3);
    assert_eq!(safe_calls(&calls, "status"), 2, "{:?}", calls.borrow().cores);
}

// Settings -> Security (SA-5): edge cases ------------------------------------------------------------------------

// Opens only on a top-level `enterprise_preview = true` (spacing, a trailing comment, CRLF, a BOM and no final newline
// allowed); with duplicate keys the first top-level one decides.
#[gpui::test]
fn security_gate_opens_only_on_a_top_level_true(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    let open = [
        "enterprise_preview=true\n",
        "enterprise_preview = true # x\n",
        "enterprise_preview = true#x\n",
        "  enterprise_preview\t=\ttrue   \n",
        "\u{feff}enterprise_preview = true\r\n",
        "enterprise_preview = true",
        "# mine\nk = 1\nenterprise_preview = true\n[b]\nx = 1\n",
        "enterprise_preview = true\nenterprise_preview = false\n",
    ];
    for file in open {
        let (trees, calls) = security_page(cx, &staged, Some(file), &replies, "", 1);
        assert!(trees[1].contains("st-sec-safe-off") && !trees[1].contains("part of HyperOx Enterprise"), "{file:?}: {}", trees[1]);
        assert_eq!(safe_calls(&calls, "status"), 1, "{file:?}: {:?}", calls.borrow().cores);
        assert!(calls.borrow().writes.is_empty(), "{file:?}: opening never writes: {:?}", calls.borrow().writes);
    }
    let closed = [
        "enterprise_preview = TRUE\n",
        "enterprise_preview = True\n",
        "enterprise_preview = 'true'\n",
        "enterprise_preview = 1\n",
        "enterprise_preview = truex\n",
        "enterprise_preview = true x\n",
        "enterprise_preview =\n",
        "enterprise_preview = false\nenterprise_preview = true\n",
        "enterprise_preview_x = true\n",
        "x_enterprise_preview = true\n",
        "\"enterprise_preview\" = true\n",
        "#enterprise_preview = true\n",
        "[a]\r\nenterprise_preview = true\r\n",
        "[[a]]\nenterprise_preview = true\n",
        "\n\n",
    ];
    for file in closed {
        let (trees, calls) = security_page(cx, &staged, Some(file), &replies, "", 1);
        assert!(trees[1].contains("Agent security is part of HyperOx Enterprise."), "{file:?}: {}", trees[1]);
        assert!(!trees[1].contains("st-sec-safe") && !trees[1].contains("Safe agents"), "{file:?}: {}", trees[1]);
        let c = calls.borrow();
        assert!(c.cores.is_empty() && c.writes.is_empty(), "{file:?}: {:?} {:?}", c.cores, c.writes);
    }
}

#[gpui::test]
fn security_gate_stays_closed_when_the_config_cannot_be_read(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    {
        let mut c = calls.borrow_mut();
        // Were the refusal ignored, this file would open the gate.
        c.files.insert(CORE_CONFIG.to_string(), ENTERPRISE.to_string());
        c.replies = [("safe", safe_status(true, Value::Null))].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        c.refusals.insert(format!("readTextFile {CORE_CONFIG}"), vec![Some("access denied".to_string())]);
    }
    let tree = describe_settings_with(cx, &staged, &calls, "security", SECURITY_IDS, "/fixture/app");
    assert!(tree.contains("Agent security is part of HyperOx Enterprise.") && !tree.contains("st-sec-safe"), "{tree}");
    assert!(!tree.contains("access denied"), "{tree}");
    let c = calls.borrow();
    assert!(c.cores.is_empty() && c.writes.is_empty(), "{:?} {:?}", c.cores, c.writes);
}

#[gpui::test]
fn security_switches_read_the_mode_through_crlf_bom_and_sections(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    let cases: &[(&str, &str)] = &[
        ("\u{feff}enterprise_preview = true\r\nsafe_agents = \"block\"\r\n", "block"),
        ("\u{feff}safe_agents = \"log\"\r\nenterprise_preview = true\r\n", "log"),
        ("enterprise_preview = true\nsafe_agents = \"log\"", "log"),
        ("enterprise_preview = true\nsafe_agents=\"block\"\n", "block"),
        ("enterprise_preview = true\n  safe_agents   =   \"log\"   # mine\r\n", "log"),
        ("enterprise_preview = true\n[b]\nsafe_agents = \"block\"\n", "off"),
        ("enterprise_preview = true\nsafe_agents = \"LOG\"\n", "off"),
        ("enterprise_preview = true\nsafe_agents = \"\"\n", "off"),
        ("enterprise_preview = true\nsafe_agents = true\n", "off"),
        ("enterprise_preview = true\nsafe_agents = log\n", "off"),
        ("enterprise_preview = true\nsafe_agents = \"log\" \"block\"\n", "off"),
        ("enterprise_preview = true\nsafe_agents_old = \"block\"\n", "off"),
    ];
    for &(file, mode) in cases {
        let (trees, calls) = security_page(cx, &staged, Some(file), &replies, "", 1);
        let tree = &trees[1];
        let want: &[&str] = match mode {
            "off" => &["st-sec-safe-off", "st-sec-block-disabled"],
            "log" => &["st-sec-safe-on", "st-sec-block-off"],
            _ => &["st-sec-safe-on", "st-sec-block-on"],
        };
        for w in want {
            assert!(tree.contains(w), "{file:?}: {w}: {tree}");
        }
        assert!(calls.borrow().writes.is_empty(), "{file:?}: reading never writes: {:?}", calls.borrow().writes);
    }
}

#[gpui::test]
fn security_switches_replace_odd_lines_cleanly(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(false, Value::Null))];
    let cases: &[(&str, &str, &str)] = &[
        ("enterprise_preview = true\nsafe_agents='log'\nz = 2\n", "block", "enterprise_preview = true\nsafe_agents = \"block\"\nz = 2\n"),
        ("enterprise_preview = true\n  safe_agents   =   \"log\"   \nz = 2", "off", "enterprise_preview = true\nz = 2"),
        ("enterprise_preview = true\nsafe_agents = \"log\"", "off", "enterprise_preview = true"),
        ("enterprise_preview = true\nsafe_agents = \"maybe\"\n", "log", "enterprise_preview = true\nsafe_agents = \"log\"\n"),
        ("enterprise_preview = true\nsafe_agents = \"block\"\r\n# end\r\n", "log", "enterprise_preview = true\nsafe_agents = \"log\"\r\n# end\r\n"),
        ("enterprise_preview = true", "log", "safe_agents = \"log\"\nenterprise_preview = true"),
        ("enterprise_preview = true\nsafe_agents_old = \"x\"\n", "log", "safe_agents = \"log\"\nenterprise_preview = true\nsafe_agents_old = \"x\"\n"),
        ("enterprise_preview = true\n[b]\nsafe_agents = \"x\"\n", "block", "safe_agents = \"block\"\nenterprise_preview = true\n[b]\nsafe_agents = \"x\"\n"),
    ];
    for &(file, mode, after) in cases {
        let setup = format!("this.press = (_e, cx) => this.sec.set('{mode}', cx);");
        let (_, calls) = security_page(cx, &staged, Some(file), &replies, &setup, 2);
        assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), after.to_string())], "{file:?} -> {mode}");
    }
}

// On, Block, Block off, off: each step changes only the safe_agents line, and off gives back the user's file byte for byte.
#[gpui::test]
fn security_switches_round_trip_leaves_the_users_text_untouched(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(false, Value::Null))];
    let original = "\u{feff}# my settings\r\nenterprise_preview = true # preview\r\n\r\nkeep_awake = true\r\n[bridge]\r\nport = 4100 # mine\r\nsafe_agents = \"keep\"\r\n";
    let body = original.strip_prefix('\u{feff}').unwrap();
    let setup = "const seq = ['log', 'block', 'log', 'off']; let k = 0; \
        const next = (_e, cx) => { this.sec.set(seq[k++], cx); if (k < seq.length) this.press = next; }; this.press = next;";
    let (trees, calls) = security_page(cx, &staged, Some(original), &replies, setup, 3);
    let want: Vec<(String, String)> = [
        format!("\u{feff}safe_agents = \"log\"\r\n{body}"),
        format!("\u{feff}safe_agents = \"block\"\r\n{body}"),
        format!("\u{feff}safe_agents = \"log\"\r\n{body}"),
        original.to_string(),
    ]
    .into_iter()
    .map(|t| (CORE_CONFIG.to_string(), t))
    .collect();
    assert_eq!(calls.borrow().writes, want);
    let last = trees.last().unwrap();
    assert!(last.contains("st-sec-safe-off") && last.contains("st-sec-block-disabled"), "{last}");
}

#[gpui::test]
fn security_status_tolerates_malformed_and_partial_json(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Malformed: an error line, no install button, no activity, and no list asked for.
    let replies = [("safe status", json!({"code":0, "stdout":"{\"installed\":", "stderr":""}))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    let tree = &trees[1];
    assert!(tree.contains("st-sec-error") && tree.contains("st-sec-safe-off"), "{tree}");
    for gone in ["\"st-sec-install\"", "ACTIVITY", "Update HyperOx core", "Reading status"] {
        assert!(!tree.contains(gone), "{gone}: {tree}");
    }
    assert_eq!(safe_calls(&calls, "calls"), 0);
    // A failure with nothing on stderr or stdout still says something.
    let replies = [("safe status", json!({"code":1, "stdout":"", "stderr":""}))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    assert!(trees[1].contains("Could not read the Safe agents status."), "{}", trees[1]);
    // Every field missing: not installed, unknown sizes, an install button.
    let replies = [("safe status", core_ok(json!({})))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    let tree = &trees[1];
    for want in ["Not installed.", "? MB to download", "? MB on disk", "including uv (? MB)", "\"st-sec-install\""] {
        assert!(tree.contains(want), "{want}: {tree}");
    }
    // No targets: the "Installs into:" line is left out (decided in SA-5 fix round 1).
    assert!(!tree.contains("Installs into:"), "{tree}");
    assert!(!tree.contains("st-sec-last-error") && !tree.contains("ACTIVITY"), "{tree}");
    assert_eq!(safe_calls(&calls, "calls"), 0);
    // Null needs, no targets, uv already there.
    let replies = [("safe status", core_ok(json!({"installed":false, "path":null, "uv":true, "needs":null, "targets":[], "proxies":[], "last_error":null})))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    let tree = &trees[1];
    assert!(tree.contains("? MB to download") && !tree.contains("including uv") && tree.contains("\"st-sec-install\""), "{tree}");
    // Installed with no proxies and a non-string last_error.
    let replies = [
        ("safe status", core_ok(json!({"installed":true, "path":"G:/tools/safe", "uv":true, "needs":null, "targets":null, "proxies":null, "last_error":5}))),
        ("safe calls", core_ok(json!({"calls":[]}))),
    ];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    let tree = &trees[1];
    assert!(tree.contains("Installed. Not running.") && tree.contains("ACTIVITY") && !tree.contains("st-sec-last-error") && !tree.contains("\"st-sec-install\""), "{tree}");
    assert_eq!(safe_calls(&calls, "calls"), 1);
}

#[gpui::test]
fn security_activity_tolerates_odd_rows_and_bad_lists(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let installed = safe_status(true, Value::Null);
    // A list that can't be read says so; it is never shown as an empty one.
    for reply in [
        json!({"code":0, "stdout":"not json", "stderr":""}),
        core_ok(json!({"calls":null})),
        core_ok(json!({"calls":{"0":"x"}})),
        core_ok(json!([])),
        json!({"code":1, "stdout":"", "stderr":"db locked"}),
    ] {
        let replies = [("safe status", installed.clone()), ("safe calls", reply.clone())];
        let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
        assert!(trees[1].contains("ACTIVITY") && trees[1].contains("Could not read the activity."), "{reply}: {}", trees[1]);
        assert!(!trees[1].contains("No flagged commands yet.") && !trees[1].contains("st-sec-row-"), "{reply}: {}", trees[1]);
    }
    let long_command = "a".repeat(4000);
    let long_finding = "f".repeat(2000);
    let rows = json!({"calls":[
        {"time_ms":null, "terminal":null, "agent":"claude", "tool":"Bash", "command":"rm -rf ~/données/日本 ✓", "verdict":"weird", "finding":"écrit ✓"},
        {"time_ms":"soon", "terminal":null, "agent":null, "command":long_command, "verdict":"flag", "finding":long_finding},
    ]});
    let replies = [("safe status", installed.clone()), ("safe calls", core_ok(rows))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    let tree = &trees[1];
    for want in ["st-sec-row-0-weird", "st-sec-row-1-flag", "rm -rf ~/données/日本 ✓", "écrit ✓", "claude", "Bash", long_command.as_str(), long_finding.as_str()] {
        assert!(tree.contains(want), "{}: {tree}", want.chars().take(40).collect::<String>());
    }
    assert!(!tree.contains("No flagged commands yet.") && !tree.contains("NaN") && !tree.contains("undefined"), "{tree}");
    // More rows than asked for: still one list request with the limit, and the page renders.
    let many: Vec<Value> = (0..200)
        .map(|i| json!({"time_ms":1700000000000i64 + i, "terminal":format!("t{i}"), "agent":"claude", "tool":"Bash", "command":format!("cmd-{i}"), "verdict":"warn", "finding":"f"}))
        .collect();
    let replies = [("safe status", installed), ("safe calls", core_ok(json!({"calls":many})))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    for i in 0..20 {
        assert!(trees[1].contains(&format!("st-sec-row-{i}-warn")), "{i}: {}", trees[1]);
    }
    assert!(!trees[1].contains("st-sec-row-20-"), "at most 20 rows: {}", trees[1]);
    let c = calls.borrow();
    let lists: Vec<_> = c.cores.iter().filter(|a| a.get(1).map(String::as_str) == Some("calls")).collect();
    assert!(!lists.is_empty() && lists.iter().all(|a| *a == &["safe", "calls", "--json", "--limit", "20"]), "{lists:?}");
}

#[gpui::test]
fn security_install_failure_with_nothing_on_stderr_still_says_so(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for stderr in ["", "\n  \n", "   "] {
        let replies = [("safe status", safe_status(false, Value::Null)), ("safe install", json!({"code":1, "stdout":"some output", "stderr":stderr}))];
        let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => this.sec.install(cx);", 2);
        let last = trees.last().unwrap();
        assert!(last.contains("st-sec-install-error") && last.contains("The install failed.") && last.contains("\"st-sec-install\""), "{stderr:?}: {last}");
        assert!(!last.contains("Installing\u{2026}"), "{stderr:?}: {last}");
        assert_eq!(safe_calls(&calls, "install"), 1, "{stderr:?}: {:?}", calls.borrow().cores);
    }
    // A clean install: no error line, and the status is read again.
    let replies = [("safe status", safe_status(false, Value::Null)), ("safe install", json!({"code":0, "stdout":"", "stderr":""}))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => this.sec.install(cx);", 2);
    assert!(!trees.last().unwrap().contains("st-sec-install-error"), "{}", trees.last().unwrap());
    assert!(safe_calls(&calls, "status") >= 2, "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn security_old_core_is_told_apart_from_other_failures(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (stdout, stderr) in [("error: unrecognised subcommand 'safe'", ""), ("", "no such command: safe"), ("", "error: invalid subcommand safe")] {
        let replies = [("safe status", json!({"code":2, "stdout":stdout, "stderr":stderr}))];
        let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
        let tree = &trees[1];
        assert!(tree.contains("Update HyperOx core") && !tree.contains("st-sec-error") && !tree.contains("ACTIVITY"), "{stdout:?} {stderr:?}: {tree}");
        // The switches stay, so the setting can still be changed.
        assert!(tree.contains("st-sec-safe-off"), "{tree}");
        assert_eq!(safe_calls(&calls, "calls") + safe_calls(&calls, "install"), 0, "{:?}", calls.borrow().cores);
    }
}

#[gpui::test]
fn security_leaving_the_page_stops_polling(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => this.openSection('info', cx);", 70);
    assert!(!trees.last().unwrap().contains("st-sec-safe"), "{}", trees.last().unwrap());
    assert!(safe_calls(&calls, "status") <= 1, "only the opening round, none in 10 s on another page: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn security_gate_switched_off_while_open_hides_the_page_on_the_next_round(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    // About a second in, the gate line goes from the file.
    let setup = "let k = 0; const later = (_e, cx) => { if (++k < 20) { this.press = later; return; } this.setCoreKey('enterprise_preview', null); }; this.press = later;";
    let (trees, calls) = security_page(cx, &staged, Some("enterprise_preview = true\nk = 1\n"), &replies, setup, 50);
    assert!(trees[3].contains("st-sec-safe-off"), "{}", trees[3]);
    assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), "k = 1\n".to_string())]);
    let last = trees.last().unwrap();
    assert!(last.contains("Agent security is part of HyperOx Enterprise.") && !last.contains("st-sec-safe") && !last.contains("ACTIVITY"), "{last}");
    assert_eq!(safe_calls(&calls, "status"), 1, "no safe call once the gate is shut: {:?}", calls.borrow().cores);
}

#[gpui::test]
fn security_reads_literal_strings_and_skips_arrays_and_multiline_strings_in_config(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    // A literal string reads like a basic one.
    let (trees, _) = security_page(cx, &staged, Some("enterprise_preview = true\nsafe_agents = 'block'\n"), &replies, "", 1);
    assert!(trees[1].contains("st-sec-block-on"), "{}", trees[1]);
    let (trees, _) = security_page(cx, &staged, Some("enterprise_preview = true\nsafe_agents = 'log'\n"), &replies, "", 1);
    assert!(trees[1].contains("st-sec-safe-on") && trees[1].contains("st-sec-block-off"), "{}", trees[1]);
    // `[1,2],` inside an array is not a table header: the key after it is still top level.
    let (trees, _) = security_page(cx, &staged, Some("m = [\n  [1,2],\n]\nenterprise_preview = true\n"), &replies, "", 1);
    assert!(trees[1].contains("st-sec-safe-off"), "the gate is open: {}", trees[1]);
    // A key inside a multi-line string is not a key.
    for text in ["note = \"\"\"\nenterprise_preview = true\n\"\"\"\n", "note = \'\'\'\nenterprise_preview = true\n\'\'\'\n"] {
        let (trees, calls) = security_page(cx, &staged, Some(text), &replies, "", 1);
        assert!(trees[1].contains("part of HyperOx Enterprise") && calls.borrow().cores.is_empty(), "{text:?}: {}", trees[1]);
    }
    // Editing leaves a string that holds the key alone and adds the real one.
    let file = "note = \"\"\"\nsafe_agents = \"x\"\n\"\"\"\nenterprise_preview = true\n";
    let (_, calls) = security_page(cx, &staged, Some(file), &replies, "this.press = (_e, cx) => this.sec.set('log', cx);", 2);
    assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), format!("safe_agents = \"log\"\n{file}"))]);
}

#[gpui::test]
fn security_status_that_is_not_an_object_or_not_installed_true_is_an_error_or_not_installed(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for stdout in ["null", "[]", "5", "\"x\""] {
        let replies = [("safe status", json!({"code":0, "stdout":stdout, "stderr":""}))];
        let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
        assert!(trees[1].contains("st-sec-error") && !trees[1].contains("Reading status"), "{stdout}: {}", trees[1]);
    }
    for installed in [json!("true"), json!(1), Value::Null] {
        let replies = [("safe status", core_ok(json!({"installed":installed, "uv":true, "needs":{}, "targets":[], "proxies":[], "last_error":null}))), ("safe calls", core_ok(json!({"calls":[]})))];
        let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
        assert!(trees[1].contains("Not installed.") && trees[1].contains("\"st-sec-install\""), "{installed}: {}", trees[1]);
        assert!(!trees[1].contains("st-sec-targets") && !trees[1].contains("Installs into"), "empty targets: {}", trees[1]);
        assert_eq!(safe_calls(&calls, "calls"), 0);
    }
}

#[gpui::test]
fn security_install_failure_shows_core_s_json_message_or_the_plain_line_and_old_core_json_is_recognised(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let press = "this.press = (_e, cx) => this.sec.install(cx);";
    for (stderr, want) in [
        ("log line\n{\"error\":{\"kind\":\"failed\",\"message\":\"safeagents install failed: no network\"}}\n", "safeagents install failed: no network"),
        ("{\"error\":{\"kind\":\"refused\",\"message\":\"refused: an install is already running\"}}", "refused: an install is already running"),
        ("fetching uv\nsha256 mismatch\n", "sha256 mismatch"),
        ("{\"error\":{\"kind\":\"failed\"}}", "The install failed."),
        ("", "The install failed."),
    ] {
        let replies = [("safe status", safe_status(false, Value::Null)), ("safe install", json!({"code":1, "stdout":"", "stderr":stderr}))];
        let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, press, 3);
        let last = trees.last().unwrap();
        assert!(last.contains("st-sec-install-error") && last.contains(want), "{stderr:?}: {last}");
    }
    let replies = [("safe status", json!({"code":2, "stdout":"", "stderr":"{\"error\":{\"kind\":\"usage\",\"message\":\"unrecognized subcommand 'safe'\"}}"}))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    assert!(trees[1].contains("Update HyperOx core"), "{}", trees[1]);
}

fn finding(id: &str, severity: &str, title: &str) -> Value {
    json!({"id":id, "severity":severity, "title":title, "file":"SKILL.md", "line":3})
}

#[gpui::test]
fn skills_section_is_absent_with_the_gate_closed(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = security_page(cx, &staged, None, &[], "", 1);
    assert!(!trees[1].contains("SKILLS & MCP CHECK") && !trees[1].contains("st-sk-"), "{}", trees[1]);
    assert!(calls.borrow().cores.is_empty(), "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn skills_rows_show_red_yellow_and_none_without_ever_saying_safe(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let report = skills_report(
        json!([
            skill("evil", "red", json!([finding("a", "low", "minor thing"), finding("b", "critical", "pipes curl to sh")])),
            skill("maybe", "yellow", json!([finding("c", "medium", "unpinned npx")])),
            skill("fine", "none", json!([])),
        ]),
        "yellow",
        json!([finding("m", "medium", "server uses @latest")]),
        json!([{"id":"partial", "severity":"low", "title":"one folder was skipped", "file":".", "line":null}]),
    );
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", report)], "", 1);
    let tree = &trees[1];
    for want in ["SKILLS & MCP CHECK", "st-sk-row-0-red", "st-sk-row-1-yellow", "st-sk-row-2-none", "st-sk-row-mcp-yellow", "pipes curl to sh", "unpinned npx", "No known issues found", "MCP servers", "server uses @latest", "one folder was skipped", "st-sk-quarantine-0", "st-sk-quarantine-1"] {
        assert!(tree.contains(want), "{want}: {tree}");
    }
    assert!(!tree.contains("st-sk-quarantine-2") && !tree.contains("st-sk-quarantine-mcp"), "{tree}");
    assert!(!tree.to_lowercase().contains("safe\"") && !tree.contains("is safe") && !tree.contains("Safe skill"), "{tree}");
    assert_eq!(skills_calls(&calls, "report"), 1);
    assert_eq!(skills_calls(&calls, "scan"), 0, "no scan before the click");
    // Details open on a press.
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", skills_report(json!([skill("evil", "red", json!([finding("b", "critical", "pipes curl to sh")]))]), "none", json!([]), json!([])))], "this.press = (_e, cx) => { this.sec.sk.open['0'] = true; };", 2);
    assert!(trees[2].contains("critical: pipes curl to sh (SKILL.md:3)"), "{}", trees[2]);
}

#[gpui::test]
fn skills_scan_runs_only_on_the_click_and_quarantine_asks_first(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let report = skills_report(json!([skill("evil", "red", json!([finding("b", "high", "bad")]))]), "none", json!([]), json!([]));
    let replies = [("skills report", report.clone()), ("skills scan", report), ("skills quarantine", json!({"code":0, "stdout":"/q/evil\n", "stderr":""}))];
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => this.sec.sk.scan(cx);", 3);
    assert_eq!(skills_calls(&calls, "scan"), 1, "{:?}", calls.borrow().cores);
    // Asking changes nothing until Confirm.
    let ask = "this.press = (_e, cx) => this.sec.sk.ask('/home/u/.claude/skills/evil', cx);";
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, ask, 2);
    assert!(trees[2].contains("Move evil to skills-quarantine? It will no longer load in Claude or Codex.") && trees[2].contains("st-sk-confirm") && trees[2].contains("st-sk-cancel"), "{}", trees[2]);
    assert_eq!(skills_calls(&calls, "quarantine"), 0);
    // Cancel closes it without a call.
    let cancel = "this.press = (_e, cx) => { this.sec.sk.ask('/home/u/.claude/skills/evil', cx); this.sec.sk.cancel(cx); };";
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, cancel, 2);
    assert!(!trees[2].contains("st-sk-confirm") && skills_calls(&calls, "quarantine") == 0, "{}", trees[2]);
    // Confirm calls it once with the path, then the report is read again.
    let confirm = "this.press = (_e, cx) => { this.sec.sk.ask('/home/u/.claude/skills/evil', cx); this.sec.sk.confirmed(cx); this.sec.sk.confirmed(cx); };";
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, confirm, 3);
    assert_eq!(calls.borrow().cores.iter().filter(|c| *c == &["skills", "quarantine", "/home/u/.claude/skills/evil"]).count(), 1, "{:?}", calls.borrow().cores);
    assert_eq!(skills_calls(&calls, "report"), 2, "{:?}", calls.borrow().cores);
    // A refusal is shown as core's message.
    let refused = [("skills report", skills_report(json!([skill("evil", "red", json!([]))]), "none", json!([]), json!([]))), ("skills quarantine", json!({"code":1, "stdout":"", "stderr":"{\"error\":{\"kind\":\"refused\",\"message\":\"refused: not in the last report\"}}"}))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &refused, confirm, 4);
    assert!(trees.last().unwrap().contains("refused: not in the last report"), "{}", trees.last().unwrap());
}

#[gpui::test]
fn skills_scanner_install_only_after_the_click_one_at_a_time(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let missing = skills_report(json!([]), "none", json!([]), json!([{"id":"scanner-missing", "severity":"low", "title":"SkillSpector not installed: only HyperOx's own checks ran", "file":".", "line":null}]));
    let replies = [("skills report", missing), ("skills install", json!({"code":0, "stdout":"", "stderr":""}))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    assert!(trees[1].contains("\"st-sk-install\"") && trees[1].contains("80 MB download, 210 MB on disk") && trees[1].contains("SkillSpector not installed"), "{}", trees[1]);
    assert_eq!(skills_calls(&calls, "install"), 0);
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => { this.sec.sk.install(cx); this.sec.sk.install(cx); };", 3);
    assert_eq!(skills_calls(&calls, "install"), 1, "{:?}", calls.borrow().cores);
    // No missing note: no install button.
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[], "", 1);
    assert!(!trees[1].contains("st-sk-install"), "{}", trees[1]);
}

#[gpui::test]
fn skills_toggle_writes_its_line_and_keeps_every_other_byte(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = security_page(cx, &staged, Some("enterprise_preview = true\nskill_scan = true\n"), &[], "", 1);
    assert!(trees[1].contains("st-sec-skillscan-on"), "{}", trees[1]);
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[], "", 1);
    assert!(trees[1].contains("st-sec-skillscan-off"), "{}", trees[1]);
    assert!(!trees[1].contains("\"st-sk-install\""), "no scanner-missing note, no install");
    // The press goes through the real setCoreKey: exact lines, CRLF and BOM kept.
    let press = "this.press = (_e, cx) => { cx.spawn(async (cx) => { await this.setCoreKey('skill_scan', 'true'); cx.notify(); }); };";
    let (_, calls) = security_page(cx, &staged, Some("\u{feff}enterprise_preview = true\r\nk = 1\r\n"), &[], press, 2);
    assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), "\u{feff}skill_scan = true\r\nenterprise_preview = true\r\nk = 1\r\n".to_string())]);
    let off = "this.press = (_e, cx) => { cx.spawn(async (cx) => { await this.setCoreKey('skill_scan', null); cx.notify(); }); };";
    let (_, calls) = security_page(cx, &staged, Some("enterprise_preview = true\r\nskill_scan = true\r\nk = 1\r\n"), &[], off, 2);
    assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), "enterprise_preview = true\r\nk = 1\r\n".to_string())]);
}

#[gpui::test]
fn skills_report_that_cannot_be_read_or_a_core_without_skills_says_so(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for stdout in ["not json", "null", "{}", "{\"skills\":[]}", "{\"skills\":{},\"mcp\":{}}"] {
        let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", json!({"code":0, "stdout":stdout, "stderr":""}))], "", 1);
        assert!(trees[1].contains("Could not read the skills report.") && !trees[1].contains("st-sk-row-"), "{stdout}: {}", trees[1]);
    }
    let old = json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'skills'"});
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", old)], "", 1);
    assert!(trees[1].contains("Update HyperOx core") && !trees[1].contains("st-sk-scan"), "{}", trees[1]);
    assert!(skills_calls(&calls, "scan") == 0);
}

#[gpui::test]
fn skills_report_path_is_shown_with_copy_and_the_timer_never_reads_the_report(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let with_path = core_ok(json!({"skills":[], "mcp":{"color":"none", "findings":[]}, "notes":[], "report_path":"/state/skillscan-report.md"}));
    let replies = [("skills report", with_path)];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "this.press = (_e, cx) => this.sec.sk.showPath(cx);", 2);
    assert!(trees[2].contains("/state/skillscan-report.md") && trees[2].contains("st-sk-copy"), "{}", trees[2]);
    // No report_path (or not a string): nothing to show, no Copy.
    for report in [skills_report(json!([]), "none", json!([]), json!([])), core_ok(json!({"skills":[], "mcp":{"color":"none", "findings":[]}, "notes":[], "report_path":5}))] {
        let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", report)], "this.press = (_e, cx) => this.sec.sk.showPath(cx);", 2);
        assert!(!trees[2].contains("st-sk-path") && !trees[2].contains("st-sk-copy"), "{}", trees[2]);
    }
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 70);
    assert_eq!(skills_calls(&calls, "report"), 1, "only the opening read: {:?}", calls.borrow().cores);
}

// SK-6 edge cases ----------------------------------------------------------------------------------------------

// Presses the page's buttons `ids` in order, one per render, each through its real click handler; an id ending in
// "!!" is clicked twice in a row (a double click).
fn skills_buttons(ids: &[&str]) -> String {
    let ids = serde_json::to_string(ids).unwrap();
    format!(
        "const button = this.button.bind(this); const ids = {ids}; let step = 0; \
        this.button = (t, id, label, onClick, ...rest) => {{ const want = ids[step] ?? ''; \
        if (id === want.replace('!!', '')) this.press = (e, cx) => {{ step++; onClick(e, cx); if (want.endsWith('!!')) onClick(e, cx); }}; \
        return button(t, id, label, onClick, ...rest); }};"
    )
}

// Runs `body` as a press three timer ticks in, once the page's opening reads are done.
// A press that comes after two draws of the page (6 timer ticks), for the id-keyed handlers drawing registers.
fn after_draws(body: &str) -> String {
    format!("let n = 0; const go = (_e, cx) => {{ if (++n < 6) {{ this.press = go; return; }} {body} }}; this.press = go;")
}

fn skills_later(body: &str) -> String {
    format!("this.press = () => {{ this.press = () => {{ this.press = (_e, cx) => {{ {body} }}; }}; }};")
}

// The lines of one skills row (from its id to the next row), so a text can be tied to its row.
fn skills_row(tree: &str, id: &str) -> String {
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains(&format!("\"st-sk-row-{id}-"))).unwrap_or_else(|| panic!("no row {id}: {tree}"));
    let end = lines.iter().skip(at + 1).position(|l| l.contains("\"st-sk-row-")).map_or(lines.len(), |n| at + 1 + n);
    lines[at..end].join("\n")
}

// The Skills & MCP part of the page (the Safe agents part above it says "safe" by name).
fn skills_part(tree: &str) -> &str {
    tree.split("SKILLS & MCP CHECK").nth(1).unwrap_or_else(|| panic!("no skills section: {tree}"))
}

// A text node as the tree prints it.
fn skills_text(s: &str) -> String {
    format!("text {s:?}")
}

fn scanner_missing() -> Value {
    json!({"id":"scanner-missing", "severity":"low", "title":"SkillSpector not installed: only HyperOx's own checks ran", "file":".", "line":null})
}

#[gpui::test]
fn skills_empty_report_shows_one_mcp_row_and_never_says_safe(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", skills_report(json!([]), "none", json!([]), json!([])))], "", 1);
    let part = skills_part(&trees[1]);
    assert!(part.contains("\"st-sk-row-mcp-none\"") && part.contains(&skills_text("MCP servers")) && part.contains(&skills_text("No known issues found")), "{part}");
    for gone in ["\"st-sk-row-0-", "st-sk-toggle-", "st-sk-quarantine-", "st-sk-install", "st-sk-error", "Reading skills report"] {
        assert!(!part.contains(gone), "{gone}: {part}");
    }
    assert!(!part.to_lowercase().contains("safe"), "{part}");
    assert_eq!(skills_calls(&calls, "report"), 1);
    assert_eq!(skills_calls(&calls, "scan"), 0);
}

#[gpui::test]
fn skills_long_lists_show_the_worst_fifty_and_a_more_line(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // 200 skills; the red and yellow ones sit at the end of the report.
    let bad = [150usize, 170, 185, 199];
    let color = |i: usize| match bad.iter().position(|b| *b == i) { Some(p) if p % 2 == 0 => "red", Some(_) => "yellow", None => "none" };
    let many: Vec<Value> = (0..200).map(|i| skill(&format!("s{i:03}"), color(i), json!([finding("x", "high", &format!("t{i}"))]))).collect();
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", skills_report(json!(many), "none", json!([]), json!([])))], "", 1);
    let tree = &trees[1];
    for i in bad {
        let c = color(i);
        assert!(tree.contains(&format!("\"st-sk-row-{i}-{c}\"")) && tree.contains(&format!("\"st-sk-quarantine-{i}\"")) && tree.contains(&skills_text(&format!("t{i}"))), "bad row {i} is among the shown");
    }
    assert_eq!(tree.matches("Str(\"st-sk-row-").count(), 51, "50 skill rows and the MCP row");
    assert_eq!(tree.matches("Str(\"st-sk-quarantine-").count(), 4, "one Quarantine per shown red/yellow row");
    assert!(tree.contains("+150 more"), "{tree}");
    assert!(tree.contains("st-sk-row-mcp-"), "the MCP row always shows");
}

#[gpui::test]
fn skills_names_and_titles_are_shown_verbatim_whatever_they_contain(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "x".repeat(10 * 1024);
    let names: [&str; 4] = ["<script>alert(\"x\")</script>", long.as_str(), "\u{202e}gnp.exe\u{200b}\u{200f}", "two\nlines"];
    let titles: [&str; 4] = ["say \"hi\" & <b>bold</b>", long.as_str(), "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{200d}\u{202b}rtl", "first\nsecond"];
    let skills: Vec<Value> = names.iter().zip(titles.iter()).map(|(n, t)| skill(n, "red", json!([finding("x", "high", t)]))).collect();
    let replies = [("skills report", skills_report(json!(skills), "none", json!([]), json!([])))];
    let press = skills_later("const k = this.sec.sk; ['0', '1', '2', '3'].forEach((i) => { k.open[i] = true; }); k.ask(k.report.skills[0].path, cx);");
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &press, 2);
    let tree = &trees[2];
    for (i, (name, title)) in names.iter().zip(titles.iter()).enumerate() {
        let row = skills_row(tree, &i.to_string());
        assert!(row.contains(&skills_text(name)) && row.contains(&skills_text(title)), "row {i}: {row}");
        assert!(row.contains(&skills_text(&format!("high: {title} (SKILL.md:3)"))), "row {i} details: {row}");
    }
    assert!(tree.contains(&skills_text(&format!("Move {} to skills-quarantine? It will no longer load in Claude or Codex.", names[0]))), "{tree}");
    assert_eq!(tree.matches("Str(\"st-sk-confirm\")").count(), 1, "only the asked row confirms: {tree}");
}

#[gpui::test]
fn skills_details_lines_files_and_odd_severities(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let f = |sev: &str, title: &str, file: &str, line: Value| json!({"id":"x", "severity":sev, "title":title, "file":file, "line":line});
    let findings = json!([
        f("info", "odd", "a.md", json!(1)),
        f("high", "zero", "a.md", json!(0)),
        f("high", "none", "a.md", Value::Null),
        f("high", "huge", "a.md", json!(4294967295u64)),
        f("low", "nofile", "", json!(5)),
        f("High", "caps", "b.md", json!(2)),
    ]);
    let replies = [("skills report", skills_report(json!([skill("s", "red", findings)]), "none", json!([]), json!([])))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-toggle-0"]), 2);
    let row = skills_row(&trees[2], "0");
    for want in ["info: odd (a.md:1)", "high: zero (a.md)", "high: none (a.md)", "high: huge (a.md:4294967295)", "low: nofile", "High: caps (b.md:2)"] {
        assert!(row.contains(&skills_text(want)), "{want}: {row}");
    }
    // The first of the worst known severity is the row's title; unknown ones never outrank it.
    assert!(row.contains(&skills_text("zero")) && row.contains("\"st-sk-toggle-0\"") && row.contains(&skills_text("Hide")), "{row}");
    // Only unknown severities: still a title, never "No known issues found".
    let odd = json!([f("info", "only info", "a.md", json!(1)), f("High", "only caps", "a.md", json!(1))]);
    let replies = [("skills report", skills_report(json!([skill("s", "yellow", odd)]), "none", json!([]), json!([])))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, "", 1);
    let row = skills_row(&trees[1], "0");
    assert!((row.contains(&skills_text("only info")) || row.contains(&skills_text("only caps"))) && !row.contains("No known issues found"), "{row}");
}

#[gpui::test]
fn skills_missing_or_odd_fields_never_break_the_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let skills = json!([
        {"name":"nocolor", "path":"/s/nocolor", "result":{"findings":[]}},
        {"name":"noresult", "path":"/s/noresult"},
        {"name":"nullfindings", "path":"/s/n", "result":{"color":"none", "findings":null}},
        {"name":"objfindings", "path":"/s/o", "result":{"color":"none", "findings":{"a":1}}},
        null,
        {"name":"nopath", "result":{"color":"red", "findings":[finding("x", "high", "bad one")]}},
        {"name":"emptypath", "path":"", "result":{"color":"red", "findings":[finding("x", "high", "bad two")]}},
        {"name":5, "path":7, "result":{"color":"yellow", "findings":[finding("x", "medium", "numbers")]}},
    ]);
    let report = core_ok(json!({"skills":skills, "mcp":{}, "notes":null}));
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", report)], "", 1);
    let part = skills_part(&trees[1]);
    for (i, color) in ["none", "none", "none", "none", "none", "red", "red", "yellow"].iter().enumerate() {
        assert!(part.contains(&format!("\"st-sk-row-{i}-{color}\"")), "{i} {color}: {part}");
        assert!(!part.contains(&format!("\"st-sk-quarantine-{i}\"")), "{i}: no folder, no Quarantine: {part}");
    }
    for i in 0..5 {
        assert!(!part.contains(&format!("\"st-sk-toggle-{i}\"")), "{i}: nothing to detail: {part}");
    }
    assert!(part.contains(&skills_text("bad one")) && part.contains(&skills_text("bad two")) && part.contains(&skills_text("5")) && part.contains(&skills_text("numbers")), "{part}");
    assert!(part.contains("\"st-sk-row-mcp-none\"") && !part.contains("st-sk-install") && !part.contains("Could not read the skills report."), "{part}");
    assert!(calls.borrow().unexpected.iter().all(|u| !u.contains("skills")), "{:?}", calls.borrow().unexpected);
}

// A red skill with no findings is SkillSpector's DO_NOT_INSTALL verdict (core cache.rs color_of); yellow with none is CAUTION.
#[gpui::test]
fn skills_red_or_yellow_row_without_findings_never_says_no_known_issues(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut red = skill("verdict-red", "red", json!([]));
    red["result"]["scanner"] = json!({"score":90, "severity":"HIGH", "recommendation":"DO_NOT_INSTALL"});
    let mut yellow = skill("verdict-yellow", "yellow", json!([]));
    yellow["result"]["scanner"] = json!({"score":40, "severity":"MEDIUM", "recommendation":"CAUTION"});
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", skills_report(json!([red, yellow]), "none", json!([]), json!([])))], "", 1);
    for id in ["0", "1"] {
        let row = skills_row(&trees[1], id);
        assert!(!row.contains("No known issues found"), "a red/yellow dot with an all-clear line: {row}");
    }
    assert!(trees[1].contains("\"st-sk-quarantine-0\"") && trees[1].contains("\"st-sk-quarantine-1\""), "{}", trees[1]);
}

#[gpui::test]
fn skills_quarantine_is_offered_only_on_red_or_yellow(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let skills = json!([
        skill("blue", "blue", json!([finding("x", "high", "odd color")])),
        skill("caps", "Red", json!([finding("x", "high", "caps color")])),
        skill("ok", "red", json!([finding("x", "high", "bad")])),
    ]);
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", skills_report(skills, "none", json!([]), json!([])))], "", 1);
    let tree = &trees[1];
    assert!(tree.contains("\"st-sk-row-0-blue\"") && tree.contains(&skills_text("odd color")) && tree.contains("\"st-sk-quarantine-2\""), "{tree}");
    assert!(!tree.contains("\"st-sk-quarantine-0\"") && !tree.contains("\"st-sk-quarantine-1\""), "only red/yellow rows can be quarantined: {tree}");
}

#[gpui::test]
fn skills_details_skip_null_or_partial_findings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let findings = json!([null, {"id":"x", "severity":"high"}, finding("y", "high", "ok one")]);
    let replies = [("skills report", skills_report(json!([skill("s", "red", findings)]), "none", json!([]), json!([])))];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-toggle-0"]), 2);
    let row = skills_row(&trees[2], "0");
    assert!(row.contains(&skills_text("high: ok one (SKILL.md:3)")) && row.contains(&skills_text("Hide")), "{row}");
    assert!(!row.contains("undefined") && !row.contains("null:"), "{row}");
}

#[gpui::test]
fn skills_quarantine_targets_the_clicked_row_s_path_as_one_argument(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let windows = "C:\\Users\\J\u{f6}hn Doe\\proj x\\.claude\\skills\\same";
    let mut first = skill("same", "red", json!([finding("x", "high", "first")]));
    first["path"] = json!("/home/u/.claude/skills/same");
    let mut second = skill("same", "red", json!([finding("x", "high", "second")]));
    second["root"] = json!(".claude/skills");
    second["path"] = json!(windows);
    let report = skills_report(json!([first, second]), "none", json!([]), json!([]));
    let replies = [("skills report", report), ("skills quarantine", json!({"code":0, "stdout":"{\"quarantined\":\"x\"}", "stderr":""}))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-quarantine-1", "st-sk-confirm!!"]), 3);
    assert!(skills_row(&trees[1], "1").contains("\"st-sk-confirm\"") && !skills_row(&trees[1], "0").contains("\"st-sk-confirm\""), "{}", trees[1]);
    let quarantined: Vec<Vec<String>> = calls.borrow().cores.iter().filter(|c| c.get(1).map(String::as_str) == Some("quarantine")).cloned().collect();
    assert_eq!(quarantined, vec![vec!["skills".to_string(), "quarantine".to_string(), windows.to_string()]], "once, the clicked row's path, one argument");
    assert_eq!(skills_calls(&calls, "report"), 2, "read again after: {:?}", calls.borrow().cores);
    assert!(!trees[3].contains("\"st-sk-confirm\""), "{}", trees[3]);
}

#[gpui::test]
fn skills_cancel_then_scan_now_scans_and_never_quarantines(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let before = skills_report(json!([skill("evil", "red", json!([finding("x", "high", "bad")]))]), "none", json!([]), json!([]));
    let after = skills_report(json!([skill("after-scan", "yellow", json!([finding("x", "medium", "meh")]))]), "none", json!([]), json!([]));
    let replies = [("skills report", before), ("skills scan", after), ("skills quarantine", json!({"code":0, "stdout":"", "stderr":""}))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-quarantine-0", "st-sk-cancel", "st-sk-scan"]), 4);
    assert_eq!(skills_calls(&calls, "quarantine"), 0, "{:?}", calls.borrow().cores);
    assert_eq!(skills_calls(&calls, "scan"), 1, "{:?}", calls.borrow().cores);
    assert!(calls.borrow().cores.iter().any(|c| c == &["skills", "scan", "--json", "--cwd", "/fixture/project"]), "{:?}", calls.borrow().cores);
    let tree = trees.last().unwrap();
    assert!(tree.contains(&skills_text("after-scan")) && !tree.contains("\"st-sk-confirm\"") && tree.contains("\"st-sk-scan\""), "{tree}");
}

#[gpui::test]
fn skills_one_action_at_a_time_across_scan_install_and_quarantine(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let report = skills_report(json!([skill("evil", "red", json!([finding("x", "high", "bad")]))]), "none", json!([]), json!([scanner_missing()]));
    let ok = json!({"code":0, "stdout":"{}", "stderr":""});
    let replies = [("skills report", report.clone()), ("skills scan", report), ("skills install", ok.clone()), ("skills quarantine", ok)];
    let count = |calls: &Rc<RefCell<Calls>>| (skills_calls(calls, "scan"), skills_calls(calls, "install"), skills_calls(calls, "quarantine"));
    // Scan first: install, a second scan and a confirmed quarantine do nothing while it runs.
    let press = skills_later("const k = this.sec.sk; k.scan(cx); k.install(cx); k.scan(cx); k.ask(k.report.skills[0].path, cx); k.confirmed(cx);");
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &press, 2);
    assert_eq!(count(&calls), (1, 0, 0), "{:?}", calls.borrow().cores);
    assert!(trees[2].contains("\"st-sk-scan\"") && trees[2].contains("\"st-sk-install\""), "busy is cleared after: {}", trees[2]);
    // Install first: Scan now does nothing while it runs.
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_later("this.sec.sk.install(cx); this.sec.sk.scan(cx);"), 2);
    assert_eq!(count(&calls), (0, 1, 0), "{:?}", calls.borrow().cores);
    // While an action runs the page says so (its button is gone) and every other press is ignored.
    for (busy, shown, gone) in [
        ("scan", skills_text("Scanning\u{2026}"), "\"st-sk-scan\""),
        ("install", skills_text("Installing\u{2026}"), "\"st-sk-install\""),
        ("quarantine", "\"st-sk-scan\"".to_string(), "Scanning\u{2026}"),
    ] {
        let press = skills_later(&format!("const k = this.sec.sk; k.busy = '{busy}'; k.scan(cx); k.install(cx); k.ask(k.report.skills[0].path, cx); k.confirmed(cx);"));
        let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &press, 2);
        assert_eq!(count(&calls), (0, 0, 0), "{busy}: {:?}", calls.borrow().cores);
        assert!(trees[2].contains(&shown) && !trees[2].contains(gone), "{busy}: {}", trees[2]);
    }
}

#[gpui::test]
fn skills_scan_failure_shows_why_and_frees_scan_now(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let bad = "Could not read the skills report.";
    let cases = [
        (Some(json!({"code":1, "stdout":"", "stderr":"{\"error\":{\"kind\":\"internal\",\"message\":\"cannot read ~/.claude/skills: denied\"}}"})), "cannot read ~/.claude/skills: denied"),
        (Some(json!({"code":1, "stdout":"", "stderr":"{\"error\":{\"kind\":\"internal\"}}"})), bad),
        (Some(json!({"code":1, "stdout":"", "stderr":""})), bad),
        (Some(json!({"code":1, "stdout":"", "stderr":"progress\nerror: plain line\n"})), "error: plain line"),
        (Some(json!({"code":0, "stdout":"Scanning... done", "stderr":""})), bad),
        (Some(json!({"code":0, "stdout":"", "stderr":""})), bad),
        // core itself could not be started: the call rejects
        (None, bad),
    ];
    for (reply, want) in cases {
        let mut replies = vec![("skills report", skills_report(json!([]), "none", json!([]), json!([])))];
        if let Some(r) = reply.clone() {
            replies.push(("skills scan", r));
        }
        let press = skills_later("this.sec.sk.scan(cx); this.press = (_e, cx) => this.sec.sk.scan(cx);");
        let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &press, 2);
        assert_eq!(skills_calls(&calls, "scan"), 2, "{reply:?}: busy is cleared after a failure: {:?}", calls.borrow().cores);
        let tree = &trees[2];
        assert!(tree.contains("\"st-sk-error\"") && tree.contains(&skills_text(want)), "{reply:?}: {tree}");
        assert!(tree.contains("\"st-sk-scan\"") && !tree.contains("Scanning\u{2026}") && !tree.contains("Update HyperOx core"), "{reply:?}: {tree}");
    }
}

#[gpui::test]
fn skills_scan_on_an_old_core_says_update(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [
        ("skills report", skills_report(json!([skill("evil", "red", json!([finding("x", "high", "bad")]))]), "none", json!([]), json!([]))),
        ("skills scan", json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'scan'"})),
    ];
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_later("this.sec.sk.scan(cx);"), 2);
    let part = skills_part(&trees[2]);
    assert!(part.contains("Update HyperOx core") && !part.contains("\"st-sk-row-") && !part.contains("\"st-sk-scan\""), "{part}");
}

#[gpui::test]
fn skills_gate_closed_during_a_scan_hides_the_section_and_reads_no_more(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let report = skills_report(json!([skill("evil", "red", json!([finding("x", "high", "bad")]))]), "none", json!([]), json!([]));
    let replies = [("skills report", report.clone()), ("skills scan", report)];
    let press = skills_later("this.sec.sk.scan(cx); cx.spawn(async (cx) => { await this.setCoreKey('enterprise_preview', null); this.sec.refresh(cx); });");
    let (trees, calls) = security_page(cx, &staged, Some("enterprise_preview = true\nskill_scan = true\n"), &replies, &press, 3);
    let tree = trees.last().unwrap();
    assert!(tree.contains("Agent security is part of HyperOx Enterprise.") && !tree.contains("SKILLS & MCP CHECK") && !tree.contains("st-sk-") && !tree.contains("st-sec-skillscan"), "{tree}");
    assert_eq!(skills_calls(&calls, "report"), 1, "{:?}", calls.borrow().cores);
    assert_eq!(skills_calls(&calls, "scan"), 1, "{:?}", calls.borrow().cores);
    assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), "skill_scan = true\n".to_string())]);
}

#[gpui::test]
fn skills_toggle_is_on_only_for_a_top_level_true(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (rest, on) in [
        ("skill_scan = true # on\n", true),
        ("skill_scan=true\n", true),
        ("skill_scan = true\r\n", true),
        ("skill_scan = \"true\"\n", false),
        ("skill_scan = TRUE\n", false),
        ("skill_scan = false\n", false),
        ("skill_scan = 1\n", false),
        ("# skill_scan = true\n", false),
        ("[scan]\nskill_scan = true\n", false),
        ("note = \"\"\"\nskill_scan = true\n\"\"\"\n", false),
        ("", false),
    ] {
        let file = format!("{ENTERPRISE}{rest}");
        let (trees, _) = security_page(cx, &staged, Some(file.as_str()), &[], "", 1);
        let id = if on { "st-sec-skillscan-on" } else { "st-sec-skillscan-off" };
        assert!(trees[1].contains(&format!("\"{id}\"")), "{rest:?}: {}", trees[1]);
    }
    // Closed gate: no switch and no skills call, even with skill_scan on.
    let (trees, calls) = security_page(cx, &staged, Some("skill_scan = true\n"), &[], "", 1);
    assert!(!trees[1].contains("st-sec-skillscan") && skills_calls(&calls, "report") == 0, "{}", trees[1]);
}

#[gpui::test]
fn skills_toggle_clicks_replace_a_string_value_and_never_touch_a_table(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let press = "const tg = this.toggle.bind(this); this.toggle = (t, id, on, f) => { if (id === 'st-sec-skillscan') this.press = f; return tg(t, id, on, f); };";
    let multi = "enterprise_preview = true\nnote = \"\"\"\nskill_scan = true\n\"\"\"\n";
    let multi_on = format!("skill_scan = true\n{multi}");
    for (file, first, second) in [
        ("enterprise_preview = true\nskill_scan = \"true\"\nk = 1\n", "enterprise_preview = true\nskill_scan = true\nk = 1\n", "enterprise_preview = true\nk = 1\n"),
        ("enterprise_preview = true\n[scan]\nskill_scan = true\n", "skill_scan = true\nenterprise_preview = true\n[scan]\nskill_scan = true\n", "enterprise_preview = true\n[scan]\nskill_scan = true\n"),
        (multi, multi_on.as_str(), multi),
    ] {
        let (trees, calls) = security_page(cx, &staged, Some(file), &[], press, 2);
        assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), first.to_string()), (CORE_CONFIG.to_string(), second.to_string())], "{file:?}");
        assert!(trees[0].contains("st-sec-skillscan-off") && trees[1].contains("st-sec-skillscan-on") && trees[2].contains("st-sec-skillscan-off"), "{file:?}: {}", trees[2]);
        assert_eq!(skills_calls(&calls, "scan"), 0, "the switch never scans: {:?}", calls.borrow().cores);
    }
}

#[gpui::test]
fn skills_open_report_edges_and_copy(cx: &mut TestAppContext) {
    // Decided (SK-6 fix round 1): the report path comes from the report JSON's `report_path`, never from plain text.
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let with_path = |p: Value| {
        let mut r = skills_report(json!([]), "none", json!([]), json!([]));
        let mut body: Value = serde_json::from_str(r["stdout"].as_str().unwrap()).unwrap();
        if !p.is_null() {
            body["report_path"] = p;
        }
        r["stdout"] = json!(body.to_string());
        r
    };
    for p in [Value::Null, json!(""), json!("   \r\n"), json!(5), json!(["/x"])] {
        let replies = [("skills report --json", with_path(p.clone()))];
        let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-report"]), 2);
        let last = trees.last().unwrap();
        assert!(!last.contains("st-sk-path") && !last.contains("st-sk-copy") && last.contains("\"st-sk-report\""), "{p}: {last}");
        assert!(calls.borrow().effects.iter().all(|(n, _)| n != "copyText"), "{p}");
    }
    let path = "C:\\Users\\J\u{f6}hn Doe\\AppData\\Local\\h0x\\skillscan-report.md";
    let replies = [("skills report --json", with_path(json!(format!("{path}\r\n"))))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-report", "st-sk-copy"]), 3);
    let at = trees[3].lines().position(|l| l.contains("\"st-sk-path\"")).unwrap_or_else(|| panic!("{}", trees[3]));
    assert!(trees[3].lines().skip(at).take(3).any(|l| l.trim() == skills_text(path)), "the path, trimmed: {}", trees[3]);
    let copies: Vec<Value> = calls.borrow().effects.iter().filter(|(n, _)| n == "copyText").map(|(_, a)| a[0].clone()).collect();
    assert_eq!(copies, vec![json!(path)], "{:?}", calls.borrow().effects);
    assert_eq!(skills_calls(&calls, "scan"), 0);
}

// h0x-core prints JSON whenever stdout is piped (core cli.rs: `let json = asked || piped`), and the app's `core` always pipes.
#[gpui::test]
fn skills_open_report_never_shows_the_json_core_prints_when_piped(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let report = skills_report(json!([skill("evil", "red", json!([finding("x", "high", "bad")]))]), "none", json!([]), json!([]));
    let replies = [("skills report", report.clone())];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-report", "st-sk-copy"]), 3);
    let first_line = report["stdout"].as_str().unwrap().lines().next().unwrap().to_string();
    assert!(!trees[3].contains(&skills_text(&first_line)), "the report's JSON is not its path: {}", trees[3]);
    assert!(calls.borrow().effects.iter().filter(|(n, _)| n == "copyText").all(|(_, a)| !a[0].as_str().unwrap_or("").starts_with('{')), "{:?}", calls.borrow().effects);
}

#[gpui::test]
fn skills_install_failure_notes_dim_and_report_reread(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let dim = security_values()["theme"]["dim"].clone();
    let partial = json!({"id":"partial", "severity":"low", "title":"one folder was skipped", "file":".", "line":null});
    let report = skills_report(json!([]), "none", json!([]), json!([null, scanner_missing(), partial]));
    let replies = [("skills report", report), ("skills install", json!({"code":1, "stdout":"", "stderr":"downloading\npip: no space left on device"}))];
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &skills_buttons(&["st-sk-install!!"]), 2);
    assert_eq!(skills_calls(&calls, "install"), 1, "a double click installs once: {:?}", calls.borrow().cores);
    assert!(calls.borrow().cores.iter().any(|c| c == &["skills", "install"]), "{:?}", calls.borrow().cores);
    assert_eq!(skills_calls(&calls, "report"), 2, "read again after the install: {:?}", calls.borrow().cores);
    let tree = &trees[2];
    assert!(tree.contains("\"st-sk-install-error\"") && tree.contains(&skills_text("pip: no space left on device")) && tree.contains("\"st-sk-install\"") && !tree.contains("Installing\u{2026}"), "{tree}");
    for id in ["st-sk-note-partial", "st-sk-note-scanner-missing"] {
        let line = tree.lines().find(|l| l.contains(&format!("\"{id}\""))).unwrap_or_else(|| panic!("{id}: {tree}"));
        assert!(line.contains(&format!(".text_color[Str({dim})]")), "{id} is dim: {line}");
    }
}

#[gpui::test]
fn skills_unreadable_first_report_says_so_and_still_offers_scan_now(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let bad = "Could not read the skills report.";
    for (stdout, code, stderr, want) in [
        ("", 0, "", bad),
        ("[]", 0, "", bad),
        ("true", 0, "", bad),
        ("\"x\"", 0, "", bad),
        ("{\"skills\":null,\"mcp\":{}}", 0, "", bad),
        ("{\"skills\":[],\"mcp\":null}", 0, "", bad),
        ("{\"skills\":[],\"mcp\":\"none\"}", 0, "", bad),
        ("{\"skills\":[", 0, "", bad),
        ("", 1, "{\"error\":{\"kind\":\"internal\",\"message\":\"state folder unreadable\"}}", "state folder unreadable"),
    ] {
        let reply = json!({"code":code, "stdout":stdout, "stderr":stderr});
        let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", reply.clone())], "", 1);
        let part = skills_part(&trees[1]);
        assert!(part.contains(&skills_text(want)) && !part.contains("\"st-sk-row-") && !part.contains("Reading skills report"), "{reply}: {part}");
        assert!(part.contains("\"st-sk-scan\"") && part.contains("\"st-sk-report\""), "{reply}: {part}");
        assert_eq!(skills_calls(&calls, "scan"), 0);
    }
}

#[gpui::test]
fn skills_scan_always_passes_a_cwd_and_rows_without_findings_never_claim_no_issues(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let report = skills_report(json!([skill("a", "none", json!([]))]), "none", json!([]), json!([]));
    let (_, calls) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", report.clone()), ("skills scan", report)], "this.press = (_e, cx) => this.sec.sk.scan(cx);", 3);
    let scans: Vec<_> = calls.borrow().cores.iter().filter(|c| c.get(1).map(String::as_str) == Some("scan")).cloned().collect();
    assert_eq!(scans.len(), 1);
    assert!(scans[0].iter().any(|a| a == "--cwd") && scans[0].last().is_some_and(|d| !d.is_empty() && !d.starts_with("--")), "{scans:?}");
    // Red or yellow without findings: the scanner's verdict, else "Needs review"; never the all-clear line.
    let mut red = skill("r", "red", json!([]));
    red["result"]["scanner"] = json!({"score":9, "severity":"high", "recommendation":"DO_NOT_INSTALL"});
    let mut yellow = skill("y", "yellow", json!([]));
    yellow["result"]["scanner"] = json!({"score":5, "severity":"medium", "recommendation":"CAUTION"});
    let report = skills_report(json!([red, yellow, skill("z", "red", json!([])), skill("t", "red", json!([{"id":"x", "severity":"high"}, null]))]), "none", json!([]), json!([]));
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", report)], "", 1);
    let tree = &trees[1];
    for want in ["SkillSpector: do not install", "SkillSpector: use with caution", "Needs review", "(no title)"] {
        assert!(tree.contains(want), "{want}: {tree}");
    }
    assert_eq!(tree.matches("No known issues found").count(), 1, "only the MCP row (colour none) says it: {tree}");
}

#[gpui::test]
fn the_test_only_press_runs_the_handler_a_click_runs_and_ignores_unknown_ids(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("safe status", safe_status(true, Value::Null))];
    // Handlers are registered as the page is drawn, and the harness draws only between its 150 ms steps (3 timer
    // ticks each), so the press waits 6 ticks: skills_later's 3 all fall before the first draw. The harness names the
    // switch by its state (st-sec-safe-off), which is the id it is drawn with here; the real id is st-sec-safe.
    let press = after_draws("this.pressId('nothing-here', cx); this.pressId('st-sec-safe-off', cx);");
    let (trees, calls) = security_page(cx, &staged, Some(ENTERPRISE), &replies, &press, 5);
    assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), "safe_agents = \"log\"\nenterprise_preview = true\n".to_string())], "the same write the switch's click makes");
    assert!(trees.last().unwrap().contains("st-sec-safe-on"), "{}", trees.last().unwrap());
    // On, then pressed again: the key is gone.
    let press = after_draws("this.pressId('st-sec-safe-on', cx);");
    let (_, calls) = security_page(cx, &staged, Some("enterprise_preview = true\nsafe_agents = \"log\"\n"), &replies, &press, 5);
    assert_eq!(calls.borrow().writes, vec![(CORE_CONFIG.to_string(), "enterprise_preview = true\n".to_string())]);
}

#[gpui::test]
fn skills_missing_scanner_as_a_finding_of_each_skill_shows_install_and_is_not_the_rows_text(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let gone = finding("scanner-missing", "low", "SkillSpector not installed: only HyperOx's own checks ran");
    // The real core's shape: the note rides in each skill's findings, the report's own notes are empty.
    let report = skills_report(
        json!([
            skill("clean", "none", json!([gone.clone()])),
            skill("evil", "red", json!([gone.clone(), finding("c", "high", "pipes curl to sh")])),
        ]),
        "none",
        json!([]),
        json!([]),
    );
    let (trees, _) = security_page(cx, &staged, Some(ENTERPRISE), &[("skills report", report)], "", 1);
    let tree = &trees[1];
    assert!(tree.contains("\"st-sk-install\"") && tree.contains("80 MB download"), "{tree}");
    assert!(tree.contains(&skills_text("pipes curl to sh")) && tree.contains(&skills_text("No known issues found")), "{tree}");
    assert!(!tree.contains(&skills_text("SkillSpector not installed: only HyperOx's own checks ran")), "the note is never a row's text: {tree}");
    assert!(!tree.contains("\"st-sk-toggle-0\""), "a skill with only that note has no findings to open: {tree}");
}

#[gpui::test]
fn settings_remote_browser_login_off_offers_a_username_and_generate_only(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    let (tree, calls) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("BROWSER LOGIN") && tree.contains("Let a browser sign in to the web panel with a username, password and authenticator code. The pairing link still works without it."), "{tree}");
    assert!(tree.contains("st-r-login-generate") && tree.contains("Generate password and turn on"), "{tree}");
    // `core` has no stdin, so there is no own-password field and no --password-stdin.
    assert!(!tree.contains("own password") && !tree.contains("st-r-login-reset") && !tree.contains("st-r-login-off") && !tree.contains("st-r-login-shown"), "{tree}");
    let c = calls.borrow();
    assert!(c.cores.iter().any(|a| *a == ["bridge", "login", "status", "--json"]), "{:?}", c.cores);
    assert!(login_calls(&calls).is_empty() && c.unexpected.is_empty(), "{:?} {:?}", c.cores, c.unexpected);
}

#[gpui::test]
fn settings_remote_browser_login_on_shows_the_user_and_codes_left_and_asks_before_reset_or_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login status", login_status(true, Some("vijay"), 7)));
    let (tree, calls) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("Browser login is on for vijay · 7 recovery codes left"), "{tree}");
    assert!(tree.contains("st-r-login-reset") && tree.contains("Reset (new password, code and recovery codes)") && tree.contains("st-r-login-off") && tree.contains("Turn off"), "{tree}");
    assert!(!tree.contains("st-r-login-generate") && !tree.contains("st-r-login-ask") && !tree.contains("st-r-login-shown"), "nothing secret and no question until asked: {tree}");
    // Reset and Turn off only ask: the question has a yes and a cancel, and the core is not called.
    for (ask, yes, text) in [("reset", "st-r-login-reset-yes", "Reset? The password"), ("off", "st-r-login-off-yes", "Turn off browser login?")] {
        let (tree, calls) = describe_remote(cx, &staged, &replies, &format!("this.loginAsk = '{ask}';"));
        assert!(tree.contains("st-r-login-ask") && tree.contains(text) && tree.contains(yes) && tree.contains("st-r-login-ask-no"), "{ask}: {tree}");
        assert!(login_calls(&calls).is_empty(), "{ask}: asking changes nothing: {:?}", calls.borrow().cores);
    }
    assert!(login_calls(&calls).is_empty(), "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn settings_remote_browser_login_set_shows_the_secrets_once_and_never_puts_them_in_an_argument(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login set", login_set_reply()));
    let (tree, calls) = describe_remote(cx, &staged, &replies, "this.loginSet('vijay', cx);");
    let c = calls.borrow();
    assert_eq!(login_calls(&calls), vec![vec!["bridge", "login", "set", "--user", "vijay", "--generate", "--json"]], "{:?}", c.cores);
    assert!(c.cores.iter().all(|a| !a.join(" ").contains("abcde-fghjk") && !a.iter().any(|x| x == "--password-stdin" || x == "--password")), "no password on a command line: {:?}", c.cores);
    assert!(tree.contains("st-r-login-shown") && tree.contains("Save these now. They will not be shown again."), "{tree}");
    assert!(tree.contains("abcde-fghjk-mnpqr-stuvw") && tree.contains("st-r-login-password-copy"), "the generated password and its Copy: {tree}");
    assert!(tree.contains("st-r-login-qr") && tree.matches("#000000").count() >= 6 && tree.contains("#ffffff"), "the authenticator QR is drawn: {tree}");
    assert!(tree.contains("otpauth://totp/HyperOx:vijay?secret=JBSWY3DPEHPK3PXP") && tree.contains("st-r-login-otpauth-copy"), "{tree}");
    for code in ["aaaaa-bbbbb", "ccccc-ddddd", "eeeee-fffff", "ggggg-hhhhh", "jjjjj-kkkkk", "mmmmm-nnnnn", "ppppp-qqqqq", "rrrrr-sssss", "ttttt-uuuuu", "vvvvv-wwwww"] {
        assert!(tree.contains(code), "{code}: {tree}");
    }
    assert!(tree.contains("st-r-login-codes-copy") && tree.contains("Copy all"), "{tree}");
    let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert_eq!(toasts, [&json!({"title":"Signed out 2 browsers","level":"success"})], "{:?}", c.effects);
}

#[gpui::test]
fn settings_remote_browser_login_copy_all_copies_the_ten_codes_and_the_view_goes_when_the_page_is_left(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login set", login_set_reply()));
    let press = "const real = this.button.bind(this); let pressed = false; \
        this.button = (t, id, label, onClick) => { if (id === 'st-r-login-codes-copy' && !pressed) { pressed = true; onClick(); } return real(t, id, label, onClick); };";
    let (_, calls) = describe_remote(cx, &staged, &replies, &format!("this.loginSet('vijay', cx); {press}"));
    let copies: Vec<Vec<Value>> = calls.borrow().effects.iter().filter(|(n, _)| n == "copyText").map(|(_, a)| a.clone()).collect();
    let all = "aaaaa-bbbbb\nccccc-ddddd\neeeee-fffff\nggggg-hhhhh\njjjjj-kkkkk\nmmmmm-nnnnn\nppppp-qqqqq\nrrrrr-sssss\nttttt-uuuuu\nvvvvv-wwwww";
    assert_eq!(copies, vec![vec![json!(all)]], "{:?}", calls.borrow().effects);
    // Leaving the page and coming back shows no secrets.
    let (tree, _) = describe_remote(cx, &staged, &replies, "this.loginSet('vijay', cx); this.openSection('look', cx); this.openSection('remote', cx);");
    assert!(!tree.contains("st-r-login-shown") && !tree.contains("abcde-fghjk") && !tree.contains("Save these now"), "{tree}");
}

#[gpui::test]
fn settings_remote_browser_login_off_asks_then_turns_off_and_reports_the_signed_out_browsers(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login status", login_status(true, Some("vijay"), 10)));
    replies.push(("bridge login off", core_ok(json!({"enabled":false, "revoked":3}))));
    let press = "const real = this.button.bind(this); let pressed = false; \
        this.button = (t, id, label, onClick) => { if (id === 'st-r-login-off-yes' && !pressed) { pressed = true; onClick(null, cx); } return real(t, id, label, onClick); };";
    let (_, calls) = describe_remote(cx, &staged, &replies, &format!("this.loginAsk = 'off'; {press}"));
    let c = calls.borrow();
    assert_eq!(login_calls(&calls), vec![vec!["bridge", "login", "off", "--json"]], "{:?}", c.cores);
    let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
    assert_eq!(toasts, [&json!({"title":"Signed out 3 browsers","level":"success"})], "{:?}", c.effects);
}

#[gpui::test]
fn settings_remote_browser_login_reset_after_yes_sets_a_new_login_for_the_same_user(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login status", login_status(true, Some("vijay"), 4)));
    replies.push(("bridge login set", login_set_reply()));
    let press = "const real = this.button.bind(this); let pressed = false; \
        this.button = (t, id, label, onClick) => { if (id === 'st-r-login-reset-yes' && !pressed) { pressed = true; onClick(null, cx); } return real(t, id, label, onClick); };";
    let (tree, calls) = describe_remote(cx, &staged, &replies, &format!("this.loginAsk = 'reset'; {press}"));
    assert_eq!(login_calls(&calls), vec![vec!["bridge", "login", "set", "--user", "vijay", "--generate", "--json"]], "{:?}", calls.borrow().cores);
    assert!(tree.contains("st-r-login-shown") && tree.contains("abcde-fghjk-mnpqr-stuvw"), "the new secrets are shown: {tree}");
}

#[gpui::test]
fn settings_remote_browser_login_refusals_are_plain_and_show_no_secrets(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (code, want) in [
        ("bad_user", "The username can use letters, numbers, dots, dashes and underscores, up to 64 characters."),
        ("weak_password", "That password is too weak. Use at least 12 characters."),
        ("no_stdin", "The core could not read a password from the app. Generate one instead."),
        ("other", "core says other"),
    ] {
        let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
        replies.push(("bridge login set", login_refused(code)));
        let (tree, calls) = describe_remote(cx, &staged, &replies, "this.loginSet('bad user!', cx);");
        assert!(tree.contains(want), "{code}: {tree}");
        assert!(!tree.contains("st-r-login-shown") && !tree.contains("Save these now"), "{code}: {tree}");
        assert!(calls.borrow().effects.iter().all(|(n, _)| n != "notify"), "{code}: {:?}", calls.borrow().effects);
    }
}

#[gpui::test]
fn settings_remote_browser_login_an_older_core_without_it_shows_the_update_hint_and_the_rest_of_the_page_works(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login status", json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'login'\n"})));
    let (tree, calls) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("BROWSER LOGIN") && tree.contains("Update h0x-core to use browser login."), "{tree}");
    assert!(!tree.contains("st-r-login-generate") && !tree.contains("st-r-login-reset") && !tree.contains("st-r-login-off"), "no login buttons on an older core: {tree}");
    assert!(!tree.contains("unrecognized subcommand") && !tree.contains("Update h0x-core to use remote control."), "the rest of Remote is not an error: {tree}");
    assert!(tree.contains("st-r-lock") && tree.contains("st-r-web-start"), "{tree}");
    assert!(login_calls(&calls).is_empty(), "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn settings_remote_browser_login_status_with_no_recovery_codes_left_or_an_empty_object_still_renders(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login status", core_ok(json!({"enabled":true, "user":"vijay", "created_ms":null, "recovery_left":0}))));
    let (tree, _) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("Browser login is on for vijay · 0 recovery codes left") && tree.contains("st-r-login-reset"), "{tree}");
    // `{}` (no `enabled`) reads as off: a username field and Generate, never "undefined".
    replies.push(("bridge login status", core_ok(json!({}))));
    let (tree, _) = describe_remote(cx, &staged, &replies, "");
    assert!(tree.contains("st-r-login-generate") && !tree.contains("st-r-login-reset") && !tree.contains("undefined"), "{tree}");
}

#[gpui::test]
fn settings_remote_browser_login_on_with_a_null_user_or_missing_fields_never_shows_null_or_undefined(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for status in [json!({"enabled":true, "user":null, "created_ms":null, "recovery_left":3}), json!({"enabled":true})] {
        let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
        replies.push(("bridge login status", core_ok(status.clone())));
        let (tree, _) = describe_remote(cx, &staged, &replies, "");
        assert!(tree.contains("st-r-login-off"), "{status}: still on, still can be turned off: {tree}");
        assert!(!tree.contains("for null") && !tree.contains("undefined"), "{status}: {tree}");
    }
}

#[gpui::test]
fn settings_remote_browser_login_an_empty_or_blank_username_is_sent_as_one_empty_argument_and_the_core_refusal_is_shown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login set", login_refused("bad_user")));
    for input in ["", "   "] {
        let setup = format!("this.loginInput.set_value('{input}'); {}", press_each(&["st-r-login-generate"], false));
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
        // `--generate` is never read as the username.
        assert_eq!(login_calls(&calls), vec![vec!["bridge", "login", "set", "--user", "", "--generate", "--json"]], "{input:?}");
        assert!(tree.contains("The username can use letters, numbers, dots, dashes and underscores, up to 64 characters."), "{input:?}: {tree}");
        assert!(!tree.contains("st-r-login-shown"), "{input:?}: {tree}");
    }
}

#[gpui::test]
fn settings_remote_browser_login_a_username_with_spaces_and_unicode_goes_to_the_core_as_one_argument_and_bad_user_is_shown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login set", login_refused("bad_user")));
    let setup = format!("this.loginInput.set_value('  José 名 k  '); {}", press_each(&["st-r-login-generate"], false));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert_eq!(login_calls(&calls), vec![vec!["bridge", "login", "set", "--user", "José 名 k", "--generate", "--json"]], "trimmed, not split");
    assert!(tree.contains("The username can use letters, numbers, dots, dashes and underscores, up to 64 characters."), "{tree}");
    assert!(!tree.contains("core says bad_user") && !tree.contains("st-r-login-shown"), "{tree}");
}

#[gpui::test]
fn settings_remote_browser_login_double_click_on_generate_runs_set_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login set", login_set_reply()));
    let setup = format!("this.loginInput.set_value('vijay'); {}", press_each(&["st-r-login-generate"], true));
    let (tree, calls) = describe_pair(cx, &staged, "remote", signed_in(), &replies, &setup, 1);
    assert_eq!(login_calls(&calls).len(), 1, "{:?}", calls.borrow().cores);
    assert!(tree.contains("st-r-login-shown") && tree.contains("abcde-fghjk-mnpqr-stuvw"), "{tree}");
    // Two direct calls while the first is pending: still one.
    let (_, calls) = describe_remote(cx, &staged, &replies, "this.loginSet('vijay', cx); this.loginSet('vijay', cx);");
    assert_eq!(login_calls(&calls).len(), 1, "{:?}", calls.borrow().cores);
}

#[gpui::test]
fn settings_remote_browser_login_signed_out_shows_generate_reset_and_off_without_a_click_handler(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let signed_out = account_value(&[], None);
    let off = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    let mut on = off.clone();
    on.push(("bridge login status", login_status(true, Some("vijay"), 5)));
    for (label, replies, ids) in [("off", &off, &["st-r-login-generate"][..]), ("on", &on, &["st-r-login-reset", "st-r-login-off"][..])] {
        let (tree, calls) = describe_pair(cx, &staged, "remote", signed_out.clone(), replies, "", 0);
        for id in ids {
            let line = id_line(&tree, id);
            assert!(!line.contains(":on_click(fn)") && !line.contains(".cursor_pointer"), "{label} {id}: {line}");
        }
        assert!(login_calls(&calls).is_empty(), "{label}: {:?}", calls.borrow().cores);
        let (tree, _) = describe_pair(cx, &staged, "remote", signed_in(), replies, "", 0);
        for id in ids {
            assert!(id_line(&tree, id).contains(":on_click(fn)"), "{label} {id}: signed in: {tree}");
        }
    }
}

#[gpui::test]
fn settings_remote_browser_login_a_qr_whose_size_does_not_match_its_rows_still_shows_the_codes_and_the_otpauth_text(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut reply: Value = serde_json::from_str(login_set_reply()["stdout"].as_str().unwrap()).unwrap();
    for qr in [json!({"size":21, "rows":["101", "010", "111"]}), json!({"size":0, "rows":[]}), json!({"size":3, "rows":["1x1", "010", "111"]}), json!(null)] {
        reply["qr"] = qr.clone();
        let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
        replies.push(("bridge login set", core_ok(reply.clone())));
        let (tree, _) = describe_remote(cx, &staged, &replies, "this.loginSet('vijay', cx);");
        assert!(tree.contains("st-r-login-shown") && tree.contains("abcde-fghjk-mnpqr-stuvw"), "{qr}: {tree}");
        assert!(tree.contains("otpauth://totp/HyperOx:vijay?secret=JBSWY3DPEHPK3PXP") && tree.contains("st-r-login-otpauth-copy"), "{qr}: {tree}");
        assert!(tree.contains("aaaaa-bbbbb") && tree.contains("vvvvv-wwwww") && tree.contains("st-r-login-codes-copy"), "{qr}: {tree}");
    }
}

#[gpui::test]
fn settings_remote_browser_login_a_recovery_list_shorter_than_ten_or_missing_shows_and_copies_what_came(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let press = "const real = this.button.bind(this); let pressed = false; \
        this.button = (t, id, label, onClick) => { if (id === 'st-r-login-codes-copy' && !pressed) { pressed = true; onClick(); } return real(t, id, label, onClick); };";
    let mut reply: Value = serde_json::from_str(login_set_reply()["stdout"].as_str().unwrap()).unwrap();
    for (recovery, copied) in [(json!(["aaaaa-bbbbb", "ccccc-ddddd", "eeeee-fffff"]), "aaaaa-bbbbb\nccccc-ddddd\neeeee-fffff"), (json!([]), ""), (json!(null), "")] {
        reply["recovery"] = recovery.clone();
        let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
        replies.push(("bridge login set", core_ok(reply.clone())));
        let (tree, calls) = describe_remote(cx, &staged, &replies, &format!("this.loginSet('vijay', cx); {press}"));
        assert!(tree.contains("st-r-login-shown") && tree.contains("abcde-fghjk-mnpqr-stuvw") && tree.contains("otpauth://totp/"), "{recovery}: {tree}");
        assert!(!tree.contains("ggggg-hhhhh"), "{recovery}: {tree}");
        let copies: Vec<Vec<Value>> = calls.borrow().effects.iter().filter(|(n, _)| n == "copyText").map(|(_, a)| a.clone()).collect();
        assert_eq!(copies, vec![vec![json!(copied)]], "{recovery}");
    }
}

#[gpui::test]
fn settings_remote_browser_login_revoked_zero_or_missing_has_no_toast_and_one_is_singular(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut reply: Value = serde_json::from_str(login_set_reply()["stdout"].as_str().unwrap()).unwrap();
    for (revoked, want) in [(json!(0), None), (json!(null), None), (json!(1), Some("Signed out 1 browser"))] {
        reply["revoked"] = revoked.clone();
        let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
        replies.push(("bridge login set", core_ok(reply.clone())));
        let (tree, calls) = describe_remote(cx, &staged, &replies, "this.loginSet('vijay', cx);");
        assert!(tree.contains("st-r-login-shown"), "{revoked}: {tree}");
        let c = calls.borrow();
        let toasts: Vec<&Value> = c.effects.iter().filter(|(n, _)| n == "notify").map(|(_, a)| &a[0]).collect();
        match want {
            None => assert!(toasts.is_empty(), "{revoked}: {:?}", c.effects),
            Some(title) => assert_eq!(toasts, [&json!({"title":title, "level":"success"})], "{revoked}: {:?}", c.effects),
        }
    }
    // `off` with nothing signed out: no toast either.
    let mut replies = remote_replies(bridge_ls(json!([]), false, "set"), json!([]));
    replies.push(("bridge login status", login_status(true, Some("vijay"), 10)));
    replies.push(("bridge login off", core_ok(json!({"enabled":false, "revoked":0}))));
    let press = "const real = this.button.bind(this); let pressed = false; \
        this.button = (t, id, label, onClick) => { if (id === 'st-r-login-off-yes' && !pressed) { pressed = true; onClick(null, cx); } return real(t, id, label, onClick); };";
    let (_, calls) = describe_remote(cx, &staged, &replies, &format!("this.loginAsk = 'off'; {press}"));
    let c = calls.borrow();
    assert_eq!(login_calls(&calls), vec![vec!["bridge", "login", "off", "--json"]], "{:?}", c.cores);
    assert!(c.effects.iter().all(|(n, _)| n != "notify"), "{:?}", c.effects);
}
