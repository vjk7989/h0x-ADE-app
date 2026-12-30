// All settings, read once from the environment.
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";

export const DISPLAY_NAME = "Pavii Memory";
export const NAME = "pavii-memory";
const env = process.env;
const num = (v, fallback) => (v?.trim() && Number(v) >= 0 ? Number(v) : fallback);

function dataDir() {
  if (process.platform === "win32") return join(env.LOCALAPPDATA || join(homedir(), "AppData", "Local"), NAME);
  if (process.platform === "darwin") return join(homedir(), "Library", "Application Support", NAME);
  return join(env.XDG_DATA_HOME || join(homedir(), ".local", "share"), NAME);
}

/** Full path with "/" and no trailing one; lower-case on win32, where paths ignore case. */
function normalise(dir) {
  const path = resolve(dir).replaceAll("\\", "/").replace(/\/$/, "");
  return process.platform === "win32" ? path.toLowerCase() : path;
}

/** Nearest folder at or above `dir` holding `.git`, else `dir`. A worktree or submodule (`.git` file) is its own project. A `.git` at or above the home folder (dotfiles) is ignored for folders below it. */
export function projectRoot(dir) {
  const start = resolve(dir);
  for (let d = start; ; d = dirname(d)) {
    if (existsSync(join(d, ".git"))) return `${normalise(homedir())}/`.startsWith(`${normalise(d)}/`) ? start : d;
    if (d === dirname(d)) return start;
  }
}

/** One memory bank per project path (a moved project gets a new one), unless PAVII_MEMORY_BANK names one. */
export function bankFor(dir) {
  if (env.PAVII_MEMORY_BANK) return env.PAVII_MEMORY_BANK;
  const path = normalise(projectRoot(dir));
  const readable = basename(path).replace(/[^A-Za-z0-9._-]/g, "-").slice(0, 40);
  return `${NAME}::${readable}-${createHash("sha256").update(path).digest("hex").slice(0, 8)}`;
}

// Made absolute and written back: child processes run in other folders and must find the same home.
if (env.PAVII_MEMORY_HOME) env.PAVII_MEMORY_HOME = resolve(env.PAVII_MEMORY_HOME);

export const config = Object.freeze({
  home: env.PAVII_MEMORY_HOME || dataDir(),
  api: env.PAVII_MEMORY_API || "http://127.0.0.1:9077",
  bank: bankFor(process.cwd()),
  batch: num(env.PAVII_MEMORY_BATCH, 10), // user prompts per save
  idleMin: num(env.PAVII_MEMORY_IDLE_MIN, 30), // save a smaller batch if the last save is older than this
  dailyTokens: num(env.PAVII_MEMORY_DAILY_TOKENS, 150_000), // input + output tokens per day spent on saving
  serverCmd: env.PAVII_MEMORY_SERVER_CMD || "", // path to the hindsight-api executable
  recallK: num(env.PAVII_MEMORY_RECALL_K, 5), // most facts added to one prompt
  recallTokens: num(env.PAVII_MEMORY_RECALL_TOKENS, 600), // token budget asked of one recall
  idleStopMin: num(env.PAVII_MEMORY_IDLE_STOP_MIN, 60), // stop the server after this long without a hook event; 0 = never
});
