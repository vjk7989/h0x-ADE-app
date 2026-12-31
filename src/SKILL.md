# h0x-ade: drive the person's window

Hyper-0x ADE shows spaces, tabs and panes. h0x-core runs their terminals
apart from the window, so they can outlive it. Use `h0x-ade` only to change
what the person sees. For starting, reading, messaging, waiting on or cleaning
up agents and programs, read `h0x-core --skill` and use h0x-core.
Your terminal address is `$H0X_TERMINAL_ID`; it is not a pane ID.
A command without a target (`pane`, `id`, `space`) acts on your own pane, tab or
space; `ls` shows the IDs of the others.

## Inspect before acting

```sh
h0x-ade ls          # spaces > tabs > terminals, including pane IDs
h0x-ade status      # current layout, focus, overlays, zoom and file/mod errors
h0x-ade commands    # available commands, arguments and descriptions
```

`ls` and `status` talk to the running window, not a new app. `commands`
prints the built-in command list even without an open window. Do not launch bare
`h0x-ade` to inspect it: that opens or raises the window. Do not stop,
signal or restart the person's app or core. A window closing does not kill
its terminals.

`app.check_updates` checks for newer releases. Settings reports "Up to date"
only after a successful check; on failure, check the connection and retry.
Package-managed cores are checked but updated through their package manager.
Dismiss a core update error with its × or `overlay.close {id:"core-update-error"}`;
it stays dismissed until the error changes or the update recovers.

## Show something when asked

New spaces and tabs are shown immediately: only create them when asked.
Pick an explicit, useful name for every new space and tab; don't rely on
default names. Use IDs from `ls` rather than guessing or acting on the wrong
focused pane.

```sh
h0x-ade do space.new --name api --folder /path/to/api
h0x-ade do tab.new --name "fix login" --argv '["claude"]' --task "Look at the login bug"
h0x-ade do pane.split --direction right --pane p12
h0x-ade do agent.focus --terminal t7
```

For a remote space:

```sh
h0x-ade do space.new --name "remote api" --machine vps --folder /srv/api
```

The folder is on that machine; tabs and splits in the space stay there.
New-space keys and clicks follow the focused space's machine. Script commands
without `--machine` still use this computer; `--machine ''` explicitly chooses it.
The agent menu checks and starts agents in the remote Unix user's
login/interactive shell (sh, bash, zsh, dash, ksh or fish), including its
configured PATH. Other shells keep the sh launcher.
`terminal.open --folder /path --place down` starts the split in that folder,
including when `--argv` supplies a program. Without `--folder`, it follows the
focused terminal's folder. If an inherited local folder was deleted, new spaces,
tabs and splits retry in that machine's home. An explicit invalid folder
still fails.
`h0x-core machine ls` lists machines. Use `h0x-core run --on vps ...`, `h0x-core exec --on vps ...`
and `h0x-core file ... --on vps ...` for remote work, not your local file tools.

`do` accepts `--key value` arguments (JSON for arrays/objects) or one JSON
object. Unknown argument names fail and list valid names. Target IDs (`id`,
`pane`, `space`, `target`, `terminal`) must be strings; other non-null types fail before
the current-target default can apply. Null keeps its omitted-argument meaning.
Use `commands` to confirm the command's exact shape:

```sh
h0x-ade do pane.split '{"direction":"right","pane":"p12"}'
```

`pane.swap {pane?, direction | target}` trades the places of `pane` (default:
the focused one) and its neighbor in a direction, or `target`, another pane of
the same tab. Give `direction` or `target`, not both. Focus stays with the same pane:

```sh
h0x-ade do pane.swap '{"pane":"p12","target":"p14"}'
```

`terminal.search` opens a find bar in the focused terminal. It searches that
terminal's screen and scrollback; Enter and Shift-Enter move between matches,
Escape closes the bar while its find field has focus, and each terminal keeps its own query (reopening selects it, so typing replaces it).
Clicking the terminal while the bar is open puts typing, including Escape, back in the program; the bar and its matches stay.

