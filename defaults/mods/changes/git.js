// The Changes panel's git calls and the readers of what git prints.
import { exec, home } from "h0x";

// Starts a file's header row in a diff: no diff line starts with it.
export const FILE = "\x01";
export const BRANCH_LIMIT = 300;

export const reader = (cwd, on) => (args) => exec("git", args, { cwd, on, readOnly: true });

// What git printed, without its advice lines (one of them suggests `branch -D`).
// Whatever stands before a link's host is not repeated: it can be a password or a token.
// Merge progress lines are left out so the conflicts stay within the cut.
const said = (r) => `${r.stderr}\n${r.stdout}`.split("\n").filter((l) => l.trim() && !/^hint:|^If you are sure|^Auto-merging /.test(l)).join("\n").replace(/\/\/[^/\s]*@/g, "//").slice(0, 600);

const nextStep = (text) => {
  if (/would be overwritten/i.test(text)) return "Commit your changes first, then try again.";
  if (/used by worktree|checked out at|already checked out/i.test(text)) return "It is open in another work copy. Close it there first.";
  if (/already exists/i.test(text)) return "A branch with that name is already here. Pick another name, or switch to it in the list.";
  if (/CONFLICT|Automatic merge failed/.test(text)) return "The merge stopped on conflicts. Edit the marked files (U), then press Commit.";
  if (/resolve your current index|unmerged files|not concluded your merge|MERGE_HEAD/i.test(text)) return "A merge is not finished. Fix the marked files, then press Commit.";
  if (/tell me who you are|user\.(name|email)/i.test(text)) return "Set your name and email in Git, then try again.";
  if (/index\.lock/.test(text)) return "Another Git program is busy in this folder. Try again in a moment.";
  return "";
};

// Runs a git command a press asked for. Throws what to show unless it exits with 0.
// Ten minutes: a big checkout or a commit hook cut off at 30 s leaves the folder locked.
export async function write(cwd, on, args, failed) {
  const r = await exec("git", args, { cwd, on, timeout: 600000 });
  if (r.code === 0) return r;
  const text = said(r), next = nextStep(text);
  throw new Error(`${failed}: ${text}${next ? `\n${next}` : ""}`);
}

// A new branch name as git accepts it, or a thrown refusal.
export async function branchName(cwd, on, name) {
  const refused = `"${name}" is not a name Git accepts for a branch. Use letters, numbers, "-", "_" or "/", and no spaces.`;
  // Some versions of Git make a branch "@", but no checkout can go to it: "@" is HEAD there.
  if (name.startsWith("-") || name === "@") throw new Error(refused);
  // `@{-1}` passes the check but comes back as another name.
  const r = await exec("git", ["check-ref-format", "--branch", name], { cwd, on });
  if (r.code !== 0 || r.stdout.trim() !== name) throw new Error(refused);
  return name;
}

export async function deleteBranch(cwd, on, name) {
  const r = await exec("git", ["branch", "-d", "--", name], { cwd, on });
  if (r.code === 0) return;
  if (/not fully merged/i.test(r.stderr)) throw new Error(`"${name}" was not deleted: it has commits that are not merged yet. Merge it first to keep them.\n${said(r)}`);
  const next = nextStep(said(r));
  throw new Error(`Could not delete "${name}": ${said(r)}${next ? `\n${next}` : ""}`);
}

