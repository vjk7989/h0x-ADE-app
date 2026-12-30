// Start the local Hindsight memory server if its health check fails. Its data lives under the Pavii Memory home.
// The model provider and key come from the user's own HINDSIGHT_API_LLM_* variables, passed through untouched.
// Safe to call from several sessions at once: a lock folder stops two starts.
// A server started here gets a watcher process that stops it after `idleStopMin` without a hook event.
// Usage: node src/start.mjs [watch <pid>]        (also imported by hook.mjs and cli.mjs)
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { appendFileSync, mkdirSync, openSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { constants, freemem, homedir, setPriority, uptime } from "node:os";
import { basename, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { config } from "./config.mjs";

const MIN_FREE = 1.5 * 1024 ** 3; // do not start below ~1.5 GB free memory
const LOGS = join(config.home, "logs");
const TMP = join(config.home, "tmp");
const LOCK = join(config.home, "start.lock");
const PID = join(config.home, "server.pid");
export const ACTIVITY = join(config.home, "activity");
const LOCK_TTL_MS = 180_000; // a start takes about a minute; an older lock is stale

// The measured model setup, small enough for a PC: without it Hindsight loads a 2+ GB reranker. The user's env wins.
const DEFAULTS = {
  HINDSIGHT_API_EMBEDDINGS_PROVIDER: "onnx",
  HINDSIGHT_API_EMBEDDINGS_ONNX_MODEL_ID: "Xenova/bge-base-en-v1.5",
  HINDSIGHT_API_EMBEDDINGS_ONNX_POOLING: "cls",
  HINDSIGHT_API_EMBEDDINGS_ONNX_QUERY_PREFIX: "Represent this sentence for searching relevant passages: ",
  HINDSIGHT_API_EMBEDDINGS_ONNX_PASSAGE_PREFIX: "",
  HINDSIGHT_API_RERANKER_PROVIDER: "onnx",
  HINDSIGHT_API_RERANKER_ONNX_MODEL_ID: "Xenova/ms-marco-MiniLM-L-6-v2",
  HF_HOME: join(config.home, "models"),
};

const log = (msg) => {
  try { mkdirSync(LOGS, { recursive: true }); appendFileSync(join(LOGS, "start.log"), `${new Date().toISOString()} ${msg}\n`); } catch {}
};

export async function serverUp() {
  try {
    const r = await fetch(`${config.api}/health`, { signal: AbortSignal.timeout(800) });
    return r.ok;
  } catch { return false; }
}

function takeLock() {
  try { mkdirSync(LOCK); return true; } catch {}
  try {
    if (Date.now() - statSync(LOCK).mtimeMs > LOCK_TTL_MS) { rmSync(LOCK, { recursive: true, force: true }); mkdirSync(LOCK); return true; }
  } catch {}
  return false;
}

// Not checked on macOS: freemem() there leaves out memory macOS frees on demand, so a healthy Mac would never start.
const lowMemory = () => process.platform !== "darwin" && freemem() < MIN_FREE;

const mtime = (path) => { try { return statSync(path).mtimeMs; } catch { return 0; } };
const thisBoot = (path) => mtime(path) >= Date.now() - uptime() * 1000; // an older pid file's number may be reused
const list = (dir) => { try { return readdirSync(dir); } catch { return []; } };

/** server.pid: {pid, name, start}. From an older plain or damaged file only the pid is recovered. */
function record() {
  let text;
  try { text = readFileSync(PID, "utf8"); } catch { return {}; }
  try { if (text.startsWith("{")) return JSON.parse(text); } catch {}
  return { pid: Number((/"pid"\s*:\s*(\d+)/.exec(text) ?? /^\s*(\d+)(?![\d.])/.exec(text))?.[1]) };
}

/** Pid of the server started here, or 0. A file from before the last boot is ignored: the number may be reused. */
function serverPid() {
  if (!thisBoot(PID)) return 0;
  const { pid } = record();
  return Number.isInteger(pid) && pid > 0 ? pid : 0;
}

const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

/** {name, start, cmd} of a live pid, or null. A pid can be reused, so it is checked before any kill. */
function procInfo(pid) {
  let name, start, cmd;
  try {
    if (process.platform === "win32") {
      const script = `[Console]::OutputEncoding=[Text.Encoding]::UTF8; $p=Get-CimInstance Win32_Process -Filter "ProcessId=${pid}"; if($p){$p.Name; $p.CreationDate.ToUniversalTime().ToString('o'); $p.CommandLine}`;
      const r = spawnSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", script], { encoding: "utf8", windowsHide: true, timeout: 15_000 });
      if (r.status !== 0) return null;
      const lines = r.stdout.split(/\r?\n/);
      [name, start] = lines;
      cmd = lines.slice(2).join(" ").trim();
    } else {
      // the start time is printed in the caller's locale and zone, so both are fixed
      const env = { ...process.env, LC_ALL: "C", TZ: "UTC" };
      const ps = (field) => spawnSync("ps", ["-ww", "-p", String(pid), "-o", field], { encoding: "utf8", env, timeout: 15_000 }).stdout.trim();
      start = ps("lstart=");
      cmd = ps("args=");
      name = basename(cmd.split(" ")[0]);
    }
  } catch { return null; }
  return name && start ? { name: name.toLowerCase(), start, cmd } : null;
}

/** Whose is the live pid from server.pid: "ours", "other", or "unknown" (nothing to compare). */
function ownerOf(pid) {
  const { name, start } = record(); // the running server, as recorded at start
  const now = name && start && procInfo(pid);
  if (!now) return "unknown";
  return now.name === name && now.start === start ? "ours" : "other";
}
const logNotOurs = (pid) => log(`server.pid ${pid} now belongs to another program; not stopped`);

// The server has children (its database), so the whole tree goes. Elsewhere than Windows it leads its own group.
function killTree(pid) {
  if (process.platform === "win32") return spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true }).status === 0;
  for (const target of [-pid, pid]) {
    try { process.kill(target); return true; } catch {}
  }
  return false;
}

