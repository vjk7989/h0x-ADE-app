// What the Changes panel draws, apart from the diff itself; `p` is the panel.
import { div, svg } from "gpui-kit";
import { v_flex, h_flex, Input, Scrollbar } from "gpui-base";
import { ago } from "./git.js";

function button(id, label, t, press, on = true) {
  return div().id(id).h(24).px(8).flex_none().flex().items_center().rounded(6).border_1().border_color(t.border).text_size(11).text_color(on ? t.foreground : t.dim)
    .when(on, (e) => e.cursor_pointer().hover((s) => s.bg(t.hover))).on_click((_e, cx) => { if (on) press(cx); }).child(label);
}

function field(id, state, t) {
  return div().id(id).flex_1().min_w(0).h(28).px(8).flex().items_center().rounded(7).border_1().border_color(t.border).cursor_text()
    .on_mouse_down("left", (_e, cx) => cx.stop_propagation()).child(Input.new(state).h_full().text_size(12).text_color(t.foreground));
}

const tickBox = (id, ticked, t, press) => div().id(id).size(14).flex_none().flex().items_center().justify_center().rounded(4).border_1().border_color(t.border).text_size(10).cursor_pointer()
  .on_click((_e, cx) => press(cx)).child(ticked ? "✓" : "");

export function header(p, t, add, del) {
  const tab = (id, label) => div().id(`tab-${id}`).h(26).px(8).flex_none().flex().items_center().rounded(7).text_size(12).cursor_pointer()
    .when(p.tab === id && !p.menu, (e) => e.bg(t.selected)).when(p.tab !== id, (e) => e.text_color(t.muted)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => p.showTab(id, cx)).child(label);
  const head = h_flex().h(42).flex_none().px(8).gap(4).items_center().border_b(1).border_color(t.border);
  if (!p.root) head.child(div().px(6).font_semibold().child("Changes")).child(div().flex_1());
  else head.child(h_flex().flex_1().min_w(0).child(h_flex().id("branch-button").h(26).min_w(0).px(6).gap(6).items_center().rounded(7).cursor_pointer()
      .when(Boolean(p.menu), (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => p.toggleMenu(cx))
      .child(svg("mods/workspace-chrome/git-branch.svg").size(13).flex_none().text_color(t.dim))
      .child(div().min_w(0).truncate().font_semibold().child(p.head?.label ?? ""))
      .when(p.head?.branch === null, (e) => e.child(div().flex_none().text_size(10).text_color(t.dim).child("not on a branch")))))
    .child(tab("changes", `Changes ${p.files.length}`)).child(tab("history", "History"));
  return head.child(div().flex_none().text_size(11).text_color(t.ansi2).child(`+${add}`)).child(div().flex_none().text_size(11).text_color(t.ansi1).child(`−${del}`));
}

// The row about the other copy of the project, for example on GitHub.
export function remoteRow(p, t) {
  const r = p.remote;
  if (!r || !p.head) return null;
  const { upstream, gone, ahead, behind } = r, busy = !p.busy, branch = p.head?.branch;
  const text = !r.name ? "Only on this computer" : !branch ? "Not on a branch, so there is nothing to send" : !p.hasHead ? "Commit first, then press Send"
    : !upstream ? "Not sent yet" : gone ? "The branch on the other side is gone" : ahead && behind ? `Both sides have new commits: ${behind} to get, ${ahead} to send`
    : ahead || behind ? [behind ? `${behind} to get` : "", ahead ? `${ahead} to send` : ""].filter(Boolean).join(" · ") : `Up to date with ${upstream}`;
  const line = h_flex().flex_wrap().gap(6).items_center().child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.muted).child(text));
  if (!r.name) line.child(button("connect", "Connect to GitHub", t, (cx) => p.askLink(cx), busy));
  else if (branch && p.hasHead) {
    if (upstream && !gone) {
      if (ahead && behind) line.child(button("merge-them", "Merge them", t, (cx) => p.mergeThem(cx), busy));
      line.child(button("get", p.busy === "get" ? "Getting…" : "Get", t, (cx) => p.get(cx), busy));
    }
    line.child(button("send", p.busy === "send" ? "Sending…" : p.sendFailed ? "Send again" : "Send", t, (cx) => p.send(cx), busy));
  }
  if (r.name && branch && (!upstream || p.sendFailed)) line.child(button("change-link", "Change link", t, (cx) => p.askLink(cx), busy));
  const row = v_flex().flex_none().px(10).py(6).gap(6).border_b(1).border_color(t.border).child(line);
  if (p.linking) row.child(h_flex().gap(6).child(field("link", p.link, t)).child(button("link-save", "Connect", t, (cx) => p.connect(cx), busy)))
    .child(div().text_size(11).text_color(t.dim).child("You can make an empty repository at github.com/new."));
  return row;
}