// The current branch (also one without commits yet), or the short id of a detached head.
export async function readHead(git) {
  // The full ref: `--short` says `heads/x` when a tag is also called `x`.
  const ref = await git(["symbolic-ref", "-q", "HEAD"]);
  if (ref.code === 0) {
    const name = ref.stdout.trim().replace(/^refs\/heads\//, "");
    return { branch: name, label: name };
  }
  const id = await git(["rev-parse", "--short", "HEAD"]);
  return { branch: null, label: id.code === 0 ? id.stdout.trim() : "HEAD" };
}

// Local branches first, each group as git sorted it (newest commit first).
export function parseRefs(stdout) {
  const fields = stdout.split("\0"), local = [], remote = [];
  for (let i = 0; i + 5 <= fields.length; i += 5) {
    const ref = fields[i].replace(/^\n/, "");
    const found = { upstream: fields[i + 1], track: fields[i + 2].replace(/^\[|\]$/g, ""), worktree: fields[i + 3], time: Number(fields[i + 4]) };
    if (ref.startsWith("refs/heads/")) local.push({ ...found, name: ref.slice(11), remote: false });
    else if (ref.startsWith("refs/remotes/") && !ref.endsWith("/HEAD")) remote.push({ ...found, name: ref.slice(13), remote: true });
  }
  return [...local, ...remote];
}

export async function readBranches(git) {
  const run = (worktree) => git(["for-each-ref", "--sort=-committerdate", `--format=%(refname)%00%(upstream)%00%(upstream:track)%00${worktree}%00%(committerdate:unix)%00`, "refs/heads", "refs/remotes"]);
  let r = await run("%(worktreepath)");
  // Git before 2.23 does not know the work copy of a branch.
  if (r.code !== 0 && r.stderr.includes("worktreepath")) r = await run("");
  if (r.code !== 0) throw new Error(said(r));
  const all = parseRefs(r.stdout);
  return { list: all.slice(0, BRANCH_LIMIT), cut: all.length > BRANCH_LIMIT };
}

const chips = (refs) => refs.split(", ").map((s) => s.replace(/^HEAD -> /, "").replace(/^tag: /, "")).filter((s) => s && s !== "HEAD" && !s.endsWith("/HEAD"));

export function parseLog(stdout) {
  const fields = stdout.split("\0"), commits = [];
  for (let i = 0; i + 6 <= fields.length; i += 6) {
    commits.push({ id: fields[i].replace(/^\n/, ""), author: fields[i + 1], time: Number(fields[i + 2]), refs: chips(fields[i + 3]), parents: fields[i + 4].split(" ").filter(Boolean).length, subject: fields[i + 5] || "(no message)" });
  }
  return commits;
}

export async function readLog(git, count) {
  const r = await git(["log", `-n${count + 1}`, "--format=%H%x00%an%x00%ct%x00%D%x00%P%x00%s%x00", "--"]);
  if (r.code !== 0) throw new Error(said(r));
  const commits = parseLog(r.stdout);
  // The newest can be undone when it has one parent and no remote branch holds it.
  let undoable = commits[0]?.parents === 1;
  if (undoable) {
    const on = await git(["for-each-ref", "--count=1", "--contains", commits[0].id, "refs/remotes"]);
    undoable = on.code === 0 && !on.stdout.trim();
  }
  return { commits: commits.slice(0, count), more: commits.length > count, undoable };
}

// A commit's diff as the diff view's lines: a header row for each file, then its hunks.
export function commitLines(stdout) {
  const lines = [];
  let header = -1, hunk = false;
  for (const line of stdout.replace(/\n$/, "").split("\n")) {
    if (line.startsWith("diff --git ")) {
      header = lines.push(FILE + (/ "?b\/(.*?)"?$/.exec(line)?.[1] ?? line.slice(11))) - 1;
      hunk = false;
    } else if (header < 0) continue;
    else if (line.startsWith("@@")) { hunk = true; lines.push(line); }
    else if (hunk) lines.push(line);
    else if (line.startsWith("+++ b/")) lines[header] = FILE + line.slice(6).replace(/\t$/, "");
    else if (line.startsWith("rename to ")) lines[header] = FILE + line.slice(10);
    else if (line.startsWith("Binary files ")) lines.push("Binary file changed");
  }
  return lines.length ? lines : ["No file changes in this commit"];
}

export async function readCommit(git, id) {
  const r = await git(["log", "-1", "-p", "-m", "--first-parent", "--format=", "--no-color", id, "--"]);
  if (r.code !== 0) throw new Error(said(r));
  return commitLines(r.stdout);
}

export function ago(time, now) {
  const seconds = Math.max(0, now / 1000 - time);
  for (const [size, unit] of [[31536000, "year"], [2592000, "month"], [86400, "day"], [3600, "hour"], [60, "minute"]]) {
    const n = Math.floor(seconds / size);
    if (n) return `${n} ${unit}${n > 1 ? "s" : ""} ago`;
  }
  return "just now";
}

// A path as a pathspec that is not read as a pattern, for a diff through `readOnly`.
export const literal = (path) => /^:|[*?[\\]/.test(path) ? `:(literal)${path}` : path;

// Why git found no repository to show: none here, or something that needs fixing.
export function problem(r, cwd) {
  if (r.stderr.includes("safe.directory")) {
    const fix = /git config --global --add safe\.directory .*/.exec(r.stderr)?.[0] ?? `git config --global --add safe.directory "${cwd}"`;
    return { kind: "owner", error: "Git does not trust this folder", text: "Git does not trust this folder, because another user owns it. If you trust it, run this in a terminal:", fix };
  }
  // Translated messages still end in `: .git`.
  if (/not a git repository(?!:)|: \.git$/m.test(r.stderr)) return { kind: "none", error: "Not a git repository", text: "This folder has no version history yet." };
  if (r.code === 127) return { kind: "other", error: r.stderr.trim(), text: "Git could not be run here. Check that Git is installed and the folder still exists.", fix: r.stderr.trim() };
  return { kind: "other", error: r.stderr.trim(), text: "Git could not read this folder. It says:", fix: r.stderr.trim() };
}

const plain = (path) => {
  const s = path.replace(/\\/g, "/").replace(/\/+$/, "");
  return /^[a-z]:/i.test(s) ? s.toLowerCase() : s;
};

// Why version control is not started in this folder, or null.
export async function whyNoStart(cwd, on) {
  const here = plain(cwd);
  if (here === "" || /^[a-z]:$/.test(here) || /^\/\/[^/]+\/[^/]+$/.test(here)) return "This is the top of a disk, so version control is not started here. Open a project folder.";
  let mine = on ? null : home();
  if (on) {
    // Git's `~/` is the home folder on that machine.
    const r = await exec("git", ["config", "--type=path", "--default", "~/", "--get", "h0x.none"], { cwd, on }).catch(() => null);
    if (r?.code !== 0) return "Git could not tell where your home folder is, so version control is not started here.";
    mine = r.stdout.trim();
  }
  return here === plain(mine) ? "This is your home folder, so version control is not started here: it would take in all your files. Open a project folder." : null;
}

// Fetch and push run with no window to answer in, so nothing may ask in a terminal: a one-off
// alias sets that for git and ssh. The sign-in window of a credential manager still opens here.
const quiet = (on) => `!f() { export GIT_TERMINAL_PROMPT=0 SSH_ASKPASS="\${SSH_ASKPASS:-false}" SSH_ASKPASS_REQUIRE=force${on ? " GCM_INTERACTIVE=never" : ""}; git "$@"; }; f`;

const networkStep = (text) => {
  if (/Host key verification failed/i.test(text)) return "This computer does not know that server yet. Connect to it once with ssh in a terminal, then try again.";
  if (/Authentication failed|could not read (Username|Password)|terminal prompts disabled|Permission denied|error: 403/i.test(text)) return "Sign-in was refused. Check your access, or sign in once with git in a terminal, then try again.";
  if (/Repository not found|repository '.*' not found|does not appear to be a git repository/i.test(text)) return "There is no repository at that link, or you have no access to it. Check the link.";
  if (/\[rejected\]|non-fast-forward|fetch first/i.test(text)) return "The other side has newer commits. Press Get first, then Send.";
  if (/Could not resolve|unable to access|Connection (timed out|refused)|Could not read from remote/i.test(text)) return "The server could not be reached. Check your internet connection and the link.";
  return nextStep(text);
};

export async function network(cwd, on, args, failed) {
  const r = await exec("git", ["-c", `alias.h0x-quiet=${quiet(on)}`, "h0x-quiet", ...args], { cwd, on, timeout: 600000 });
  if (r.code === 0) return r;
  const text = said(r), next = networkStep(text);
  throw new Error(`${failed}: ${text}${next ? `\n${next}` : ""}`);
}

// The remote this panel uses ("origin", else the first), and how the branch stands against its upstream.
export async function readRemote(git, branch) {
  const r = await git(["remote"]);
  if (r.code !== 0) return null;
  const names = r.stdout.split("\n").filter(Boolean);
  const name = names.includes("origin") ? "origin" : names[0] ?? null;
  if (!name || !branch) return { name, upstream: null, ahead: 0, behind: 0 };
  const u = await git(["for-each-ref", "--format=%(upstream:short)%00%(upstream:remotename)%00%(upstream:track)%00%(upstream)", `refs/heads/${branch}`]);
  const [upstream = "", remote = "", track = "", ref = ""] = u.stdout.replace(/\n$/, "").split("\0");
  return { name, upstream: upstream || null, remote, ref, gone: track.includes("gone"), ahead: Number(/ahead (\d+)/.exec(track)?.[1] ?? 0), behind: Number(/behind (\d+)/.exec(track)?.[1] ?? 0) };
}

// Why a repository link is not used, or null. https, ssh and git@host: only.
export function linkProblem(link) {
  const url = /^(https|ssh):\/\/([^/\s?#]+)\/\S+$/.exec(link);
  if (url) {
    const at = url[2].lastIndexOf("@"), user = url[2].slice(0, Math.max(0, at));
    if (user.includes(":") || (url[1] === "https" && /^(gh[a-z]_|github_pat_|glpat-)/.test(user))) return "This link holds a password or token. Paste the link without it; Git asks you to sign in when you send.";
    if (/^[A-Za-z0-9[]/.test(url[2].slice(at + 1))) return null;
  }
  if (/^git@[A-Za-z0-9][\w.-]*:(?!\/\/)[^\s-]\S*$/.test(link)) return null;
  return "Paste a link that starts with https://, ssh:// or git@host:";
}

// The first of the conflicted files that still holds conflict marks, or null.
export async function markedFile(cwd, on, paths) {
  const r = await exec("git", ["--literal-pathspecs", "grep", "-z", "-l", "-I", "-e", "^<<<<<<< ", "--", ...paths], { cwd, on });
  if (r.code === 1) return null;
  if (r.code !== 0) throw new Error(`Could not look for conflict marks: ${said(r)}`);
  return r.stdout.split("\0")[0];
}

// The git commands of a commit: all files ticked is `add -A`.
export function commitSteps(message, files, unticked) {
  const ticked = files.filter((f) => !unticked.has(f.path));
  if (ticked.length === files.length) return [["add", "-A"], ["commit", "-m", message]];
  // A deletion that is already staged has nothing left to add, and `add` would not find it.
  const add = ticked.filter((f) => !f.staged).map((f) => f.path);
  // A new file that was deleted again is only taken out by `add`: the commit knows nothing of it.
  return [...(add.length ? [["--literal-pathspecs", "add", "-A", "--", ...add]] : []), ["--literal-pathspecs", "commit", "-m", message, "--only", "--", ...ticked.filter((f) => !f.gone).map((f) => f.path)]];
}

// Windows takes about 32,000 characters on a command line, and exec has no input for a list file.
export const tooLong = (paths) => paths.reduce((n, p) => n + p.length + 3, 0) > 30000;

// The warning git gives when a switch leaves commits behind that no branch holds, or null.
export function leftBehind(stderr) {
  const count = /leaving (\d+) commit/.exec(stderr)?.[1], keep = /git branch <new-branch-name> [0-9a-f]+/.exec(stderr)?.[0];
  return count && keep ? `You left ${count} commit${count === "1" ? "" : "s"} behind that no branch has. To keep them, run: ${keep}` : null;
}