const slashed = (path) => process.platform === "win32" ? path.replaceAll("\\", "/").toLowerCase() : path;

/** Whether cmd names this folder itself or something inside it, not a sibling such as "<folder>-old". */
const namesFolder = (cmd, folder) => new RegExp(`(^|["' =])${slashed(folder).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}($|["' /])`).test(slashed(cmd));

// The server's Postgres outlives it: its starter has already exited, so no tree kill reaches it.
function stopDatabase() {
  const pg0 = join(config.home, "pg0");
  const exe = process.platform === "win32" ? "pg_ctl.exe" : "pg_ctl";
  for (const name of list(join(pg0, "instances"))) {
    const data = join(pg0, "instances", name, "data");
    const file = join(data, "postmaster.pid");
    if (!thisBoot(file)) continue; // not running, or left from before the last boot
    const stopped = list(join(pg0, "installation")).some((v) =>
      spawnSync(join(pg0, "installation", v, "bin", exe), ["stop", "-D", data, "-m", "fast", "-w", "-t", "20"], { windowsHide: true, stdio: "ignore", timeout: 30_000 }).status === 0);
    if (stopped) { log(`stopped database ${name}`); continue; }
    let pid = 0;
    try { pid = Number(readFileSync(file, "utf8").split("\n")[0]); } catch {}
    if (!(Number.isInteger(pid) && pid > 0 && alive(pid))) continue;
    const proc = procInfo(pid);
    if (!(proc?.name.startsWith("postgres") && namesFolder(proc.cmd, data))) { log(`postmaster pid ${pid} is not our database; not killed`); continue; }
    log(`pg_ctl could not stop database ${name}; kill of pid ${pid} ${killTree(pid) ? "done" : "failed"}`);
  }
}

/** Kill the process tree of the pid in server.pid, then its database. Returns the pid, or 0 if the server was not stopped. */
export function stopServer() {
  const pid = serverPid();
  let stopped = 0;
  // the server it names may be running: keep the file
  if (!pid && thisBoot(PID)) { log("server.pid unreadable; not stopped"); return 0; }
  if (pid) {
    const owner = ownerOf(pid);
    if (owner === "ours") {
      if (killTree(pid)) stopped = pid;
    } else if (alive(pid)) {
      // with no name to compare, it may still be our server: leave it, its file and its database alone
      if (owner === "unknown") { log(`server.pid ${pid}: could not confirm it is the server; not stopped`); return 0; }
      logNotOurs(pid);
    }
    stopDatabase(); // also when the server had already died
    if (stopped) rmSync(LOCK, { recursive: true, force: true }); // unlocked, so it can start again at once
  }
  rmSync(PID, { force: true });
  return stopped;
}

