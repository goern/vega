import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { terminals, panes, spaces, theme, run } from "herdr";

// Every live hc terminal on the machines this app shows, including the ones
// started with plain `hc run` that have no space and so no pane anywhere
// (vega-c8oj). Those get Peek (terminal.show, in place of the focused pane)
// and Open tab (terminal.keep: a tab in the selected space).
function terminalGroups(all, allPanes, allSpaces) {
  const shown = new Map(allPanes.filter(p => p.terminal).map(p => [p.terminal, p]));
  const spaceName = term => {
    const id = term.labels?.["herdr.space"];
    if (!id) return null;
    const slash = term.address.indexOf("/");
    const full = slash < 0 ? id : `${term.address.slice(0, slash)}/${id}`;
    return allSpaces.find(s => s.id === full)?.name ?? id;
  };
  const live = all.filter(t => t.state === "live" && !Object.hasOwn(t.labels ?? {}, "vega.window"));
  const unplaced = live.filter(t => !shown.has(t.address));
  const placed = new Map();
  for (const t of live.filter(t => shown.has(t.address))) {
    const name = spaceName(t) ?? "Other";
    if (!placed.has(name)) placed.set(name, []);
    placed.get(name).push({term: t, pane: shown.get(t.address)});
  }
  return {unplaced, placed: [...placed.entries()].sort((a, b) => a[0].localeCompare(b[0]))};
}

const label = t => t.name || t.template || t.argv?.[0]?.split(/[\\/]/).at(-1) || t.address;

export default class Terminals extends View {
  render() {
    const t = theme();
    const {unplaced, placed} = terminalGroups(terminals(), panes(), spaces());
    const button = (id, text, tip, action) => div().id(id).flex_none().px(6).py(1).rounded(4).text_color(t.accent)
      .hover(s => s.bg(t.hover)).tooltip(tip).on_click(() => action()).child(text);
    const heading = text => div().pt(8).pb(2).font_semibold().text_color(t.muted).child(text);
    const sub = term => [term.address, term.cwd, term.parent ? `↑ ${term.parent}` : null].filter(Boolean).join(" · ");
    return v_flex().size_full().min_h(0).bg(t.background).text_size(12).text_color(t.foreground)
      .child(h_flex().px(12).h(36).items_center().border_b(1).border_color(t.border)
        .child(div().flex_1().font_semibold().child("Terminals"))
        .child(div().text_color(t.dim).child(String(unplaced.length + placed.reduce((n, [, r]) => n + r.length, 0)))))
      .child(v_flex().id("terminals-list").flex_1().min_h(0).overflow_y_scroll().px(10).pb(10).gap(1)
        .child(heading(`Without space (${unplaced.length})`))
        .when(!unplaced.length, el => el.child(div().pl(4).text_color(t.dim).child("None: every terminal has a pane.")))
        .children(unplaced.map(term => v_flex().id(`unplaced-${term.address}`).flex_none().px(4).py(3).rounded(4).hover(s => s.bg(t.hover))
          .child(h_flex().gap(4).items_center()
            .child(div().w(7).h(7).rounded(4).flex_none().bg(t.working ?? t.accent))
            .child(div().flex_1().min_w(0).truncate().font_semibold().child(label(term)))
            .child(button(`peek-${term.address}`, "Peek", "Show it in place of the focused pane (again: back)", () => run("terminal.show", {terminal: term.address})))
            .child(button(`keep-${term.address}`, "Open tab", "Give it a tab in the selected space", () => run("terminal.keep", {terminal: term.address}))))
          .child(div().pl(11).truncate().text_color(t.dim).tooltip(sub(term)).child(sub(term)))))
        .children(placed.map(([name, rows]) => v_flex().flex_none().gap(1)
          .child(heading(`${name} (${rows.length})`))
          .children(rows.map(({term, pane}) => h_flex().id(`placed-${term.address}`).flex_none().gap(6).items_center().px(4).py(2).rounded(4)
            .hover(s => s.bg(t.hover)).tooltip(sub(term)).on_click(() => run("pane.focus", {pane: pane.pane}))
            .child(div().w(7).h(7).rounded(4).flex_none().bg(pane.focused ? t.accent : t.dim))
            .child(div().flex_1().min_w(0).truncate().child(label(term))))))));
  }
}
