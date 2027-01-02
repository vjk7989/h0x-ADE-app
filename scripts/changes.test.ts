import { test, expect } from "bun:test";
import { execFile } from "node:child_process";
import { rmSync } from "node:fs";
import { mkdir, mkdtemp, readFile, realpath, unlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const read = (name: string) => readFile(new URL(`../defaults/mods/changes/${name}`, import.meta.url), "utf8");
const source = await read("main.js");
// The modules beside it, as plain declarations in the same scope.
const plain = async (name: string) => (await read(name)).replace(/^import .*;\r?\n/gm, "").replace(/^export /gm, "");
const gitSource = `${await plain("git.js")}\n${await plain("views.js")}`;
const panelSource = `${gitSource}\n${source.replace(/^import .*;\r?\n/gm, "").replace("export default class Changes", "class Changes")}; return Changes;`;
const rowsSource = source.slice(source.indexOf("const untab ="), source.indexOf("\nexport default class"));
const diffRows = new Function(`${gitSource}\n${rowsSource}; return diffRows;`)();

test("Changes keeps tab indentation, to the next 4-column stop", () => {
  const rows = diffRows(["@@ -1,2 +1,2 @@", "-\tif x {", "+\t\tif x {", " a\tb", "+    spaces"]);
  expect(rows.map((r: { text: string }) => r.text)).toEqual(["@@ -1,2 +1,2 @@", "    if x {", "        if x {", "a   b", "    spaces"]);
});

// A timer turn runs every promise continuation that is ready.
const settled = () => new Promise(resolve => setTimeout(resolve));
const held = () => { let release!: () => void; const wait = new Promise<void>(resolve => { release = resolve; }); return { wait, release }; };
const never = new Promise<void>(() => {});
type Answer<T> = T & { wait?: Promise<void> };

// The panel on a machine with git repos /repo-a and /repo-b; any other folder is not a repo.
// Each git status in a repo, and each read of a file, takes the next answer queued for it, after its
// wait; without one, a repo has one untracked file (a.txt, b.txt) and a file reads "text".
async function panel(statuses: Record<string, Answer<{ files: string[] }>[]> = {}, reads: Record<string, Answer<{ text: string }>[]> = {}) {
  const at = { cwd: "/repo-a" };
  const asked: string[] = [];
  const Changes = new Function("View", "InputState", "spaces", "panes", "focused", "exec", "readTextFile", "watchFolder", "home",
    panelSource)(
    class {},
    { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    () => [{ active: true, folder: at.cwd, machine: null }], () => [], () => null,
    async (_git: string, args: string[], { cwd }: { cwd: string }) => {
      const repo = /^\/repo-[ab]/.exec(cwd)?.[0];
      if (!repo) return { code: 128, stdout: "", stderr: "not a git repository" };
      if (args.includes("--show-toplevel")) return { code: 0, stdout: `${repo}\n`, stderr: "" };
      if (args.includes("status")) {
        asked.push(repo);
        const answer = statuses[repo]?.shift() ?? { files: [`${repo.slice(-1)}.txt`] };
        await answer.wait;
        return { code: 0, stdout: answer.files.map(f => `?? ${f}\0`).join(""), stderr: "" };
      }
      if (args.includes("HEAD")) return { code: 128, stdout: "", stderr: "no HEAD" };
      return { code: 0, stdout: "", stderr: "" };
    },
    async (path: string) => {
      const answer = reads[path]?.shift() ?? { text: "text\n" };
      await answer.wait;
      return answer.text;
    },
    () => new Promise(() => {}),
    () => "/home/me",
  );
  const view = new Changes();
  const cx = { focus_handle: () => ({}), timer: { every() {} }, notify() {}, spawn(task: (cx: unknown) => Promise<unknown>) { task(cx); } };
  view.init({}, cx);
  await settled();
  const show = async (cwd: string) => { at.cwd = cwd; view.refresh(cx); await settled(); };
  return {
    view, cx, show, asked,
    paths: () => view.files.map((f: { path: string }) => f.path),
    preview: () => view.rows.map((r: { text: string }) => r.text),
  };
}

test.each([
  ["Bengali spacing marks", "বাংলা ".repeat(8) + "END", 51],
  ["tab-indented CJK glyphs", "\t" + "界".repeat(20) + "END", 47],
])("Changes leaves horizontal room for %s", async (_name, text, columns) => {
  const h = await panel({}, { "/repo-a/a.txt": [{ text }] });
  expect(h.view.longest).toBeGreaterThanOrEqual(columns);
});

test("Changes follows a space switch while the last repo's preview never finishes", async () => {
  const h = await panel({}, { "/repo-a/a.txt": [{ text: "", wait: never }] });
  expect(h.paths()).toEqual(["a.txt"]);
  await h.show("/repo-b");
  expect(h.paths()).toEqual(["b.txt"]);
  await h.show("/plain");
  expect(h.paths()).toEqual([]);
  expect(h.view.error).toBe("Not a git repository");
});

test("Changes runs one load at a time in a repo, even when the one it left finishes late", async () => {
  const preview = held(), status = held();
  const h = await panel({ "/repo-b": [{ files: ["b.txt"], wait: status.wait }] }, { "/repo-a/a.txt": [{ text: "text\n", wait: preview.wait }] });
  await h.show("/repo-b");
  preview.release();
  await settled();
  h.view.refresh(h.cx);
  await settled();
  expect(h.asked).toEqual(["/repo-a", "/repo-b"]);
  status.release();
  await settled();
  expect(h.paths()).toEqual(["b.txt"]);
  expect(h.view.loading).toBe(false);
});

test("Changes keeps the newer list when a load from an earlier visit to the repo finishes last", async () => {
  const first = held();
  const h = await panel({ "/repo-a": [{ files: ["old.txt"], wait: first.wait }, { files: ["new.txt"] }] });
  await h.show("/repo-b");
  await h.show("/repo-a");
  expect(h.paths()).toEqual(["new.txt"]);
  first.release();
  await settled();
  expect(h.paths()).toEqual(["new.txt"]);
  expect(h.view.loading).toBe(false);
});

test("Changes keeps the newer preview when one from an earlier visit to the repo finishes last", async () => {
  const first = held();
  const h = await panel({}, { "/repo-a/a.txt": [{ text: "old\n", wait: first.wait }, { text: "new\n" }] });
  await h.show("/repo-b");
  await h.show("/repo-a");
  expect(h.preview()).toEqual(["@@ -0,0 +1,1 @@", "new"]);
  first.release();
  await settled();
  expect(h.preview()).toEqual(["@@ -0,0 +1,1 @@", "new"]);
});

// Edge cases (UPSTREAM-SYNC-2 A7): the diff follows the editor font from settings.
function recorder() {
  const nodes: any[] = [];
  const make = () => {
    const node: any = { calls: {} as Record<string, unknown[]>, children: [] as any[] };
    nodes.push(node);
    const el: any = new Proxy(node, { get: (_, method) => {
      if (method === "node") return node;
      return (...args: any[]) => {
        if (method === "child") node.children.push(args[0]?.node ?? args[0]);
        else if (method === "children") node.children.push(...args[0].map((c: any) => c?.node ?? c));
        else if (method === "when") { if (args[0]) args[1](el); }
        else node.calls[String(method)] = args;
        return el;
      };
    } });
    return el;
  };
  return { nodes, make };
}
function diffPanel(font: Record<string, unknown>) {
  const { nodes, make } = recorder();
  const lists: any[][] = [];
  const globals = {
    View: class {}, div: make, v_flex: make, h_flex: make, Input: { new: make }, Scrollbar: { vertical: make },
    InputState: { new: () => ({ on() {}, value: () => "", set_value() {} }) },
    v_virtual_list: (...args: any[]) => { lists.push(args); return make(); },
    spaces: () => [{ active: true, folder: "/repo", machine: null }], panes: () => [], focused: () => null,
    exec: async () => ({ code: 128, stdout: "", stderr: "" }), readTextFile: async () => "", watchFolder: () => new Promise(() => {}),
    theme: () => new Proxy({}, { get: () => "#000000" }), settings: () => font, windowVisible: () => true, layout: () => null,
  };
  const Changes = new Function(...Object.keys(globals), panelSource)(...Object.values(globals));
  const view = new Changes();
  // Already showing this folder: the render draws, it doesn't start a load.
  Object.assign(view, { files: [], message: "", handle: {}, input: {}, context: { key: JSON.stringify({ cwd: "/repo", on: null }) } });
  view.setLines([]);
  const render = () => { nodes.length = 0; lists.length = 0; view.render({ notify() {} }); return { nodes, list: lists[0] }; };
  return { view, render, font };
}

test("an empty diff keeps the minimum gutter and no width of its own", () => {
  const { view } = diffPanel({ font_size: 11 });
  expect(view.longest).toBe(0);
  expect(view.gutterChars).toBe(4);
  expect(view.gutter(11)).toBe(31);
});

test("the gutter grows past four digits, one digit at a time", () => {
  const { view } = diffPanel({ font_size: 11 });
  view.setLines(["@@ -9997,2 +9998,2 @@", " a", " b"]);
  expect(view.gutterChars).toBe(4); // 9998, 9999
  view.setLines(["@@ -9998,3 +9999,3 @@", " a", " b"]);
  expect(view.gutterChars).toBe(5); // 9999, 10000
  view.setLines(["@@ -1 +123456 @@", "+x"]);
  expect(view.gutterChars).toBe(6);
});

for (const [size, row] of [[11, 20], [8, 15], [22, 40]]) test(`a ${size}px editor font draws ${row}px diff rows`, () => {
  const { view, render } = diffPanel({ font_size: size, font_family: "Fira Code" });
  view.setLines(["@@ -1,1 +1,1 @@", "-a", "+" + "x".repeat(100)]);
  const { nodes, list } = render();
  const area = nodes.find((n: any) => "font_family" in n.calls);
  expect(area.calls.font_family).toEqual(["Fira Code"]);
  expect(area.calls.text_size).toEqual([size]);
  expect(list[2]).toBe(row);
  // The diff is as wide as its longest line in this font, plus the gutter.
  const wide = 100 * size * 0.64 + view.gutter(size) + 20;
  expect(nodes.some((n: any) => typeof n.calls.min_w?.[0] === "number" && Math.abs(n.calls.min_w[0] - Math.max(300, wide)) < 1e-6)).toBe(true);
  const rows = list[4]({ start: 0, end: 3 }).map((r: any) => r.node);
  expect(rows.every((r: any) => r.calls.h?.[0] === row)).toBe(true);
  expect(rows[1].children[0].calls.w).toEqual([view.gutter(size)]);
});

test("the diff follows a font change at the next render, and falls back to JetBrains Mono", () => {
  const { render, font } = diffPanel({ font_size: 11, font_family: null });
  const area = (r: any) => r.nodes.find((n: any) => "font_family" in n.calls);
  expect(area(render()).calls.font_family).toEqual(["JetBrains Mono"]);
  Object.assign(font, { font_size: 16, font_family: "Iosevka" });
  const next = render();
  expect(area(next).calls.font_family).toEqual(["Iosevka"]);
  expect(area(next).calls.text_size).toEqual([16]);
  expect(next.list[2]).toBe(29);
});

// ---- with the real git ----
// The panel over real repositories in a temporary folder, pressed through what it draws. Git sees only
// settings made here and may use folders alone: no home, no sign-in, no network.

const LONG = 120000;
const LINK = "https://git.invalid/me/project.git";
const box = await realpath(await mkdtemp(join(tmpdir(), "h0x-changes-")));
process.on("exit", () => { try { rmSync(box, { recursive: true, force: true }); } catch {} });
const person = join(box, "person.cfg");
const AUTHOR = "[user]\nname = Test\nemail = test@example.com\n[init]\ndefaultBranch = main\n[core]\nautocrlf = false\n";
const gitEnv = () => {
  const env: Record<string, string | undefined> = { ...process.env, HOME: box, USERPROFILE: box, XDG_CONFIG_HOME: box, GIT_CONFIG_GLOBAL: person, GIT_CONFIG_NOSYSTEM: "1", GIT_ALLOW_PROTOCOL: "file", GIT_EDITOR: "false", LC_ALL: "C" };
  for (const name of Object.keys(env)) if (/^GIT_(DIR|WORK_TREE|INDEX_FILE|AUTHOR_|COMMITTER_|ASKPASS)/.test(name)) delete env[name];
  return env;
};
await writeFile(person, AUTHOR);

const gitRaw = (args: string[], cwd: string) => new Promise<{ code: number; stdout: string; stderr: string }>((done) =>
  execFile("git", args, { cwd, env: gitEnv(), maxBuffer: 1 << 26 }, (e: any, stdout, stderr) => done({ code: e ? typeof e.code === "number" ? e.code : 127 : 0, stdout, stderr })));

// A folder of its own in `box`, with plain git in it: a setup step that fails stops the test.
let folders = 0;
async function folder() {
  const dir = join(box, `f${folders++}`).replace(/\\/g, "/");
  await mkdir(dir);
  const git = async (...args: string[]) => {
    const r = await gitRaw(args, dir);
    if (r.code !== 0) throw new Error(`git ${args.join(" ")}: ${r.stdout}${r.stderr}`);
    return r.stdout.trim();
  };
  const put = async (name: string, text: string) => { await mkdir(dirname(join(dir, name)), { recursive: true }); await writeFile(join(dir, name), text); };
  const has = (name: string) => readFile(join(dir, name), "utf8").catch(() => null);
  const commit = async (name: string, text: string, message = name) => { await put(name, text); await git("add", "-A"); await git("commit", "-q", "-m", message); return git("rev-parse", "HEAD"); };
  return { dir, git, put, has, commit };
}
async function repo() {
  const r = await folder();
  await r.git("init", "-q");
  await r.commit("a.txt", "one\n", "first");
  return r;
}
// A bare folder as the other side, known to git as LINK.
async function other() {
  const r = await folder();
  await r.git("init", "-q", "--bare");
  await writeFile(person, `${AUTHOR}[url "${r.dir}"]\ninsteadOf = ${LINK}\n`);
  return r;
}

type Call = { args: string[]; cwd: string; on: string | null; readOnly?: boolean };
type Reply = { code: number; stdout: string; stderr: string };
// `hook` may answer a call itself, or hold it. `on`: the computer the space is on.
async function livePanel(dir: string, { on = null as string | null, home = box } = {}) {
  const { nodes, make } = recorder();
  const at = { cwd: dir, on, shown: true, visible: true };
  const calls: Call[] = [], watches: (() => void)[] = [], reads: (string | null)[] = [];
  const live = { hook: null as null | ((call: Call) => Promise<Reply | void> | Reply | void) };
  let running = 0;
  const input = () => { let text = ""; const on: Record<string, any> = {}; return { on: (e: string, f: any) => { on[e] = f; }, value: () => text, set_value: (v: string) => { text = v; }, focus() {}, type(v: string) { text = v; on.change?.({}, cx); } }; };
  const cx: any = { focus_handle: () => ({ focus() {} }), timer: { every() {}, after(_ms: number, f: any) { setTimeout(() => f(cx)); } }, notify() {}, stop_propagation() {}, spawn(task: (cx: unknown) => Promise<unknown>) { task(cx); } };
  const globals = {
    View: class {}, div: make, v_flex: make, h_flex: make, svg: make, Input: { new: make }, Scrollbar: { vertical: make }, v_virtual_list: make,
    InputState: { new: input }, spaces: () => [{ active: true, folder: at.cwd, machine: at.on }], panes: () => [], focused: () => null,
    exec: async (cmd: string, args: string[], o: any) => {
      const call = { args, cwd: o.cwd, on: o.on ?? null, readOnly: o.readOnly };
      calls.push(call); running++;
      try {
        // Holds for every test below: nothing is forced, and a background call is one a background read allows.
        for (const a of args) if (/^(--force.*|-f|-D|-B|-C|-M|--hard|--mirror|--delete|--amend)$/.test(a)) throw new Error(`forced: git ${args.join(" ")}`);
        if (cmd !== "git" || (o.readOnly && !["status", "diff", "log", "for-each-ref", "rev-list", "rev-parse", "symbolic-ref", "remote"].includes(args[0]))) throw new Error(`refused: ${cmd} ${args.join(" ")}`);
        // The two settings a background `log` gets that change what it prints.
        const log = o.readOnly && args[0] === "log" ? ["-c", "log.diffMerges=separate", "-c", "core.quotePath=false"] : [];
        return await live.hook?.(call) ?? await gitRaw([...log, ...args], o.cwd);
      } finally { running--; }
    },
    readTextFile: async (path: string, o: any) => { reads.push(o.on ?? null); return readFile(path, "utf8"); },
    watchFolder: () => new Promise<void>((done) => watches.push(done)), home: () => home,
    theme: () => new Proxy({}, { get: () => "#000000" }), settings: () => ({ font_size: 11 }), windowVisible: () => at.visible,
    layout: () => ({ id: "r", type: "row", children: [{ id: "c", hidden: !at.shown, content: { mod: "changes" } }] }),
  };
  const Changes = new Function(...Object.keys(globals), panelSource)(...Object.values(globals));
  const view = new Changes();
  const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
  const idle = async () => { for (let quiet = 0; quiet < 3; quiet = running || view.busy || view.loading ? 0 : quiet + 1) await wait(3); };
  const draw = () => { nodes.length = 0; view.render(cx); return nodes; };
  const find = (id: string) => draw().find((n: any) => n.calls.id?.[0] === id);
  const click = (id: string) => { const n = find(id); if (!n) throw new Error(`"${id}" is not drawn: ${text()}`); n.calls.on_click[0]({}, cx); };
  const text = () => draw().flatMap((n: any) => n.children.filter((c: any) => typeof c === "string")).join("\n");
  view.init({}, cx);
  await idle();
  return {
    view, cx, at, calls, live, watches, reads, idle, text, click,
    drawn: (id: string) => Boolean(find(id)),
    press: async (...ids: string[]) => { for (const id of ids) { click(id); await idle(); } },
    refresh: async () => { view.refresh(cx); await idle(); },
    writes: () => calls.filter((c) => !c.readOnly).map((c) => c.args),
    preview: () => view.rows.map((r: { text: string }) => r.text),
  };
}
const branches = (r: { git: (...args: string[]) => Promise<string> }) => r.git("for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads").then((s) => s.split("\n"));

// Names a shell, a path pattern, a refspec or a revision would read differently. Windows has no `"` in file names.
const ODD = ["feat/a", "ümlaut-分支-é", "it's", "$(touch-x)", "`x`", "a;b&c", "50%", "x!y", "a--force", ...(process.platform === "win32" ? [] : ['say-"hi"'])];

test("a branch name is taken as it is by every branch action, and sent unchanged", async () => {
  const bare = await other(), r = await repo();
  await r.git("remote", "add", "origin", LINK);
  const h = await livePanel(r.dir);
  for (const name of ODD) {
    await h.press("branch-button", "new-branch");
    h.view.name.set_value(name);
    await h.press("branch-save");
    expect(h.view.note, name).toBeNull();
    expect(await r.git("symbolic-ref", "--short", "HEAD"), name).toBe(name);
    await r.commit("new.txt", name);
    await h.refresh();
    await h.press("send");
    expect(h.view.note, name).toBeNull();
    expect(await bare.git("rev-parse", `refs/heads/${name}`), name).toBe(await r.git("rev-parse", "HEAD"));
    await h.press("branch-button", "branch-main", "branch-button", `branch-${name}`);
    expect(h.view.head.branch, name).toBe(name);
    await h.press("branch-button", "branch-main", "branch-button", `branch-more-${name}`, "branch-rename");
    h.view.name.set_value(`${name}2`);
    await h.press("branch-save", `branch-more-${name}2`, "branch-merge");
    expect(h.view.note, name).toBeNull();
    await h.press("branch-button", `branch-more-${name}2`, "branch-delete", "branch-delete");
    expect(h.view.note, name).toBeNull();
    expect(await branches(r), name).toEqual(["main"]);
    h.view.menu = false;
  }
}, LONG);

test("a branch name that starts with + is sent, and never forces another branch", async () => {
  const bare = await other(), r = await repo();
  await r.git("remote", "add", "origin", LINK);
  await r.git("checkout", "-q", "-b", "plus");
  await r.commit("p.txt", "theirs\n");
  await r.git("push", "-q", "origin", "plus");
  const theirs = await r.git("rev-parse", "HEAD");
  // Here `plus` was cut back, so only a forced push could replace the one over there.
  await r.git("reset", "-q", "--hard", "HEAD~1");
  await r.git("checkout", "-q", "-b", "+plus");
  const h = await livePanel(r.dir);
  await h.press("send");
  expect(await bare.git("rev-parse", "refs/heads/plus")).toBe(theirs);
  expect(h.view.note).toBeNull();
  expect(await bare.git("rev-parse", "refs/heads/+plus")).toBe(await r.git("rev-parse", "HEAD"));
}, LONG);

test("a name that is an option, a revision, a pattern or has spaces makes no branch", async () => {
  const r = await repo();
  await r.git("checkout", "-q", "-b", "topic");
  const h = await livePanel(r.dir);
  for (const name of ["-x", "--force", "@{-1}", "@", "HEAD", "a b", "a..b", "a~1", "a^", "a:b", "a?", ":(glob)*", "[a]", "a\\b", "x.lock", "/a", "a/", "a//b", "tab\tname", "new\nline"]) {
    for (const from of [null, "topic"]) {
      h.view.menu = true;
      h.view.askName(from, h.cx);
      h.view.name.set_value(name);
      await h.press("branch-save");
      expect(h.view.note, name).toContain("is not a name Git accepts");
      expect(await branches(r), name).toEqual(["main", "topic"]);
    }
  }
  const before = h.calls.length;
  h.view.name.set_value("   ");
  await h.press("branch-save");
  expect(h.calls.length, "an empty name asks git nothing").toBe(before);
  h.view.name.set_value("main");
  await h.press("branch-save");
  expect(h.view.note).toContain("already here");
}, LONG);

// Git takes "@" as a branch name, and reads it as HEAD everywhere else.
test('a branch named "@" is refused, or can be switched to', async () => {
  const r = await repo();
  const h = await livePanel(r.dir);
  await h.press("branch-button", "new-branch");
  h.view.name.set_value("@");
  await h.press("branch-save");
  if ((await branches(r)).includes("@")) {
    await h.press("branch-button", "branch-main", "branch-button", "branch-@");
    expect(h.view.head.branch).toBe("@");
  } else expect(h.view.note).toContain("is not a name Git accepts");
}, LONG);

test("a branch that shares its name with a tag is the one that is merged and sent", async () => {
  const bare = await other(), r = await repo();
  await r.git("remote", "add", "origin", LINK);
  await r.git("tag", "topic");
  await r.git("checkout", "-q", "-b", "topic", "--");
  const tip = await r.commit("t.txt", "t\n");
  const h = await livePanel(r.dir);
  await h.press("send");
  expect(h.view.note).toBeNull();
  expect(await bare.git("rev-parse", "refs/heads/topic")).toBe(tip);
  await h.press("branch-button", "branch-main", "branch-button", "branch-more-topic", "branch-merge");
  expect(await r.git("rev-parse", "HEAD")).toBe(tip);
}, LONG);

test("a file's diff is its own, whatever pattern its name could be", async () => {
  const r = await folder();
  await r.git("init", "-q");
  const names = ["A.txt", "[AB].txt", ...(process.platform === "win32" ? [] : ["*.txt", ":(glob)*"])];
  for (const name of names) await r.put(name, "old\n");
  await r.git("add", "-A");
  await r.git("commit", "-q", "-m", "first");
  for (const name of names) await r.put(name, `new ${name}\n`);
  const h = await livePanel(r.dir);
  for (const name of names) {
    if (h.view.open !== name) await h.press(`change-${name}`);
    expect(h.preview(), name).toEqual(["@@ -1 +1 @@", "old", `new ${name}`]);
  }
}, LONG);

test("a file name is never a pattern in a commit or a discard", async () => {
  const r = await folder();
  await r.git("init", "-q");
  const names = ["A.txt", "[AB].txt", "-x", "sp ace.txt", "$(x).txt", "ü é.txt", ...(process.platform === "win32" ? [] : ["*.txt", ":(glob)*", 'q"q.txt', "back\\slash.txt"])];
  for (const name of names) await r.put(name, "old\n");
  await r.git("add", "-A");
  await r.git("commit", "-q", "-m", "first");
  for (const name of names) await r.put(name, `new ${name}\n`);
  const h = await livePanel(r.dir);
  await h.press("discard-[AB].txt", "ask-yes");
  expect(h.view.files.map((f: any) => f.path).sort()).toEqual(names.filter((n) => n !== "[AB].txt").sort());
  // All but one unticked: only that one is committed.
  await h.press("tick-all");
  const one = names[names.length - 1];
  await h.press(`tick-${one}`);
  h.view.message = "-m";
  await h.press("commit");
  expect(h.view.note).toBeNull();
  expect(await r.git("-c", "core.quotePath=false", "show", "--format=%s", "--name-only", "-z").then((s) => s.split(/[\0\n]+/).filter(Boolean))).toEqual(["-m", one]);
}, LONG);

// What is done before the commit, what is unticked, and the files the commit then holds.
const COMMITS: [string, (r: Awaited<ReturnType<typeof repo>>) => Promise<unknown>, string[], string[]][] = [
  ["all ticked, new and deleted files too", async (r) => { await r.put("new.txt", "n"); await unlink(join(r.dir, "b.txt")); await r.put("a.txt", "two\n"); }, [], ["M a.txt", "D b.txt", "A new.txt"]],
  ["a deleted file, another left out", async (r) => { await unlink(join(r.dir, "b.txt")); await r.put("a.txt", "two\n"); }, ["a.txt"], ["D b.txt"]],
  ["a deletion that is already staged", async (r) => { await r.git("rm", "-q", "b.txt"); await r.put("a.txt", "two\n"); }, ["a.txt"], ["D b.txt"]],
  ["a staged file left out stays staged", async (r) => { await r.put("a.txt", "two\n"); await r.git("add", "a.txt"); await r.put("new.txt", "n"); }, ["a.txt"], ["A new.txt"]],
  ["a file staged, then changed again", async (r) => { await r.put("a.txt", "two\n"); await r.git("add", "a.txt"); await r.put("a.txt", "three\n"); await r.put("new.txt", "n"); }, ["new.txt"], ["M a.txt"]],
  ["a renamed file is an old and a new one", async (r) => { await r.git("mv", "a.txt", "moved.txt"); await r.put("new.txt", "n"); }, ["new.txt"], ["D a.txt", "A moved.txt"]],
  ["a new file staged, then deleted", async (r) => { await r.put("gone.txt", "g"); await r.git("add", "gone.txt"); await unlink(join(r.dir, "gone.txt")); await r.put("a.txt", "two\n"); await r.put("new.txt", "n"); }, ["new.txt"], ["M a.txt"]],
];
for (const [name, change, unticked, want] of COMMITS) test(`a commit takes the ticked files: ${name}`, async () => {
  const r = await repo();
  await r.commit("b.txt", "b\n");
  await change(r);
  const h = await livePanel(r.dir);
  for (const path of unticked) await h.press(`tick-${path}`);
  h.view.message = "  change it  ";
  await h.press("commit");
  expect(h.view.note).toBeNull();
  const [subject, ...files] = (await r.git("show", "--no-renames", "--format=%s", "--name-status")).split("\n").filter(Boolean);
  expect(subject).toBe("change it");
  expect(files.map((l) => l.replace("\t", " "))).toEqual(want);
  expect(h.view.files.map((f: any) => f.path), "what was left out is still listed").toEqual(unticked);
  expect(h.view.message).toBe("");
}, LONG);

test("no tick or no message commits nothing, and the button says why", async () => {
  const r = await repo();
  await r.put("a.txt", "two\n");
  const h = await livePanel(r.dir);
  for (const message of ["", "  \n\t "]) { h.view.message = message; await h.press("commit"); }
  h.view.message = "x";
  await h.press("tick-all", "commit");
  expect(h.view.note).toContain("Tick at least one file");
  expect(h.writes()).toEqual([]);
  expect(h.view.message).toBe("x");
}, LONG);

// `main` and `topic` changed a.txt both ways; b.txt is deleted on `main` and changed on `topic`.
async function conflict(more: (r: Awaited<ReturnType<typeof repo>>) => Promise<unknown> = async () => {}) {
  const r = await repo();
  await r.commit("b.txt", "b\n");
  await r.git("checkout", "-q", "-b", "topic");
  await r.commit("a.txt", "topic\n"); await more(r);
  await r.git("checkout", "-q", "main");
  await r.commit("a.txt", "main\n");
  return r;
}

test("a merge that conflicts is finished only without conflict marks, with every file", async () => {
  const r = await conflict();
  const h = await livePanel(r.dir);
  await h.press("branch-button", "branch-more-topic", "branch-merge");
  expect(h.view.note).toContain("stopped on conflicts");
  h.view.menu = false;
  expect(h.text()).toContain("A merge is not finished");
  expect(h.view.files.map((f: any) => [f.path, f.status])).toEqual([["a.txt", "U"]]);
  expect(h.drawn("discard-a.txt")).toBe(false);
  h.view.message = "merged";
  await h.press("commit");
  expect(h.view.note).toContain("a.txt still has conflict marks");
  expect(await r.git("rev-list", "--count", "HEAD")).toBe("3");
  await r.put("a.txt", "both\n");
  await r.put("extra.txt", "x");
  await h.refresh();
  await h.press("tick-extra.txt", "commit");
  expect(h.view.note).toContain("Tick every file");
  await h.press("tick-extra.txt", "commit");
  expect(h.view.note).toBeNull();
  expect((await r.git("rev-list", "--parents", "-n1", "HEAD")).split(" ").length, "a merge commit").toBe(3);
  expect(h.view.merging).toBe(false);
}, LONG);

test("after a merge that conflicts the Commit button the note names is there", async () => {
  const h = await livePanel((await conflict()).dir);
  await h.press("branch-button", "branch-more-topic", "branch-merge");
  expect(h.view.note).toContain("press Commit");
  expect(h.drawn("commit")).toBe(true);
}, LONG);

test("a conflict where one side deleted the file can be committed or cancelled", async () => {
  for (const keep of [true, false]) {
    const r = await conflict(async (r) => { await r.git("rm", "-q", "b.txt"); await r.git("commit", "-q", "-m", "no b"); });
    await r.commit("b.txt", "changed\n");
    const h = await livePanel(r.dir);
    await h.press("branch-button", "branch-more-topic", "branch-merge");
    h.view.menu = false;
    expect(h.view.files.map((f: any) => [f.path, f.status])).toEqual([["a.txt", "U"], ["b.txt", "U"]]);
    await r.put("a.txt", "both\n");
    if (!keep) await unlink(join(r.dir, "b.txt"));
    await h.refresh();
    h.view.message = "merged";
    await h.press("commit");
    expect(h.view.note).toBeNull();
    expect(await r.git("status", "--porcelain")).toBe("");
    expect(await r.has("b.txt")).toBe(keep ? "changed\n" : null);
  }
  const r = await conflict();
  const h = await livePanel(r.dir);
  await h.press("branch-button", "branch-more-topic", "branch-merge", "cancel-merge", "ask-no");
  expect(h.view.merging).toBe(true);
  await h.press("cancel-merge", "ask-yes");
  expect(h.view.merging).toBe(false);
  expect(await r.has("a.txt")).toBe("main\n");
}, LONG);

test("a missing name or email is asked for, saved for this project only, and the commit goes on", async () => {
  for (const known of ["", "[user]\nname = Test\n", "[user]\nemail = t@example.com\n"]) {
    const r = await repo();
    await r.put("a.txt", "two\n");
    await writeFile(person, `${known}[user]\nuseConfigOnly = true\n`);
    try {
      const before = await readFile(person, "utf8");
      const h = await livePanel(r.dir);
      h.view.message = "mine";
      await h.press("commit");
      expect(h.view.note, known).toContain("Git does not know your name and email yet");
      for (const [name, email] of [["", "a@b"], ["Ann", ""], ["--x", "a@b"], ["Ann", "-x"]]) {
        h.view.who.set_value(name); h.view.email.set_value(email);
        await h.press("identity-save");
        expect(h.view.note).toContain("both your name and your email");
      }
      h.view.who.set_value('Ann "Ünal" O\'Neil'); h.view.email.set_value("ann@example.com");
      await h.press("identity-save");
      expect(h.view.note, known).toBeNull();
      expect(h.view.identity).toBe(false);
      expect(await r.git("log", "-1", "--format=%an|%ae|%s")).toBe('Ann "Ünal" O\'Neil|ann@example.com|mine');
      expect(await readFile(person, "utf8"), "the person's own settings").toBe(before);
    } finally { await writeFile(person, AUTHOR); }
  }
}, LONG);

test("discard names the file, Keep and a changed folder drop it, Throw away restores only it", async () => {
  const r = await repo(), second = await repo();
  await r.commit("b.txt", "b\n");
  await r.put("a.txt", "two\n"); await r.put("new.txt", "n"); await unlink(join(r.dir, "b.txt"));
  const h = await livePanel(r.dir);
  expect(["a.txt", "b.txt", "new.txt"].map((f) => h.drawn(`discard-${f}`))).toEqual([true, true, false]);
  await h.press("discard-a.txt");
  expect(h.text()).toContain("Throw away your changes in a.txt?");
  await h.press("ask-no");
  expect(h.drawn("ask-yes")).toBe(false);
  await h.press("discard-a.txt");
  h.at.cwd = second.dir;
  h.view.confirmed(h.cx);
  await h.refresh();
  h.at.cwd = r.dir;
  await h.refresh();
  expect(h.drawn("ask-yes")).toBe(false);
  // The file went back by itself while the question was open.
  await h.press("discard-b.txt");
  await r.git("checkout", "--", "b.txt");
  await h.refresh();
  expect(h.drawn("ask-yes")).toBe(false);
  expect(h.writes()).toEqual([]);
  await unlink(join(r.dir, "b.txt"));
  await h.refresh();
  await h.press("discard-b.txt", "ask-yes");
  expect([await r.has("a.txt"), await r.has("b.txt"), await r.has("new.txt")]).toEqual(["two\n", "b\n", "n"]);
}, LONG);

test("undo is offered only for a newest commit that is not sent, not the first and no merge", async () => {
  const r = await repo();
  const h = await livePanel(r.dir);
  await h.press("tab-history");
  expect(h.drawn("undo-commit"), "the first commit").toBe(false);
  const second = await r.commit("b.txt", "b\n");
  await h.refresh();
  expect(h.drawn("undo-commit")).toBe(true);
  // Newer than what was asked about.
  await h.press("undo-commit");
  const third = await r.commit("c.txt", "c\n");
  await h.press("ask-yes");
  expect(h.view.note).toContain("Nothing was undone");
  expect(await r.git("rev-parse", "HEAD")).toBe(third);
  await h.press("undo-commit", "ask-yes");
  expect(await r.git("rev-parse", "HEAD")).toBe(second);
  expect(await r.git("status", "--porcelain")).toBe("A  c.txt");
  await r.git("update-ref", "refs/remotes/upstream/x", second);
  await h.refresh();
  expect(h.drawn("undo-commit"), "sent").toBe(false);
  await r.git("update-ref", "-d", "refs/remotes/upstream/x");
  await r.git("commit", "-q", "-m", "c");
  await r.git("checkout", "-q", "-b", "side", "HEAD~1");
  await r.commit("d.txt", "d\n");
  await r.git("merge", "-q", "--no-edit", "main");
  await h.refresh();
  expect(h.drawn("undo-commit"), "a merge").toBe(false);
}, LONG);

test("undo is refused when the commit was sent while the question was open", async () => {
  const r = await repo();
  const tip = await r.commit("b.txt", "b\n");
  const h = await livePanel(r.dir);
  await h.press("tab-history", "undo-commit");
  await r.git("update-ref", "refs/remotes/origin/main", tip);
  await h.press("ask-yes");
  expect(await r.git("rev-parse", "HEAD")).toBe(tip);
}, LONG);

const linkProblem = new Function(`${gitSource}; return linkProblem;`)();
test("links: https, ssh and git@ without a secret are taken, the rest refused", () => {
  for (const link of ["https://github.com/you/project.git", "https://you@github.com/you/p", "https://host:8443/p", "https://[::1]/p", "ssh://git@host:22/p.git", "ssh://host/p", "git@github.com:you/p.git", "git@host:/abs/p"]) expect(linkProblem(link), link).toBeNull();
  for (const link of ["https://you:pw@host/p", "https://:pw@host/p", "https://you:p@ss@host/p", "ssh://git:pw@host/p", "https://ghp_abc@github.com/p", "https://gho_abc@github.com/p", "https://github_pat_1@github.com/p", "https://glpat-1@gitlab.com/p"]) expect(linkProblem(link), link).toContain("password or token");
  for (const link of ["", " ", "-x", "--upload-pack=x", "ext::sh -c x", "file:///etc", "/tmp/x", "C:\\x\\y", "\\\\server\\share", "http://host/p", "git://host/p", "https://", "https://host", "https:///p", "https://host/a b", "https://-x/p", "ssh://-oProxyCommand=x/p", "git@-x:p", "git@host:", "git@host:-x", "git@host://p", "HTTPS://host/p\nx", "https://host/p\n--x"]) expect(linkProblem(link), JSON.stringify(link)).toContain("Paste a link");
});

test("a refused link changes nothing; a good one connects, sends, and can be changed", async () => {
  const bare = await other(), r = await repo();
  const h = await livePanel(r.dir);
  expect(h.text()).toContain("Only on this computer");
  await h.press("connect");
  for (const link of ["", "ext::sh -c x", bare.dir, "https://me:secret@git.invalid/p"]) {
    h.view.link.set_value(link);
    await h.press("link-save");
    expect(h.view.note ?? "", link).not.toContain("secret");
  }
  expect(h.writes()).toEqual([]);
  h.view.link.set_value("https://nowhere.invalid/p.git");
  await h.press("link-save");
  expect(h.view.note).toContain("Could not send");
  expect(h.drawn("change-link"), "a way out of a wrong link").toBe(true);
  await h.press("change-link");
  h.view.link.set_value(` ${LINK} `);
  await h.press("link-save");
  expect(h.view.note).toBeNull();
  expect(h.text()).toContain("Up to date with origin/main");
  expect(await bare.git("rev-parse", "main")).toBe(await r.git("rev-parse", "HEAD"));
}, LONG);

for (const [what, secrets] of [
  ["password", ["https://me:S3CRET@host/p", "https://:S3CRET@host/p", "ssh://me:S3CRET@host/p"]],
  ["password with an @", ["https://me:x@S3CRET@host/p"]],
  ["token without a name", ["https://ghp_S3CRET@github.com/p", "https://github_pat_S3CRET@github.com"]],
] as const) test(`no ${what} is in a shown error`, async () => {
  const r = await repo();
  const h = await livePanel(r.dir);
  for (const url of secrets) {
    h.live.hook = ({ args }) => args[0] === "checkout" ? { code: 128, stdout: "", stderr: `fatal: could not read Password for '${url}': terminal prompts disabled\n` } : undefined;
    h.view.switchTo({ name: "x", remote: false }, h.cx);
    await h.idle();
    expect(h.view.note, url).toContain("Could not switch");
    expect(h.view.note, url).not.toContain("S3CRET");
  }
}, LONG);

test("get and send follow the counts: ahead, behind, both, gone, and a remote of another name", async () => {
  const bare = await other(), r = await repo();
  await r.git("remote", "add", "hub", LINK);
  const h = await livePanel(r.dir);
  expect(h.text()).toContain("Not sent yet");
  await h.press("send");
  expect(h.text()).toContain("Up to date with hub/main");
  const mate = await folder();
  await mate.git("clone", "-q", bare.dir, ".");
  await mate.commit("m.txt", "1\n");
  await mate.git("push", "-q");
  await h.press("get");
  expect(h.view.note).toBeNull();
  expect(await r.has("m.txt")).toBe("1\n");
  await r.commit("r.txt", "1\n"); await r.commit("r.txt", "2\n");
  await h.refresh();
  expect(h.text()).toContain("2 to send");
  // The other side moved on: a send is refused, never forced.
  const theirs = await mate.commit("m.txt", "2\n");
  await mate.git("push", "-q");
  await h.press("send");
  expect(h.view.note).toContain("Press Get first");
  expect(h.text()).toContain("Change link");
  expect(await bare.git("rev-parse", "main")).toBe(theirs);
  await h.press("get");
  expect(h.text(), "the link worked").not.toContain("Change link");
  expect(h.view.note).toContain("Merge them");
  expect(h.text()).toContain("1 to get, 2 to send");
  await h.press("merge-them", "send");
  expect(h.view.note).toBeNull();
  expect(await bare.git("rev-parse", "main")).toBe(await r.git("rev-parse", "HEAD"));
  // Behind, with an edit in the way.
  await mate.git("pull", "-q"); await mate.commit("m.txt", "3\n"); await mate.git("push", "-q");
  await r.put("m.txt", "mine\n");
  await h.press("get");
  expect(h.view.note).toContain("Commit your changes first");
  expect(await r.has("m.txt")).toBe("mine\n");
  expect(h.text()).toContain("1 to get");
  await r.git("checkout", "--", "m.txt");
  await r.git("update-ref", "-d", "refs/remotes/hub/main");
  await h.refresh();
  expect(h.text()).toContain("The branch on the other side is gone");
}, LONG);

test("a branch renamed after it was sent can be sent again, or the note says what to do", async () => {
  await other();
  const r = await repo();
  await r.git("remote", "add", "origin", LINK);
  const h = await livePanel(r.dir);
  await h.press("send", "branch-button", "branch-more-main", "branch-rename");
  h.view.name.set_value("better");
  await h.press("branch-save");
  h.view.menu = false;
  await r.commit("b.txt", "b\n");
  await h.refresh();
  await h.press("send");
  // Git's own text ends by naming its manual, which is no next step in this panel.
  expect(h.view.note ?? "sent").not.toMatch(/in 'git help config'\.$/);
}, LONG);

test("without commits, off a branch or without branches the panel says so", async () => {
  const r = await folder();
  await r.git("init", "-q");
  const h = await livePanel(r.dir);
  expect(h.view.head.label).toBe("main");
  await h.press("branch-button", "tab-history");
  expect(h.text()).toContain("No commits yet");
  expect(h.view.branches.list).toEqual([]);
  await h.press("tab-changes");
  await r.put("n.txt", "n\n");
  await h.refresh();
  expect(h.drawn("discard-n.txt")).toBe(false);
  h.view.message = "start";
  await h.press("commit");
  expect(h.view.note).toBeNull();
  await r.git("checkout", "-q", "--detach");
  await r.commit("lost.txt", "l\n");
  await h.refresh();
  expect(h.text()).toContain("not on a branch");
  await h.press("branch-button", "branch-main");
  expect(h.view.note).toMatch(/^You left 1 commit behind .* git branch <new-branch-name> [0-9a-f]+$/);
}, LONG);

test("a switch over edits, an unmerged delete and a branch in another work copy are refused and change nothing", async () => {
  const r = await repo();
  await r.git("checkout", "-q", "-b", "topic");
  await r.commit("a.txt", "topic\n");
  await r.git("checkout", "-q", "main");
  await r.git("branch", "busy");
  await r.git("worktree", "add", "-q", `${r.dir}-copy`, "busy");
  await r.put("a.txt", "mine\n");
  const h = await livePanel(r.dir);
  await h.press("branch-button", "branch-topic");
  expect(h.view.note).toContain("Commit your changes first");
  expect(await r.has("a.txt")).toBe("mine\n");
  expect(h.text()).toContain("in another work copy");
  await h.press("branch-busy");
  expect(h.view.note).toContain("another work copy");
  await h.press("branch-more-busy", "branch-delete", "branch-delete");
  expect(h.view.note).toContain("another work copy");
  await h.press("branch-more-topic", "branch-delete", "branch-delete");
  expect(h.view.note).toContain("not merged yet");
  expect(h.view.note).not.toContain("-D");
  expect(await branches(r)).toEqual(["busy", "main", "topic"]);
}, LONG);

test("300 branches are listed and a cut list says so; remote ones switch to a branch of their own", async () => {
  const r = await repo();
  const head = await r.git("rev-parse", "HEAD");
  const make = async (from: number, to: number) => { await r.put("../refs", Array.from({ length: to - from }, (_, i) => `update refs/heads/b${from + i} ${head}\n`).join("")); await new Promise<void>((ok, no) => { const p = execFile("git", ["update-ref", "--stdin"], { cwd: r.dir, env: gitEnv() }, (e) => e ? no(e) : ok()); readFile(join(r.dir, "../refs")).then((s) => p.stdin!.end(s)); }); };
  await make(0, 299);
  const h = await livePanel(r.dir);
  await h.press("branch-button");
  expect([h.view.branches.list.length, h.view.branches.cut]).toEqual([300, false]);
  await make(299, 300);
  await h.refresh();
  expect([h.view.branches.list.length, h.view.branches.cut]).toEqual([300, true]);
  expect(h.text()).toContain("first 300 branches");
  h.view.filter.type(" B12 ");
  expect(h.drawn("branch-b120") && !h.drawn("branch-b13")).toBe(true);
  h.view.filter.type("[");
  expect(h.text()).toContain("No branch has that name");
  await r.git("pack-refs", "--all");
  await r.git("remote", "add", "origin", LINK);
  await r.git("for-each-ref", "--count=290", "--format=%(refname)", "refs/heads/b*").then(async (s) => { await r.git("branch", "-D", ...s.split("\n").map((n) => n.slice(11))); });
  await r.git("update-ref", "refs/remotes/origin/far", head);
  await r.git("symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/far");
  h.view.filter.type("");
  await h.refresh();
  await h.press("branch-origin/far");
  expect(h.view.note).toBeNull();
  expect(h.view.head.branch).toBe("far");
}, LONG);

test("history comes in pages of 50 and shows the first commit's and a merge's diff", async () => {
  const r = await repo();
  const first = await r.git("rev-parse", "HEAD");
  const stream = Array.from({ length: 99 }, (_, i) => `commit refs/heads/main\ncommitter A <a@b> ${1700000000 + i} +0000\ndata 3\nc${String(i).padStart(2, "0")}\n${i ? "" : `from ${first}\n`}\n`).join("");
  await new Promise<void>((ok, no) => execFile("git", ["fast-import", "--quiet"], { cwd: r.dir, env: gitEnv() }, (e) => e ? no(e) : ok()).stdin!.end(stream));
  const h = await livePanel(r.dir);
  await h.press("tab-history");
  expect([h.view.history.commits.length, h.view.history.more]).toEqual([50, true]);
  await h.press("history-more");
  expect([h.view.history.commits.length, h.view.history.more], "exactly 100: no empty page after it").toEqual([100, false]);
  await h.press(`commit-${first}`);
  expect(h.preview()).toEqual(["a.txt", "@@ -0,0 +1 @@", "one"]);
  await r.git("checkout", "-q", "-b", "side", first);
  await r.commit("s p/ü.txt", "s\n");
  await r.git("checkout", "-q", "main");
  await r.git("merge", "-q", "--no-ff", "--no-edit", "side");
  const merge = await r.git("rev-parse", "HEAD");
  await h.refresh();
  await h.press(`commit-${merge}`);
  expect(h.preview()).toEqual(["s p/ü.txt", "@@ -0,0 +1 @@", "s"]);
  await h.press(`commit-${(await r.git("rev-parse", "HEAD~1"))}`);
  expect(h.preview()).toEqual(["No file changes in this commit"]);
  expect(h.writes()).toEqual([]);
}, LONG);

const whyNoStart = (answer: Reply | Error, home: string, asked: Call[] = []) => new Function("exec", "home", `${gitSource}; return whyNoStart;`)(
  async (_c: string, args: string[], o: any) => { asked.push({ args, cwd: o.cwd, on: o.on }); if (answer instanceof Error) throw answer; return answer; }, () => home);

test("the home folder and a disk's top never get Start, here and on another computer", async () => {
  const ok = (stdout: string) => ({ code: 0, stdout, stderr: "" });
  const cases: [string, string, boolean][] = [
    ["/", "/home/me", false], ["C:\\", "C:\\Users\\Me", false], ["c:", "C:\\Users\\Me", false], ["D:/", "C:\\Users\\Me", false], ["\\\\server\\share\\", "C:\\Users\\Me", false], ["//server/share", "/home/me", false],
    ["/home/me", "/home/me", false], ["/home/me/", "/home/me", false], ["c:/users/me/", "C:\\Users\\Me", false], ["C:\\Users\\Me", "C:/Users/Me/", false],
    ["/home/me/project", "/home/me", true], ["/home/me2", "/home/me", true], ["C:\\Users\\Me\\p", "C:\\Users\\Me", true], ["C:\\p", "C:\\Users\\Me", true], ["\\\\server\\share\\p", "C:\\Users\\Me", true],
  ];
  for (const [cwd, home, allowed] of cases) {
    const asked: Call[] = [];
    expect(await whyNoStart(new Error("not asked"), home)(cwd, null) === null, `here ${cwd}`).toBe(allowed);
    // This computer's home folder is not the other one's.
    expect(await whyNoStart(ok(`${home}\n`), "/home/other", asked)(cwd, "box") === null, `there ${cwd}`).toBe(allowed);
    expect(asked.every((c) => c.on === "box" && c.cwd === cwd), cwd).toBe(true);
  }
  for (const answer of [new Error("unreachable"), { code: 129, stdout: "", stderr: "unknown option" }]) expect(await whyNoStart(answer, "/home/me")("/srv/p", "box")).toContain("could not tell");
});

test("a folder git cannot read says why and offers Start only without a history", async () => {
  const r = await folder();
  const h = await livePanel(r.dir);
  expect(h.drawn("start-version-control")).toBe(true);
  const cases: [Reply | Error, string, string][] = [
    [new Error("git: program not found"), "other", "Check that Git is installed"],
    [{ code: 128, stdout: "", stderr: `fatal: detected dubious ownership in repository at 'C:/p q'\nTo add an exception for this directory, call:\n\n\tgit config --global --add safe.directory 'C:/p q'\n` }, "owner", "git config --global --add safe.directory 'C:/p q'"],
    [{ code: 128, stdout: "", stderr: "fatal: not a git repository: /gone/.git/worktrees/x\n" }, "other", "/gone/.git/worktrees/x"],
    [{ code: 128, stdout: "", stderr: "fatal: bad config line 1 in file .git/config\n" }, "other", "bad config line 1"],
    [{ code: 128, stdout: "", stderr: "fatal: Kein Git-Repository (oder irgendeines der Elternverzeichnisse): .git\n" }, "none", "no version history yet"],
  ];
  for (const [answer, kind, want] of cases) {
    h.live.hook = ({ args }) => { if (!args.includes("--show-toplevel")) return; if (answer instanceof Error) throw answer; return answer; };
    await h.refresh();
    expect(h.view.problem.kind, want).toBe(kind);
    expect(h.text()).toContain(want);
    expect(h.drawn("start-version-control"), want).toBe(kind === "none");
  }
  h.live.hook = null;
  await h.press("start-version-control");
  expect(await r.git("rev-parse", "--is-inside-work-tree")).toBe("true");
  expect(h.view.problem).toBeNull();
  const top = await folder();
  const mine = await livePanel(top.dir, { home: top.dir });
  expect(mine.drawn("start-version-control")).toBe(false);
  expect(mine.text()).toContain("This is your home folder");
}, LONG);

test("on another computer every call and every file read names it", async () => {
  await other();
  const r = await repo(), empty = await folder();
  await r.git("remote", "add", "origin", LINK);
  await r.git("branch", "topic");
  await r.put("new.txt", "n\n");
  const h = await livePanel(r.dir, { on: "box" });
  h.view.message = "one";
  await h.press("commit", "send", "get", "branch-button", "branch-topic", "branch-button", "new-branch");
  h.view.name.set_value("t2");
  await h.press("branch-save", "branch-button", "branch-more-topic", "branch-merge", "branch-button", "branch-more-topic", "branch-delete", "branch-delete");
  h.view.menu = false;
  await r.commit("b.txt", "b\n");
  await r.put("b.txt", "c\n");
  await h.refresh();
  await h.press("discard-b.txt", "ask-yes", "tab-history", "undo-commit", "ask-yes");
  h.at.cwd = empty.dir;
  await h.refresh();
  await h.press("start-version-control");
  for (const word of ["commit", "push", "fetch", "checkout", "merge", "branch", "check-ref-format", "reset", "init", "log", "config"]) expect(h.calls.some((c) => c.args.includes(word)), word).toBe(true);
  expect(h.calls.filter((c) => c.on !== "box").map((c) => c.args)).toEqual([]);
  expect(h.reads.length > 0 && h.reads.every((on) => on === "box")).toBe(true);
  expect(h.watches.length, "no folder of this computer is watched").toBe(0);
  const pushes = h.calls.filter((c) => c.args.includes("push"));
  expect(pushes.every((c) => c.args[1].includes("GCM_INTERACTIVE=never")), "no window opens over there").toBe(true);
}, LONG);

test("two presses start one write, and no other write starts beside it", async () => {
  const r = await repo();
  await r.git("branch", "topic");
  await r.put("a.txt", "two\n");
  const h = await livePanel(r.dir);
  for (const [busy, first] of [["add", () => { h.view.message = "x"; h.click("commit"); }], ["checkout", () => { h.click("branch-button"); h.view.branches = { list: [{ name: "topic", remote: false, track: "", worktree: "" }], cut: false }; h.click("branch-topic"); }]] as [string, () => void][]) {
    const open = held(), from = h.writes().length;
    h.live.hook = async (c) => { if (c.args[0] === busy) await open.wait; };
    first();
    for (let i = 0; i < 2; i++) {
      h.view.commit(h.cx); h.view.switchTo({ name: "topic", remote: false }, h.cx); h.view.merge("topic", h.cx); h.view.start(h.cx);
      h.view.discard("a.txt", h.cx); h.view.confirmed(h.cx);
    }
    await new Promise((done) => setTimeout(done, 50));
    expect(h.writes().slice(from).map((a) => a[0])).toEqual([busy]);
    open.release();
    await h.idle();
    expect(h.view.busy).toBe(false);
  }
}, LONG);

test("what a folder left behind still answers is dropped: branches, history, a commit's diff, an error", async () => {
  const cases: [string, string, string[], string[]][] = [
    ["branches", "--sort=-committerdate", [], ["branch-button"]], ["history", "-n51", [], ["tab-history"]], ["a diff", "-p", ["tab-history"], ["commit-"]], ["an error", "checkout", ["branch-button"], ["branch-gone"]],
  ];
  for (const [name, word, before, last] of cases) {
    const r = await repo(), next = await repo();
    await r.git("branch", "gone");
    const h = await livePanel(r.dir);
    await h.press(...before);
    const open = held();
    h.live.hook = async (c) => { if (c.cwd === r.dir && c.args.includes(word)) { await open.wait; if (word === "checkout") return { code: 1, stdout: "", stderr: "old folder" }; } };
    h.click(last[0] === "commit-" ? `commit-${h.view.history.commits[0].id}` : last[0]);
    await new Promise((done) => setTimeout(done, 30));
    h.at.cwd = next.dir;
    h.view.refresh(h.cx);
    await new Promise((done) => setTimeout(done, 400));
    open.release();
    await h.idle(); await h.refresh();
    expect(h.view.root, name).toBe(next.dir);
    expect([h.view.note, h.view.branches, h.view.branchError, h.view.historyError, h.view.openCommit], name).toEqual([null, null, null, null, null]);
    expect(h.view.history === null || !h.view.history.commits.some((c: any) => c.refs.includes("gone")), name).toBe(true);
  }
}, LONG);

test("a switch that fails in a folder left behind says so when the person is back", async () => {
  const r = await repo(), next = await repo();
  await r.git("branch", "gone");
  const h = await livePanel(r.dir);
  await h.press("branch-button");
  const open = held();
  h.live.hook = async (c) => { if (c.cwd === r.dir && c.args.includes("checkout")) { await open.wait; return { code: 1, stdout: "", stderr: "old folder" }; } };
  h.click("branch-gone");
  await new Promise((done) => setTimeout(done, 30));
  h.at.cwd = next.dir; h.view.refresh(h.cx);
  await new Promise((done) => setTimeout(done, 400));
  open.release();
  await h.idle(); await h.refresh();
  expect(h.view.note).toBe(null);
  h.at.cwd = r.dir; h.view.refresh(h.cx);
  await h.idle(); await h.refresh();
  expect(h.view.note).toContain("old folder");
}, LONG);

test("another folder is read while a send in the last one still runs", async () => {
  await other();
  const r = await repo(), next = await repo();
  await r.git("remote", "add", "origin", LINK);
  const h = await livePanel(r.dir);
  const open = held();
  h.live.hook = async (c) => { if (c.args.includes("push")) await open.wait; };
  h.click("send");
  h.at.cwd = next.dir;
  h.view.refresh(h.cx);
  await new Promise((done) => setTimeout(done, 1500));
  const root = h.view.root;
  open.release();
  await h.idle();
  expect(root).toBe(next.dir);
}, LONG);

for (const changed of [false, true]) test(`a hidden panel or window runs no git ${changed ? "when a file changed" : "by the clock"}, and reads once when shown`, async () => {
  const r = await repo();
  const h = await livePanel(r.dir);
  for (const hide of ["shown", "visible"] as const) {
    h.at[hide] = false;
    const before = h.calls.length;
    for (let i = 0; i < 25; i++) h.view.tick(h.cx);
    await h.idle();
    expect(h.calls.length, hide).toBe(before);
    if (changed) { h.watches[h.watches.length - 1](); await h.idle(); }
    expect(h.calls.length, hide).toBe(before);
    h.at[hide] = true;
    h.view.tick(h.cx);
    await h.idle();
    expect(h.calls.slice(before).filter((c) => c.args[0] === "status").length, hide).toBe(1);
  }
}, LONG);