async function watch(pid) {
  for (;;) {
    await sleep(60_000);
    if (serverPid() !== pid) return; // stopped or replaced: not ours any more
    if (!alive(pid)) { stopDatabase(); rmSync(PID, { force: true }); return; }
    // server.pid's own time counts too, so a server started by hand is not stopped for old activity
    if (config.idleStopMin > 0 && Date.now() - Math.max(mtime(ACTIVITY), mtime(PID)) > config.idleStopMin * 60_000) {
      if (stopServer()) log(`stopped idle server pid ${pid}`);
      return;
    }
  }
}

/** What ensureServer would find, read only: "up", "starting", "no-command", "low-memory" or "stopped". */
// Keep its checks and their order in step with ensureServer.
export async function serverState() {
  if (await serverUp()) return "up";
  const pid = serverPid();
  if (pid && alive(pid) && ownerOf(pid) !== "other") return "starting";
  if (!config.serverCmd) return "no-command";
  if (lowMemory()) return "low-memory";
  return Date.now() - mtime(LOCK) <= LOCK_TTL_MS ? "starting" : "stopped"; // a missing lock has mtime 0
}

// Keep its checks and their order in step with serverState.
export async function ensureServer() {
  if (await serverUp()) return "running";
  const pid = serverPid();
  if (pid && alive(pid)) {
    if (ownerOf(pid) !== "other") return "starting"; // busy or still loading: never a second server
    logNotOurs(pid); // the number was reused: our server is gone
    rmSync(PID, { force: true });
  }
  if (!config.serverCmd) { log("not started: PAVII_MEMORY_SERVER_CMD is not set"); return "no-command"; }
  if (lowMemory()) { log(`not started: only ${(freemem() / 1024 ** 3).toFixed(2)} GB free (need 1.5)`); return "low-memory"; }
  mkdirSync(LOGS, { recursive: true });
  mkdirSync(TMP, { recursive: true });
  if (!takeLock()) return "starting"; // another session is starting it
  const url = new URL(config.api);
  const env = {
    ...DEFAULTS,
    ...process.env,
    HINDSIGHT_API_PORT: url.port || (url.protocol === "https:" ? "443" : "80"),
    HINDSIGHT_API_HOST: url.hostname.replace(/^\[|\]$/g, ""),
    HINDSIGHT_API_ENABLE_OBSERVATIONS: "false", HINDSIGHT_API_ENABLE_AUTO_CONSOLIDATION: "false",
    // model requests are not stored: a copy would outlive "forget"
    HINDSIGHT_API_LLM_TRACE_ENABLED: "false", HINDSIGHT_API_LLM_TRACE_DELETE_WITH_DOCUMENT: "true",
    PG0_HOME: join(config.home, "pg0"), TEMP: TMP, TMP,
  };
  const out = openSync(join(LOGS, "server.log"), "w"); // only this start's output is kept
  let child;
  try {
    // Hindsight loads the nearest .env at or above its folder over its environment; an empty one here ends the search
    writeFileSync(join(TMP, ".env"), "");
    child = spawn(config.serverCmd, [], { cwd: TMP, env, detached: true, windowsHide: true, stdio: ["ignore", out, out] });
    await once(child, "spawn"); // a wrong path fails here instead of crashing the caller
  } catch (e) {
    log(`not started: ${e.message}`);
    rmSync(LOCK, { recursive: true, force: true }); // a corrected command can start at once
    return "error";
  }
  try { setPriority(child.pid, constants.priority.PRIORITY_BELOW_NORMAL); } catch {}
  child.unref();
  let proc = procInfo(child.pid);
  for (let i = 0; !proc && i < 5; i++) { await sleep(100); proc = procInfo(child.pid); }
  if (!proc) log(`server pid ${child.pid}: could not read its start time; it will not be stopped from here`);
  const tmp = `${PID}.${process.pid}.tmp`; // renamed into place, so server.pid is never half-written
  writeFileSync(tmp, JSON.stringify({ pid: child.pid, name: proc?.name, start: proc?.start }));
  renameSync(tmp, PID);
  // the watcher makes no model calls, so it gets no keys; its folder is outside home, which it would hold open on Windows
  const watcherEnv = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^HINDSIGHT_API_.*API_KEY$/i.test(k)));
  spawn(process.execPath, [fileURLToPath(import.meta.url), "watch", String(child.pid)], { cwd: homedir(), env: watcherEnv, detached: true, windowsHide: true, stdio: "ignore" })
    .on("error", (e) => log(`idle watcher not started: ${e.message}`)).unref();
  log(`started server pid ${child.pid}`);
  return "started";
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] === "watch") watch(Number(process.argv[3]));
  else ensureServer().then((s) => console.log(`memory server: ${s}`));
}