export function mergeRow(p, t) {
  return h_flex().flex_none().px(10).py(6).gap(6).items_center().border_b(1).border_color(t.border)
    .child(div().flex_1().min_w(0).text_size(11).text_color(t.ansi1).child("A merge is not finished"))
    .child(button("cancel-merge", "Cancel merge", t, (cx) => p.cancelMerge(cx), !p.busy));
}

// The question before something that cannot simply be taken back.
export function askBar(p, t) {
  return v_flex().flex_none().px(10).py(8).gap(6).border_t(1).border_color(t.border)
    .child(div().text_size(12).child(p.asking.text))
    .child(h_flex().flex_wrap().gap(6)
      .child(button("ask-yes", p.asking.yes, t, (cx) => p.confirmed(cx), !p.busy))
      .child(button("ask-no", "Keep", t, (cx) => { p.asking = null; cx.notify(); })));
}

export function identityForm(p, t) {
  return v_flex().flex_none().px(10).py(8).gap(6).border_t(1).border_color(t.border)
    .child(h_flex().child(field("identity-name", p.who, t)))
    .child(h_flex().child(field("identity-email", p.email, t)))
    .child(h_flex().gap(6).child(button("identity-save", "Save and commit", t, (cx) => p.saveIdentity(cx), !p.busy)));
}

export function problemView(p, t) {
  const { kind, text, why, fix } = p.problem;
  return v_flex().id("changes-problem").flex_1().min_h(0).overflow_y_scroll().p(14).gap(10).items_start()
    .child(div().w_full().child(text))
    .when(Boolean(fix), (e) => e.child(div().w_full().text_size(11).text_color(t.muted).child(fix)))
    .when(Boolean(why), (e) => e.child(div().w_full().text_color(t.muted).child(why)))
    .when(kind === "none" && !why, (e) => e.child(div().id("start-version-control").h(32).px(14).flex().items_center().rounded(8).bg(t.solid).text_color(t.solid_foreground).text_size(12).cursor_pointer()
      .on_click((_e, cx) => p.start(cx)).child(p.busy ? "Starting…" : "Start version control")));
}

