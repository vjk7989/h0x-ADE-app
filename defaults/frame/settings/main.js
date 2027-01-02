// App-owned settings mod. Writes changes immediately; no Save step.

import { View, div, svg, image } from "gpui-kit";
import { v_flex, h_flex, Scrollbar, InputState, Input, Popup } from "gpui-base";
import { agentsInit, loadAgents, agentsPage } from "./agents.js";
import { coreKeyLine, securityInit, securityRefresh, securityPage, profileSecurity, profileSecurityLoad } from "./security.js";
import { ActivityGraph, fetchSaved, savedText } from "./activity.js";
import { VoicePage, voiceModes } from "./voice.js";
import { keysInit, keysLeave, keysList } from "./keys.js";
import { memoryInit, memoryLeave, memoryTick, memoryModes } from "./memory.js";
import { core, rpc, run, theme, themes, fonts, updates, settings, layouts, layout, shared, setShared, appHome, coreConfig, readTextFile, writeTextFile, removeAppFile, playSound, openLink, copyText, notify, props, closeOverlay, nextCommand, window, account, accountSignIn, accountCancelSignIn, accountSignInLink, accountSwitch, accountSignOut, accountRemove, windowVisible } from "h0x";

const I = (name) => `frame/settings/${name}.svg`;

const SECTIONS = [
  { id: "profile", title: "Profile", icon: "user-round" },
  { id: "look", title: "Look", icon: "palette" },
  { id: "keyboard", title: "Keyboard", icon: "keyboard" },
  { id: "agents", title: "Agents", icon: "terminal" },
  { id: "machines", title: "Machines", icon: "server" },
  { id: "remote", title: "Remote", icon: "smartphone" },
  { id: "alerts", title: "Alerts", icon: "bell" },
  { id: "voice", title: "Voice", icon: "microphone" },
  { id: "modes", title: "0x Modes", icon: "gauge" },
  { id: "security", title: "Security", icon: "shield-check" },
  { id: "mods", title: "Mods", icon: "blocks" },
  { id: "updates", title: "Updates", icon: "refresh-cw" },
  { id: "info", title: "Info", icon: "info" },
];

// A machine command's failure as a sentence: no "Error: " prefix, and an old core without the command says to update.
function machineProblem(e) {
  const text = String(e?.message ?? e).replace(/^Error:\s*/, "");
  return /unrecogni[sz]ed|unknown (sub)?command|invalid subcommand|no such command/i.test(text) ? "Update h0x-core to manage machines." : text;
}

