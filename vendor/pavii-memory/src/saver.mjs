// Cheap session saving. Per session it remembers how far the transcript was saved and sends ONLY the new turns,
// as their own document, so the cost of a save does not grow with the session's length.
// - batches: saves after `batch` user prompts, or when the last save is older than `idleMin`, or at session end (force)
// - keeps what people said: user text and assistant text; drops tool calls/results, automated notices, other
//   sessions' reports; long pastes are cut
// - masks well-known secret patterns before anything is sent (cannot catch everything)
// - daily token cap: when reached, nothing is sent and a line is logged; the unsaved part waits, it is not lost
// CLI: node src/saver.mjs flush <sessionId> [--force] | recover [selfId]
import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { config } from "./config.mjs";
import { serverUp } from "./start.mjs";

const USER_MAX = 3000, USER_KEEP = 1200, ASSISTANT_MAX = 1500;
const CRASH_AGE_MS = 15 * 60_000; // a session with unsaved turns and no transcript change for this long is closed
const CONTEXT = "Part of a conversation between the user and the coding agent. User turns are the user's words and decisions; "
  + "assistant turns are the agent's. When the agent says something is fixed or works, record it as the agent's claim. "
  + "Prefer the user's decisions, preferences and facts about the project. Text shown as [MASKED] was a secret.";

const STATE = join(config.home, "sessions");
const LOGS = join(config.home, "logs");
const PAUSE = join(config.home, "disabled");
const log = (msg) => { try { mkdirSync(LOGS, { recursive: true }); appendFileSync(join(LOGS, "saver.log"), `${new Date().toISOString()} ${msg}\n`); } catch {} };
const day = () => new Date().toISOString().slice(0, 10);

// ---- secrets -------------------------------------------------------------------------------------------------
const SECRET_PATTERNS = [
  /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----/g, // PEM private keys
  /\bsk-(?:ant|or|proj|live|test)?-?[A-Za-z0-9_-]{16,}/g, // "sk-" style API keys
  /\b(?:ghp|gho|ghu|ghs|ghr|github_pat)_[A-Za-z0-9_]{20,}/g, // GitHub tokens
  /\bxox[abprs]-[A-Za-z0-9-]{10,}/g, // Slack tokens
  /\bAKIA[0-9A-Z]{16}\b/g, // AWS access key id
  /\bAIza[0-9A-Za-z_-]{30,}/g, // Google API key
  /\bya29\.[0-9A-Za-z_-]{20,}/g, // Google OAuth token
  /\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}/g, // JWT
  /\b(?:phc|phx)_[A-Za-z0-9]{20,}/g, // PostHog keys
  /\b[Bb]earer\s+[A-Za-z0-9._~+/=-]{16,}/g, // bearer tokens
  /(\b[A-Za-z0-9_]*(?:password|passwd|pwd|secret|token|api[_-]?key|apikey|private[_-]?key)[A-Za-z0-9_]*["']?\s*[:=]\s*)(?!\[MASKED\])("[^"\n]{4,}"|'[^'\n]{4,}'|[^\s"',;]{4,})/gi, // NAME=value
];
export function mask(text) {
  let t = text;
  // only the NAME=value pattern has a capture group: keep the name, mask the value
  for (const re of SECRET_PATTERNS) t = t.replace(re, (m, a) => (typeof a === "string" ? `${a}[MASKED]` : "[MASKED]"));
  return t;
}