function branchRow(p, b, t) {
  const current = !b.remote && b.name === p.head?.branch, picked = p.picked === b.name && !b.remote;
  const row = h_flex().h(28).flex_none().gap(4).items_center().rounded(7).when(current, (e) => e.bg(t.selected))
    .child(h_flex().id(`branch-${b.name}`).flex_1().min_w(0).h(28).px(8).gap(8).items_center().rounded(7).cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => p.switchTo(b, cx))
      .child(div().w(10).flex_none().text_color(t.ansi2).child(current ? "✓" : ""))
      .child(div().flex_1().min_w(0).truncate().child(b.name))
      .when(Boolean(b.track), (e) => e.child(div().flex_none().text_size(10).text_color(t.dim).child(b.track)))
      .when(Boolean(b.worktree) && !current, (e) => e.child(div().flex_none().text_size(10).text_color(t.dim).child("in another work copy"))));
  if (!b.remote) row.child(div().id(`branch-more-${b.name}`).w(24).h(24).flex_none().flex().items_center().justify_center().rounded(6).cursor_pointer().hover((s) => s.bg(t.hover))
    .on_click((_e, cx) => { p.picked = picked ? null : b.name; p.confirm = null; cx.notify(); }).child("⋯"));
  const into = p.head?.branch ?? p.head?.label;
  return v_flex().flex_none().child(row).when(picked, (e) => e.child(h_flex().flex_wrap().pl(26).py(4).gap(6)
    .child(button("branch-rename", "Rename", t, (cx) => p.askName(b.name, cx), !p.busy))
    .when(!current, (a) => a.child(button("branch-merge", `Merge into ${into}`, t, (cx) => p.merge(b.name, cx), !p.busy))
      .child(button("branch-delete", p.confirm === b.name ? "Press again to delete" : "Delete", t, (cx) => p.remove(b.name, cx), !p.busy)))));
}

export function branchView(p, t) {
  const all = p.branches?.list ?? [], find = all.length > 10 ? p.filter.value().trim().toLowerCase() : "";
  const found = find ? all.filter((b) => b.name.toLowerCase().includes(find)) : all;
  const local = found.filter((b) => !b.remote), remote = found.filter((b) => b.remote);
  const heading = (text) => div().flex_none().px(8).pt(8).pb(2).text_size(10).text_color(t.dim).child(text);
  const note = (text) => div().flex_none().px(8).py(4).text_size(11).text_color(t.dim).child(text);
  return v_flex().id("changes-branches").flex_1().min_h(0).overflow_y_scroll().p(6)
    .child(h_flex().flex_none().gap(6).pb(4).when(all.length > 10, (e) => e.child(field("branch-filter", p.filter, t)))
      .when(all.length <= 10, (e) => e.child(div().flex_1()))
      .child(button("new-branch", "New branch", t, (cx) => p.askName(null, cx), !p.busy)))
    .when(Boolean(p.naming), (e) => e.child(v_flex().flex_none().pb(4).gap(4)
      .child(note(p.naming.from ? `New name for ${p.naming.from}` : "Name of the new branch, starting from the current commit"))
      .child(h_flex().gap(6).child(field("branch-name", p.name, t))
        .child(button("branch-save", p.naming.from ? "Rename" : "Create", t, (cx) => p.saveName(cx), !p.busy)))))
    .when(Boolean(p.branchError), (e) => e.child(div().flex_none().px(8).text_size(11).text_color(t.ansi1).child(`Cannot list the branches: ${p.branchError}`)))
    .when(!p.branches && !p.branchError, (e) => e.child(note("Loading branches…")))
    .when(local.length > 0, (e) => e.child(heading("Branches")).children(local.map((b) => branchRow(p, b, t))))
    .when(remote.length > 0, (e) => e.child(heading("Remote branches")).children(remote.map((b) => branchRow(p, b, t))))
    .when(Boolean(find) && !found.length, (e) => e.child(note("No branch has that name")))
    .when(Boolean(p.branches?.cut), (e) => e.child(note("Showing the first 300 branches")));
}