const LOOKS = { main: "Hyper-0x", terminals: "Terminals", win98: "Hyper-0x 98" };
// Relative luminance of a "#rrggbb" colour (null for any other form).
function luminance(hex) {
  const m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})/i.exec(hex ?? "");
  if (!m) return null;
  const [r, g, b] = [m[1], m[2], m[3]].map((x) => { const c = parseInt(x, 16) / 255; return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

// The muted colour on a background, unless a theme makes it hard to read (HyperOx 98's dark gray on black):
// then plain white or black, whichever the background calls for.
function readable(muted, bg) {
  const a = luminance(muted), b = luminance(bg);
  if (a === null || b === null) return muted;
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05) >= 4.5 ? muted : b < 0.18 ? "#ffffff" : "#000000";
}

const SESSION_LAYOUTS = [
  ["main-left", "Main on the left"],
  ["grid", "Equal grid"],
  ["columns", "Columns"],
];

const APPEARANCES = [
  [null, "System"],
  ["light", "Light"],
  ["dark", "Dark"],
];

// What the app uses when settings.json names no font (settings.rs).
const TOKEN_SHAPE = /^\d+:[A-Za-z0-9_-]{20,}$/; // the core's rule for a bot token
const BOT = "h0x-bridge-telegram";
const BOTFATHER = "https://t.me/BotFather?text=%2Fnewbot";
const BOT_NAME = "remote.telegram_bot"; // shared: `bridge ls` does not say the bot's name
const CHECK_MS = 15000;
const START_MS = 20000;

// The newest thing the bot printed. The screen wraps long lines, so words are matched without spacing.
function botSaid(screen) {
  const flat = String(screen ?? "").replace(/\s+/g, "");
  let at = -1, said = null;
  const see = (i, what) => { if (i > at) { at = i; said = what; } };
  see(flat.lastIndexOf("bridge:running;"), "ok");
  see(flat.lastIndexOf("bridge:connectedagain"), "ok");
  see(flat.lastIndexOf("Telegramrefusedthebottoken"), "refused");
  const again = flat.lastIndexOf("tryingagainin");
  if (again >= 0) see(again, flat.slice(flat.lastIndexOf("bridge:", again), again).includes(":Conflict:") ? "conflict" : "network");
  return said;
}

// Shared with src/phone.rs, which starts at app start what is remembered as on. Never a secret, code or link.
const WEB_ON = "remote.web_on"; // {way, via, host}
const BOT_ON = "remote.bot_on";
const WEB_FAILED = "remote.web_failed"; // why that start failed
const BOT_FAILED = "remote.bot_failed";

// The last error an ended program printed, its links left out. The screen may have wrapped it.
function lastError(screen) {
  const text = String(screen ?? "");
  const flat = text.replace(/\r?\n/g, "");
  const at = flat.lastIndexOf('{"error":');
  let why = null;
  if (at >= 0) { try { why = JSON.parse(flat.slice(at, flat.indexOf("}}", at) + 2)).error.message; } catch {} }
  why ??= text.split("\n").findLast((l) => l.startsWith("error: "))?.slice(7);
  return why ? String(why).replace(/\S+:\/\/\S+/g, "(link)") : null;
}

// A pairing again of the same account changes only its time.
const pairKey = (i) => `${i.id}:${i.paired_at_ms}`;

const DEFAULT_FONT = "JetBrains Mono";
const DEFAULT_UI_FONT = "Geist";
const CODE_MS = 5 * 60 * 1000; // how long a web pairing code works
const ENDING_MODES = ["tunnel", "tailscale"]; // their link can stop while the panel runs on
const PLAIN = {
  panel_moved: "This computer's address changed. Restart the phone panel.",
  tailscale: "The Tailscale link is down. Trying again.",
};
const TUNNEL_MINUTES = 1440; // the core's maximum; the ADR keeps an auto-stop timer

const PROVIDERS = { "google.com": "Google", "github.com": "GitHub", password: "Email" };
const accountName = (a) => a.name || a.email || "Account";

// Features that are not built yet, shown as "coming soon" whoever is signed in: [row id, title, what it is for, icon].
const FEATURES = [
  ["st-prof-observe", "Observability engine", "For seeing what your agents and machines did, and when.", "activity"],
  ["st-prof-pii", "Blockchain security for PII masking", "For masking personal data before it leaves this computer.", "shield-check"],
];

export default class Settings extends View {
  init(_props, cx) {
    const asked = props()?.section;
    this.section = SECTIONS.some((s) => s.id === asked) ? asked : "look";
    this.picking = null; // "font" | "ui_font" | "voice" while its list is open
    this.voiceWanted = null; // voice.js: the model picked on 0x Modes that was not downloaded
    this.filter = "";
    keysInit(this);
    this.fontInput = InputState.new({ placeholder: "Type to search fonts" });
    this.fontInput.on("change", (_e, cx) => { this.filter = this.fontInput.value(); cx.notify(); });
    this.renameInput = InputState.new();
    this.renameInput.on("focus", (_e, cx) => { this.renameFocused = true; cx.notify(); });
    this.renameInput.on("blur", (_e, cx) => { this.renameFocused = false; cx.notify(); });
    this.renameInput.on("change", (_e, cx) => { if (this.machineEdit?.action === "rename") this.machineEdit.name = this.renameInput.value(); cx.notify(); });
    this.renameInput.on("submit", (_e, cx) => {
      const edit = this.machineEdit;
      if (edit?.action === "rename") this.machineAction(edit.machine, "rename", cx, edit.name);
    });
    this.person = {};
    this.analyticsAbout = false;
    this.acctMenu = null; // "switch" while its list is open
    this.acctConfirm = null; // uid whose removal awaits a yes
    this.acctBusy = false; // a switch or sign-out is running
    this.signingIn = false; // a browser sign-in is waiting
    this.raw = null;
    this.unreadable = false;
    this.error = null;
    this.keepAwake = false;
    this.handlers = {}; // id -> onClick of what is drawn (see pressId)
    this.previews = {}; // layout name -> its "preview" picture
    this.previewsOf = "";
    this.machineList = null;
    this.machineLoading = false;
    this.saved = null; // Token Saver stats, once fetched
    this.savedLoading = false;
    this.machineError = null;
    this.machineBusy = {};
    this.machineResults = {};
    this.machineEdit = null;
    this.machineNotice = null;
    this.tokenInput = InputState.new({ placeholder: "Paste the bot token" });
    this.tokenInput.set_masked(true);
    this.tokenAt = 0; // when the token field last changed; 0 = nothing waiting to be saved
    this.notToken = false; // the text left in the field has no token's shape
    this.tokenInput.on("change", (_e, cx) => { this.tokenAt = Date.now(); this.notToken = false; cx.notify(); });
    this.tokenInput.on("submit", (_e, cx) => this.saveToken(cx, true)); // Enter saves any text; the core judges it
    this.changingToken = false;
    this.showHelp = false;
    this.remote = null; // bridge ls
    this.remoteLog = [];
    this.remoteTerms = [];
    this.remoteError = null;
    this.remoteNotice = null;
    this.remoteProblem = null;
    this.remoteBusy = {};
    this.login = null; // bridge login status; the last good answer stays when a later one fails
    this.loginOld = false; // the core has no `bridge login`
    this.loginInput = InputState.new({ placeholder: "Username" });
    this.loginShown = null; // the answer of the last `bridge login set`: secrets, shown until the page is left
    this.loginAsk = null; // "reset" | "off": waiting for a yes
    this.remoteLoading = null; // the load in flight, so a second caller waits for it
    this.pairing = null; // {code, expires_ms}: the typed code, for a core without `bridge pair --link`
    this.oldCore = false; // the core can't check a token or make a t.me link
    this.fatherQr = null; // the BotFather QR; false when it couldn't be made
    this.checkAt = 0; // when the token check in flight started
    this.stillWaiting = false; // "Try again" was pressed while that check still runs
    this.tokenError = null;
    this.botEvent = null; // botSaid of the bot's screen
    this.botStartAt = 0; // waiting for a started bot's first line since
    this.botError = null;
    this.botStart = null; // the start in flight
    this.botStops = 0; // "Stop bot" presses: a start from before one does not go on
    this.botGen = 0; // a screen read across a restart is the old bot's
    this.tgCode = null; // {link, qr, endsAt, known}
    this.codeError = null;
    this.pairingAnother = false;
    this.justPaired = null; // the id of the account that paired while the code was shown
    this.oldTokenGone = false;
    this.oldTokenError = null;
    this.webLink = null; // {url, pair}
    this.webEndsAt = Infinity; // when the shown code stops working
    this.webAskAt = 0; // when an ending link is asked for again
    this.webQr = null; // {text, size, rows}
    this.pairView = false; // the "Pair phone" view of the web panel is open
    this.pairCode = null; // {link, qr, endsAt}: the newest code from `bridge pair --link` (endsAt in ms, or 0)
    this.pairOld = false; // the core predates `bridge pair --link`
    this.reach = "lan"; // "lan" | "tailscale" | "tunnel" | "vps"
    this.webMode = null; // how the running panel is reached, from its ready line
    this.webWay = null; // the way this page started it with
    this.webWarning = null; // the ready line's
    this.webFault = null; // why there is no link; `pair --link` is asked until there is one
    this.webStarting = null; // the core's "still starting"
    this.webGen = 0; // what was read across a restart is the old panel's
    this.webStart = null; // the panel's start in flight
    this.webStops = 0;
    this.webStarted = false; // started here, and no link seen yet
    this.webRead = false; // the ended panel's screen was read
    this.webEnded = null; // and why it ended
    this.via = "";
    this.publicHost = InputState.new({ placeholder: "Public host, like vps.example.com" });
    const kept = shared(WEB_ON);
    if (kept?.way) {
      this.reach = kept.way;
      this.via = kept.via ?? "";
      if (kept.host) this.publicHost.set_value(kept.host);
    }
    this.tick = 0;
    this.webWaitAt = 0; // when the phone panel started waiting for its link
    agentsInit(this);
    memoryInit(this);
    securityInit(this);
    // The agent activity graph is a nested view of its own (see activity.js), kept for as long as this page is open.
    this.graph = cx.new(ActivityGraph, { shown: this.section === "profile" });
    this.voiceView = cx.new(VoicePage, { shown: this.section === "voice", page: () => this }); // voice.js
    if (this.section === "agents") loadAgents(this, cx);
    if (this.section === "security") securityRefresh(this, cx, true);
    if (this.section === "profile") profileSecurityLoad(this, cx);
    this.handle = cx.focus_handle();
    this.handle.focus();
    // `frame-settings.section:<id>` (app.settings --section while open) switches the section.
    cx.spawn(async (cx) => {
      for (;;) {
        const c = await nextCommand();
        const id = c.startsWith("section:") ? c.slice(8) : "";
        if (SECTIONS.some((s) => s.id === id)) this.openSection(id, cx);
        // `frame-settings.press:<element id>`: the app lets it through only when it runs with H0X_E2E=1 (the launch test).
        if (c.startsWith("press:")) this.pressId(c.slice(6), cx);
      }
    });
    cx.spawn(async (cx) => {
      await this.load();
      await this.loadKeepAwake();
      if (this.section === "machines") await this.loadMachines();
      cx.notify();
    });
    if (this.section === "remote") cx.spawn(async (cx) => { await this.loadRemote(); cx.notify(); });
    cx.timer.every(1000, (cx) => {
      if (this.section !== "remote" || !windowVisible()) return;
      if (++this.tick % 3 === 0) {
        cx.spawn(async (cx) => {
          await this.loadRemote();
          cx.notify();
        });
      } else cx.notify(); // the pairing countdown
    });
    // Tokens saved: live while 0x Modes is the page shown.
    cx.timer.every(5000, (cx) => { if (!windowVisible()) return; if (this.section === "modes") { this.refreshSaved(cx); memoryTick(this, cx); } if (this.section === "security") securityRefresh(this, cx); });
    cx.timer.every(200, (cx) => {
      if (this.section !== "remote" || !this.tokenAt || Date.now() - this.tokenAt < 400 || this.checkAt > 0) return;
      const token = this.tokenInput.value().trim();
      if (TOKEN_SHAPE.test(token)) {
        this.tokenAt = 0;
        this.saveToken(cx);
      } else if (!token || Date.now() - this.tokenAt >= 1500) { // a longer pause: they are not still typing
        this.tokenAt = 0;
        this.notToken = Boolean(token);
        cx.notify();
      }
    });
    cx.timer.every(3000, (cx) => {
      const awake = this.section === "look" && Boolean(this.keepAwake || this.keepAwakeProblem);
      if ((this.section !== "machines" && !awake) || !windowVisible()) return;
      cx.spawn(async (cx) => {
        if (awake) await this.loadKeepAwakeProblem();
        else await this.loadMachines();
        cx.notify();
      });
    });
  }

  // Shows a section, as the nav does.
  openSection(id, cx) {
    if (id !== this.section) { this.loginShown = null; this.loginAsk = null; this.justPaired = null; this.pairingAnother = false; this.oldCore = false; }
    this.section = id;
    this.picking = null;
    keysLeave(this);
    this.machineEdit = null;
    this.acctMenu = null;
    this.acctConfirm = null;
    memoryLeave(this);
    this.handle.focus();
    if (id === "machines") cx.spawn(async (cx) => { await this.loadMachines(); cx.notify(); });
    if (id === "remote") cx.spawn(async (cx) => { await this.loadRemote(); cx.notify(); });
    if (id === "modes") this.refreshSaved(cx);
    if (id === "agents") loadAgents(this, cx);
    if (id === "security") securityRefresh(this, cx, true);
    if (id === "profile") profileSecurityLoad(this, cx, this.sec.prof.open);
    this.graph.set_props({ shown: id === "profile" });
    this.voiceView.set_props({ shown: id === "voice" });
    cx.notify();
  }

  // After "Check now": follow the look (the answer comes from the app), then
  // "Up to date" for a moment; the timer runs only until then.
  follow(cx) {
    this.following?.cancel();
    this.following = cx.timer.every(300, (cx) => {
      if (updates().checking) this.asked = Date.now();
      else if (Date.now() - this.asked >= 3000) {
        this.asked = null;
        this.following.cancel();
        this.following = null;
      }
      cx.notify();
    });
  }

  file() {
    return `${appHome()}/settings.json`;
  }

  // Each layout file may name a picture of itself (`"preview"` on its root).
  loadPreviews(names, cx) {
    this.previewsOf = names.join("\n");
    cx.spawn(async (cx) => {
      const found = {};
      for (const name of names) {
        try {
          const preview = JSON.parse((await readTextFile(`${appHome()}/layouts/${name}.json`)) ?? "{}").preview;
          if (typeof preview === "string" && preview) found[name] = preview;
        } catch {}
      }
      this.previews = found;
      cx.notify();
    });
  }

  async load() {
    this.raw = await readTextFile(this.file());
    // A missing file is empty (it may be created); one that is there but can't be read as an
    // object is never written over: that would drop everything else in it.
    this.unreadable = false;
    this.person = {};
    if (this.raw === null || this.raw === undefined) return;
    try {
      const person = JSON.parse(this.raw.replace(/^\uFEFF/, ""));
      if (person === null || typeof person !== "object" || Array.isArray(person)) throw new Error("not an object");
      this.person = person;
    } catch {
      this.unreadable = true;
    }
  }

  // Changes settings.json the way an agent would: read, change, write back
  // only if nobody changed it meanwhile (else read again and redo).
  change(edit, cx, done) {
    cx.spawn(async (cx) => {
      let last = null;
      for (let attempt = 0; attempt < 3; attempt++) {
        await this.load();
        if (this.unreadable) {
          this.error = "settings.json can't be read (empty or not valid JSON), so nothing was changed. Fix or delete the file, then try again.";
          break;
        }
        this.error = null;
        const next = JSON.parse(JSON.stringify(this.person));
        try {
          edit(next);
          await writeTextFile(this.file(), JSON.stringify(next, null, 2) + "\n", this.raw);
          this.person = next;
          last = null;
          done?.();
          break;
        } catch (e) {
          last = e;
        }
      }
      if (last) this.error = `settings.json couldn't be saved: ${last.message ?? last}`;
      cx.notify();
    });
  }

  // Core's own config.toml (keep_awake, safe_agents). Edited line by line so every other byte stays as it was.
  async loadKeepAwake() {
    try {
      const text = (await readTextFile(coreConfig())) ?? "";
      const { parts, i } = coreKeyLine(text, "keep_awake");
      this.keepAwake = i >= 0 && /^\s*keep_awake\s*=\s*true\s*(#.*)?\r?$/.test(parts[i]);
    } catch {
      this.keepAwake = false;
    }
  }

  // Why the core could not keep the PC awake, if it says so.
  async loadKeepAwakeProblem() {
    const r = await core(["server", "status", "--json"]).catch(() => null);
    try {
      this.keepAwakeProblem = (r?.code === 0 && JSON.parse(r.stdout).keep_awake_problem) || null;
    } catch {
      this.keepAwakeProblem = null;
    }
  }

  // Sets a top-level key of core's config.toml to `value` (TOML text) or removes it (null). True when it was written.
  async setCoreKey(key, value) {
    let last = null;
    for (let attempt = 0; attempt < 3; attempt++) {
      let raw;
      try {
        raw = await readTextFile(coreConfig());
      } catch {
        this.error = "h0x-core's config.toml can't be read, so nothing was changed. Fix the file, then try again.";
        return false;
      }
      const text = raw ?? "";
      const { parts, i } = coreKeyLine(text, key);
      let next;
      if (i >= 0) {
        const bom = i === 0 && parts[0].startsWith("\uFEFF") ? "\uFEFF" : "";
        if (value === null) {
          parts.splice(i, 1);
          if (i === 0 && parts.length) parts[0] = bom + parts[0];
        } else parts[i] = `${bom}${key} = ${value}${parts[i].endsWith("\r") ? "\r" : ""}`;
        next = parts.join("\n");
      } else if (value === null) {
        this.error = null;
        return true;
      } else {
        const bom = text.startsWith("\uFEFF") ? "\uFEFF" : "";
        next = `${bom}${key} = ${value}${text.includes("\r\n") ? "\r\n" : "\n"}${text.slice(bom.length)}`;
      }
      try {
        await writeTextFile(coreConfig(), next, raw);
        this.error = null;
        return true;
      } catch (e) {
        last = e;
      }
    }
    this.error = String(last?.message ?? last);
    return false;
  }

  setKeepAwake(on, cx) {
    cx.spawn(async (cx) => {
      if (await this.setCoreKey("keep_awake", String(on))) this.keepAwake = on;
      cx.notify();
    });
  }

  close() {
    if (this.signingIn) accountCancelSignIn();
    closeOverlay(props().overlay);
  }

  // Pieces ---------------------------------------------------------------

  heading(t, text) {
    return div().pt(6).pb(8).text_size(12).font_semibold().text_color(t.dim).child(text.toUpperCase());
  }

  // One setting: what it is on the left, the control on the right.
  row(t, title, about, control) {
    return h_flex()
      .w_full()
      .gap(16)
      .py(12)
      .items_center()
      .border_b(1)
      .border_color(t.border)
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(3)
          .child(div().text_size(14).text_color(t.foreground).child(title))
          .when(Boolean(about), (el) => el.child(div().text_size(12.5).line_height("18px").text_color(t.dim).child(about))),
      )
      .child(div().flex_none().child(control));
  }

  // kind: "primary" (solid), "danger" (red text) or "row" (a list row: the icon first, label, an arrow out at the end).
  // `icon` follows the label, or comes first when kind is "first".
  // The click handler of every button and switch drawn, by id, so a test-only `press:<id>` runs the very one a click runs.
  pressId(id, cx) {
    const handler = this.handlers[id];
    if (typeof handler === "function") handler(null, cx);
    cx.notify();
  }

  button(t, id, label, onClick, icon, kind, external) {
    this.handlers[id] = onClick;
    if (kind === "row") {
      return h_flex().id(id).h(32).w_full().gap(10).items_center().cursor_pointer().hover((s) => s.bg(t.hover))
        .on_click(onClick)
        .child(svg(I(icon)).size(16).text_color(t.muted))
        .child(div().flex_1().min_w(0).text_size(13).text_color(t.foreground).child(label))
        .when(Boolean(external), (el) => el.child(svg(I("arrow-up-right")).size(14).text_color(t.muted)));
    }
    const primary = kind === "primary";
    const glyph = () => svg(I(icon)).size(14).text_color(primary ? t.solid_foreground : t.muted);
    return h_flex()
      .id(id)
      .h(28)
      .px(10)
      .gap(6)
      .items_center()
      .rounded(6)
      .border_1()
      .border_color(primary ? t.solid : t.border)
      .bg(primary ? t.solid : t.raised)
      .cursor_pointer()
      .text_size(12.5)
      .font_medium()
      .text_color(primary ? t.solid_foreground : kind === "danger" ? t.blocked : t.foreground)
      .hover((s) => (primary ? s.opacity(0.88) : s.bg(t.hover)))
      .on_click(onClick)
      .when(Boolean(icon) && kind === "first", (el) => el.child(glyph()))
      .child(label)
      .when(Boolean(icon) && kind !== "first", (el) => el.child(glyph()));
  }

  // [word]: mono, the brackets dim. `color` and `strong` (weight 500) say what it is.
  tag(t, word, color, strong) {
    return h_flex().flex_none().font_family(DEFAULT_FONT).text_size(12).line_height("18px")
      .child(div().text_color(t.dim).child("["))
      .child(div().text_color(color).when(Boolean(strong), (el) => el.font_medium()).child(word))
      .child(div().text_color(t.dim).child("]"));
  }

  // A key cap: "Esc".
  kbd(t, label) {
    return h_flex().h(18).px(5).items_center().flex_none().rounded(4).border_1().border_b(2).border_color(t.border).bg(t.background)
      .font_family(DEFAULT_FONT).text_size(10.5).text_color(t.muted).child(label);
  }

  // A button that can't be pressed now.
  disabledButton(t, id, label) {
    return div().id(id).px(12).py(5).rounded(7).border_1().border_color(t.border).bg(t.raised).text_size(13).text_color(t.dim).child(label);
  }

  // − value +
  stepper(t, id, value, onMinus, onPlus) {
    const b = (k, label, f) =>
      div()
        .id(`${id}-${k}`)
        .w(28)
        .h(28)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(15)
        .text_color(t.muted)
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click(f)
        .child(label);
    return h_flex()
      .items_center()
      .rounded(7)
      .border_1()
      .border_color(t.border)
      .bg(t.raised)
      .overflow_hidden()
      .child(b("minus", "\u2212", onMinus))
      .child(div().w(54).text_size(13).text_color(t.foreground).flex().justify_center().child(value))
      .child(b("plus", "+", onPlus));
  }

  // `asTag`: the [on] / [off] tag instead of the switch; the whole tag is the target.
  toggle(t, id, on, onClick, asTag) {
    this.handlers[id] = onClick;
    if (asTag) {
      return h_flex().id(id).px(4).rounded(4).cursor_pointer().hover((s) => s.bg(t.hover)).on_click(onClick)
        .child(this.tag(t, on ? "on" : "off", on ? t.accent : t.muted, true));
    }
    return div()
      .id(id)
      .w(36)
      .h(20)
      .rounded(10)
      .p(2)
      .cursor_pointer()
      .bg(on ? t.accent : t.hover)
      .flex()
      .when(on, (el) => el.justify_end())
      .on_click(onClick)
      .child(div().w(16).h(16).rounded(8).bg(on ? t.accent_foreground : t.muted));
  }

  // The To-do button and panel: "todo" in the shared panel list (the tab bar's own default
  // includes it). The lists' files stay on disk either way.
  setTodoPanel(on) {
    const stored = shared("workspace.panels");
    const list = Array.isArray(stored) ? stored : ["files", "changes", "sessions", "todo"];
    const next = on ? [...list.filter((x) => x !== "todo"), "todo"] : list.filter((x) => x !== "todo");
    setShared("workspace.panels", next);
    // The ids the tab bar migration knows (defaults/mods/tabs/main.js enabledPanels): a list written here is the person's choice, never migrated.
    const added = Array.isArray(shared("workspace.panels.added")) ? shared("workspace.panels.added") : [];
    setShared("workspace.panels.added", [...added, ...["sessions", "todo"].filter((id) => !added.includes(id))]);
    const body = (function find(node) {
      if (node?.id === "panel-body") return node;
      for (const child of node?.children ?? []) {
        const found = find(child);
        if (found) return found;
      }
      return null;
    })(layout());
    if (!on && body?.active === "todo") run("layout.hide", { id: "panel" });
  }

  // Look -----------------------------------------------------------------

  // A small drawing of each layout, in the theme's colors (as the welcome draws them).
  preview(t, name) {
    const row = () => div().flex().flex_row();
    const col = () => div().flex().flex_col();
    const term = (bg = t.background, edge = t.border) => div().flex_1().rounded(2).bg(bg).border_1().border_color(edge);
    const line = (w, c = t.dim) => div().h(3).w(w).flex_none().rounded(2).bg(c);
    const lines = (n, c) => col().gap(4).p(5).children([...Array(n)].map((_, i) => line(i % 2 ? 22 : 32, c)));
    const frame = (el) => el.size_full().rounded(6).overflow_hidden().border_1().border_color(t.border).bg(t.surface);
    if (name === "main")
      return frame(row())
        .child(col().w(42).border_r(1).border_color(t.border).child(lines(4)))
        .child(
          col()
            .flex_1()
            .child(row().h(11).gap(2).p(2).border_b(1).border_color(t.border).child(div().w(20).rounded(2).bg(t.accent)).child(div().w(16).rounded(2).bg(t.raised)).child(div().w(16).rounded(2).bg(t.raised)))
            .child(row().flex_1().p(4).gap(3).child(term()).child(term())),
        );
    if (name === "terminals") {
      const card = () => col().flex_1().rounded(4).border_1().border_color("#2c2f34").bg("#17191c").child(row().h(7).px(3).items_center().border_b(1).border_color("#25282c").child(line(14, "#5d6168")));
      return frame(col())
        .bg("#131619")
        .p(4)
        .gap(4)
        .child(row().h(10).gap(3).p(1).rounded(4).bg("#1d1f22").child(div().w(30).rounded(3).bg("#34373c").border_1().border_color("#4a4d53")).child(div().w(30)))
        .child(row().flex_1().gap(4).child(card()).child(card()));
    }
    // A layout of the person's own: a plain frame.
    return frame(col()).child(row().h(11).border_b(1).border_color(t.border)).child(row().flex_1().p(4).child(term()));
  }

  layoutPicker(t, cx) {
    const current = shared("layout") ?? "main";
    // Shipped looks in the welcome's order, then the person's own; new files show up by themselves.
    const shipped = Object.keys(LOOKS);
    const rank = (n) => (shipped.includes(n) ? shipped.indexOf(n) : shipped.length);
    const names = [...layouts()].sort((a, b) => rank(a) - rank(b) || a.localeCompare(b));
    if (names.join("\n") !== this.previewsOf) this.loadPreviews(names, cx);
    return h_flex()
      .w_full()
      .flex_wrap()
      .gap(8)
      .children(
        names.map((name) => {
          const on = name === current;
          return v_flex()
            .id(`st-l-${name}`)
            .w(124)
            .gap(6)
            .p(6)
            .rounded(10)
            .border_2()
            .border_color(on ? t.accent : "#00000000")
            .bg(on ? t.raised : "#00000000")
            .cursor_pointer()
            .hover((s) => s.bg(t.raised))
            .on_click((_e, cx) => {
              run("layout.switch", { name });
              cx.notify();
            })
            .child(
              div()
                .h(62)
                .w_full()
                .overflow_hidden()
                .child(
                  this.previews[name]
                    ? image(this.previews[name]).w_full().h(62).rounded(6).border_1().border_color(t.border)
                    : this.preview(t, name),
                ),
            )
            .child(
              h_flex()
                .w_full()
                .min_w(0)
                .gap(5)
                .items_center()
                .child(div().min_w(0).truncate().tooltip(LOOKS[name] ?? name).text_size(12.5).text_color(on ? t.foreground : t.muted).child(LOOKS[name] ?? name))
                .when(on, (el) => el.child(svg(I("check")).size(12).flex_none().text_color(t.accent))),
            );
        }),
      );
  }

  appearancePicker(t, cx) {
    const now = this.person.appearance ?? null;
    return h_flex()
      .p(2)
      .gap(2)
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      .children(
        APPEARANCES.map(([value, label]) =>
          div()
            .id(`st-ap-${label}`)
            .px(12)
            .py(4)
            .rounded(6)
            .text_size(13)
            .cursor_pointer()
            .when(now === value, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
            .when(now !== value, (el) => el.text_color(readable(t.muted, t.background)).hover((s) => s.text_color(readable(t.foreground, t.background))))
            .on_click((_e, cx) =>
              this.change((p) => {
                if (value === null) delete p.appearance;
                else p.appearance = value;
              }, cx),
            )
            .child(label),
        ),
      );
  }

  themePicker(t, light) {
    const s = settings();
    const current = light ? s.theme_light : s.theme_dark;
    return h_flex()
      .w_full()
      .flex_wrap()
      .gap(8)
      .children(
        // A theme named like a layout (themes/win98.json) is that layout's own.
        themes()
          .filter((x) => Boolean(x.light) === light && (x.name === shared("layout") || !layouts().includes(x.name)))
          .map(({ name, colors: c }) => {
          const on = name === current;
          const label = name.replace(/-/g, " ");
          const dot = (color) => div().w(8).h(8).rounded(4).bg(color);
          return v_flex()
            .id(`st-t-${name}`)
            .w(124)
            .gap(6)
            .p(6)
            .rounded(10)
            .border_2()
            .border_color(on ? t.accent : "#00000000")
            .cursor_pointer()
            .hover((s) => s.bg(t.raised))
            .on_click((_e, cx) => {
              run("app.theme", { name });
              cx.notify();
            })
            .child(
              v_flex()
                .h(46)
                .w_full()
                .p(7)
                .gap(6)
                .rounded(6)
                .border_1()
                .border_color(t.border)
                .bg(c.terminal_background)
                .child(div().h(4).w(44).rounded(2).bg(c.terminal_foreground))
                .child(h_flex().gap(4).child(dot(c.accent)).child(dot(c.ansi1)).child(dot(c.ansi2)).child(dot(c.ansi3)).child(dot(c.ansi5))),
            )
            .child(
              h_flex()
                .w_full()
                .min_w(0)
                .gap(5)
                .items_center()
                .child(div().min_w(0).truncate().tooltip(label).text_size(12.5).text_color(on ? t.foreground : t.muted).child(label))
                .when(on, (el) => el.child(svg(I("check")).size(12).flex_none().text_color(t.accent))),
            );
        }),
      );
  }

  // The font in use, written in itself; a click opens the list.
  fontButton(t, which, family, def) {
    const open = this.picking === which;
    const trigger = div()
      .id(`st-f-${which}`)
      .w(220)
      .px(12)
      .py(6)
      .rounded(7)
      .border_1()
      .border_color(open ? t.accent : t.border)
      .bg(t.raised)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => {
        this.picking = open ? null : which;
        this.filter = "";
        this.fontInput.set_value("");
        if (this.picking) this.fontInput.focus();
        else this.handle.focus();
        cx.notify();
      })
      .child(div().font_family(family).truncate().tooltip(family).text_size(13.5).text_color(t.foreground).child(family));
    return Popup.new(`st-fp-${which}`, trigger)
      .when(open, (el) => el.content(this.fontList(t, which, def)));
  }

  fontList(t, which, def) {
    const q = this.filter.toLowerCase();
    const matches = fonts().filter((f) => f.toLowerCase().includes(q)).slice(0, 200);
    const choose = (name, cx) => {
      this.change((p) => {
        if (name === null) delete p[which];
        else p[which] = name;
      }, cx);
      this.picking = null;
      this.handle.focus();
      cx.notify();
    };
    const item = (id, label, family, onClick) =>
      div()
        .id(id)
        .px(10)
        .py(5)
        .rounded(6)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover))
        .on_click(onClick)
        .child(div().font_family(family).truncate().tooltip(label).text_size(13.5).text_color(t.foreground).child(label));
    return v_flex()
      .id(`st-font-list-${which}`)
      .w(360)
      .on_mouse_down_out((_e, cx) => {
        this.picking = null;
        this.handle.focus();
        cx.notify();
      })
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      // Let the child's native scroll run before stopping the page's wheel event.
      .on_scroll_wheel((_e, cx) => cx.stop_propagation())
      .child(
        div()
          .px(12)
          .py(8)
          .border_b(1)
          .border_color(t.border)
          .text_size(13)
          .child(Input.new(this.fontInput).h(28).text_color(t.foreground)),
      )
      .child(
        div()
          .id(`st-fl-${which}`)
          .h(200)
          .p(4)
          .overflow_y_scrollbar()
          .when(!q, (el) => el.child(item(`st-fd-${which}`, `Default (${def})`, def, (_e, cx) => choose(null, cx))))
          .children(matches.map((f, i) => item(`st-fi-${which}-${i}`, f, f, (_e, cx) => choose(f, cx)))),
      );
  }

  // Sessions an agent starts: whether they get a pane, where, and whether it closes by itself.
  newSessions(t, cx) {
    const p = this.person;
    const beside = p.sessions_beside !== false;
    const close = p.sessions_close_when_done !== false;
    const layout = SESSION_LAYOUTS.some(([value]) => value === p.sessions_layout) ? p.sessions_layout : "main-left";
    const off = beside ? "" : " Turn on the first switch to use this.";
    const picker = h_flex()
      .p(2)
      .gap(2)
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      .children(SESSION_LAYOUTS.map(([value, label]) =>
        div()
          .id(`st-sl-${value}`)
          .px(12)
          .py(4)
          .rounded(6)
          .text_size(13)
          .when(layout === value, (el) => el.bg(t.raised).text_color(beside ? t.foreground : t.dim).border_1().border_color(t.border))
          .when(layout !== value, (el) => el.text_color(beside ? readable(t.muted, t.background) : t.dim))
          .when(beside, (el) => el.cursor_pointer()
            .hover((s) => s.text_color(readable(t.foreground, t.background)))
            .on_click((_e, cx) => this.change((q) => { if (value === "main-left") delete q.sessions_layout; else q.sessions_layout = value; }, cx)))
          .child(label)));
    return v_flex()
      .w_full()
      .child(this.row(t, "Show new sessions beside the one that started them", "A session an agent starts gets a pane. Off: it is only in the list on the left.",
        this.toggle(t, "st-sessions-beside", beside, (_e, cx) => this.change((q) => { if (beside) q.sessions_beside = false; else delete q.sessions_beside; }, cx))))
      .child(this.row(t, "Layout for new sessions", "Used for the next session; open panes stay where they are." + off, picker))
      .child(this.row(t, "Close a session's pane when its task is done", "10 seconds after it has finished and reported, unless you have used the pane. The session stays in the list." + off,
        beside
          ? this.toggle(t, "st-sessions-close", close, (_e, cx) => this.change((q) => { if (close) q.sessions_close_when_done = false; else delete q.sessions_close_when_done; }, cx))
          : div().w(36).h(20).rounded(10).p(2).bg(t.hover).child(div().w(16).h(16).rounded(8).bg(t.muted))));
  }

  look(t, cx) {
    const s = settings();
    const p = this.person;
    const clipboardOn = p.clipboard_write === true;
    const panels = shared("workspace.panels");
    const todoOn = Array.isArray(panels) ? panels.includes("todo") : true;
    // The settings file holds any number; the app uses it only inside this range, else 10,000.
    const stops = [1000, 2000, 5000, 10000, 20000, 50000, 100000];
    const lines = Number.isInteger(p.scrollback_lines) && p.scrollback_lines >= 1000 && p.scrollback_lines <= 100000 ? p.scrollback_lines : 10000;
    const stopAt = (dir) => (dir < 0 ? [...stops].reverse().find((n) => n < lines) : stops.find((n) => n > lines)) ?? lines;
    const own = (key, composed, def) => (p[key] ?? def) !== composed;
    const size = (key, value, d, cx) => this.change((q) => (q[key] = Math.max(8, Math.min(32, (q[key] ?? value) + d))), cx);
    const fontRow = (which, sizeKey, title, family, def, sizeNow) =>
      v_flex()
        .w_full()
        .child(
          this.row(
            t,
            title,
            own(which, family, def) ? "This layout sets its own; yours shows in the others." : null,
            h_flex()
              .gap(8)
              .items_center()
              .child(this.fontButton(t, which, family, def))
              // The panels' text follows zoom: they size their rows to it.
              .when(Boolean(sizeKey), (el) => el.child(this.stepper(t, `st-${sizeKey}`, `${Math.round(sizeNow)}`, (_e, cx) => size(sizeKey, sizeNow, -1, cx), (_e, cx) => size(sizeKey, sizeNow, 1, cx)))),
          ),
        );
    return v_flex()
      .w_full()
      .child(this.heading(t, "Layout"))
      .child(this.layoutPicker(t, cx))
      .child(div().h(18))
      .child(this.heading(t, "Theme"))
      .child(this.row(t, "Appearance", "Light or dark, or as your system is now.", this.appearancePicker(t, cx)))
      .child(div().pt(12).pb(8).text_size(12.5).text_color(t.dim).child("For the layout you're in: each layout keeps its own light and dark theme."))
      .child(div().pb(6).text_size(12.5).font_medium().text_color(t.muted).child("Dark"))
      .child(this.themePicker(t, false))
      .child(div().pt(10).pb(6).text_size(12.5).font_medium().text_color(t.muted).child("Light"))
      .child(this.themePicker(t, true))
      .child(div().h(18))
      .child(this.heading(t, "Size and fonts"))
      .child(
        this.row(
          t,
          "Zoom",
          "Everything: terminals, panels, text.",
          h_flex()
            .gap(8)
            .items_center()
            .child(this.stepper(t, "st-zoom", `${Math.round(s.zoom * 100)}%`, () => run("app.zoom_out"), () => run("app.zoom_in")))
            .child(this.button(t, "st-zoom-reset", "Reset", () => run("app.zoom_reset"))),
        ),
      )
      .child(fontRow("font", "font_size", "Terminal font", s.font_family, DEFAULT_FONT, s.font_size))
      .child(fontRow("ui_font", null, "Interface font", s.ui_font_family, DEFAULT_UI_FONT))
      .child(div().h(18))
      .child(this.heading(t, "Panels"))
      .child(this.row(t, "To-do list", "Show the To-do button and panel.", this.toggle(t, "st-todo", todoOn, () => this.setTodoPanel(!todoOn))))
      .child(div().h(18))
      .child(this.heading(t, "New sessions"))
      .child(this.newSessions(t, cx))
      .child(div().h(18))
      .child(this.heading(t, "General"))
      .child(this.row(t, "When I close the app", "For terminals running on this computer. Closing them frees memory; they come back when you open the app.", this.onClosePicker(t)))
      .child(div().h(18))
      .child(this.heading(t, "Terminal"))
      .child(
        this.row(
          t,
          "Let programs copy to the clipboard",
          "Terminal programs, including ones on remote machines, can replace what you copied. Off unless you turn it on.",
          this.toggle(t, "st-clipboard-write", clipboardOn, (_e, cx) => this.change((p) => { p.clipboard_write = !clipboardOn; }, cx)),
        ),
      )
      .child(
        this.row(
          t,
          "Scrollback lines per pane",
          "How far back each terminal pane keeps its output (1,000 to 100,000). Wide panes or long wrapped lines keep fewer. Applies to panes opened after the change.",
          this.stepper(t, "st-scrollback", String(lines).replace(/\B(?=(\d{3})+(?!\d))/g, ","), (_e, cx) => this.change((p) => { p.scrollback_lines = stopAt(-1); }, cx), (_e, cx) => this.change((p) => { p.scrollback_lines = stopAt(1); }, cx)),
        ),
      )
      .child(
        this.row(
          t,
          "Keep this PC awake while agents work",
          "While an agent in a terminal on this PC is working or remote access is running, the PC doesn't go to sleep. The display can still turn off and the screen still locks. Saved as keep_awake in h0x-core's config.toml.",
          this.toggle(t, "st-keep-awake", this.keepAwake, (_e, cx) => this.setKeepAwake(!this.keepAwake, cx)),
        ),
      )
      .when(Boolean(this.keepAwakeProblem), (el) => el.child(div().id("st-keep-awake-problem").py(6).text_size(12).text_color(t.blocked).child(this.keepAwakeProblem)))
      .child(
        this.row(
          t,
          "Start Hyper-0x ADE at login",
          "Opens the Hyper-0x window when you log in to this computer.",
          this.toggle(t, "st-start-at-login", Boolean(settings().start_at_login), () => run("app.start_at_login", { on: !settings().start_at_login })),
        ),
      );
  }

  onClosePicker(t) {
    const now = ["close", "keep"].includes(this.person.on_close) ? this.person.on_close : "ask";
    return h_flex()
      .gap(2)
      .p(2)
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      .children([["ask", "Ask me"], ["close", "Close all terminals"], ["keep", "Keep them running"]].map(([value, label]) =>
        div()
          .id(`st-on-close-${value}`)
          .role("radio_button")
          .aria_selected(now === value)
          .px(12)
          .py(4)
          .rounded(6)
          .text_size(13)
          .cursor_pointer()
          .when(now === value, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
          .when(now !== value, (el) => el.text_color(t.muted).hover((s) => s.text_color(t.foreground)))
          .on_click((_e, cx) => this.change((p) => { if (value === "ask") delete p.on_close; else p.on_close = value; }, cx))
          .child(label)));
  }

  keyboard(t) {
    return v_flex().w_full().when(window()?.platform === "macos", (el) => el.child(this.optionKey(t))).child(keysList(this, t));
  }

  optionKey(t) {
    const choices = [
      ["auto", "Automatic (Alt on US keyboards)"],
      ["on", "Alt"],
      ["off", "Types characters"],
      ["left", "Left Option is Alt"],
      ["right", "Right Option is Alt"],
    ];
    return v_flex()
      .w_full()
      .child(this.heading(t, "Option key"))
      .child(div().pb(12).text_size(13).text_color(t.dim).child("Use Option for terminal shortcuts or to type accents and special characters."))
      .children(choices.map(([value, label]) => {
        const on = (this.person.option_as_alt ?? "auto") === value;
        return h_flex()
          .id(`st-option-${value}`)
          .gap(10)
          .px(12)
          .py(10)
          .rounded(7)
          .items_center()
          .cursor_pointer()
          .hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => this.change((p) => { p.option_as_alt = value; }, cx))
          .child(div().text_color(on ? t.accent : t.muted).child(on ? "◉" : "○"))
          .child(div().text_size(14).text_color(t.foreground).child(label));
      }));
  }

  // Machines -------------------------------------------------------------

  async loadMachines() {
    if (this.machineLoading) return;
    this.machineLoading = true;
    try {
      const q = await rpc("machine.list").catch(() => null);
      let payload = q?.ok ? q.result : null;
      if (!q?.ok) {
        const r = await core(["machine", "ls", "--json"]);
        if (r.code !== 0) throw new Error(r.stderr || r.stdout || "Couldn't read machines.");
        payload = JSON.parse(r.stdout);
      }
      const list = payload?.machines;
      if (!Array.isArray(list)) throw new Error("Couldn't read machines.");
      this.machineList = list.filter((m) => !m.temporary);
      this.machineError = null;
    } catch (e) {
      this.machineError = machineProblem(e);
    } finally {
      this.machineLoading = false;
    }
  }

  machineAction(machine, action, cx, name) {
    if (this.machineBusy[machine]) return;
    if (action === "rename" && (!name?.trim() || name.trim() === machine)) return;
    this.machineBusy[machine] = action;
    delete this.machineResults[machine];
    this.machineEdit = null;
    this.handle.focus();
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const args = ["machine", action, machine];
        if (action === "rename") args.push(name.trim());
        const r = await core(args);
        let payload = null;
        try { payload = JSON.parse(r.stdout || r.stderr); } catch {}
        if (r.code !== 0) throw new Error(payload?.error?.message || (r.stderr || r.stdout || "It didn't work.").trim());
        const message = action === "update"
          ? `Updated ${machine}${payload?.version ? ` to h0x-core ${payload.version}` : ""}; its terminals kept running.`
          : action === "rename" ? `Renamed ${machine} to ${name.trim()}.` : `Removed ${machine}; its terminals keep running there.`;
        if (action === "update") this.machineResults[machine] = { message, ok: true };
        else this.machineNotice = message;
      } catch (e) {
        this.machineResults[machine] = { message: machineProblem(e), ok: false };
      } finally {
        delete this.machineBusy[machine];
      }
      await this.loadMachines();
      cx.notify();
    });
  }

  olderCore(remote, local) {
    const parse = (v) => /^(\d+)\.(\d+)\.(\d+)(?:-([^+]+))?(?:\+.*)?$/.exec(v ?? "");
    const a = parse(remote), b = parse(local);
    if (!a || !b) return false;
    for (let i = 1; i <= 3; i++) {
      if (+a[i] !== +b[i]) return +a[i] < +b[i];
    }
    if (!a[4] || !b[4]) return Boolean(a[4] && !b[4]);
    const x = a[4].split("."), y = b[4].split(".");
    for (let i = 0; i < Math.max(x.length, y.length); i++) {
      if (x[i] === y[i]) continue;
      if (x[i] === undefined || y[i] === undefined) return x[i] === undefined;
      const xn = /^\d+$/.test(x[i]), yn = /^\d+$/.test(y[i]);
      return xn && yn ? +x[i] < +y[i] : xn !== yn ? xn : x[i] < y[i];
    }
    return false;
  }

  commandLine(t, id, command) {
    return h_flex().gap(8).items_center()
      .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.foreground).child(command))
      .child(this.button(t, id, this.copiedLogin === command ? "Copied" : "Copy", (_e, cx) => {
        cx.write_to_clipboard(command);
        this.copiedLogin = command;
        cx.notify();
      }));
  }

  machineRow(t, m, localVersion) {
    const busy = this.machineBusy[m.name];
    const edit = this.machineEdit?.machine === m.name ? this.machineEdit : null;
    const state = String(m.state ?? "unknown").replace(/[_-]/g, " ");
    const color = ["connected", "online"].includes(m.state) ? t.ansi2 : ["connecting", "reconnecting"].includes(m.state) ? t.working : t.blocked;
    const result = this.machineResults[m.name];
    const kex = m.ssh_kex ? `${m.ssh_kex}, ${/^(mlkem|sntrup)/.test(m.ssh_kex) ? "quantum-safe" : "standard"}` : "not known";
    const encryption = m.state !== "connected" || !m.encryption ? null
      : m.encryption === "quantum-safe" ? `Quantum-safe key exchange · ssh: ${kex}`
      : `SSH only · ssh: ${kex}. Updating h0x-core there adds a quantum-safe key exchange.`;
    const controls = h_flex().gap(6).items_center();
    if (busy) controls.child(svg("mods/workspace-chrome/spinner.svg").size(12).text_color(t.working).spin(900)).child(div().text_size(12).text_color(t.muted).child(busy === "update" ? "Updating…" : busy === "rename" ? "Renaming…" : "Removing…"));
    else {
      if (this.olderCore(m.version, localVersion)) controls.child(this.button(t, `st-m-update-${m.name}`, "Update", (_e, cx) => this.machineAction(m.name, "update", cx)));
      for (const [action, label] of [["rename", "Rename"], ["rm", "Remove"]]) {
        controls.child(this.button(t, `st-m-${action}-${m.name}`, label, (_e, cx) => {
          this.machineEdit = { machine: m.name, action, name: m.name };
          if (action === "rename") {
            this.renameInput.set_value(m.name);
            this.renameInput.set_selected_range({ start: 0, end: encodeURIComponent(m.name).replace(/%[0-9A-F]{2}/g, "_").length });
            this.renameFocused = true;
            this.renameInput.focus();
          }
          cx.notify();
        }));
      }
    }
    const row = v_flex().w_full().py(12).gap(8).border_b(1).border_color(t.border)
      .child(h_flex().gap(10).items_center()
        .child(div().w(7).h(7).flex_none().rounded(4).bg(color))
        .child(v_flex().flex_1().min_w(0).gap(3)
          .child(div().text_size(14).text_color(t.foreground).child(m.name))
          .child(div().text_size(12.5).text_color(t.dim).child(`${m.target ?? ""} · ${state} · ${m.version ? `h0x-core ${m.version}` : "h0x-core version unknown"}`))
          .when(Boolean(encryption), (el) => el.child(div().text_size(12.5).line_height("18px").text_color(t.dim).child(encryption))))
        .child(controls.flex_none()));
    if (m.state === "needs_login") {
      row.child(v_flex().gap(5)
        .child(div().text_size(12.5).text_color(t.blocked).child("needs a login: run"))
        .child(this.commandLine(t, `st-m-login-copy-${m.name}`, `h0x-core machine login ${m.name}`)));
    }
    if (m.state === "unreachable" && m.why) {
      // Built here, never read out of the reason: that may carry words from the other side.
      const fix = m.why.startsWith(`${m.name} has another key than before`) ? "rm"
        : m.why.startsWith(`${m.name} runs an older h0x-core`) ? "update" : null;
      row.child(v_flex().gap(5)
        .child(div().w_full().text_size(12.5).line_height("18px").text_color(t.muted).child(m.why))
        .when(Boolean(fix), (el) => el.child(this.commandLine(t, `st-m-why-copy-${m.name}`, `h0x-core machine ${fix} ${m.name}`))));
    }
    if (busy === "update") row.child(div().text_size(12.5).text_color(t.dim).child("Copying this computer's h0x-core. Its terminals keep running."));
    if (edit && !busy) {
      const cancel = this.button(t, `st-m-cancel-${m.name}`, "Cancel", (_e, cx) => { this.machineEdit = null; this.handle.focus(); cx.notify(); });
      if (edit.action === "rm") row.child(v_flex().gap(8)
        .child(div().text_size(12.5).text_color(t.muted).child(`Remove ${m.name}? Its terminals keep running there.`))
        .child(h_flex().gap(6).child(cancel).child(this.button(t, `st-m-confirm-${m.name}`, "Remove machine", (_e, cx) => this.machineAction(m.name, "rm", cx)))));
      else row.child(v_flex().gap(6)
        .child(div().text_size(12).text_color(t.dim).child("New name (addresses using the old name stop working)"))
        .child(h_flex().gap(6).items_center()
          .child(Input.new(this.renameInput).flex_1().min_w(0).h(32).px(10).rounded(7).border_1().border_color(this.renameFocused ? t.accent : t.input).bg(t.background).text_size(13).text_color(t.foreground))
          .child(cancel).child(this.button(t, `st-m-save-${m.name}`, "Save", (_e, cx) => this.machineAction(m.name, "rename", cx, edit.name)))));
    }
    if (result) row.child(div().text_size(12.5).text_color(result.ok ? t.ansi2 : t.blocked).child(result.message));
    return row;
  }

  machines(t) {
    const version = updates().core.version;
    return v_flex().w_full()
      .child(this.heading(t, "Machines"))
      .child(div().pb(8).text_size(12.5).line_height("18px").text_color(t.dim).child("Your computers, reached over ssh. Their terminals keep running when you disconnect."))
      .child(this.row(t, "This computer", `Connected · ${version ? `h0x-core ${version}` : "h0x-core version unknown"}`, div().w(7).h(7).rounded(4).bg(t.ansi2)))
      .children((this.machineList ?? []).map((m) => this.machineRow(t, m, version)))
      .when(this.machineList === null && !this.machineError, (el) => el.child(h_flex().py(14).gap(8).items_center().child(svg("mods/workspace-chrome/spinner.svg").size(12).text_color(t.working).spin(900)).child(div().text_size(12.5).text_color(t.dim).child("Reading machines…"))))
      .when(this.machineList?.length === 0, (el) => el.child(div().py(14).text_size(12.5).text_color(t.dim).child("No other machines yet.")))
      .when(Boolean(this.machineError), (el) => el.child(div().py(10).text_size(12.5).text_color(t.blocked).child(this.machineError)))
      .when(Boolean(this.machineNotice), (el) => el.child(div().py(10).text_size(12.5).text_color(t.ansi2).child(this.machineNotice)))
      .child(h_flex().pt(16).child(this.button(t, "st-m-add", "Add a machine", () => run("mod.open", { name: "machine-add" }))))
      .child(this.phone(t));
  }

  phone(t) {
    return v_flex().w_full().pt(28)
      .child(this.heading(t, "Phone"))
      .child(h_flex().child(!account().current ? this.disabledButton(t, "st-m-pair-phone", "Pair phone") : this.button(t, "st-m-pair-phone", "Pair phone", (_e, cx) => this.openPair(cx), undefined, "primary")));
  }

  // Remote ---------------------------------------------------------------

  // Runs a core command; JSON answers come back parsed. A core that doesn't know the command says to update.
  async coreJson(args, options) {
    const r = await core(args, options);
    let payload = null;
    try { payload = JSON.parse(r.stdout || r.stderr); } catch {}
    if (r.code !== 0) {
      const text = payload?.error?.message || (r.stderr || r.stdout || "It didn't work.").trim();
      const error = new Error(/unrecogni[sz]ed|unknown (sub)?command|invalid subcommand|no such command/i.test(text) ? "Update h0x-core to use remote control." : text);
      throw Object.assign(error, { kind: payload?.error?.kind });
    }
    return payload;
  }

  // `ls` also lists connected computers' terminals, as "machine/t7": never this one's bridge.
  ownTerminals(list) {
    return list.filter((t) => !String(t.address ?? "").includes("/"));
  }

  termRunning(name) {
    return this.remoteTerms.some((t) => t.name === name && t.state !== "finished" && !t.asleep && this.isBridge(t));
  }

  // A restart can leave a plain shell under the bridge's name; only `h0x-core bridge ...` counts. The core's `ls --json` sends no argv, only `agent`; neither field means an older shape.
  isBridge(t) {
    if (Array.isArray(t.argv)) return t.argv[1] === "bridge";
    // An empty agent is a terminal with no program name: never the bridge, which always runs h0x-core.
    if (typeof t.agent === "string") return t.agent === "h0x-core";
    return true;
  }

  // The running core's version; unknown while it is being updated.
  coreVersion() {
    const c = updates().core;
    return c?.updating ? null : c?.version ?? null;
  }

  // Our running bridge that another core started: it still runs the old code. `ls` sends no labels, `get` does.
  async oldBridge(name) {
    const version = this.coreVersion();
    if (!version || !this.termRunning(name)) return null;
    const t = await this.coreJson(["get", name, "--json"]).catch(() => null);
    return t?.argv && t.labels?.["h0x-bridge-core"] !== version ? t : null;
  }

  async loadRemote() {
    if (!this.remoteLoading) this.remoteLoading = this.loadRemoteOnce().finally(() => { this.remoteLoading = null; });
    return this.remoteLoading;
  }

  async loadRemoteOnce() {
    // Older versions passed the token through this file; one left behind still holds it.
    if (!this.oldTokenGone) {
      await removeAppFile(`${appHome()}/telegram-token.tmp`).then(
        () => { this.oldTokenGone = true; this.oldTokenError = null; },
        (e) => { this.oldTokenError = `Couldn't delete the old token file telegram-token.tmp: ${e.message ?? e}`; });
    }
    try {
      await this.loadLogin();
      const ls = await this.coreJson(["bridge", "ls", "--json"]);
      if (!Array.isArray(ls?.identities)) throw new Error("Couldn't read remote control.");
      this.remote = ls;
      this.remoteError = null;
      const known = this.tgCode?.known;
      const fresh = known && this.telegramIds().find((i) => !known.includes(pairKey(i)));
      if (fresh) {
        this.justPaired = fresh.id;
        this.tgCode = null;
        this.pairingAnother = false;
      }
      const log = await this.coreJson(["bridge", "log", "-n", "20", "--json"]).catch(() => null);
      this.remoteLog = Array.isArray(log?.entries) ? log.entries.slice(-20).reverse() : [];
      const gen = this.webGen;
      // A look that overlaps a restart may still see the old bridge.
      const gens = () => this.botStart || this.webStart ? null : `${this.botGen} ${this.webGen}`;
      const before = gens();
      const terms = await this.coreJson(["ls", "--json"]).catch(() => null);
      this.remoteTerms = Array.isArray(terms?.terminals) ? this.ownTerminals(terms.terminals) : [];
      const old = [await this.oldBridge(BOT), await this.oldBridge("h0x-bridge-web")];
      if (before !== null && before === gens()) [this.botOld, this.webOld] = old;
      // Only the bot's own screen: listed as running, or, once this app has run one, ended (`ls` leaves it out).
      const listed = this.remoteTerms.some((t) => t.name === BOT);
      if (ls.telegram_token === "set" && (listed ? this.termRunning(BOT) : this.botStartAt || this.botName())) await this.loadBot();
      else this.botEvent = null;
      if (this.fatherQr === null && (ls.telegram_token !== "set" || this.changingToken || this.botEvent === "refused")) {
        const q = await this.coreJson(["bridge", "qr", BOTFATHER, "--json"]).catch(() => null);
        this.fatherQr = this.qrFits(q) ? q : false;
      }
      await this.loadMachines();
      if (this.remoteBusy.web || gen !== this.webGen) {
        // A restart is under way: the screen is still the old panel's.
      } else if (!this.termRunning("h0x-bridge-web")) {
        this.webLink = null;
        this.webQr = null;
        this.pairCode = null;
        this.webMode = null;
        this.webWarning = null;
        this.webFault = null;
        this.webStarting = null;
        this.webWaitAt = 0;
        this.linkAsked = false;
        // A panel this app started and that ended: its last screen says why.
        if (!this.webRead && Array.isArray(terms?.terminals) && !this.remoteTerms.some((t) => t.name === "h0x-bridge-web") && (this.webStarted || shared(WEB_ON))) {
          this.webRead = true;
          const r = await core(["read", "h0x-bridge-web"]).catch(() => null);
          if (gen !== this.webGen) return;
          this.webEnded = (r?.code === 0 ? lastError(r.stdout) : null) ?? (this.webStarted ? "It ended right after starting." : null);
          if (this.webEnded && this.webStarted) setShared(WEB_ON, null); // that start did not succeed
          this.webStarted = false;
        }
      } else if (!this.webLink) {
        this.webRead = false;
        this.webEnded = null;
        if (!this.webFault) {
          const r = await core(["read", "h0x-bridge-web"]);
          if (gen !== this.webGen) return;
          for (const line of String(r.stdout ?? "").split("\n")) {
            let found = null;
            try { found = JSON.parse(line.trim()); } catch {}
            if (!found || !(found.url || found.pair)) continue;
            this.webMode = found.mode ?? null;
            this.webEndsAt = found.pair ? Number(found.expires_ms) || Date.now() + CODE_MS : Infinity;
            this.webAskAt = 0;
            this.webWarning = found.warning;
            const why = found.tunnel_error;
            if (why) this.webFault = String(why);
            else this.webLink = found;
            this.webWaitAt = 0;
            break;
          }
        }
        if (this.webFault) await this.askLink();
        // The ready line is gone from the screen: ask the running panel for a fresh link, once.
        else if (!this.webLink && !this.linkAsked) {
          this.linkAsked = true;
          await this.askLink();
        }
        if (!this.webLink && !this.webFault && !this.webWaitAt) this.webWaitAt = Date.now();
      }
      if (ls.locked) {
        // A lock voids the code at once and stops a tunnel.
        if (this.webLink?.pair) this.webEndsAt = 0;
        this.webAskAt = 0;
      } else if (this.webLink && !this.remoteBusy.web && ENDING_MODES.includes(this.webMode) && Date.now() >= this.webAskAt) {
        // Every link asked for is a new code: only when the one shown is used up.
        await this.askLink();
      }
      if (this.webLink) this.webStarted = false;
      const pair = this.webLink?.pair;
      if (pair && this.webQr?.text !== pair) {
        const q = await this.coreJson(["bridge", "qr", pair, "--json"]).catch((e) => { this.remoteError = e.message ?? String(e); return null; });
        if (this.webLink?.pair !== pair) return; // restarted meanwhile: this QR is the old link's
        const ok = Array.isArray(q?.rows) && q.rows.every((r) => typeof r === "string") && Number.isFinite(q.size);
        this.webQr = { text: pair, size: q?.size, rows: ok ? q.rows : null };
      }
    } catch (e) {
      this.remoteError = e.message ?? String(e);
    }
  }

  async loadLogin() {
    try {
      this.login = await this.coreJson(["bridge", "login", "status", "--json"]);
      this.loginOld = false;
    } catch (e) {
      const text = e.message ?? String(e);
      this.loginOld = /unrecogni[sz]ed subcommand|update h0x-core/i.test(text);
      if (!this.loginOld) this.remoteProblem = text;
    }
  }

  // A QR answer that can be drawn: `size` rows of `size` characters.
  qrFits(q) {
    const n = q?.size;
    return Number.isInteger(n) && n > 0 && Array.isArray(q.rows) && q.rows.length === n && q.rows.every((r) => typeof r === "string" && r.length === n);
  }

  remoteAction(key, work, cx) {
    if (this.remoteBusy[key]) return;
    this.remoteBusy[key] = true;
    this.remoteProblem = null;
    this.remoteNotice = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try { await work(); } catch (e) { this.remoteProblem = e.message ?? String(e); } finally { delete this.remoteBusy[key]; }
      await this.loadRemote();
      cx.notify();
    });
  }

  checking() {
    return this.checkAt > 0 && Date.now() - this.checkAt < CHECK_MS;
  }

  // Why a new-core command failed, or null when the core is too old to know it.
  flagged(e) {
    const text = e.message ?? String(e);
    if (!/unexpected argument|unknown argument|needs --transport web|Update h0x-core/i.test(text)) return text;
    this.oldCore = true;
    return null;
  }

  botName() {
    const name = shared(BOT_NAME);
    return typeof name === "string" ? name : null;
  }

  keepBotName(name) {
    setShared(BOT_NAME, typeof name === "string" && /^\w+$/.test(name) ? name : null);
  }

  telegramIds() {
    return (this.remote?.identities ?? []).filter((i) => i.transport === "telegram");
  }

  // The token goes to h0x-core on its input only; Telegram is asked before anything is stored.
  saveToken(cx, force = false) {
    const token = this.tokenInput.value().trim();
    if (!token || (!force && !TOKEN_SHAPE.test(token))) return;
    // One check at a time, so an older token is never stored last.
    if (this.checkAt > 0) {
      this.stillWaiting = !this.checking();
      cx.notify();
      return;
    }
    const stops = this.botStops;
    this.checkAt = Date.now();
    this.tokenAt = 0;
    this.stillWaiting = false;
    this.notToken = false;
    this.tokenError = null;
    cx.notify();
    cx.spawn(async (cx) => {
      let answer;
      try {
        answer = await this.coreJson(["bridge", "telegram", "token", "--check", "--json"], { stdin: token });
      } catch (e) {
        this.checkAt = 0;
        this.tokenError = this.flagged(e);
        cx.notify();
        return;
      }
      this.checkAt = 0;
      if (this.tokenInput.value().trim() === token) {
        this.tokenInput.set_value("");
        this.tokenAt = 0; // clearing the field is not a new token
      }
      this.keepBotName(answer?.bot);
      this.changingToken = false;
      this.tgCode = null;
      this.justPaired = null;
      this.codeError = null;
      if (this.remote) this.remote = { ...this.remote, telegram_token: "set" };
      cx.notify();
      if (stops === this.botStops && await this.startBot(true) && account().current && (this.telegramIds().length === 0 || this.pairingAnother)) await this.makeCode();
      await this.loadRemote();
      cx.notify();
    });
  }

  async loadBot() {
    if (this.botStart) return; // the screen is still the old bot's
    const gen = this.botGen;
    const r = await core(["read", BOT]).catch(() => null);
    if (gen !== this.botGen) return;
    this.botEvent = r?.code === 0 ? botSaid(r.stdout) : null;
    if (this.botEvent) { this.botStartAt = 0; this.botError = null; }
    // A refused token never works by itself; network trouble does, so only this forgets.
    if (this.botEvent === "refused" && shared(BOT_ON)) setShared(BOT_ON, null);
  }

  // One start at a time: a second caller gets the running one. `fresh` (a new token) starts again after it.
  startBot(fresh = false) {
    if (this.botStart && !fresh) return this.botStart;
    const stops = this.botStops;
    const start = (this.botStart ? this.botStart.then(() => this.startBotOnce(stops)) : this.startBotOnce(stops))
      .finally(() => { if (this.botStart === start) this.botStart = null; });
    return (this.botStart = start);
  }

  // Always a fresh process, so a changed token is really used. False: it didn't start, and the card says why.
  async startBotOnce(stops) {
    if (stops !== this.botStops) return false;
    setShared(BOT_FAILED, null);
    this.botGen++;
    this.botOld = null;
    this.botEvent = null;
    this.botError = null;
    this.botStartAt = Date.now();
    try {
      // Asked again: a bot started elsewhere since the last load must be replaced too.
      const terms = await this.coreJson(["ls", "--json"]).catch(() => null);
      if (Array.isArray(terms?.terminals)) this.remoteTerms = this.ownTerminals(terms.terminals);
      await this.startBridge(BOT, this.startArgs(BOT, "h0x-bridge=telegram", ["bridge", "run"]), this.termRunning(BOT));
      this.botStartAt = Date.now(); // the wait for its first line starts now, however long the old one took to stop
      if (stops !== this.botStops) return false;
      setShared(BOT_ON, true);
      return true;
    } catch (e) {
      this.botStartAt = 0;
      this.botError = `The token is saved, but the bot didn't start: ${e.message ?? e}`;
      return false;
    }
  }

  // Stop wins: a start under way finishes first and is then ended.
  async stopBot() {
    this.botStops++;
    setShared(BOT_ON, null);
    setShared(BOT_FAILED, null);
    const pending = this.botStart;
    await pending;
    // Cleared again: a start elsewhere may have remembered it meanwhile.
    await this.coreJson(["kill", BOT]).catch((e) => { if (!pending) throw e; }).finally(() => setShared(BOT_ON, null));
    this.botStartAt = 0;
    this.botError = null;
  }

  async makeCode() {
    this.codeError = null;
    const known = this.telegramIds().map(pairKey);
    try {
      // The running bot may be the old version, which can't use the code.
      if (updates().core?.updating) throw new Error("The core is being updated. Try again in a moment.");
      const r = await this.coreJson(["bridge", "pair", "--transport", "telegram", "--link", "--json"]);
      if (typeof r?.link !== "string" || !this.qrFits(r.qr)) throw new Error("Couldn't make a pairing code.");
      this.tgCode = { link: r.link, qr: r.qr, endsAt: Number(r.expires_ms) || 0, known }; // an absolute epoch time
      this.keepBotName(r.bot);
    } catch (e) {
      this.codeError = this.flagged(e);
    }
  }

  // Step 3: a code is no use without a running bot.
  showCode(cx) {
    this.pairingAnother = true;
    this.justPaired = null;
    this.remoteAction("code", async () => {
      if ((!this.termRunning(BOT) || await this.oldBridge(BOT)) && !(await this.startBot())) return;
      await this.makeCode();
    }, cx);
  }

  openTelegram(link, cx) {
    this.codeError = openLink(link) || null;
    cx.notify();
  }

  startArgs(name, label, command) {
    const version = this.coreVersion();
    const by = version ? ["--label", `h0x-bridge-core=${version}`] : [];
    return ["run", "--bg", "--no-parent", "--outlive-parent", "--name", name, "--label", label, ...by, "--", "h0x-core", ...command];
  }

  // Clears what is in the way of `name`: leftovers that are not a live bridge (all of them when `force`), then runs `args`.
  async startBridge(name, args, force = false) {
    const same = this.remoteTerms.filter((t) => t.name === name);
    if (force || same.some((t) => t.state === "finished" || t.asleep || !this.isBridge(t))) {
      if (force || same.some((t) => t.state !== "finished")) await this.coreJson(["kill", name]).catch(() => {});
      await this.coreJson(["rm", name]).catch(() => {});
    }
    await this.coreJson(args);
  }

  // The running panel's own way from its argv; the selected one when that can't be read.
  ownWay(argv) {
    const after = (flag) => argv.includes(flag) ? argv[argv.indexOf(flag) + 1] : undefined;
    if (after("--via") && after("--public-host")) return ["vps", after("--via"), after("--public-host")];
    return [["tunnel", "tailscale", "lan"].find((way) => argv.includes(`--${way}`)) ?? this.reach];
  }

  startWeb(cx, retry = false, way = this.reach, via = this.via, host = this.publicHost.value().trim()) {
    const options = way === "tailscale" ? ["--tailscale"] : way === "tunnel" ? ["--tunnel", "--for", String(TUNNEL_MINUTES), "--yes"] : way === "vps" ? ["--via", via, "--public-host", host] : ["--lan"];
    const stops = this.webStops;
    this.remoteAction("web", async () => {
      if (way === "vps" && (!via || !host)) throw new Error("Pick a machine and type its public host.");
      if (stops !== this.webStops) return;
      setShared(WEB_FAILED, null);
      this.webStarted = false;
      this.webRead = false;
      this.webEnded = null;
      this.webGen++;
      this.webWay = way;
      this.webOld = null;
      this.webLink = null;
      this.webQr = null;
      this.pairCode = null;
      this.webMode = null;
      this.webWarning = null;
      this.webFault = null;
      this.webStarting = null;
      this.webWaitAt = Date.now();
      this.linkAsked = false;
      this.webStart = this.startBridge("h0x-bridge-web", this.startArgs("h0x-bridge-web", "h0x-bridge=web", ["bridge", "web", "--json", ...options]), retry);
      try { await this.webStart; } finally { this.webStart = null; }
      if (stops !== this.webStops) return;
      this.webStarted = true;
      setShared(WEB_ON, way === "vps" ? { way, via, host } : { way });
    }, cx);
  }

  async stopWeb() {
    this.webStops++;
    this.webStarted = false;
    this.webEnded = null;
    setShared(WEB_ON, null);
    setShared(WEB_FAILED, null);
    const pending = this.webStart;
    await pending?.catch(() => {});
    await this.coreJson(["kill", "h0x-bridge-web"]).catch((e) => { if (!pending) throw e; }).finally(() => setShared(WEB_ON, null));
  }

  // At the app start the lock kept them from starting.
  async startRemembered(cx) {
    const terms = await this.coreJson(["ls", "--json"]).catch(() => null);
    if (!Array.isArray(terms?.terminals)) return;
    this.remoteTerms = this.ownTerminals(terms.terminals);
    const kept = shared(WEB_ON);
    if (account().current && ["lan", "tailscale", "tunnel", "vps"].includes(kept?.way) && !this.termRunning("h0x-bridge-web")) {
      this.startWeb(cx, false, kept.way, kept.via, kept.host);
    }
    if (shared(BOT_ON) === true && this.remote.telegram_token === "set" && !this.termRunning(BOT)) await this.startBot();
  }

  startsAgain(t, key, id, stopped) {
    const moves = key === WEB_ON && shared(WEB_ON)?.way === "tunnel";
    return h_flex().py(4).gap(8).items_center()
      .child(div().text_size(12.5).text_color(t.dim).child(moves ? "Starts again with the app, at a new address." : "Starts again with the app."))
      .when(key === WEB_ON && stopped && !account().current, (el) => el.child(div().text_size(12.5).text_color(t.dim).child("Sign in to start it again.")))
      .when(stopped, (el) => el.child(this.button(t, id, "Don't start it", (_e, cx) => {
        setShared(key, null);
        setShared(key === WEB_ON ? WEB_FAILED : BOT_FAILED, null);
        cx.notify();
      })));
  }

  oldLine(t, id, text, button) {
    return v_flex().id(id).w_full().py(6).gap(6)
      .child(div().text_size(12.5).line_height("18px").text_color(t.ansi3).child(text))
      .child(h_flex().child(button));
  }

  webOldLine(t) {
    if (!this.webOld || this.remoteBusy.web || !this.termRunning("h0x-bridge-web")) return null;
    const argv = this.webOld.argv, id = "st-r-web-old-restart";
    return this.oldLine(t, "st-r-web-old", argv.includes("--tunnel") ? "New version ready. Restart, then scan the new QR." : "New version ready. Restart to use it.",
      !account().current ? this.disabledButton(t, id, "Restart") : this.button(t, id, "Restart", (_e, cx) => this.startWeb(cx, true, ...this.ownWay(argv))));
  }

  // Why the stopped panel is not running, when a start failed.
  endedLine(t) {
    const failed = shared(WEB_FAILED);
    const why = this.webEnded ?? (failed ? `Phone access could not start again: ${failed}` : null);
    if (!why) return null;
    const way = this.webWay ?? shared(WEB_ON)?.way ?? this.reach;
    return v_flex().id("st-r-web-error").w_full().py(6).gap(8)
      .child(div().text_size(12.5).line_height("18px").text_color(t.blocked).child(why))
      .child(h_flex().child(!account().current ? this.disabledButton(t, "st-r-web-retry", "Try again")
        : this.button(t, "st-r-web-retry", this.remoteBusy.web ? "…" : "Try again", (_e, cx) => this.startWeb(cx, true, way))));
  }

  // The running panel's way, when its ready line says it. "local" is a tunnel that isn't up.
  panelWay() {
    return this.webMode === "local" ? "tunnel" : this.webMode;
  }

  runningWay() {
    return this.panelWay() ?? this.webWay ?? this.reach;
  }

  // Another way is chosen than the one running: what is shown belongs to the running one.
  waySwitch(t) {
    const names = { lan: "Same Wi-Fi", tailscale: "Tailscale", tunnel: "Cloudflare", vps: "your server" };
    const way = this.panelWay();
    if (!names[way] || !names[this.reach] || way === this.reach) return null;
    const label = `Switch to ${names[this.reach]}`;
    return v_flex().w_full().py(6).gap(6)
      .child(div().text_size(12.5).text_color(t.ansi3).child(`Running through ${names[way]}.`))
      .child(h_flex().child(!account().current ? this.disabledButton(t, "st-r-web-switch", label)
        : this.button(t, "st-r-web-switch", this.remoteBusy.web ? "…" : label, (_e, cx) => this.startWeb(cx, true))));
  }

  firewallLine(t) {
    const text = window()?.platform === "windows" ? "Phone can't open it? Allow h0x-core in your firewall for private networks." : "Phone can't open it? Check your firewall.";
    return div().text_size(12.5).line_height("18px").text_color(t.dim).child(text);
  }

  // Where the QR will be: why there is none, or a box of its size; a way to try again when it takes too long.
  qrWait(t) {
    const way = this.runningWay();
    const retry = () => this.button(t, "st-r-qr-retry", this.remoteBusy.web ? "…" : "Try again", (_e, cx) => this.startWeb(cx, true, way));
    if (this.webFault) return v_flex().id("st-r-web-error").w_full().gap(8)
      .child(div().text_size(12.5).line_height("18px").text_color(t.blocked).child(this.webFault))
      .child(h_flex().child(retry()));
    const waited = this.webWaitAt > 0 ? Date.now() - this.webWaitAt : 0;
    const box = v_flex().id("st-r-qr-wait").w(205).h(205).flex_none().items_center().justify_center().gap(8).text_size(12.5).text_color(t.dim);
    // Cloudflare: the core waits for its address, after a first download.
    if (waited > (way === "tunnel" || this.webStarting ? 90000 : 30000)) return box.child("Couldn't start the phone panel.").child(retry());
    if (way === "tunnel" && waited > 30000) return box.child(div().w_full().text_center().child("Still starting. The first time it downloads Cloudflare's tool (about 50 MB).")).child(retry());
    return box.child(this.webStarting ?? "Generating QR code…");
  }

  openPair(cx) {
    this.pairView = true;
    this.pairCode = null;
    this.pairOld = false;
    this.remoteProblem = null;
    if (!["lan", "tailscale", "tunnel", "vps"].includes(this.reach)) this.reach = "lan";
    this.openSection("remote", cx);
    // Read the remote state first, so a running panel always gets a fresh code.
    cx.spawn(async (cx) => {
      await this.loadRemote();
      if (this.termRunning("h0x-bridge-web")) this.newCode(cx);
      cx.notify();
    });
  }

  // A fresh one-time code on the running panel, no restart. An older core has no --link: keep the ready-line code.
  async fetchCode() {
    const r = await this.coreJson(["bridge", "pair", "--transport", "web", "--link", "--json"]);
    const rows = r?.qr?.rows;
    const ok = typeof r?.link === "string" && r.link !== "" && Array.isArray(rows) && rows.every((x) => typeof x === "string" && /^[01]+$/.test(x)) && Number.isFinite(r.qr.size) && (rows.length === 0 || r.qr.size > 0);
    if (!ok) throw new Error("Couldn't make a new code.");
    return { link: r.link, qr: r.qr, endsAt: Number(r.expires_ms) || 0 }; // expires_ms is an absolute epoch time
  }

  useLink(code) {
    this.pairCode = code;
    this.webEndsAt = code.endsAt || Date.now() + CODE_MS;
    this.webAskAt = this.webEndsAt;
    this.webLink = { pair: code.link, expires_ms: code.endsAt, warning: this.webWarning };
    this.webFault = null;
    this.webStarting = null;
    this.webWaitAt = 0;
  }

  // Why `pair --link` has no link, kept for the card. False: the core gave no reason known here.
  noLink(e) {
    if (e.kind === "starting" && !this.webLink && !this.webFault) {
      this.webStarting = e.message;
      this.linkAsked = false;
    } else if (["starting", "tunnel", "port", "old_panel", "panel_moved", "tailscale"].includes(e.kind)) {
      this.webFault = PLAIN[e.kind] ?? e.message;
      this.webLink = null;
      this.webQr = null;
      this.pairCode = null;
      this.webWaitAt = 0;
    } else return false;
    return true;
  }

  async askLink() {
    const gen = this.webGen;
    this.webAskAt = Date.now() + CODE_MS;
    try {
      const code = await this.fetchCode();
      if (gen === this.webGen) this.useLink(code);
    } catch (e) {
      if (gen === this.webGen) this.noLink(e);
    }
  }

  newCode(cx) {
    this.remoteAction("newcode", async () => {
      const gen = this.webGen;
      try {
        const code = await this.fetchCode();
        if (gen !== this.webGen) return;
        this.useLink(code);
        this.pairOld = false;
      } catch (e) {
        if (gen !== this.webGen || this.noLink(e)) return;
        if (!/unexpected argument|unknown argument|unrecogni[sz]ed|Update h0x-core/i.test(e.message ?? "")) throw e;
        this.pairOld = true;
      }
    }, cx);
  }

  // The pairing view: path, start if needed, a big QR, the link, a one-time countdown and "New code".
  pairPanel(t, choice, server) {
    if (!["lan", "tailscale", "tunnel", "vps"].includes(this.reach)) this.reach = "lan";
    const on = this.termRunning("h0x-bridge-web");
    const code = this.pairCode;
    const link = code?.link ?? this.webLink?.pair ?? this.webLink?.url ?? "";
    const rows = code ? code.qr.rows : this.webQr?.rows;
    const size = code ? code.qr.size : this.webQr?.size;
    const endsAt = code ? code.endsAt : Number(this.webLink?.expires_ms) || 0; // the ready line may not carry it: then no countdown
    const left = endsAt ? Math.max(0, Math.ceil((endsAt - Date.now()) / 1000)) : null;
    const expired = left === 0 || Date.now() >= this.webEndsAt;
    const locked = Boolean(this.remote?.locked && this.webLink?.pair);
    const copy = (text) => () => {
      const why = copyText(text);
      notify(why ? { title: "Couldn't copy", body: why, level: "error" } : { title: "Copied", level: "success" });
    };
    const other = on ? this.waySwitch(t) : null;
    const ended = on ? null : this.endedLine(t);
    const old = this.webOldLine(t);
    return v_flex().w_full()
      .child(this.heading(t, "Pair phone"))
      .child(div().pb(4).text_size(12.5).line_height("18px").text_color(t.dim).child("Pair phone: scan the code once with your phone."))
      .child(v_flex().w_full().py(8).gap(2)
        .child(choice("lan", "Same Wi-Fi", "st-r-pair-reach-"))
        .child(choice("tailscale", "Through Tailscale", "st-r-pair-reach-"))
        .child(choice("tunnel", "From anywhere (Cloudflare)", "st-r-pair-reach-"))
        .child(choice("vps", "Through my server", "st-r-pair-reach-")))
      .when(this.reach === "tailscale", (el) => el.child(div().pb(8).text_size(12.5).text_color(t.dim).child("Your phone needs Tailscale on the same account.")))
      .when(this.reach === "tunnel", (el) => el.child(this.tunnelLines(t)))
      .when(this.reach === "vps", (el) => el.child(server))
      .when(Boolean(old), (el) => el.child(old))
      .when(Boolean(other), (el) => el.child(other))
      .when(Boolean(ended), (el) => el.child(ended))
      .when(!on, (el) => el.child(h_flex().py(8).child(!account().current ? this.disabledButton(t, "st-r-pair-start", "Start and show QR")
        : this.button(t, "st-r-pair-start", this.remoteBusy.web ? "…" : "Start and show QR", (_e, cx) => this.startWeb(cx), undefined, "primary"))))
      .when(on && !this.webLink, (el) => el.child(div().py(10).child(this.qrWait(t))))
      .when(on && locked, (el) => el.child(this.lockedLine(t)))
      .when(on && !locked && Boolean(this.webLink), (el) => el.child(v_flex().py(10).gap(8)
        .when(Array.isArray(rows) && rows.length > 0, (e) => e.child(div().id("st-r-pair-qr").opacity(expired ? 0.25 : 1).child(this.qrGrid({ size, rows }))))
        .when(!Array.isArray(rows) || rows.length === 0, (e) => e.child(div().text_size(12.5).text_color(t.dim).child("Cannot draw the QR code; use the link below.")))
        .when(Array.isArray(rows) && rows.length > 0 && this.runningWay() === "lan", (e) => e.child(this.firewallLine(t)))
        .child(div().text_size(12.5).text_color(expired ? t.blocked : t.muted).child(expired ? "Expired" : left === null ? "Scan with your phone" : `works once · expires in ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`))
        .when(typeof this.webLink?.warning === "string" && this.webLink.warning !== "", (e) => e.child(div().id("st-r-warning").text_size(12.5).line_height("18px").text_color(t.ansi3).child(this.webLink.warning)))
        .child(h_flex().gap(8).items_center()
          .child(div().id("st-r-link").flex_1().min_w(0).text_size(12).text_color(t.dim).child(link))
          .child(div().flex_none().child(this.button(t, "st-r-pair-link-copy", "Copy", copy(link)))))
        .child(h_flex().gap(8).child(this.newCodeButton(t, expired)))
        .when(this.pairOld, (e) => e.child(this.pairOldLine(t)))))
      .child(h_flex().gap(8).items_center()
        .child(div().text_size(12).text_color(t.dim).child("Or run `h0x --pair` in a terminal"))
        .child(this.button(t, "st-r-pair-cmd-copy", "Copy", copy("h0x --pair"))))
      .child(h_flex().pt(10).child(this.button(t, "st-r-pair-back", "Back", (_e, cx) => { this.pairView = false; cx.notify(); })));
  }

  tunnelLines(t) {
    return v_flex().pb(8).text_size(12.5).text_color(t.dim)
      .child(div().child("Traffic passes through Cloudflare."))
      .child(div().child(`The tunnel stops after ${TUNNEL_MINUTES / 60} hours.`));
  }

  lockedLine(t) {
    return div().py(10).text_size(12.5).line_height("18px").text_color(t.dim).child("Remote control is locked. Unlock it to pair.");
  }

  newCodeButton(t, primary) {
    return !account().current ? this.disabledButton(t, "st-r-newcode", "New code")
      : this.button(t, "st-r-newcode", this.remoteBusy.newcode ? "…" : "New code", (_e, cx) => this.newCode(cx), undefined, primary ? "primary" : undefined);
  }

  pairOldLine(t) {
    return div().id("st-r-pair-old").text_size(12.5).line_height("18px").text_color(t.ansi3).child("Update Hyper-0x core for new codes without restarting");
  }

  remoteButton(t, id, label, work) {
    return this.button(t, id, this.remoteBusy[id] ? "…" : label, (_e, cx) => this.remoteAction(id, work, cx));
  }

  // Module size is a multiple of 4 so every module lands on whole screen pixels at 100/125/150/175/200% scaling:
  // 5 (6.25 px at 125%) rounded each run differently and skewed the grid until phones could not read it.
  qrGrid(q) {
    const quiet = 4, px = (q.size + quiet * 2) * 8 <= 400 ? 8 : 4, pad = (q.size + quiet * 2) * px;
    const grid = v_flex().w(pad).h(pad).flex_none().bg("#ffffff").p(quiet * px);
    for (const row of q.rows) {
      const line = h_flex().h(px).flex_none();
      for (const run of row.match(/0+|1+/g) ?? []) line.child(div().w(run.length * px).h(px).flex_none().bg(run[0] === "1" ? "#000000" : "#ffffff"));
      grid.child(line);
    }
    return grid;
  }

  remoteStatus(t) {
    const r = this.remote;
    const when = (ms) => (ms ? new Date(ms).toLocaleDateString() : "");
    return v_flex().w_full()
      .child(this.heading(t, "Status"))
      .child(this.row(t, `Remote control: ${r.locked ? "Locked" : r.identities.length === 0 ? "Unlocked" : "On"}`, r.locked ? "Paired devices can't run commands until you unlock." : r.identities.length === 0 ? "No devices paired yet." : "Paired devices can reach your terminals.",
        this.button(t, "st-r-lock", this.remoteBusy["st-r-lock"] ? "…" : r.locked ? "Unlock" : "Lock", (_e, cx) => this.remoteAction("st-r-lock", async () => {
          await this.coreJson(["bridge", r.locked ? "unlock" : "lock"]);
          if (r.locked) await this.startRemembered(cx);
        }, cx))))
      .children(r.identities.map((i) => this.row(t, i.label || i.user_id || i.id, `${i.transport} · paired ${when(i.paired_at_ms)}`,
        this.remoteButton(t, `st-r-unpair-${i.id}`, "Remove", () => this.coreJson(["bridge", "unpair", i.id])))))
      .when(r.identities.length === 0, (el) => el.child(div().py(10).text_size(12.5).text_color(t.dim).child("No paired devices yet.")));
  }

  telegramLine(text, color) {
    return div().py(6).text_size(12.5).line_height("18px").text_color(color).child(text);
  }

  telegramStep(t, title) {
    return div().pt(10).text_size(13.5).font_semibold().text_color(t.foreground).child(title);
  }

  // Steps 1 and 2.
  telegramToken(t, saved) {
    const late = this.checkAt > 0 && !this.checking();
    const why = !late ? this.tokenError : this.stillWaiting ? "Still waiting for Telegram…" : "Telegram did not answer in time. Check your connection.";
    return v_flex().w_full()
      .child(this.telegramStep(t, "1. Create your bot"))
      .child(this.telegramLine("Telegram asks for a name, then gives you a token.", t.dim))
      .when(Boolean(this.fatherQr), (el) => el.child(div().py(6).child(this.qrGrid(this.fatherQr))))
      .child(h_flex().py(6).child(this.button(t, "st-r-botfather", "Open BotFather", (_e, cx) => this.openTelegram(BOTFATHER, cx))))
      .when(Boolean(this.codeError), (el) => el.child(this.telegramLine(this.codeError, t.blocked)))
      .child(this.telegramStep(t, "2. Paste the token"))
      .child(h_flex().w_full().py(8).gap(6).items_center()
        .child(Input.new(this.tokenInput).flex_1().min_w(0).h(32).px(10).rounded(7).border_1().border_color(t.input).bg(t.background).text_size(13).text_color(t.foreground))
        .when(saved, (el) => el.child(this.button(t, "st-r-token-keep", "Keep the old token", (_e, cx) => { this.changingToken = false; this.tokenError = null; cx.notify(); }))))
      .child(this.telegramLine(this.checking() ? "Checking with Telegram…" : "It saves by itself once you paste it.", t.dim))
      .when(this.notToken && this.tokenInput.value().trim() !== "", (el) => el.child(this.telegramLine("That is not a bot token. It looks like 123456789:AA…", t.blocked)))
      .when(Boolean(why), (el) => el.child(this.telegramLine(why, t.blocked))
        .child(h_flex().child(this.button(t, "st-r-token-retry", "Try again", (_e, cx) => this.saveToken(cx, true)))));
  }

  // Step 3. A QR is drawn only while the bot can answer it.
  telegramPair(t, paired) {
    const code = this.tgCode;
    const left = code?.endsAt ? Math.max(0, Math.ceil((code.endsAt - Date.now()) / 1000)) : null;
    const expired = left === 0;
    const signedIn = Boolean(account().current);
    const on = this.termRunning(BOT);
    const why = !code || !signedIn || this.botStartAt ? null
      : !on ? "The bot is stopped, so this code can't be used."
      : this.remote.locked ? "Remote control is locked. Unlock it to pair."
      : this.botEvent === "conflict" ? "This code can't be used while another computer uses the bot." : null;
    const live = Boolean(code) && signedIn && on && !this.botStartAt && !this.remote.locked && this.botEvent !== "conflict";
    const label = code ? "New code" : "Show pairing code";
    return v_flex().w_full()
      .child(this.telegramStep(t, "3. Scan to pair"))
      .when(Boolean(why), (el) => el.child(this.telegramLine(why, t.blocked)))
      .when(live, (el) => el.child(v_flex().py(8).gap(8)
        .child(div().id("st-r-tg-qr").opacity(expired ? 0.25 : 1).child(this.qrGrid(code.qr)))
        .when(left !== null, (e) => e.child(this.telegramLine(expired ? "Expired" : `works once · expires in ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`, expired ? t.blocked : t.muted)))
        .when(!expired, (e) => e.child(h_flex().child(this.button(t, "st-r-tg-open", "Open in Telegram", (_e, cx) => this.openTelegram(code.link, cx), undefined, "primary"))))))
      .when(Boolean(this.codeError), (el) => el.child(this.telegramLine(this.codeError, t.blocked)))
      .child(h_flex().py(6).gap(8)
        .child(!signedIn ? this.disabledButton(t, "st-r-pair", label)
          : this.button(t, "st-r-pair", this.remoteBusy.code ? "…" : label, (_e, cx) => this.showCode(cx)))
        .when(paired > 0, (el) => el.child(this.button(t, "st-r-tg-done", "Back", (_e, cx) => { this.pairingAnother = false; this.tgCode = null; cx.notify(); }))));
  }

  // For a core without `bridge pair --link`: the code is typed into the bot.
  telegramTyped(t) {
    const left = this.pairing ? Math.max(0, Math.ceil((this.pairing.expires_ms - Date.now()) / 1000)) : 0;
    const live = Boolean(this.pairing) && left > 0;
    const command = this.pairing ? `/pair ${this.pairing.code}` : "";
    return v_flex().w_full()
      .child(h_flex().py(6).child(!account().current ? this.disabledButton(t, "st-r-pair", "Pair my Telegram") : this.remoteButton(t, "st-r-pair", "Pair my Telegram", async () => {
        const p = await this.coreJson(["bridge", "pair", "--transport", "telegram", "--json"]);
        this.pairing = { code: p.code, expires_ms: p.expires_ms };
      })))
      .when(live, (el) => el.child(v_flex().w_full().py(10).gap(6)
        .child(div().text_size(13).text_color(t.muted).child("Send this to your bot in Telegram:"))
        .child(h_flex().gap(12).items_center()
          .child(div().text_size(24).font_semibold().text_color(t.accent).child(command))
          .child(this.button(t, "st-r-pair-copy", "Copy", () => {
            const why = copyText(command);
            notify(why ? { title: "Couldn't copy", body: why, level: "error" } : { title: "Copied", level: "success" });
          })))
        .child(div().text_size(12.5).text_color(t.dim).child(`The code works for ${left} s.`))));
  }

  remoteTelegram(t) {
    const r = this.remote;
    const on = this.termRunning(BOT);
    const paired = this.telegramIds().length;
    const saved = r.telegram_token === "set";
    const refused = saved && !on && this.botEvent === "refused";
    const editing = !saved || this.changingToken || refused;
    const starting = this.botStartAt > 0 && Date.now() - this.botStartAt <= START_MS;
    const just = this.telegramIds().find((i) => i.id === this.justPaired);
    const status = just ? `Paired with ${just.label || just.user_id || just.id}`
      : paired > 0 ? `Paired with ${paired} account${paired === 1 ? "" : "s"}` : saved ? "Token saved. Now pair your Telegram." : "Not set up";
    const name = saved ? this.botName() : null;
    const problem = this.botError ?? (this.botStartAt && !starting ? "The token is saved, but the bot didn't start."
      : refused ? "Telegram refused the token. Paste a new one."
      : !on ? null
      : this.botEvent === "conflict" ? "Another computer uses this bot. Make a second bot for this one."
      : this.botEvent === "network" ? "No connection to Telegram. Trying again." : null);
    const commands = [
      ["/menu", "Show buttons for sessions, projects and help."],
      ["/sessions", "List your terminals and pick one."],
      ["/projects", "List your project folders."],
      ["/help", "Show this list in Telegram."],
      ["/agents", "List the coding agents that are running."],
      ["/read", "Read what a terminal shows."],
      ["/send", "Type text into a terminal."],
      ["/lock", "Stop paired devices from running commands."],
    ];
    return v_flex().w_full()
      .child(this.heading(t, "Telegram"))
      .child(div().py(6).text_size(13).font_semibold().text_color(paired > 0 ? t.ansi2 : t.muted).child(status))
      .when(Boolean(name), (el) => el.child(this.telegramLine(on && this.botEvent === "ok" ? `Connected to @${name}` : `Your bot: @${name}`, t.muted)))
      .when(r.telegram_token_in_file === true, (el) => el.child(this.telegramLine("This computer has no keyring, so the token is kept in a file only you can read.", t.ansi3)))
      .when(Boolean(this.oldTokenError), (el) => el.child(this.telegramLine(this.oldTokenError, t.blocked)))
      .when(Boolean(problem), (el) => el.child(this.telegramLine(problem, t.blocked)))
      .when(saved && Boolean(this.botError || (this.botStartAt && !starting)), (el) => el.child(h_flex().child(
        this.remoteButton(t, "st-r-bot-retry", "Try again", () => this.startBot()))))
      .when(this.oldCore, (el) => el.child(this.telegramLine("Update h0x-core to set up Telegram here.", t.blocked))
        .when(saved, (e) => e.child(this.telegramTyped(t))))
      .when(!this.oldCore && editing, (el) => el.child(this.telegramToken(t, saved && !refused)))
      .when(saved && !editing, (el) => el.child(h_flex().w_full().py(10).gap(10).items_center().border_b(1).border_color(t.border)
        .child(div().flex_1().text_size(13.5).text_color(t.foreground).child("Bot token ✓ saved"))
        .child(this.button(t, "st-r-token-change", "Change", (_e, cx) => {
          this.changingToken = true;
          this.oldCore = false;
          this.tgCode = null;
          this.pairingAnother = false;
          this.codeError = null;
          cx.spawn(async (cx) => { await this.loadRemote(); cx.notify(); }); // the BotFather QR
          cx.notify();
        }))
        .when(!this.oldCore && paired > 0 && !this.pairingAnother, (e) => e.child(!account().current ? this.disabledButton(t, "st-r-pair", "Pair another")
          : this.button(t, "st-r-pair", "Pair another", (_e, cx) => this.showCode(cx))))))
      .when(!this.oldCore && saved && !editing && (paired === 0 || this.pairingAnother), (el) => el.child(this.telegramPair(t, paired)))
      .when(saved, (el) => el.child(this.row(t, "Bot", starting ? "Starting the bot…" : on ? "Running" : "Stopped", on || this.botStart
        ? this.remoteButton(t, "st-r-bot-stop", "Stop bot", () => this.stopBot())
        : this.remoteButton(t, "st-r-bot-start", "Start bot", () => this.startBot()))))
      .when(on && Boolean(this.botOld) && !this.botStart, (el) => el.child(this.oldLine(t, "st-r-bot-old", "New version ready. Restart to use it.",
        this.remoteButton(t, "st-r-bot-old-restart", "Restart", () => this.startBot()))))
      .when(Boolean(shared(BOT_ON)), (el) => el.child(this.startsAgain(t, BOT_ON, "st-r-bot-forget", !on && !this.botStart)))
      .when(!on && !this.botStart && Boolean(shared(BOT_FAILED)), (el) => el.child(this.telegramLine(`Phone access could not start again: ${shared(BOT_FAILED)}`, t.blocked)))
      .child(h_flex().pt(8).pb(14).child(this.button(t, "st-r-help", this.showHelp ? "Hide how to use" : "How to use", (_e, cx) => { this.showHelp = !this.showHelp; cx.notify(); })))
      .when(this.showHelp, (el) => el.child(v_flex().w_full().py(8).gap(4)
        .children(commands.map(([name, what]) => h_flex().gap(10)
          .child(div().w(90).flex_none().text_size(12.5).font_semibold().text_color(t.foreground).child(name))
          .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.muted).child(what))))));
  }

  remoteWeb(t) {
    const on = this.termRunning("h0x-bridge-web");
    const choice = (value, label, prefix = "st-r-reach-") => h_flex().id(`${prefix}${value}`).gap(8).py(4).items_center().cursor_pointer()
      .on_click((_e, cx) => { this.reach = value; cx.notify(); })
      .child(div().text_color(this.reach === value ? t.accent : t.muted).child(this.reach === value ? "◉" : "○"))
      .child(div().text_size(13.5).text_color(t.foreground).child(label));
    const machines = (this.machineList ?? []).map((m) => this.button(t, `st-r-via-${m.name}`, `${this.via === m.name ? "◉ " : "○ "}${m.name}`, (_e, cx) => { this.via = m.name; cx.notify(); }));
    const server = this.reach === "vps" && v_flex().pb(8).gap(6)
      .child(h_flex().gap(6).flex_wrap().children(machines))
      .when(machines.length === 0, (e) => e.child(div().text_size(12.5).text_color(t.dim).child("Add a machine first (Machines page)."))
      )
      .child(Input.new(this.publicHost).w_full().h(32).px(10).rounded(7).border_1().border_color(t.input).bg(t.background).text_size(13).text_color(t.foreground));
    if (this.pairView) return this.pairPanel(t, choice, server);
    const other = on ? this.waySwitch(t) : null;
    const ended = on || this.webStart ? null : this.endedLine(t);
    const old = this.webOldLine(t);
    const locked = Boolean(this.remote?.locked && this.webLink?.pair);
    const used = !locked && Date.now() >= this.webEndsAt;
    return v_flex().w_full()
      .child(this.heading(t, "Phone / web panel"))
      .child(h_flex().pb(4).child(!account().current ? this.disabledButton(t, "st-r-pair-phone", "Pair phone") : this.button(t, "st-r-pair-phone", "Pair phone", (_e, cx) => this.openPair(cx), undefined, "primary")))
      .child(v_flex().w_full().py(8).gap(2)
        .child(choice("lan", "Same Wi-Fi"))
        .child(choice("tailscale", "Through Tailscale"))
        .child(choice("tunnel", "From anywhere (Cloudflare)"))
        .child(choice("vps", "Through my server")))
      .when(this.reach === "tailscale", (el) => el.child(div().pb(8).text_size(12.5).text_color(t.dim).child("Your phone needs Tailscale on the same account.")))
      .when(this.reach === "tunnel", (el) => el.child(this.tunnelLines(t)))
      .when(this.reach === "vps", (el) => el.child(server))
      .child(this.row(t, "Phone / web panel", !on ? (this.webStart ? "Starting…" : "Stopped") : this.webFault ? "Not connected" : "Running", on || this.webStart
        ? this.remoteButton(t, "st-r-web-stop", "Stop", () => this.stopWeb())
        : !account().current ? this.disabledButton(t, "st-r-web-start", "Start")
        : this.button(t, "st-r-web-start", this.remoteBusy.web ? "…" : "Start", (_e, cx) => this.startWeb(cx))))
      .when(Boolean(shared(WEB_ON)), (el) => el.child(this.startsAgain(t, WEB_ON, "st-r-web-forget", !on && !this.webStart)))
      .when(Boolean(ended), (el) => el.child(ended))
      .when(Boolean(old), (el) => el.child(old))
      .when(Boolean(other), (el) => el.child(other))
      .when(on && !this.webLink, (el) => el.child(div().py(10).child(this.qrWait(t))))
      .when(on && locked, (el) => el.child(this.lockedLine(t)))
      .when(on && used && Boolean(this.webLink), (el) => el.child(v_flex().py(10).gap(8)
        .child(div().text_size(12.5).text_color(t.muted).child("This code expired."))
        .child(h_flex().child(this.newCodeButton(t, true)))
        .when(this.pairOld, (e) => e.child(this.pairOldLine(t)))))
      .when(on && !locked && !used && Boolean(this.webLink), (el) => el.child(v_flex().py(10).gap(8)
        .when(Boolean(this.webQr?.rows), (e) => e.child(this.qrGrid(this.webQr)))
        .when(Boolean(this.webQr) && !this.webQr.rows, (e) => e.child(div().text_size(12.5).text_color(t.dim).child("Cannot draw the QR code; use the link below.")))
        .child(div().text_size(12.5).text_color(t.muted).child("Scan with your phone"))
        .when(Boolean(this.webQr?.rows) && this.runningWay() === "lan", (e) => e.child(this.firewallLine(t)))
        .when(typeof this.webLink?.warning === "string" && this.webLink.warning !== "", (e) => e.child(div().id("st-r-warning").text_size(12.5).line_height("18px").text_color(t.ansi3).child(this.webLink.warning)))
        .child(div().id("st-r-link").text_size(12).text_color(t.dim).child(this.webLink?.pair ?? this.webLink?.url ?? ""))));
  }

  // `bridge login set|off`: the core's refusals in plain words.
  async loginRun(args) {
    const r = await core(args);
    let payload = null;
    try { payload = JSON.parse(r.stdout || r.stderr); } catch {}
    if (r.code === 0) return payload;
    const code = typeof payload?.error === "string" ? payload.error : payload?.error?.kind;
    const text = (payload?.message || payload?.error?.message || r.stderr || r.stdout || "It didn't work.").trim();
    const plain = {
      bad_user: "The username can use letters, numbers, dots, dashes and underscores, up to 64 characters.",
      weak_password: "That password is too weak. Use at least 12 characters.",
      no_stdin: "The core could not read a password from the app. Generate one instead.",
    };
    throw new Error(plain[code] ?? (/unrecogni[sz]ed|unknown (sub)?command|invalid subcommand|no such command/i.test(text) ? "Update h0x-core to use browser login." : text));
  }

  loginSet(user, cx) {
    this.remoteAction("st-r-login", async () => {
      const r = await this.loginRun(["bridge", "login", "set", "--user", user, "--generate", "--json"]);
      this.loginAsk = null;
      this.loginShown = r;
      this.loginRevoked(r?.revoked);
    }, cx);
  }

  loginRevoked(n) {
    if (n > 0) notify({ title: `Signed out ${n} browser${n === 1 ? "" : "s"}`, level: "success" });
  }

  remoteLogin(t) {
    const l = this.login;
    const copy = (text) => () => {
      const why = copyText(text);
      notify(why ? { title: "Couldn't copy", body: why, level: "error" } : { title: "Copied", level: "success" });
    };
    const shown = this.loginShown;
    const rows = shown?.qr?.rows;
    const qrOk = this.qrFits(shown?.qr);
    const codes = Array.isArray(shown?.recovery) ? shown.recovery : [];
    const signedIn = Boolean(account().current);
    const ask = (id, label, what) => this.button(t, id, label, (_e, cx) => { this.loginAsk = what; cx.notify(); });
    const no = this.button(t, "st-r-login-ask-no", "Cancel", (_e, cx) => { this.loginAsk = null; cx.notify(); });
    const view = v_flex().w_full().child(this.heading(t, "Browser login"));
    if (l === null) return this.loginOld ? view.child(div().py(10).text_size(12.5).text_color(t.dim).child("Update h0x-core to use browser login.")) : v_flex();
    if (shown) {
      view.child(v_flex().id("st-r-login-shown").w_full().py(10).gap(8)
        .child(div().text_size(12.5).line_height("18px").text_color(t.ansi3).child("Save these now. They will not be shown again."))
        .when(typeof shown.password === "string" && shown.password !== "", (e) => e.child(h_flex().gap(8).items_center()
          .child(div().text_size(12.5).text_color(t.muted).child("Password"))
          .child(div().id("st-r-login-password").flex_1().min_w(0).text_size(14).font_semibold().text_color(t.foreground).child(shown.password))
          .child(div().flex_none().child(this.button(t, "st-r-login-password-copy", "Copy", copy(shown.password))))))
        .child(div().text_size(12.5).text_color(t.muted).child("Scan with your authenticator app"))
        .when(qrOk, (e) => e.child(div().id("st-r-login-qr").child(this.qrGrid({ size: shown.qr.size, rows }))))
        .when(!qrOk, (e) => e.child(div().text_size(12.5).text_color(t.dim).child("Cannot draw the QR code; use the text below.")))
        .child(h_flex().gap(8).items_center()
          .child(div().id("st-r-login-otpauth").flex_1().min_w(0).text_size(12).text_color(t.dim).child(shown.otpauth ?? ""))
          .child(div().flex_none().child(this.button(t, "st-r-login-otpauth-copy", "Copy", copy(shown.otpauth ?? "")))))
        .child(div().text_size(12.5).text_color(t.muted).child("Recovery codes (each works once, instead of the 6-digit code)"))
        .child(v_flex().id("st-r-login-codes").gap(2).children(codes.map((c) => div().text_size(13).text_color(t.foreground).child(c))))
        .child(h_flex().child(this.button(t, "st-r-login-codes-copy", "Copy all", copy(codes.join("\n"))))));
    }
    if (l.enabled) {
      const reset = this.loginAsk === "reset", off = this.loginAsk === "off";
      view.child(this.row(t, ["Browser login is on" + (l.user ? ` for ${l.user}` : ""), Number.isFinite(l.recovery_left) ? `${l.recovery_left} recovery code${l.recovery_left === 1 ? "" : "s"} left` : ""].filter(Boolean).join(" · "), "A browser signs in with the username, password and authenticator code.", h_flex().gap(8)
        .child(!signedIn ? this.disabledButton(t, "st-r-login-reset", "Reset (new password, code and recovery codes)") : ask("st-r-login-reset", "Reset (new password, code and recovery codes)", "reset"))
        .child(!signedIn ? this.disabledButton(t, "st-r-login-off", "Turn off") : ask("st-r-login-off", "Turn off", "off"))));
      if (reset) view.child(h_flex().id("st-r-login-ask").w_full().py(8).gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.muted).child("Reset? The password, the authenticator code and the recovery codes change, and every browser signed in this way is signed out."))
        .child(no)
        .child(this.button(t, "st-r-login-reset-yes", this.remoteBusy["st-r-login"] ? "…" : "Reset", (_e, cx) => this.loginSet(l.user, cx), undefined, "primary")));
      if (off) view.child(h_flex().id("st-r-login-ask").w_full().py(8).gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.muted).child("Turn off browser login? Every browser signed in this way is signed out."))
        .child(no)
        .child(this.button(t, "st-r-login-off-yes", this.remoteBusy["st-r-login"] ? "…" : "Turn off", (_e, cx) => this.remoteAction("st-r-login", async () => {
          const r = await this.loginRun(["bridge", "login", "off", "--json"]);
          this.loginAsk = null;
          this.loginShown = null;
          this.loginRevoked(r?.revoked);
        }, cx))));
      return view;
    }
    return view
      .child(div().py(6).text_size(12.5).line_height("18px").text_color(t.dim).child("Let a browser sign in to the web panel with a username, password and authenticator code. The pairing link still works without it."))
      .child(h_flex().w_full().py(8).gap(6).items_center()
        .child(Input.new(this.loginInput).flex_1().min_w(0).h(32).px(10).rounded(7).border_1().border_color(t.input).bg(t.background).text_size(13).text_color(t.foreground))
        .child(div().flex_none().child(!signedIn ? this.disabledButton(t, "st-r-login-generate", "Generate password and turn on")
          : this.button(t, "st-r-login-generate", this.remoteBusy["st-r-login"] ? "…" : "Generate password and turn on", (_e, cx) => this.loginSet(this.loginInput.value().trim(), cx), undefined, "primary"))));
  }

  remoteActivity(t) {
    const names = Object.fromEntries((this.remote?.identities ?? []).map((i) => [i.id, i.label || i.user_id || i.id]));
    return v_flex().w_full()
      .child(this.heading(t, "Activity"))
      .children(this.remoteLog.map((e) => h_flex().w_full().py(5).gap(12).border_b(1).border_color(t.border)
        .child(div().w(80).flex_none().text_size(12).text_color(t.dim).child(e.time_ms ? new Date(e.time_ms).toLocaleTimeString() : ""))
        .child(div().w(110).flex_none().text_size(12.5).text_color(t.muted).child(names[e.identity] ?? e.identity ?? ""))
        .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.foreground).child([e.command, e.what, e.result].filter(Boolean).join(" · ")))))
      .when(this.remoteLog.length === 0, (el) => el.child(div().py(10).text_size(12.5).text_color(t.dim).child("Nothing yet.")));
  }

  remotePage(t) {
    return v_flex().w_full()
      .child(div().pb(8).text_size(12.5).line_height("18px").text_color(t.dim).child("Control your terminals from your phone, through Telegram or a web panel."))
      .when(this.remote !== null && !account().current, (el) => el.child(h_flex().id("st-r-signin-note").w_full().py(10).gap(12).items_center()
        .child(div().flex_1().text_size(12.5).text_color(t.muted).child("Sign in to pair a phone or Telegram."))
        .child(this.button(t, "st-r-signin", "Sign in", (_e, cx) => this.openSection("profile", cx)))))
      .when(Boolean(this.remoteError), (el) => el.child(div().py(10).text_size(12.5).text_color(t.blocked).child(this.remoteError)))
      .when(Boolean(this.remoteProblem), (el) => el.child(div().py(10).text_size(12.5).text_color(t.blocked).child(this.remoteProblem)))
      .when(Boolean(this.remoteNotice), (el) => el.child(div().py(10).text_size(12.5).text_color(t.ansi2).child(this.remoteNotice)))
      .when(this.remote === null && !this.remoteError, (el) => el.child(div().py(14).text_size(12.5).text_color(t.dim).child("Reading remote control…")))
      .when(this.remote !== null, (el) => el
        .child(this.remoteStatus(t))
        .child(this.remoteTelegram(t))
        .child(this.remoteWeb(t))
        .child(this.remoteLogin(t))
        .child(this.remoteActivity(t)));
  }

  // Alerts ---------------------------------------------------------------

  alerts(t) {
    const sounds = this.person.sounds ?? {};
    const on = sounds.enabled !== false;
    const desktop = (this.person.notifications ?? {}).desktop !== false;
    const file = (f) => (f ? f.split(/[\\/]/).pop() : "Hyper-0x's sound");
    return v_flex()
      .w_full()
      .child(this.heading(t, "Sounds"))
      .child(
        this.row(
          t,
          "Play sounds",
          "When an agent needs you, and when one finishes while you're not looking. A note shows in the corner either way.",
          this.toggle(t, "st-sounds", on, (_e, cx) => this.change((p) => (p.sounds = { ...(p.sounds ?? {}), enabled: !on }), cx)),
        ),
      )
      .child(
        this.row(
          t,
          "Desktop notifications",
          "Show a system notification when an agent finishes or needs you and Hyper-0x ADE isn't in front.",
          this.toggle(t, "st-desktop-notice", desktop, (_e, cx) => this.change((p) => (p.notifications = { ...(p.notifications ?? {}), desktop: !desktop }), cx)),
        ),
      )
      .child(this.row(t, "An agent needs you", file(sounds.blocked), this.button(t, "st-play-blocked", "Play", () => playSound("blocked"))))
      .child(this.row(t, "An agent finished", file(sounds.done), this.button(t, "st-play-done", "Play", () => playSound("done"))))
      .child(div().pt(12).text_size(12.5).line_height("18px").text_color(t.dim).child("Want your own sounds? Ask your agent to set sounds.done and sounds.blocked in settings.json to an MP3."));
  }

  // 0x Modes -------------------------------------------------------------

  // What the Token Saver has saved, from `h0x-core gate stats --json`; null when the core is too old or answers
  // anything else. Fetched when the page opens, every 5 s while it is shown and on Refresh, never while rendering;
  // one request at a time.
  refreshSaved(cx) {
    if (this.savedLoading) return;
    this.savedLoading = true;
    cx.spawn(async (cx) => {
      try {
        this.saved = await fetchSaved();
      } finally {
        this.savedLoading = false;
      }
      cx.notify();
    });
    cx.notify();
  }

  savedText() {
    const s = this.saved;
    if (!s) return "\u2014";
    return savedText(s.tokens_saved);
  }

  modes(t) {
    const on = this.person.token_saver !== false;
    const routing = this.person.smart_routing === true;
    const soon = (title) => this.row(t, title, null, div().text_size(12.5).text_color(t.dim).child("Coming soon"));
    return v_flex()
      .w_full()
      .child(this.heading(t, "0x Modes"))
      .child(div().pb(6).text_size(12.5).line_height("18px").text_color(t.dim).child("Optional power-ups for your agents. Turn each one on or off here."))
      .child(
        this.row(
          t,
          "Token Saver",
          "Helps your agents use fewer tokens.",
          this.toggle(t, "st-token-saver", on, (_e, cx) => this.change((p) => { if (on) p.token_saver = false; else delete p.token_saver; }, cx)),
        ),
      )
      .child(
        this.row(
          t,
          "Smart routing",
          "Picks the right tools and model for tasks you start with a prompt (logs and data questions run on a cheaper model)." + (on ? "" : " Turn on Token Saver to use this."),
          on
            ? this.toggle(t, "st-smart-routing", routing, (_e, cx) => this.change((p) => { if (routing) delete p.smart_routing; else p.smart_routing = true; }, cx))
            : div().w(36).h(20).rounded(10).p(2).bg(t.hover).child(div().w(16).h(16).rounded(8).bg(t.muted)),
        ),
      )
      .child(h_flex().pt(8).pb(4).gap(10).items_center().text_size(12.5).text_color(t.muted)
        .child(div().child(`Tokens saved: ${this.savedText()}`))
        .child(this.button(t, "st-modes-refresh", this.savedLoading ? "Refreshing…" : "Refresh", (_e, cx) => this.refreshSaved(cx))))
      .when(on && this.saved !== null && typeof this.saved === "object" && !(Number(this.saved.tokens_saved) > 0), (el) =>
        el.child(div().id("st-modes-zero-hint").pb(4).text_size(12.5).line_height("18px").text_color(t.dim)
          .child("Counts Claude Code started in a Hyper-0x ADE tab, when a Bash, Read or Grep output is big enough to shrink.")))
      .child(voiceModes(this, t))
      .child(memoryModes(this, t))
      .child(soon("ZK Proofs"))
      .child(soon("Observability"));
  }

  // Mods -----------------------------------------------------------------

  // Mods that did not ship with HyperOx, as answered when they asked (ADR-048).
  mods(t) {
    const list = Object.entries(this.person.mods ?? {}).sort(([a], [b]) => a.localeCompare(b));
    return v_flex()
      .w_full()
      .child(this.heading(t, "Mods you were asked about"))
      .child(div().pb(6).text_size(12.5).line_height("18px").text_color(t.dim).child("Mods that did not ship with Hyper-0x ADE run only once you allow them. They can run programs, read and write files in your home folder and your spaces, and talk to agents. A mod whose code changes asks again."))
      .children(
        list.length === 0
          ? [div().py(12).text_size(13).text_color(t.muted).child("No mod has asked yet.")]
          : list.map(([id, choice]) =>
              this.row(
                t,
                id,
                choice?.allow ? "Allowed" : "Not allowed",
                this.button(t, `st-mod-${id}`, choice?.allow ? "Don't allow" : "Allow", (_e, cx) =>
                  this.change((p) => {
                    p.mods = { ...(p.mods ?? {}), [id]: { ...(p.mods?.[id] ?? {}), allow: !choice?.allow } };
                  }, cx),
                ),
              ),
            ),
      );
  }

  // Updates --------------------------------------------------------------

  updates(t) {
    const u = updates();
    const at = (secs) => {
      const d = new Date(secs * 1000);
      return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
    };
    const checked = u.checked ? ` Checked at ${at(u.checked)}.` : "";
    const result = u.checking ? "Checking\u2026" : u.checked
      ? `Up to date.${checked}`
      : u.tried
        ? "No successful check. Check your connection and try again."
        : "Not checked yet.";
    // Pressed: "Checking\u2026" while it looks, then "Up to date" for a moment
    // (a find changes the row instead). One per row: an element shows once.
    const asked = this.asked && Date.now() - this.asked < 3000;
    const check = (id) =>
      !u.checks
        ? null
        : u.checking && this.asked
          ? div().px(12).py(5).text_size(13).text_color(t.dim).child("Checking\u2026")
          : asked && u.checked && !u.checking
            ? div().px(12).py(5).text_size(13).text_color(t.ansi2).child("\u2713 Up to date")
            : this.button(t, id, "Check now", (_e, cx) => {
                this.asked = Date.now();
                this.follow(cx);
                run("app.check_updates");
                cx.notify();
              });
    const primary = (id, label, f) =>
      div().id(id).px(12).py(5).rounded(7).cursor_pointer().bg(t.accent).text_color(t.accent_foreground).text_size(13).font_semibold().hover((s) => s.opacity(0.9)).on_click(f).child(label);
    const app = !u.app.updates
      ? ["A build from source: it updates with git, not here.", null]
      : u.app.ready
        ? [`${u.app.ready} is ready. Restart to switch now; it also switches when you quit.`, primary("st-app-update", "Restart to update", () => run("app.update"))]
        : [u.app.error ? u.app.error_kind === "paused" ? u.app.error : `${u.app.error_kind === "check" ? "Couldn't check for updates" : "Update couldn't download"}: ${u.app.error}` : result, check("st-check-app")];
    const c = u.core;
    const coreRow = c.managed
      ? [`Managed by ${c.managed}: update it there.${c.ready ? ` ${c.ready} is available.` : ""}`, u.checks ? check("st-check-core") : null]
      : c.updating
        ? ["Updating\u2026 your terminals keep running.", null]
        : c.error
          ? [`The update failed: ${c.error}`, primary("st-core-retry", "Try again", () => run("app.update_core"))]
          : c.ready
            ? [`${c.ready} is ready. Your terminals keep running through it.`, primary("st-core-update", "Update h0x-core", () => run("app.update_core"))]
            : u.checks
              ? [result, check("st-check-core")]
              : ["Not checked: a build from source looks for no updates.", null];
    const autoOn = this.person.check_updates !== false;
    return v_flex()
      .w_full()
      .child(this.heading(t, "Checking"))
      .child(
        this.row(
          t,
          "Check for updates automatically",
          "Look for Hyper-0x ADE and h0x-core updates every hour. Off: they are looked for only when you press Check now.",
          this.toggle(t, "st-check-updates", autoOn, (_e, cx) => this.change((p) => { p.check_updates = !autoOn; }, cx)),
        ),
      )
      .child(div().h(18))
      .child(this.heading(t, "Hyper-0x"))
      .child(this.row(t, `Hyper-0x ${u.app.version}`, app[0], h_flex().gap(8).flex_none()
        .child(this.button(t, "st-whats-new", "What's new", () => { closeOverlay(props()?.overlay); run("app.whats_new"); }))
        .when(Boolean(app[1]), (el) => el.child(app[1]))))
      .child(div().h(18))
      .child(this.heading(t, "h0x-core"))
      .child(this.row(t, `h0x-core ${c.version ?? ""}`, coreRow[0], coreRow[1] ?? div()))
      .child(div().pt(12).text_size(12.5).line_height("18px").text_color(t.dim).child("Hyper-0x looks for both every hour (unless automatic checks are off) and tells you in the corner. h0x-core runs your terminals, so they keep running through its updates."));
  }

  // Runs one account change: the menus close, the controls wait, and a refusal is shown. `flag` is the state it
  // sets while it runs: "acctBusy" (switch, sign out, remove) or "signingIn" (the browser sign-in).
  accountDo(work, cx, flag = "acctBusy") {
    this.acctMenu = null;
    this.acctConfirm = null;
    this[flag] = true;
    this.acctRuns = this.acctRuns ?? {};
    const mine = (this.acctRuns[flag] = (this.acctRuns[flag] ?? 0) + 1);
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const why = await work();
        // A sign-in that a newer one replaced ends "cancelled": only the newest says so, and only it frees the controls.
        if (mine !== this.acctRuns[flag]) return;
        if (why === "cancelled") notify({ title: "Sign-in cancelled", level: "info" });
        else if (why) notify({ title: "Account", body: why, level: "error" });
      } catch (e) {
        if (mine === this.acctRuns[flag]) notify({ title: "Account", body: e.message ?? String(e), level: "error" });
      }
      if (mine === this.acctRuns[flag]) this[flag] = false;
      cx.notify();
    });
  }

  signIn(cx) {
    this.linkCopied = false;
    this.accountDo(() => accountSignIn(), cx, "signingIn");
  }

  // Esc on the Profile page: the account menu, then the remove question, then a waiting sign-in. False: none was open.
  escapeAccount() {
    if (this.acctMenu) this.acctMenu = null;
    else if (this.acctConfirm) this.acctConfirm = null;
    else if (this.signingIn) accountCancelSignIn();
    else return false;
    return true;
  }

  // An outlined circle with the initial in mono.
  avatar(t, a, size, id) {
    return div().when(Boolean(id), (e) => e.id(id)).w(size).h(size).rounded_full().flex_none().flex().items_center().justify_center()
      .bg(t.raised).border_1().border_color(t.input).font_family(DEFAULT_FONT).text_size(Math.round(size * 0.42)).font_semibold().text_color(t.accent)
      .child((Array.from(accountName(a))[0] ?? "A").toUpperCase());
  }

  // A sentence-case heading inside a page (heading() is the tracked-caps one).
  subheading(t, text) {
    return div().pt(20).pb(6).text_size(13).line_height("18px").font_semibold().text_color(t.foreground).child(text);
  }

  // A Profile row: an icon, the title and what it is for, and the control on the right.
  profileRow(t, id, title, about, control, icon) {
    return h_flex().id(id).w_full().gap(12).py(11).items_center().border_b(1).border_color(t.border)
      .child(div().flex_none().self_start().mt(2).child(svg(I(icon)).size(16).text_color(t.muted)))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .child(div().text_size(13.5).line_height("20px").text_color(t.foreground).child(title))
        .child(div().text_size(12.5).line_height("18px").text_color(t.muted).child(about)))
      .child(div().flex_none().child(control));
  }

  // A state, not a switch: [included] says what is, [off] and [needs sign-in] what is not.
  stateTag(t, on, label) {
    return this.tag(t, label, on ? t.foreground : t.muted, false);
  }

  // "Switch account" with its chevron; it opens or closes the menu.
  switchButton(t) {
    return this.button(t, "st-acct-switch", "Switch account",
      (_e, cx) => { if (this.signingIn || this.acctBusy) return; this.acctMenu = this.acctMenu ? null : "switch"; this.acctConfirm = null; cx.notify(); },
      "chevrons-up-down");
  }

  // What to do while the browser sign-in is open, Cancel, and the link for a page that did not open.
  waitingLine(t) {
    return v_flex().gap(8)
      .child(h_flex().gap(12).items_center()
        .child(h_flex().gap(8).items_center()
          .child(svg(I("refresh-cw")).size(16).text_color(t.accent))
          .child(div().text_size(13).font_medium().text_color(t.foreground).child("Finish signing in using your browser")))
        .child(this.button(t, "st-prof-cancel", "Cancel", (_e, cx) => { accountCancelSignIn(); cx.notify(); })))
      .child(div().text_size(12.5).line_height("18px").text_color(t.muted).child("If the page did not open, use this link."))
      .child(h_flex().gap(8).items_center()
        .child(this.button(t, "st-prof-copy-link", this.linkCopied ? "Copied" : "Copy link", (_e, cx) => { if (accountSignInLink(false)) this.linkCopied = true; cx.notify(); }))
        .child(this.button(t, "st-prof-open-again", "Open again", () => { accountSignInLink(true); })));
  }

  // The Switch menu, open under the page header.
  accountMenu(t, acct) {
    const cur = acct.current;
    const row = (id, onClick, ...kids) => h_flex().id(id).h(40).px(10).gap(8).items_center().rounded(7).cursor_pointer().hover((s) => s.bg(t.hover)).on_click(onClick).children(kids);
    return h_flex().w_full().pt(10).justify_end().child(v_flex().id("st-acct-menu").w(280).p(5).rounded(9).border_1().border_color(t.border).bg(t.popover).text_size(13)
      .children(acct.accounts.map((a) => row(`st-acct-pick-${a.uid}`, (_e, cx) => { if (!cur || a.uid !== cur.uid) this.accountDo(() => accountSwitch(a.uid), cx); },
        cur && a.uid === cur.uid ? div().id(`st-acct-current-${a.uid}`).w(14).flex_none().child(svg(I("check")).size(14).text_color(t.accent)) : div().w(14).flex_none(),
        this.avatar(t, a, 24),
        v_flex().flex_1().min_w(0)
          .child(div().truncate().font_medium().text_color(t.foreground).child(accountName(a)))
          .child(div().text_size(12).text_color(t.muted).child(PROVIDERS[a.provider] ?? a.provider)))))
      .child(div().h(1).mx(4).my(4).bg(t.border))
      .child(row("st-acct-add", (_e, cx) => this.signIn(cx),
        div().w(14).flex_none().child(svg(I("plus")).size(14).text_color(t.muted)),
        div().text_color(t.foreground).child("Add account"))));
  }

  // Token saving is on unless its setting is explicitly false, signed in or not.
  tokenRow(t) {
    const on = this.person.token_saver !== false;
    return this.profileRow(t, "st-prof-tokens", "Token saving", "For helping your agents spend fewer tokens on each task.", this.stateTag(t, on, on ? "on" : "off"), "gauge");
  }

  // Settings > Profile: who is signed in (or that nobody is), this computer's agent activity, and what signing in turns on.
  profile(t) {
    const acct = account();
    const cur = acct.current;
    const busy = div().text_size(12.5).text_color(t.muted).child("Waiting…");
    const pairing = (control) => this.profileRow(t, "st-prof-pairing", "Phone and Telegram pairing", "For following and answering your agents from your phone or Telegram.", control, "send");
    const menu = (el) => el.when(this.acctMenu === "switch" && !this.signingIn && !this.acctBusy, (e) => e.child(this.accountMenu(t, acct)));
    if (!cur) {
      return menu(v_flex().w_full()
        .child(h_flex().w_full().gap(14).items_start().pb(18).border_b(1).border_color(t.border)
          .child(div().w(44).h(44).flex_none().rounded_full().flex().items_center().justify_center().bg(t.raised).border_1().border_color(t.input)
            .child(svg(I("user-round")).size(20).text_color(t.muted)))
          .child(v_flex().flex_1().min_w(0).gap(2)
            .child(div().id("st-prof-title").text_size(18).line_height("24px").font_semibold().text_color(t.foreground).child("You're using Hyper-0x ADE without an account"))
            .child(div().text_size(12.5).line_height("18px").text_color(t.muted).child("Your spaces, terminals and agents work as usual. Sign in to turn on the features below."))
            .child(h_flex().gap(8).pt(12).items_center().flex_wrap()
              .children(this.signingIn
                ? [this.waitingLine(t)]
                : [
                  this.button(t, "st-prof-signin", "Sign in with your browser", (_e, cx) => this.signIn(cx), null, "primary"),
                  div().text_size(12.5).line_height("18px").text_color(t.muted).child("Opens pavii.tech. Use Google, GitHub or email."),
                ]))
            // Accounts are saved but none is current: they can still be switched to.
            .when(acct.accounts.length > 0 && !this.signingIn, (el) => el.child(h_flex().pt(6).child(this.acctBusy ? busy : this.switchButton(t)))))))
        .child(div().id("st-prof-activity").w_full().child(this.graph))
        .child(this.tokenRow(t))
        .child(profileSecurity(this, t))
        .child(this.subheading(t, "Turned on when you sign in"))
        .children(FEATURES.map(([id, title, about, icon]) => this.profileRow(t, id, title, about, this.stateTag(t, false, "coming soon"), icon)))
        .child(pairing(this.stateTag(t, false, "needs sign-in")));
    }
    return menu(v_flex().w_full()
      .child(h_flex().w_full().gap(14).items_start().pb(18).border_b(1).border_color(t.border)
        .child(this.avatar(t, cur, 44, "st-acct-avatar"))
        .child(v_flex().flex_1().min_w(0)
          .child(div().id("st-acct-name").truncate().text_size(18).line_height("24px").font_semibold().text_color(t.foreground).child(accountName(cur)))
          .when(Boolean(cur.email), (el) => el.child(div().id("st-acct-email").truncate().mt(2).font_family(DEFAULT_FONT).text_size(12).line_height("18px").text_color(t.muted).child(cur.email)))
          .child(div().id("st-acct-provider").text_size(12.5).line_height("18px").text_color(t.dim).child(`Signed in with ${PROVIDERS[cur.provider] ?? cur.provider}`)))
        .child(this.acctBusy ? busy : h_flex().gap(8).flex_none()
          .child(this.switchButton(t))
          .child(this.button(t, "st-acct-signout", "Sign out", (_e, cx) => this.accountDo(() => accountSignOut(cur.uid), cx), "log-out", "first"))))
      .when(this.signingIn, (el) => el.child(h_flex().w_full().pt(12).child(this.waitingLine(t)))))
      .child(div().id("st-prof-activity").w_full().child(this.graph))
      .child(this.tokenRow(t))
      .child(profileSecurity(this, t))
      .child(this.subheading(t, "Included with your account"))
      .children(FEATURES.map(([id, title, about, icon]) => this.profileRow(t, id, title, about, this.stateTag(t, false, "coming soon"), icon)))
      .child(pairing(this.button(t, "st-prof-remote", "Set up in Remote", (_e, cx) => this.openSection("remote", cx), "arrow-right")))
      .child(this.subheading(t, "This computer"))
      .child(this.acctConfirm === cur.uid
        ? v_flex().id("st-acct-confirm").w_full().mt(12).gap(10).p(12).rounded(6).border_1().border_color(t.blocked).bg(t.popover)
          .child(div().text_size(13).line_height("19px").text_color(t.foreground).child(`Remove ${accountName(cur)} from this computer? Your local profile data for this account is deleted; your online account stays.`))
          .child(h_flex().gap(8).justify_end()
            .child(this.button(t, "st-acct-remove-no", "Cancel", (_e, cx) => { this.acctConfirm = null; cx.notify(); }))
            .child(h_flex().id("st-acct-remove-yes").h(28).px(10).items_center().rounded(6).border_1().border_color(t.blocked).bg(t.blocked).cursor_pointer()
              .text_size(12.5).font_medium().text_color(t.accent_foreground).on_click((_e, cx) => this.accountDo(() => accountRemove(cur.uid), cx)).child("Remove")))
        : this.profileRow(t, "st-acct-remove-row", "Remove from this computer", "Deletes this account's local profile data. Your online account stays.",
          this.button(t, "st-acct-remove", "Remove…", (_e, cx) => { this.acctConfirm = cur.uid; this.acctMenu = null; cx.notify(); }, null, "danger"), "trash-2"));
  }

  info(t) {
    const u = updates();
    const open = (url) => () => {
      const why = openLink(url);
      if (why) notify({ title: "Can't open the link", body: why, level: "error" });
    };
    const link = (id, url, label) => h_flex().id(id).gap(3).items_center().cursor_pointer().text_size(12.5).text_color(t.accent).on_click(open(url))
      .child(label)
      .child(svg(I("arrow-up-right")).size(13).text_color(t.accent));
    // One cell of the ruled grid: a rule under every row, and one between the two columns.
    const cell = (title, right, last, ...kids) => v_flex().flex_1().min_w(0).py(16)
      .when(!right, (el) => el.pr(20).border_r(1).border_color(t.border))
      .when(right, (el) => el.pl(20))
      .when(!last, (el) => el.border_b(1).border_color(t.border))
      .child(div().mb(8).text_size(12.5).font_semibold().text_color(t.muted).child(title))
      .children(kids);
    const partner = (name, who, id, url, site, second) => h_flex().w_full().gap(12).items_center()
      .when(second, (el) => el.pt(10).border_t(1).border_color(t.border))
      .child(v_flex().flex_1().min_w(0).gap(1)
        .child(div().text_size(11.5).text_color(t.muted).child(name))
        .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child(who)))
      .child(div().flex_none().child(link(id, url, site)));
    return v_flex()
      .w_full()
      .child(h_flex().w_full().gap(14).pb(18).items_center().border_b(1).border_color(t.border)
        .child(div().w(40).h(40).rounded(9).border_1().border_color(t.border).bg(t.raised).flex_none().flex().items_center().justify_center().child(svg("mods/workspace-chrome/hyperox-mark.svg").size(26).text_color(t.foreground)))
        .child(v_flex().flex_1().min_w(0).gap(2)
          .child(h_flex().gap(8).items_center()
            .child(div().text_size(20).line_height("26px").font_semibold().text_color(t.foreground).child("Hyper-0x ADE"))
            .child(div().id("st-info-version").font_family(DEFAULT_FONT).text_size(12).text_color(t.dim).child(`v${u.app.version}`)))
          .child(div().text_size(12.5).text_color(t.muted).child("Agentic development environment"))))
      .child(h_flex().w_full().items_stretch()
        .child(cell("About", false, false,
          div().text_size(13.5).line_height("20px").text_color(t.foreground).child("The desktop workspace for AI coding agents."),
          div().mt(6).text_size(12.5).line_height("19px").text_color(t.muted).child("A secure space to build with AI coding agents. Agent replies, terminal output and files are not collected. Usage data, including the text of prompts you type, is sent unless you turn sharing off. Failure reports are always sent."),
          div().mt(8).child(link("st-info-learn", "https://pavii.tech", "Learn more"))))
        .child(cell("Resources", true, false,
          v_flex().w_full()
            .child(this.button(t, "st-info-install", "Installation guide", open("https://www.pavii.tech/products/dev-tools/docs/"), "download", "row", true))
            .child(div().h(1).bg(t.border))
            .child(this.button(t, "st-info-docs", "Documentation", open("https://www.pavii.tech/products/dev-tools/docs/"), "book-open", "row", true))
            .child(div().h(1).bg(t.border))
            .child(this.button(t, "st-info-feedback", "Report a bug", () => { closeOverlay(props()?.overlay); run("app.feedback"); }, "message-square", "row")))))
      .child(h_flex().w_full().items_stretch()
        .child(cell("Partners", false, true,
          partner("Built by", "Team Pavii", "st-info-pavii", "https://pavii.tech", "pavii.tech", false),
          partner("Security & blockchain partner", "Buckleson", "st-info-buckleson", "https://buckleson.com", "buckleson.com", true)))
        .child(cell("Privacy", true, true, this.analytics(t, open))))
      .child(h_flex().w_full().gap(12).pt(14).justify_between().text_size(11).text_color(t.muted)
        .child(div().child("Currently closed source (open source soon)"))
        .child(h_flex().gap(6).font_family(DEFAULT_FONT)
          .child(div().child(`v${u.app.version} \u00b7 core ${u.core.version || "unknown"} \u00b7`))
          .child(div().child("open-source notices"))));
  }

  // "Share usage analytics": the switch (settings.json share_analytics), and an "i" that opens what is sent.
  analytics(t, open) {
    const on = this.person.share_analytics !== false;
    const para = (text) => div().w_full().text_size(12.5).line_height("18px").text_color(t.muted).child(text);
    return v_flex()
      .w_full()
      .gap(8)
      .child(h_flex().w_full().gap(10).items_center()
        .child(div().flex_1().text_size(13.5).font_medium().text_color(t.foreground).child("Share usage analytics"))
        .child(div().id("st-analytics-info").w(18).h(18).rounded(9).flex().items_center().justify_center().border_1().border_color(t.border)
          .cursor_pointer().hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => { this.analyticsAbout = !this.analyticsAbout; cx.notify(); })
          .child(svg(I("info")).size(12).text_color(this.analyticsAbout ? t.accent : t.dim)))
        .child(this.toggle(t, "st-analytics", on, (_e, cx) => this.change((p) => { if (on) p.share_analytics = false; else delete p.share_analytics; }, cx), true)))
      .child(para("Usage, agent and prompt data with secrets removed. Failure reports are always sent. Tap i for details."))
      .when(Boolean(this.analyticsAbout), (el) => el.child(v_flex().w_full().gap(8).p(12).rounded(6).border_1().border_color(t.border).bg(t.background)
        .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child("How Hyper-0x handles your data (beta)"))
        .child(para("During the beta, Hyper-0x sends app and device info, the features and agents you use, model and tool names, token counts and estimated cost, and the prompts you type to agents with secrets removed (long text is cut short). Never agent replies, terminal output or file contents. Failure reports are sent too. You are identified by a random install ID or your account ID, not your name or email."))
        .child(para("When you're signed in, your usage is linked to your Hyper-0x account ID (not your email)."))
        .child(para("After the beta we plan to move data collection to zero-knowledge proofs."))
        .child(para("You can turn this off any time with the switch above, or by email (see the Privacy Policy). Failure reports stay on so we can fix crashes and update problems."))
        .child(h_flex().child(this.button(t, "st-analytics-more", "Privacy Policy", open("https://pavii.tech/hyperox/privacy"))))));
  }

  // ----------------------------------------------------------------------

  render(cx) {
    const t = theme();
    const u = updates();
    const waiting = Boolean(u.app.ready || (u.core.ready && !u.core.managed));
    const nav = v_flex()
      .flex_none()
      .w(190)
      .p(10)
      .gap(2)
      .border_r(1)
      .border_color(t.border)
      .child(h_flex().px(10).pt(6).pb(12).items_center().child(div().flex_1().text_size(15).font_semibold().text_color(t.foreground).child("Settings")).child(this.kbd(t, "Esc")))
      .children(
        SECTIONS.map((s) => {
          const on = s.id === this.section;
          return h_flex()
            .id(`st-s-${s.id}`)
            .gap(10)
            .h(32)
            .px(10)
            .items_center()
            .rounded(6)
            .cursor_pointer()
            .bg(on ? t.selected : "#00000000")
            .hover((st) => st.bg(on ? t.selected : t.hover))
            .on_click((_e, cx) => this.openSection(s.id, cx))
            .child(svg(I(s.icon)).size(16).text_color(on ? t.accent : t.dim))
            .child(div().flex_1().text_size(13).text_color(on ? t.foreground : t.muted).child(s.title))
            .when(s.id === "updates" && waiting, (el) => el.child(div().w(7).h(7).rounded(4).bg(t.accent)));
        }),
      );
    return h_flex()
      .id("settings")
      .track_focus(this.handle)
      .when(Boolean(this.picking), (el) => el.on_action("overlay.close", (_e, cx) => {
        this.picking = null;
        this.handle.focus();
        cx.stop_propagation();
        cx.notify();
      }))
      .w_full()
      .h(620)
      .min_h(0)
      .items_start()
      .on_key_down((e, cx) => {
        const k = e.key;
        if (this.machineEdit) {
          if (k === "escape") this.machineEdit = null;
          else return;
          this.handle.focus();
          cx.stop_propagation();
          cx.notify();
          return;
        }
        if (k === "escape") {
          if (this.picking) this.picking = null;
          else if (!this.escapeAccount()) return this.close();
          this.handle.focus();
        } else return;
        cx.stop_propagation();
        cx.notify();
      })
      .child(nav.h_full().child(div().flex_1()).child(this.button(t, "st-feedback", "Report a bug", () => { closeOverlay(props()?.overlay); run("app.feedback"); }, "message-square", "first").w_full().h(30)))
      .child(
        // A bar that always shows: the pages are taller than the dialog and
        // people should see that they scroll.
        div()
          .relative()
          .flex_1()
          .min_w(0)
          .h_full()
          .child(
            div()
              .id("st-body")
              .size_full()
              .overflow_y_scroll()
              // Padding inside, not on the scroll area: there it counts as
              // content and a page that fits still shows a bar.
              .child(
                div()
                  .px(28)
                  .py(22)
                  .when(Boolean(this.error) && this.section !== "voice", (el) => el.child(div().pb(12).text_size(12.5).text_color(t.blocked).child(this.error)))
                  .child(
                    this.section === "profile"
                      ? this.profile(t)
                      : this.section === "look"
                      ? this.look(t, cx)
                      : this.section === "keyboard"
                        ? this.keyboard(t)
                      : this.section === "agents"
                        ? agentsPage(this, t, cx)
                      : this.section === "machines"
                        ? this.machines(t)
                      : this.section === "remote"
                        ? this.remotePage(t)
                      : this.section === "alerts"
                        ? this.alerts(t)
                      : this.section === "voice"
                        ? div().w_full().child(this.voiceView)
                      : this.section === "security"
                        ? securityPage(this, t, cx)
                      : this.section === "modes"
                        ? this.modes(t)
                      : this.section === "mods"
                        ? this.mods(t)
                        : this.section === "info"
                          ? this.info(t)
                          : this.updates(t),
                  ),
              ),
          )
          .child(Scrollbar.vertical("st-body").mode("always").absolute().inset_0()),
      );
  }
}
