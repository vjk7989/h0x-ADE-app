// A pane's title bar (the layout's pane header): the focused pane's is blue,
// the others gray. _ minimizes the tab to the taskbar (settle), [] maximizes
// the pane (zoom), x closes it. Double-click maximizes; right-click is the
// window menu.

import { div } from "gpui-kit";
import { panes, props, run, keys, home } from "h0x";
import { C, unit, root, titleBar, button, programIcon, icon, dosPath, openMenu } from "./kit.js";

export function paneTitle(p) {
  if (!p) return "";
  if (p.mod) return p.title || p.mod;
  const prog = p.program;
  if (!prog || prog.shell) return `DOS Prompt - ${dosPath(p.cwd, home())}`;
  const t = (p.title ?? "").trim();
  return t && t !== prog.name ? `${prog.name} - ${t}` : `${prog.name} - ${dosPath(p.cwd, home())}`;
}

// While only the main session shows: how many are hidden; a click brings them back.
function hiddenButton(u, p) {
  if (p?.hidden == null) return null;
  const key = keys().find((k) => k.action === "team.only")?.keys;
  const needs = p.needs_you ? ` - ${p.needs_you} needs you` : "";
  return button(u, `pw-team-${p.pane}`, `${p.hidden} hidden${needs} - Show`, () => run("team.only", { pane: p.pane }), {
    h: 14,
    tooltip: `Show the hidden sessions${key ? ` (${key})` : ""}`,
  });
}

export default class PaneWindow {
  init() {}

  render(_cx) {
    const u = unit();
    const id = props()?.pane;
    const p = panes().find((x) => x.pane === id);
    const active = Boolean(p?.focused);
    const zoomed = Boolean(p?.zoomed);
    const menu = () =>
      openMenu([
        { label: "&Restore", act: { run: ["pane.zoom", { pane: id }] }, disabled: !zoomed },
        { label: "Mi&nimize", act: { run: ["tab.settle", { id: p?.tab }] } },
        { label: "Ma&ximize", act: { run: ["pane.zoom", { pane: id }] }, disabled: zoomed },
        { sep: true },
        { label: "Split &Right", shortcut: "Ctrl+Shift+O", act: { run: ["pane.split", { direction: "right", pane: id }] } },
        { label: "Split &Down", shortcut: "Ctrl+Shift+E", act: { run: ["pane.split", { direction: "down", pane: id }] } },
        { sep: true },
        { label: "&Close", bold: true, shortcut: "Alt+F4", act: { run: ["pane.close", { pane: id }] } },
      ]);
    const bar = titleBar(u, {
      id: `pw-${id}`,
      fill: true,
      title: paneTitle(p),
      active,
      extra: hiddenButton(u, p),
      icon: p?.mod ? icon(u, "programs", 16) : programIcon(u, p?.program, 16),
      controls: [
        ["min", () => run("tab.settle", { id: p?.tab }), "Minimize"],
        [zoomed ? "restore" : "max", () => run("pane.zoom", { pane: id }), zoomed ? "Restore" : "Maximize"],
        ["close", () => run("pane.close", { pane: id }), "Close"],
      ],
      onClick: () => run("pane.focus", { pane: id }),
      onDouble: () => run("pane.zoom", { pane: id }),
      onRight: menu,
    });
    return root(u, div().size_full().flex().flex_col().bg(C.face).pb(u(1))).child(bar);
  }
}