export function historyList(p, t) {
  const commits = p.history?.commits ?? [], now = Date.now();
  const text = p.historyError ? `Cannot read the history: ${p.historyError}` : !p.history ? "Loading history…" : !commits.length ? "No commits yet" : null;
  const row = (c) => v_flex().id(`commit-${c.id}`).h(44).flex_none().px(8).justify_center().rounded(7).cursor_pointer().when(p.openCommit === c.id, (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => p.pickCommit(c.id, cx))
    .child(h_flex().min_w(0).gap(4).child(div().flex_1().min_w(0).truncate().child(c.subject))
      .children(c.refs.slice(0, 3).map((ref) => div().max_w(90).flex_none().truncate().px(4).rounded(4).border_1().border_color(t.border).text_size(10).text_color(t.muted).child(ref))))
    .child(div().truncate().text_size(11).text_color(t.dim).child(`${c.author} · ${ago(c.time, now)}`));
  const rows = commits.map((c, i) => i || !p.history.undoable ? row(c)
    : v_flex().flex_none().child(row(c)).child(h_flex().px(8).pb(4).child(button("undo-commit", "Undo last commit", t, (cx) => p.undo(c, cx), !p.busy))));
  return div().flex_1().min_h(44).max_h(commits.length * 44 + 80).relative().border_b(1).border_color(t.border)
    .child(v_flex().id("changes-history").absolute().inset_0().overflow_y_scroll().p(6)
      .when(Boolean(text), (e) => e.child(div().p(8).text_color(p.historyError ? t.ansi1 : t.dim).child(text)))
      .children(rows)
      .when(Boolean(p.history?.more), (e) => e.child(h_flex().flex_none().p(6).justify_center().child(button("history-more", "Show more", t, (cx) => p.showMore(cx))))))
    .child(Scrollbar.vertical("changes-history").absolute().inset_0());
}

export function tickAll(p, t) {
  const count = p.files.filter((f) => !p.unticked.has(f.path)).length, all = count === p.files.length;
  return h_flex().flex_none().px(14).py(4).gap(8).items_center().border_b(1).border_color(t.border)
    .child(tickBox("tick-all", all, t, (cx) => p.toggleAll(cx)))
    .child(div().flex_1().text_size(11).text_color(t.dim).child(all ? "All files" : `${count} of ${p.files.length} files`));
}

export function fileList(p, t) {
  const canDiscard = p.hasHead && !p.merging;
  // overflow_y_scrollbar() wraps the list, so its flex sizing never reached the panel's layout.
  return div().flex_1().min_h(44).max_h(p.files.length * 28 + 12).relative().border_b(1).border_color(t.border)
    .child(v_flex().id("changes-list").absolute().inset_0().overflow_y_scroll().p(6).children(p.files.map((f) => {
      const parts = f.path.split("/"), name = parts.pop();
      const row = h_flex().id(`change-${f.path}`).flex_1().min_w(0).h(28).px(8).gap(8).items_center().rounded(7).cursor_pointer().when(p.open === f.path, (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => p.pick(f.path, cx))
        .child(div().w(14).text_size(11).text_color(f.status === "A" ? t.ansi2 : f.status === "D" ? t.ansi1 : f.status === "U" ? t.ansi1 : t.blocked).child(f.status))
        .child(h_flex().flex_1().min_w(0).child(div().text_color(t.dim).truncate().child(parts.length ? parts.join("/") + "/" : "")).child(div().max_w(260).min_w(0).truncate().child(name)))
        .when(f.add > 0, (e) => e.child(div().text_size(11).text_color(t.ansi2).child(`+${f.add}`))).when(f.del > 0, (e) => e.child(div().text_size(11).text_color(t.ansi1).child(`−${f.del}`)));
      const line = h_flex().flex_none().gap(4).items_center().child(tickBox(`tick-${f.path}`, !p.unticked.has(f.path), t, (cx) => p.toggle(f.path, cx))).child(row);
      // Only a file Git already has can be put back.
      if (canDiscard && !f.gone && (f.status === "M" || f.status === "D")) line.child(div().id(`discard-${f.path}`).size(22).flex_none().flex().items_center().justify_center().rounded(6).text_color(t.dim).cursor_pointer().hover((s) => s.bg(t.hover))
        .on_click((_e, cx) => p.discard(f.path, cx)).child("↺"));
      return line;
    })).when(!p.files.length, (e) => e.child(div().p(8).text_color(t.dim).child(p.error || (p.loading ? "Loading changes…" : p.root ? "No uncommitted changes" : "No folder")))))
    .child(Scrollbar.vertical("changes-list").absolute().inset_0());
}
