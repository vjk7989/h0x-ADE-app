# Shared state in labels

Hyper-0x ADE clients (the desktop app, the phone app, a terminal UI) share two
things through h0x-core terminal labels: which agents a person has seen,
and which are pinned. Look at an agent on one client and it stops being
"done" on all of them; pin it on one and it's pinned everywhere.

Labels live on the terminal, so this state ends with it. Every client
already gets them: `events.subscribe` snapshots carry `labels` and `turn`,
and each `labels` event carries the whole map. Remote terminals
(`mac/t7`) work the same way.

Clients that don't know these labels keep working: everything here is
optional, and a missing label falls back to what the client did before.

## `h0x.seen=<turn>`: the last turn a person looked at

`turn` is core's counter: it goes up each time the terminal stops working.

Showing an agent:

1. `blocked` or `error`: needs you.
2. `working`: working.
3. Otherwise (`idle`, `done`, ...): **done** when `turn > h0x.seen`,
   else **idle**.

With no `h0x.seen` label, use your own seen rules for that terminal.
A missing label is not `0`.

Writing it:

- When a person is looking at an agent, write `h0x.seen=<turn>`. Write
  only to raise it, and also when it's missing (so terminals started
  elsewhere join).
- "Looking" means really in front of someone: the window or app in the
  foreground and that agent drawn on screen (a peek or a floating view
  counts; a pane covered by another terminal doesn't). A screen left on in an empty room
  shouldn't clear everyone's "done".
- Write once per turn while it stays on screen, not on every update: then
  a "mark unread" from another client isn't overruled by a screen nobody
  watches. Looking again later raises it again.
- A turn ends with a `status` event first, then a `turn` event. Decide on
  the `turn` event.
- Mark unread is the one lower write: `h0x.seen=<turn - 1>`. At turn 0
  nothing has finished yet, so there is nothing to mark.
- A terminal a client starts gets `h0x.seen=0`.

Last writer wins. Turn counts observed progress: an agent that goes from
blocked to idle without working again keeps its turn.

How long a done row stays in place while you look at it is up to each
client.

## `h0x.pinned=1`: pinned

Present and non-empty: pinned. Unpin by writing it empty
(`h0x.pinned=`), which removes it. Pinned agents go first, in the
client's usual order.

In the desktop app, mods pin with `terminal.pin {terminal, pinned}` and
read `pinned` from `agents()`; they never write the label themselves.

## `h0x.name=<text>`: the name a person gave

One line, at most 64 characters. Shown instead of the name the terminal was
started with. Written empty to remove it. In the desktop app, mods write it
with `terminal.rename {terminal, name}`.

## `h0x.agent=<key>`: the agent a terminal was started for

Set once when a client starts a terminal for a known agent: its key in
the programs table (`claude`, `codex`, ...), read from the command as
asked for, not from the shell it runs in. Plain shells and other
programs get no label.

## Adding more

Labels suit small values that change at human speed. Use the `h0x.`
prefix. Bigger or app-wide state belongs in documents (`doc.get`,
`doc.set`), and state for one device stays on that device.

## `h0x.session=claude:<uuid>`: the Claude log this terminal owns

Set at launch on a local terminal that Hyper-0x starts as Claude Code
(`claude --session-id <uuid>`, or the explicit id of the person's own
`--session-id`/`--resume`). Usage reads only that session's log, never one
picked by folder or time. No label: nothing is read.

## Token Saver is an environment flag, not a label

A Claude Code terminal that Hyper-0x starts (local or on another machine)
gets `H0X_TOKEN_SAVER=1` (Token Saver on) or `H0X_TOKEN_SAVER=0` (off) in its
environment. The core's `claude` shim reads it and adds the hooks itself
(`--settings`), unless the person gave their own `--settings`, which always
wins (ADR-129). There is no `h0x.ts` label any more, and the app puts no
settings in the launch's argv.

In the same way, with "Show new sessions beside the one that started them"
switched off (`sessions_beside`), a terminal gets `H0X_SESSIONS_HINT=0`: the
core then doesn't tell its agent how to open more sessions. It applies to
terminals started after the change.
