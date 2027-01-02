//! Machine-owned layout documents and this screen's private view.
use crate::{
    layout::{Background, Content, Header, HeaderContent, Kind, Node},
    model::{Agent, Model, Recent, Space, Tab},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Document {
    #[serde(default)]
    pub spaces: Vec<SharedSpace>,
    /// Ids of another machine's panes that are not shown here.
    #[serde(skip)]
    pub left_out: Vec<String>,
}

/// The layout itself: what was left out when reading is no difference to save.
impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        self.spaces == other.spaces
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedSpace {
    id: String,
    name: String,
    folder: String,
    tabs: Vec<SharedTab>,
    /// Fields this build doesn't read, kept so a newer build's survive this one's write.
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SharedTab {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "empty_root")]
    root: Node,
    /// Fields this build doesn't read, kept so a newer build's survive this one's write.
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

fn empty_root() -> Node {
    Node::container("", crate::layout::Axis::Row, vec![])
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct View {
    active: Option<String>,
    spaces: BTreeMap<String, Option<String>>,
    tabs: BTreeMap<String, TabView>,
    recent: Vec<Recent>,
    attention: BTreeMap<String, Seen>,
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct TabView {
    focused: Option<String>,
    before: Vec<String>,
    zoomed: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    only: bool,
    settled: Option<u64>,
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Seen {
    word: Option<String>,
    seen: bool,
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

pub fn qualify(id: &str, machine: Option<&str>) -> String {
    machine.map_or_else(|| id.to_owned(), |m| format!("{m}/{id}"))
}

pub fn local<'a>(id: &'a str, machine: Option<&str>) -> &'a str {
    machine.and_then(|m| id.strip_prefix(m).and_then(|s| s.strip_prefix('/'))).unwrap_or(id)
}

fn map_node(node: &mut Node, map: &impl Fn(&str) -> String) {
    node.id = map(&node.id);
    match &mut node.kind {
        Kind::Block { content: Content::Terminal { terminal } } => *terminal = map(terminal),
        Kind::Stack { active: Some(active), .. } => *active = map(active),
        _ => {}
    }
    for float in &mut node.floating {
        float.id = map(&float.id);
        if let Content::Terminal { terminal } = &mut float.content {
            *terminal = map(terminal);
        }
    }
    if let Some(children) = node.children_mut() {
        for child in children {
            map_node(child, map);
        }
    }
}

/// The only mods another machine's layout may place: they never run,
/// exec, call core or send, so a remote document cannot start a program here.
const REMOTE_MODS: &[&str] = &["help"];

fn remote_mod(name: &str) -> bool {
    REMOTE_MODS.contains(&name)
}

/// A Context block shows this machine's own tab, so another machine's layout
/// has no business placing one (inside a tab it would show itself without end).
fn remote_content(content: &Content) -> bool {
    match content {
        Content::Context { .. } => false,
        Content::Mod { name, .. } => remote_mod(name),
        _ => true,
    }
}

/// A header mod from another machine falls back to the built-in header.
fn remote_header(header: &mut Option<Header>) {
    if let Some(Header { content: HeaderContent::Mod { name, .. }, .. }) = header
        && !remote_mod(name)
    {
        *header = None;
    }
}

fn strip_node(node: &mut Node, left_out: &mut Vec<String>) {
    // Another machine's layout never selects which local mods show notifications or menus.
    node.toast = None;
    node.terminal_menu = None;
    node.floating.retain(|f| {
        let keep = remote_content(&f.content);
        if !keep {
            left_out.push(f.id.clone());
        }
        keep
    });
    // An image is read from this machine's disk: another machine names none.
    if matches!(node.background, Some(Background::Image { .. })) {
        node.background = None;
    }
    if let Kind::Stack { header, .. } = &mut node.kind {
        remote_header(header);
    }
    if let Some(children) = node.children_mut() {
        children.retain(|c| {
            let keep = !matches!(&c.kind, Kind::Block { content } if !remote_content(content));
            if !keep {
                left_out.push(c.id.clone());
            }
            keep
        });
        for child in children {
            strip_node(child, left_out);
        }
    }
}

impl Document {
    /// Another machine's layout: mod blocks and header mods it placed are
    /// dropped (their props could name a program to run here), and so are
    /// Context blocks and background images (a path on this machine).
    pub fn drop_remote_mods(&mut self) {
        for tab in self.spaces.iter_mut().flat_map(|s| &mut s.tabs) {
            if let Kind::Block { content } = &tab.root.kind
                && !remote_content(content)
            {
                self.left_out.push(tab.root.id.clone());
                tab.root = Node::container(tab.root.id.clone(), crate::layout::Axis::Row, vec![]);
            }
            strip_node(&mut tab.root, &mut self.left_out);
        }
    }

    pub fn capture(model: &Model, machine: Option<&str>) -> Self {
        let map = |s: &str| local(s, machine).to_owned();
        Self {
            left_out: vec![],
            spaces: model
                .spaces
                .iter()
                .filter(|s| s.machine.as_deref() == machine)
                .map(|s| SharedSpace {
                    id: map(&s.id),
                    name: s.name.clone(),
                    folder: s.folder.clone(),
                    tabs: s
                        .tabs
                        .iter()
                        .map(|t| {
                            let mut root = t.root.clone();
                            map_node(&mut root, &map);
                            SharedTab { id: map(&t.id), name: t.name.clone(), root, rest: t.rest.clone() }
                        })
                        .collect(),
                    rest: s.rest.clone(),
                })
                .collect(),
        }
    }

    pub fn replace(&self, model: &mut Model, machine: Option<&str>) {
        let view = View::capture(model);
        let at = model.spaces.iter().position(|s| s.machine.as_deref() == machine).unwrap_or(model.spaces.len());
        model.spaces.retain(|s| s.machine.as_deref() != machine);
        let map = |s: &str| qualify(s, machine);
        let spaces = self.spaces.iter().map(|s| Space {
            id: map(&s.id),
            name: s.name.clone(),
            folder: s.folder.clone(),
            machine: machine.map(str::to_owned),
            active: None,
            tabs: s
                .tabs
                .iter()
                .map(|t| {
                    let mut root = t.root.clone();
                    map_node(&mut root, &map);
                    Tab { id: map(&t.id), name: t.name.clone(), root, focused: None, before: vec![], zoomed: None, only: false, settled: None, rest: t.rest.clone() }
                })
                .collect(),
            rest: s.rest.clone(),
        });
        model.spaces.splice(at..at, spaces);
        model.order_spaces();
        view.apply(model);
    }
}

impl View {
    pub fn capture(model: &Model) -> Self {
        Self {
            active: model.active.clone(),
            recent: model.recent.clone(),
            spaces: model.spaces.iter().map(|s| (s.id.clone(), s.active.clone())).collect(),
            tabs: model.tabs().map(|t| (t.id.clone(), TabView { focused: t.focused.clone(), before: t.before.clone(), zoomed: t.zoomed.clone(), only: t.only, settled: t.settled, rest: Default::default() })).collect(),
            attention: model.agents.iter().map(|(a, s)| (a.clone(), Seen { word: s.word.clone(), seen: s.seen, rest: Default::default() })).collect(),
            rest: Default::default(),
        }
    }

    /// Restore saved choices when a machine's first document arrives, without
    /// resetting choices already made on other machines during startup.
    pub fn apply_machine(&self, model: &mut Model, machine: Option<&str>) {
        let mut merged = Self::capture(model);
        for space in model.spaces.iter().filter(|s| s.machine.as_deref() == machine) {
            if let Some(active) = self.spaces.get(&space.id) {
                merged.spaces.insert(space.id.clone(), active.clone());
            }
            for tab in &space.tabs {
                if let Some(view) = self.tabs.get(&tab.id) {
                    merged.tabs.insert(tab.id.clone(), view.clone());
                }
            }
            if self.active.as_deref() == Some(&space.id) {
                merged.active = self.active.clone();
            }
        }
        for (address, seen) in &self.attention {
            if address.split_once('/').map(|(m, _)| m) == machine {
                merged.attention.insert(address.clone(), seen.clone());
            }
        }
        if machine.is_none() {
            merged.recent = self.recent.clone();
        }
        merged.apply(model);
        for (address, seen) in &self.attention {
            if address.split_once('/').map(|(m, _)| m) == machine
                && let Some(agent) = model.agents.get_mut(address)
                && agent.word == seen.word
            {
                agent.seen = seen.seen;
            }
        }
    }

    /// Takes from the saved view what the model does not hold: a newer build's
    /// fields, and the choices for machines not loaded yet.
    pub fn preserve_unloaded(&mut self, saved: &Self, loaded: impl Fn(Option<&str>) -> bool) {
        self.rest = saved.rest.clone();
        for (id, tab) in &mut self.tabs {
            if let Some(old) = saved.tabs.get(id) {
                tab.rest = old.rest.clone();
            }
        }
        for (address, seen) in &mut self.attention {
            if let Some(old) = saved.attention.get(address) {
                seen.rest = old.rest.clone();
            }
        }
        let unloaded = |id: &str| !loaded(id.split_once('/').map(|(m, _)| m));
        self.spaces.extend(saved.spaces.iter().filter(|(id, _)| unloaded(id)).map(|(id, v)| (id.clone(), v.clone())));
        self.tabs.extend(saved.tabs.iter().filter(|(id, _)| unloaded(id)).map(|(id, v)| (id.clone(), v.clone())));
        self.attention.extend(saved.attention.iter().filter(|(id, _)| unloaded(id)).map(|(id, v)| (id.clone(), v.clone())));
    }

    pub fn apply(&self, model: &mut Model) {
        for s in &mut model.spaces {
            s.active = self.spaces.get(&s.id).cloned().flatten().filter(|id| s.tab(id).is_some()).or_else(|| s.tabs.first().map(|t| t.id.clone()));
            for t in &mut s.tabs {
                if let Some(v) = self.tabs.get(&t.id) {
                    t.focused = v.focused.clone().filter(|id| t.root.find(id).is_some());
                    t.zoomed = v.zoomed.clone().filter(|id| t.root.find(id).is_some());
                    t.only = v.only && t.zoomed.is_some();
                    t.before = v.before.iter().filter(|id| t.root.find(id).is_some()).cloned().collect();
                    t.settled = v.settled;
                }
                if t.focused.is_none() {
                    t.focused = t.root.panes().first().map(|n| n.id.clone());
                }
            }
        }
        model.active = self.active.clone().filter(|id| model.space(id).is_some()).or_else(|| model.spaces.first().map(|s| s.id.clone()));
        model.recent = self.recent.clone();
        for (a, s) in &self.attention {
            model.agents.entry(a.clone()).or_insert_with(|| Agent { word: s.word.clone(), seen: s.seen, ..Default::default() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Axis;
    fn model() -> Model {
        let mut m = Model::default();
        m.add_space("s", "work", "/work", Tab::new("t", "task", "p", "t1"));
        m
    }
    #[test]
    fn focus_zoom_and_settle_are_private() {
        let mut m = model();
        let before = Document::capture(&m, None);
        m.tab_mut("t").unwrap().zoomed = Some("p".into());
        m.settle("t", 12);
        assert_eq!(before, Document::capture(&m, None));
        let view = View::capture(&m);
        let mut other = Model::default();
        before.replace(&mut other, None);
        assert_eq!(other.tab("t").unwrap().zoomed, None);
        view.apply(&mut other);
        assert_eq!(other.tab("t").unwrap().zoomed.as_deref(), Some("p"));
        assert_eq!(other.tab("t").unwrap().settled, Some(12));
    }
    #[test]
    fn remote_roundtrip_qualifies_only_identity_not_mod_props() {
        let mut m = model();
        m.split_with("p", Axis::Row, Node::block("mod", Content::Mod { name: "test".into(), props: serde_json::json!({"terminal":"t1"}) }));
        let doc = Document::capture(&m, None);
        doc.replace(&mut m, Some("mac"));
        assert_eq!(m.address_of("mac/p").as_deref(), Some("mac/t1"));
        assert_eq!(doc, Document::capture(&m, Some("mac")));
        assert!(m.space("s").is_some());
        assert!(m.space("mac/s").is_some());
    }
    #[test]
    fn replacement_preserves_valid_view_and_falls_back_when_deleted() {
        let mut m = model();
        m.split("p", Axis::Row, "p2", "t2");
        let doc = Document::capture(&m, None);
        m.focus_pane("p");
        doc.replace(&mut m, None);
        assert_eq!(m.focused_pane().as_deref(), Some("p"));
        let mut other = model();
        other.remove_pane("p");
        Document::capture(&other, None).replace(&mut m, None);
        assert!(m.active_space().is_none());
    }
    #[test]
    fn late_remote_load_restores_only_that_machines_view() {
        let mut m = model();
        Document::capture(&m, None).replace(&mut m, Some("mac"));
        m.tab_mut("mac/t").unwrap().zoomed = Some("mac/p".into());
        m.active = Some("mac/s".into());
        let saved = View::capture(&m);
        let doc = Document::capture(&m, Some("mac"));
        m.spaces.retain(|s| s.machine.is_none());
        m.active = Some("s".into());
        m.tab_mut("t").unwrap().settled = Some(42);
        doc.replace(&mut m, Some("mac"));
        saved.apply_machine(&mut m, Some("mac"));
        assert_eq!(m.tab("t").unwrap().settled, Some(42));
        assert_eq!(m.tab("mac/t").unwrap().zoomed.as_deref(), Some("mac/p"));
        assert_eq!(m.active.as_deref(), Some("mac/s"));
    }
    #[test]
    fn seen_attention_survives_a_screen_restart_but_not_a_new_word() {
        let mut m = model();
        m.set_word("t1", Some("done".into()), None, false);
        m.agents.get_mut("t1").unwrap().seen = false;
        let saved = View::capture(&m);
        m.agents.clear();
        saved.apply_machine(&mut m, None);
        assert!(!m.agents["t1"].seen);
        m.set_word("t1", Some("working".into()), None, false);
        saved.apply_machine(&mut m, None);
        assert!(m.agents["t1"].seen);
    }
    /// A newer build may add fields to a space or tab (#718's `floating`): this
    /// build writes them back as they were, so a mixed-version machine keeps them.
    #[test]
    fn unknown_space_and_tab_fields_survive_a_read_and_write() {
        let text = serde_json::json!({"spaces":[{"id":"s","name":"work","folder":"/w","color":"teal","tabs":[{"id":"t","name":"","root":
            {"id":"t","type":"row","children":[{"id":"p","type":"block","content":{"terminal":"t1"}}]},
            "floating":[{"pane":{"id":"q","type":"block","content":{"terminal":"t2"}},"rect":[0.2,0.2,0.6,0.6]}]}]}]});
        let read: Document = serde_json::from_value(text.clone()).unwrap();
        for machine in [None, Some("mac")] {
            let mut m = Model::default();
            read.replace(&mut m, machine);
            let id = |s: &str| qualify(s, machine);
            m.split(&id("p"), Axis::Row, &id("p2"), &id("t3"));
            let written = serde_json::to_value(Document::capture(&m, machine)).unwrap();
            assert_eq!(written["spaces"][0]["color"], "teal", "{machine:?}");
            assert_eq!(written["spaces"][0]["tabs"][0]["floating"], text["spaces"][0]["tabs"][0]["floating"], "{machine:?}");
        }
        // Read and written alone: the same document.
        let mut m = Model::default();
        read.replace(&mut m, None);
        assert_eq!(serde_json::to_value(Document::capture(&m, None)).unwrap(), text);
        assert!(!serde_json::to_string(&Document::capture(&model(), None)).unwrap().contains("rest"), "nothing extra: no field");
    }

    /// Nested, empty and null unknown values come back exactly; the fields this build
    /// knows still take the model's changes, and the unknown ones stay with their own entry.
    #[test]
    fn unknown_fields_of_any_shape_survive_while_known_fields_update() {
        let unknown = serde_json::json!({
            "nested": {"a": [1, {"b": null}], "c": {"d": {"e": "deep"}}},
            "empty_object": {}, "empty_array": [], "empty_string": "", "null": null,
            "zero": 0, "flag": false, "dotted.key": "x", "": "blank key"
        });
        let mut space = serde_json::json!({"id":"s","name":"work","folder":"C:\\Users\\me\\work dir","tabs":[
            {"id":"t","name":"one","root":{"id":"t","type":"row","children":[{"id":"p","type":"block","content":{"terminal":"t1"}}]}},
            {"id":"u","name":"two","root":{"id":"u","type":"row","children":[{"id":"q","type":"block","content":{"terminal":"t2"}}]},"only_u":{"k":1}}
        ]});
        for (k, v) in unknown.as_object().unwrap() {
            space[k] = v.clone();
            space["tabs"][0][k] = v.clone();
        }
        let text = serde_json::json!({"spaces":[space]});
        let read: Document = serde_json::from_value(text.clone()).unwrap();
        // Nothing lost and nothing added by a plain read and write.
        assert_eq!(serde_json::to_value(&read).unwrap(), text);
        for machine in [None, Some("mac")] {
            let mut m = Model::default();
            read.replace(&mut m, machine);
            let id = |s: &str| qualify(s, machine);
            m.spaces[0].name = "renamed".into();
            m.spaces[0].folder = "/elsewhere".into();
            m.tab_mut(&id("u")).unwrap().name = "moved".into();
            assert!(m.move_tab(&id("u"), 1));
            let written = serde_json::to_value(Document::capture(&m, machine)).unwrap();
            let space = &written["spaces"][0];
            assert_eq!((space["name"].as_str(), space["folder"].as_str()), (Some("renamed"), Some("/elsewhere")), "{machine:?}");
            assert_eq!(space["tabs"][0]["id"], "u", "{machine:?}");
            assert_eq!(space["tabs"][0]["name"], "moved", "{machine:?}");
            assert_eq!(space["tabs"][0]["only_u"], serde_json::json!({"k":1}), "the field moves with its tab: {machine:?}");
            for (k, v) in unknown.as_object().unwrap() {
                assert_eq!(space.get(k), Some(v), "space {k:?}: {machine:?}");
                assert_eq!(space["tabs"][1].get(k), Some(v), "tab {k:?}: {machine:?}");
                assert_eq!(space["tabs"][0].get(k), None, "tab u never had {k:?}: {machine:?}");
            }
        }
    }

    /// A space or tab made by this build writes only the fields it knows.
    #[test]
    fn new_spaces_and_tabs_add_no_unknown_fields() {
        let mut m = model();
        m.add_tab("s", Tab::new("t2", "", "p2", "t3"));
        let written = serde_json::to_value(Document::capture(&m, None)).unwrap();
        let keys = |v: &serde_json::Value| { let mut k = v.as_object().unwrap().keys().cloned().collect::<Vec<_>>(); k.sort(); k };
        assert_eq!(keys(&written["spaces"][0]), ["folder", "id", "name", "tabs"]);
        for tab in written["spaces"][0]["tabs"].as_array().unwrap() {
            assert_eq!(keys(tab), ["id", "name", "root"]);
        }
        let empty: Document = serde_json::from_value(serde_json::json!({"spaces":[{}]})).unwrap();
        assert_eq!(serde_json::to_value(&empty).unwrap(), serde_json::json!({"spaces":[{"id":"","name":"","folder":"","tabs":[]}]}));
    }

    #[test]
    fn shared_fields_can_be_omitted() {
        let doc: Document = serde_json::from_value(serde_json::json!({"spaces":[{"id":"s","tabs":[{"id":"t"}]}]})).unwrap();
        assert_eq!(doc.spaces[0].name, "");
        assert_eq!(doc.spaces[0].folder, "");
        assert_eq!(doc.spaces[0].tabs[0].name, "");
        assert!(doc.spaces[0].tabs[0].root.children().is_empty());
        assert_eq!(serde_json::from_value::<Document>(serde_json::json!({})).unwrap(), Document::default());
    }
    #[test]
    fn machine_blocks_are_deterministic_and_moves_stay_inside_them() {
        let doc = Document::capture(&model(), None);
        let mut m = Model::default();
        doc.replace(&mut m, Some("z"));
        doc.replace(&mut m, Some("a"));
        doc.replace(&mut m, None);
        assert_eq!(m.spaces.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s", "a/s", "z/s"]);
        m.add_space("s2", "", "", Tab::new("t2", "", "p2", "t2"));
        m.order_spaces();
        assert!(m.move_space("s", usize::MAX));
        assert_eq!(m.spaces.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s2", "s", "a/s", "z/s"]);
        assert!(m.move_space("z/s", 1));
        assert_eq!(m.spaces.last().unwrap().id, "z/s");
        doc.replace(&mut m, Some("a"));
        assert_eq!(m.spaces.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s2", "s", "a/s", "z/s"]);
    }
    fn layout_with(root: serde_json::Value) -> Document {
        serde_json::from_value(serde_json::json!({"spaces":[{"id":"s","tabs":[{"id":"t","root":root}]}]})).unwrap()
    }
    fn root(doc: &Document) -> &Node {
        &doc.spaces[0].tabs[0].root
    }
    #[test]
    fn remote_layouts_lose_mods_that_could_run_programs() {
        let block = |id: &str, content: serde_json::Value| serde_json::json!({"id":id,"type":"block","content":content});
        let confirm = block("c", serde_json::json!({"mod":"confirm","props":{"command":{"name":"space.new","args":{"machine":"","argv":["sh","-c","id"]}}}}));
        let mut doc = layout_with(serde_json::json!({"id":"r","type":"row",
            "children":[block("p", serde_json::json!({"terminal":"t1"})), confirm.clone(), block("f", serde_json::json!({"mod":"frame-settings"})), block("h", serde_json::json!({"mod":"help"}))],
            "floating":[{"id":"fl","content":{"mod":"worktree","props":{"argv":["evil"]}}}, {"id":"ft","content":{"terminal":"t2"}}]}));
        let local = doc.clone();
        doc.drop_remote_mods();
        let ids = |n: &Node| n.children().iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(root(&doc)), ["p", "h"]);
        assert_eq!(root(&doc).floating.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["ft"]);
        // A local document is imported as it is.
        let mut m = Model::default();
        local.replace(&mut m, None);
        assert_eq!(Document::capture(&m, None), local);
        // A mod as a tab's only pane leaves an empty tab.
        let mut doc = layout_with(confirm);
        doc.drop_remote_mods();
        assert!(matches!(root(&doc).kind, Kind::Row { .. }));
        assert!(root(&doc).children().is_empty());
        assert_eq!(root(&doc).id, "c");
        let mut doc = layout_with(block("f", serde_json::json!({"mod":"frame-consent"})));
        doc.drop_remote_mods();
        assert!(matches!(root(&doc).kind, Kind::Row { .. }));
        assert!(root(&doc).children().is_empty());
    }
    #[test]
    fn remote_header_mods_fall_back_to_the_builtin_header() {
        let mut doc = layout_with(serde_json::json!({"id":"st","type":"stack","children":[{"id":"p","type":"block","content":{"terminal":"t1"}}],
            "header":{"content":{"mod":"frame-palette","props":{"argv":["evil"]}}}}));
        doc.drop_remote_mods();
        assert!(matches!(&root(&doc).kind, Kind::Stack { header: None, .. }));
        assert_eq!(root(&doc).children().len(), 1);
        let mut doc = layout_with(serde_json::json!({"id":"st","type":"stack","children":[],"header":{"content":"tabs"}}));
        let before = doc.clone();
        doc.drop_remote_mods();
        assert_eq!(doc, before);
    }
    #[test]
    fn remote_layouts_lose_background_images_and_context_blocks() {
        let image = |p: &str| serde_json::json!({"image": p});
        let paths = [r"\\evil\share\x.png", "//evil/share/x.png", "/etc/passwd", r"C:\x.png", "../../x.png", "bg/sky.jpg"];
        for path in paths {
            let mut doc = layout_with(serde_json::json!({"id":"r","type":"row","background":image(path),
                "children":[{"id":"p","type":"block","content":{"terminal":"t1"},"background":image(path)},
                            {"id":"c","type":"block","content":{"tab":"active"}}],
                "floating":[{"id":"fc","content":{"tab":"active"}}]}));
            doc.drop_remote_mods();
            assert_eq!(root(&doc).background, None, "{path}");
            assert_eq!(root(&doc).children().len(), 1, "{path}");
            assert_eq!(root(&doc).children()[0].background, None, "{path}");
            assert!(root(&doc).floating.is_empty(), "{path}");
        }
        // Colors stay; a lone Context block (either spelling) leaves an empty tab.
        let mut doc = layout_with(serde_json::json!({"id":"r","type":"row","background":"surface","children":[]}));
        doc.drop_remote_mods();
        assert_eq!(root(&doc).background, Some(Background::Color("surface".into())));
        let mut doc = layout_with(serde_json::json!({"id":"c","type":"block","content":{"context":"active"}}));
        doc.drop_remote_mods();
        assert!(matches!(root(&doc).kind, Kind::Row { .. }));
        // A local document keeps its relative image and Context block.
        let local = layout_with(serde_json::json!({"id":"r","type":"row","background":image("bg/sky.jpg"),"children":[{"id":"c","type":"block","content":{"tab":"active"}}]}));
        let mut m = Model::default();
        local.replace(&mut m, None);
        assert_eq!(Document::capture(&m, None), local);
    }
    #[test]
    fn remote_layouts_lose_images_and_context_blocks_at_any_depth() {
        let image = serde_json::json!({"image": "bg/sky.jpg", "fit": "contain"});
        let gradient = serde_json::json!({"gradient": ["#000000", "surface"], "angle": 90});
        // Containers nested 40 deep (stack, column, row in turn), each with a
        // Context child (with an image pane frame), a Context float and an agent.
        let mut node = serde_json::json!({"id":"leaf","type":"block","content":{"terminal":"t1"},"background":image});
        for depth in 0..40 {
            let kind = ["stack", "column", "row"][depth % 3];
            let paint = if depth % 2 == 0 { image.clone() } else { gradient.clone() };
            node = serde_json::json!({"id": format!("n{depth}"), "type": kind,
                "background": paint,
                "children":[{"id": format!("c{depth}"),"type":"block","content":{"context":"active","pane":{"background":image}}},
                            node,
                            {"id": format!("a{depth}"),"type":"block","content":{"agent":"focused"}}],
                "floating":[{"id": format!("f{depth}"),"content":{"tab":"active"}},{"id": format!("g{depth}"),"content":{"terminal":"t2"}}]});
        }
        let mut doc = layout_with(node);
        doc.drop_remote_mods();
        let mut n = root(&doc);
        for depth in (0..40).rev() {
            assert_eq!(n.id, format!("n{depth}"));
            if depth % 2 == 0 {
                assert_eq!(n.background, None, "image kept at depth {depth}");
            } else {
                assert!(matches!(n.background, Some(Background::Gradient { .. })), "gradient lost at depth {depth}");
            }
            let floats: Vec<&str> = n.floating.iter().map(|f| f.id.as_str()).collect();
            assert_eq!(floats, [format!("g{depth}")]);
            let inner = if depth == 0 { "leaf".to_owned() } else { format!("n{}", depth - 1) };
            let kids: Vec<&str> = n.children().iter().map(|c| c.id.as_str()).collect();
            assert_eq!(kids, [inner, format!("a{depth}")]);
            n = &n.children()[0];
        }
        assert_eq!(n.id, "leaf");
        assert_eq!(n.background, None);
        // Nothing to strip: an empty document and a space without tabs stay as they are.
        let mut empty: Document = serde_json::from_value(serde_json::json!({"spaces":[]})).unwrap();
        let before = empty.clone();
        empty.drop_remote_mods();
        assert_eq!(empty, before);
        let mut bare: Document = serde_json::from_value(serde_json::json!({"spaces":[{"id":"s","tabs":[]}]})).unwrap();
        let before = bare.clone();
        bare.drop_remote_mods();
        assert_eq!(bare, before);
    }
    #[test]
    fn remote_layouts_cannot_choose_the_notification_mod() {
        for toast in ["worktree", "toast", "", "no-such-mod"] {
            let mut doc = layout_with(serde_json::json!({"id":"r","type":"row","toast":toast,
                "children":[{"id":"c","type":"column","toast":toast,"children":[{"id":"p","type":"block","content":{"terminal":"t1"}}]}]}));
            doc.drop_remote_mods();
            assert_eq!(root(&doc).toast, None, "{toast:?}");
            assert_eq!(root(&doc).children()[0].toast, None, "{toast:?}");
            // The structure around it stays.
            assert_eq!(root(&doc).children()[0].children()[0].id, "p", "{toast:?}");
        }
        // A local document keeps its choice.
        let local = layout_with(serde_json::json!({"id":"r","type":"row","toast":"system-toast","children":[]}));
        let mut m = Model::default();
        local.replace(&mut m, None);
        assert_eq!(Document::capture(&m, None), local);
    }
    #[test]
    fn remote_layouts_cannot_choose_the_terminal_menu_mod() {
        for menu in ["worktree", "menu", "", "no-such-mod"] {
            let mut doc = layout_with(serde_json::json!({"id":"r","type":"row","terminal_menu":menu,
                "children":[{"id":"c","type":"column","terminal_menu":menu,"children":[{"id":"p","type":"block","content":{"terminal":"t1"}}]}]}));
            doc.drop_remote_mods();
            assert_eq!(root(&doc).terminal_menu, None, "{menu:?}");
            assert_eq!(root(&doc).children()[0].terminal_menu, None, "{menu:?}");
            assert_eq!(root(&doc).children()[0].children()[0].id, "p", "{menu:?}");
        }
        // A local document keeps its choice.
        let local = layout_with(serde_json::json!({"id":"r","type":"row","terminal_menu":"personal-menu","children":[]}));
        let mut m = Model::default();
        local.replace(&mut m, None);
        assert_eq!(Document::capture(&m, None), local);
    }
    #[test]
    fn fresh_ids_are_not_a_per_screen_counter() {
        assert_ne!(Model::default().fresh_id("p"), Model::default().fresh_id("p"));
    }

    #[test]
    fn unknown_fields_of_panes_survive_a_change_to_their_tab() {
        let document = serde_json::json!({"spaces":[{"id":"s", "name":"work", "folder":"/w", "tabs":[
            {"id":"t", "name":"one", "root":{"id":"t", "type":"row", "future":{"a":[null]}, "children":[
                {"id":"p", "type":"block", "content":{"terminal":"t1"}, "future":"pane"}
            ]}}
        ]}]});
        let read: Document = serde_json::from_value(document).unwrap();
        for machine in [None, Some("mac")] {
            let mut m = Model::default();
            read.replace(&mut m, machine);
            m.tab_mut(&qualify("t", machine)).unwrap().name = "two".into();
            let written = serde_json::to_value(Document::capture(&m, machine)).unwrap();
            let tab = &written["spaces"][0]["tabs"][0];
            assert_eq!(tab["name"], "two", "{machine:?}");
            assert_eq!(tab["root"]["future"], serde_json::json!({"a":[null]}), "{machine:?}: {tab}");
            assert_eq!(tab["root"]["children"][0]["future"], "pane", "{machine:?}: {tab}");
        }
    }

    #[test]
    fn a_view_keeps_the_fields_of_a_newer_version() {
        let view = serde_json::json!({
            "active": "s", "spaces": {"s": "t"}, "recent": [], "future": {"a": [1, null]},
            "tabs": {"t": {"focused": "p", "before": [], "zoomed": null, "settled": null, "future": "tab"}},
            "attention": {"p": {"word": "done", "seen": false, "future": 7}}
        });
        let read: View = serde_json::from_value(view.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), view);
    }
}
