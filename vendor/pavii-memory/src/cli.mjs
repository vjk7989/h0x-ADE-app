#!/usr/bin/env node
// User commands; see USAGE.
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { config, DISPLAY_NAME, NAME } from "./config.mjs";
import { loadState, spentToday, unsavedClosed } from "./saver.mjs";
import { ensureServer, serverState, serverUp, stopServer } from "./start.mjs";

const USAGE = `usage: ${NAME} <command>   (${DISPLAY_NAME})
  status [--json]                      server, bank, stats, tokens today, paused
  pause | resume                       turn memory off or on (resume drops turns not yet saved)
  projects --json                      every bank with its note count and last write
  start | stop                         start or stop the memory server
  forget session <id> [--bank NAME]    delete what one session saved
  forget project [--bank NAME] --yes   delete the whole bank`;
const PAUSE = join(config.home, "disabled");
const SESSIONS = join(config.home, "sessions");
const stateFile = (id) => join(SESSIONS, `${id}.json`);

const bankUrl = (bank) => `${config.api}/v1/default/banks/${encodeURIComponent(bank)}`;
async function call(url, method = "GET") {
  const r = await fetch(url, { method, signal: AbortSignal.timeout(30_000) });
  if (!r.ok) throw new Error(`${method} ${url}: HTTP ${r.status}`);
  return r.json();
}
async function needServer() {
  if (!(await serverUp())) throw new Error(`the memory server at ${config.api} is not running; start it with: ${NAME} start`);
}
/** Every entry of a paged list; `key` names the array in each page. */
async function listAll(url, key) {
  const all = [];
  for (;;) {
    const page = await call(`${url}?limit=100&offset=${all.length}`);
    const items = Array.isArray(page?.[key]) ? page[key] : [];
    all.push(...items);
    if (!items.length || !(all.length < page.total)) return all;
  }
}
const documentIds = async (bank) => (await listAll(`${bankUrl(bank)}/documents`, "items")).map((d) => d?.id).filter((id) => typeof id === "string");
const stateFiles = () => (existsSync(SESSIONS) ? readdirSync(SESSIONS).filter((f) => f.endsWith(".json")) : []);

async function projects() {
  await needServer();
  const banks = await listAll(`${config.api}/v1/default/banks`, "banks");
  console.log(JSON.stringify(banks.map((b) => ({ bank: b.bank_id, notes: b.fact_count, last: b.last_write_at ?? null }))));
}

function resume() {
  if (!existsSync(PAUSE)) return;
  // without its state a session is tracked again from where it is then, so what was said while paused is never sent.
  // The states go first: if one cannot be removed, memory stays paused.
  writeFileSync(join(config.home, "resumed"), String(Date.now())); // for a hook that is running right now
  for (const f of stateFiles()) rmSync(join(SESSIONS, f), { force: true });
  rmSync(PAUSE, { force: true });
}

const numericStats = async () => Object.fromEntries(Object.entries(await call(`${bankUrl(config.bank)}/stats`)).filter(([, v]) => typeof v === "number"));

async function statusJson() {
  const server = await serverState();
  const stats = server === "up" ? await numericStats().catch(() => null) : null;
  const s = spentToday();
  console.log(JSON.stringify({
    name: NAME, version: JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")).version,
    server, api: config.api, bank: config.bank, memories: stats?.total_nodes ?? null, stats,
    tokensToday: s.input + s.output, dailyTokens: config.dailyTokens, paused: existsSync(PAUSE),
  }));
}

async function status() {
  const up = await serverUp();
  console.log(`server: ${up ? "up" : "down"} (${config.api})`);
  console.log(`bank: ${config.bank}`);
  if (up) {
    try {
      const stats = Object.entries(await numericStats());
      console.log(`stats: ${stats.map(([k, v]) => `${k}=${v}`).join(" ")}`);
    } catch (e) { console.log(`stats: not available (${e.message})`); }
  }
  const s = spentToday();
  console.log(`tokens today: ${s.input + s.output} / ${config.dailyTokens}`);
  console.log(`paused: ${existsSync(PAUSE) ? "yes" : "no"}`);
  console.log(`unsaved closed sessions: ${unsavedClosed().length}`);
}

async function forgetSession(id, bank) {
  await needServer();
  const ids = (await documentIds(bank)).filter((d) => d.startsWith(`conversation:${id}:`));
  for (const d of ids) await call(`${bankUrl(bank)}/documents/${encodeURIComponent(d)}`, "DELETE");
  rmSync(stateFile(id), { force: true });
  console.log(`deleted ${ids.length} documents of session ${id} from bank ${bank}`);
}

async function forgetProject(bank, yes) {
  await needServer();
  if (!yes) {
    console.log(`would delete bank ${bank} (${(await documentIds(bank)).length} documents and everything learned from them). Add --yes to do it.`);
    process.exitCode = 1;
    return;
  }
  await call(bankUrl(bank), "DELETE");
  // without their state, unsaved turns of these sessions cannot bring the bank back
  for (const f of stateFiles()) {
    if (loadState(f.slice(0, -5))?.bank === bank) rmSync(join(SESSIONS, f), { force: true });
  }
  console.log(`deleted bank ${bank}`);
}

async function main() {
  const { values, positionals } = parseArgs({ options: { bank: { type: "string" }, json: { type: "boolean" }, yes: { type: "boolean" } }, allowPositionals: true });
  const [command, target, id] = positionals;
  const bank = values.bank || config.bank;
  if (command === "status") await (values.json ? statusJson() : status());
  else if (command === "pause") { mkdirSync(config.home, { recursive: true }); writeFileSync(PAUSE, ""); console.log("paused"); }
  else if (command === "resume") { resume(); console.log("resumed"); }
  else if (command === "projects" && values.json) await projects();
  else if (command === "start") {
    const result = await ensureServer();
    console.log(`memory server: ${result}`);
    if (!["running", "started", "starting"].includes(result)) process.exitCode = 1;
  } else if (command === "stop") {
    const pid = stopServer();
    console.log(pid ? `stopped server pid ${pid}` : `no server started by ${DISPLAY_NAME} is running`);
  }
  // the id is also a file name: same characters as the hook accepts
  else if (command === "forget" && target === "session" && /^[A-Za-z0-9_-]+$/.test(id || "")) await forgetSession(id, values.bank || loadState(id)?.bank || config.bank);
  else if (command === "forget" && target === "project") await forgetProject(bank, values.yes);
  else { console.error(USAGE); process.exitCode = 2; }
}

// exitCode, not process.exit(): output is flushed and open sockets close by themselves
main().catch((e) => {
  if (e.code?.startsWith("ERR_PARSE_ARGS")) { console.error(USAGE); process.exitCode = 2; }
  else { console.error(`${NAME}: ${e.message}`); process.exitCode = 1; }
});