// ---- transcript ----------------------------------------------------------------------------------------------
const AUTOMATED = /^\s*(<system-reminder|<task-notification|<cross-session-message|<agent-message|<command-|<local-command|<bash-|<user-prompt-submit-hook|\[SYSTEM NOTIFICATION|\[Request interrupted|Caveat: The messages below)/;
export const isAutomated = (text) => AUTOMATED.test(text);
function textOf(content) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content.filter((b) => b && b.type === "text").map((b) => b.text || "").join("\n");
}
function clean(role, raw) {
  let t = raw.replace(/<system-reminder[\s\S]*?<\/system-reminder>/g, "").trim();
  if (!t || isAutomated(t)) return "";
  if (role === "user" && t.length > USER_MAX) t = `${t.slice(0, USER_KEEP)}\n[… ${t.length - USER_KEEP} more characters of pasted text left out]`;
  if (role === "assistant" && t.length > ASSISTANT_MAX) t = `${t.slice(0, ASSISTANT_MAX)} […]`;
  return mask(t);
}
export function lineCount(path) {
  try { return readFileSync(path, "utf8").split("\n").filter(Boolean).length; } catch { return 0; }
}
/** Turns worth saving from line `from` on, and how many user prompts they hold. */
export function newTurns(path, from) {
  let lines;
  try { lines = readFileSync(path, "utf8").split("\n").filter(Boolean); } catch { return { turns: [], prompts: 0, end: 0 }; }
  const turns = [];
  let prompts = 0;
  for (const line of lines.slice(from)) {
    let e;
    try { e = JSON.parse(line); } catch { continue; }
    if (!e || typeof e !== "object" || (e.type !== "user" && e.type !== "assistant") || e.isMeta || e.isCompactSummary || e.isSidechain) continue;
    const role = e.message?.role || e.type;
    const t = clean(role, textOf(e.message?.content));
    if (!t) continue;
    if (role === "user") prompts++;
    turns.push({ role, text: t, ts: e.timestamp });
  }
  return { turns, prompts, end: lines.length };
}

// ---- state, lock, budget -------------------------------------------------------------------------------------
const statePath = (id) => join(STATE, `${id}.json`);
export const loadState = (id) => { try { return JSON.parse(readFileSync(statePath(id), "utf8")); } catch { return null; } };
export function saveState(id, s) { mkdirSync(STATE, { recursive: true }); const tmp = `${statePath(id)}.${process.pid}.tmp`; writeFileSync(tmp, JSON.stringify(s)); renameSync(tmp, statePath(id)); }
function lock(id) {
  const p = join(STATE, `${id}.lock`);
  try { mkdirSync(p); return () => rmSync(p, { recursive: true, force: true }); } catch {}
  try { if (Date.now() - statSync(p).mtimeMs > 10 * 60_000) { rmSync(p, { recursive: true, force: true }); mkdirSync(p); return () => rmSync(p, { recursive: true, force: true }); } } catch {}
  return null;
}
const ledgerPath = () => join(LOGS, `spend-${day()}.json`);
export const spentToday = () => { try { return JSON.parse(readFileSync(ledgerPath(), "utf8")); } catch { return { input: 0, output: 0, saves: 0 }; } };
function addSpend(u) { const s = spentToday(); s.input += u.input_tokens || 0; s.output += u.output_tokens || 0; s.saves++; mkdirSync(LOGS, { recursive: true }); writeFileSync(ledgerPath(), JSON.stringify(s)); return s; }

// ---- save ----------------------------------------------------------------------------------------------------
export async function flush(id, force = false) {
  const st = loadState(id);
  if (!st || !existsSync(st.transcript)) return "no-state";
  const unlock = lock(id);
  if (!unlock) return "busy";
  try {
    const cur = loadState(id); // re-read under the lock
    const { turns, prompts, end } = newTurns(cur.transcript, cur.saved);
    // `resume` drops the state. Both checks come after the read: the lines may have been said during a pause.
    const dropped = () => { const now = loadState(id); return !now || now.startedAt !== cur.startedAt; };
    if (existsSync(PAUSE) || dropped()) return "paused";
    if (!turns.length) { cur.saved = end || cur.saved; saveState(id, cur); return "nothing"; }
    const idle = Date.now() - (cur.lastSaveAt || cur.startedAt || 0) > config.idleMin * 60_000;
    if (!force && prompts < config.batch && !idle) return "waiting";
    const s = spentToday();
    if (s.input + s.output >= config.dailyTokens) { log(`daily limit reached (${s.input + s.output} tokens); session ${id} keeps ${turns.length} unsaved turns for later`); return "limit"; }
    const piece = (cur.pieces || 0) + 1;
    const content = turns.map((t) => `${t.role === "user" ? "User" : "Assistant"}${t.ts ? ` [${t.ts}]` : ""}: ${t.text}`).join("\n\n");
    const r = await fetch(`${config.api}/v1/default/banks/${encodeURIComponent(cur.bank || config.bank)}/memories`, {
      method: "POST", headers: { "Content-Type": "application/json" }, signal: AbortSignal.timeout(300_000),
      body: JSON.stringify({ items: [{ content, document_id: `conversation:${id}:${cur.startedAt ?? 0}-${piece}`, context: CONTEXT, timestamp: turns.at(-1).ts }], async: false }),
    });
    if (!r.ok) { log(`save failed for ${id}: HTTP ${r.status}`); return "error"; }
    const u = (await r.json()).usage || {};
    const total = addSpend(u);
    Object.assign(cur, { saved: end, pieces: piece, lastSaveAt: Date.now() });
    if (!dropped()) saveState(id, cur); // a resume during the request: the old line must not come back
    log(`saved ${id} piece ${piece}: ${turns.length} turns, ${content.length} chars, tokens in ${u.input_tokens || 0} out ${u.output_tokens || 0} (today ${total.input + total.output})`);
    return "saved";
  } catch (e) {
    log(`save error for ${id}: ${e.message}`);
    return "error";
  } finally { unlock(); }
}

// Sessions that ended without saving everything (crash, closed window), longest ended first.
export function unsavedClosed(selfId) {
  if (!existsSync(STATE)) return [];
  const found = [];
  for (const f of readdirSync(STATE).filter((n) => n.endsWith(".json"))) {
    const id = f.slice(0, -5);
    if (id === selfId) continue;
    const st = loadState(id);
    try {
      const changed = statSync(st.transcript).mtimeMs;
      if (Date.now() - changed > CRASH_AGE_MS && lineCount(st.transcript) > st.saved) found.push({ id, changed });
    } catch {}
  }
  return found.sort((a, b) => a.changed - b.changed).map((s) => s.id);
}

// One at a time, and one recovery at a time: many ended sessions must not flood the server.
async function recover(selfId) {
  const name = ".recover"; // no session id has a dot
  const unlock = lock(name);
  if (!unlock) return;
  try {
    // the session start that asked for this may have only just started the server: up to 3 minutes
    for (let i = 0; i < 36 && !(await serverUp()); i++) await new Promise((r) => setTimeout(r, 5000));
    for (const id of unsavedClosed(selfId)) {
      if (!(await serverUp())) break;
      const now = new Date();
      utimesSync(join(STATE, `${name}.lock`), now, now); // all of them can take longer than a lock stays fresh
      const r = await flush(id, true);
      if (r === "limit" || existsSync(PAUSE)) break;
    }
    const left = unsavedClosed(selfId).length;
    if (left && !existsSync(PAUSE)) log(`${left} closed sessions are not fully saved yet; a later session start goes on with them`); // after a pause, resume drops them
  } finally { unlock(); }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, id] = process.argv.slice(2);
  if (command === "flush") flush(id, process.argv.includes("--force")).then((r) => { console.log(r); process.exit(0); });
  else if (command === "recover") recover(id).then(() => process.exit(0));
}