It prints the created IDs (for example `{ "pane": "...", "terminal": "..." }`)
or `{ "error": "..." }` and exits 1. Read the result, then inspect `ls` or
`status` to confirm. Commands invoked by an agent never open a missing-argument
dialog: supply all required arguments. A successful launch reply means the
terminal was created, not that its program started correctly. If it exits
with a nonzero code within two seconds, the window shows an error toast with
the exit code and last output lines.

A terminal started with h0x-core opts into the window with `h0x.space=<id>`.
`h0x.tab=<id>` chooses its tab; without it, Hyper-0x creates a tab in that space.
Unlabeled workers stay hidden. Do not add labels just to run a background
worker. Use app commands when the
user wants to see a new tab or split, h0x-core for orchestration that need not change
the screen.

## Customize layouts, keys, or mods

First read `~/.config/h0x-ade/AGENTS.md` (or `$H0X_ADE_HOME/AGENTS.md` if
set). It is the installed guide to settings, layouts, commands and mods.
Read the generated `.d.ts` files beside it for full API details; do not edit
those files or the generated guide. The app rewrites them on start.

- Home defaults to `~/.config/h0x-ade`; `H0X_ADE_HOME` selects another.
- Mods live in `mods/<name>/` with `main.js` and optional `mod.json`.
  They are trusted JavaScript with command and network access.
  `"focusable": true` in `mod.json` lets `pane.go` move onto a copy; it receives
  `"focus"` from `nextCommand()` and focuses its own keyboard handle.
- Shipped mods belong to Hyper-0x: duplicate with `mod.clone` before editing.
  Shipped layouts likewise use `layout.clone` for a personal copy.
  Discover required arguments with `h0x-ade commands`.
- Save to reload. A broken save keeps the old version running and reports
  an error in `status`; a still-working screen is not proof the edit worked.
- Make only the requested change. Don't touch unrelated mods or settings.
- Use theme colors. Do not retain a mod's `cx` across callbacks; each
  callback receives its own. Native animations, not redraw timers, keep
  the window cheap to run. Root `on_size_change((size, cx) => …)` reports
  logical pixels after layout, including resizes without pointer movement.
  Optional `View.close(cx)` gets one bounded final call; start cleanup there,
  not in an earlier task. The installed guide explains its 250 ms quit budget
  and which cleanup commands go out before shutdown.

After every mod change:

```sh
h0x-ade check ~/.config/h0x-ade/mods/<name>
h0x-ade status
h0x-ade shot /tmp/mod.png   # then look at the picture
```

`check` loads the mod and renders it once. It exits nonzero with the exact
error. Its shared state starts empty and stays in memory; it leaves shared.json
untouched. Never call a mod done without a passing check. Then confirm it is
shown correctly in the running window with `shot`; don't claim a visual
check you haven't made.

`h0x-ade shot [file.png]` saves the window's current frame and prints its
absolute path (default: `h0x-shot.png` in your current folder). It is the
app's own rendering at full pixel size: terminals, images, overlays and
floats included, even when the window is covered or minimized. No screen
capture or permissions. It needs a running window that has drawn a frame;
`H0X_ADE_HOME` selects the window, as for `status`.

## The person's to-do lists

They are global Markdown files in `~/.config/h0x-ade/todo/` (or
`$H0X_ADE_HOME/todo/`). You may read and update them: `todo/<slug>.md` starts
with `# Name`, tasks are `- [ ]` / `- [x]`, steps are indented two spaces. Add
a new list as a file plus a `- [Name](slug.md)` line in `todo/lists.md`. The
open panel reloads live. Never delete a list unless asked.

## Problems and safety

If Hyper-0x misbehaves, `h0x-ade feedback "<what happened>"` drafts a report.
The person reviews and sends it; it does not silently send feedback.

Never experiment with pointer/key automation on the person's real display.
When developing the app on Linux, its `scripts/sandbox` provides an isolated
home, core and display: `up`, `do`, `status`, `shot`, then `down` when done.
Never stop a server or session you didn't start.
