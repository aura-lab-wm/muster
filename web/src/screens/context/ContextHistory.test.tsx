import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ContextChange, ContextPoint } from "../../api/types";
import type { ContextView } from "../../api/types";
import { ChangeDetail, historyPropsEqual, pointAtChange } from "./ContextHistory";

const compaction: ContextChange = {
  id: 1,
  turn: 2,
  t: 1000,
  kind: "compaction",
  trigger: null,
  before: 8000,
  after: 2000,
  before_source: "reported",
  after_source: "observed",
  removed: [],
  retained: [],
  summarized: [],
  sections: [],
};
describe("compaction evidence", () => {
  it("keeps explicit summaries and preservation distinct from measured category changes", () => {
    const html = renderToStaticMarkup(
      <ChangeDetail
        event={{
          ...compaction,
          summarized: ["4 messages"],
          retained: ["2 messages"],
          sections: [{ id: "messages", before: 5000, after: 1500 }],
        }}
      />,
    );
    for (const text of [
      "Summarized",
      "4 messages",
      "Explicitly retained",
      "2 messages",
      "Changes between breakdowns",
      "3,500",
      "Observed tokens",
    ])
      expect(html).toContain(text);
    expect(html).not.toContain("<h4>Removed</h4>");
  });
  it("keeps a silent decrease distinct from a confirmed compaction and renders missing sizes", () => {
    const html = renderToStaticMarkup(<ChangeDetail event={{ ...compaction, kind: "decrease", before: null }} />);
    expect(html).toContain("No compaction event was reported");
    expect(html).toContain("Unavailable");
  });
  it("shows the actual kind of content explicitly cleared", () => {
    const html = renderToStaticMarkup(
      <ChangeDetail event={{ ...compaction, kind: "clearing", removed: ["3 tool results"] }} />,
    );
    expect(html).toContain("3 tool results");
    expect(html).toContain("What did the agent clear?");
  });
  it("maps an event to the next measurement in that turn, never another turn", () => {
    const p = (turn: number, t: number): ContextPoint => ({ turn, t, total: 2000, cache_read: null, trimmed: false });
    const points = [p(1, 900), p(2, 950), p(2, 1010), p(3, 1200)];
    expect(pointAtChange(points, compaction)).toBe(points[2]);
    expect(pointAtChange(points, { ...compaction, turn: 4 })).toBeUndefined();
  });
});

describe("redrawing the history only for its inputs", () => {
  const series: ContextPoint[] = [{ n: 1, turn: 1, t: 1, total: 10, cache_read: null, trimmed: false }];
  const view = { series, rev: 1, changed_at: 1 } as unknown as ContextView;
  const base = { navigationKey: 0, changes: { report: null, error: "", retry: () => {} }, view, turn: null, onTurn: () => {}, onTrajectory: () => {} };
  it("keeps the drawing when a push only moves a counter, and draws again when a point arrives", () => {
    expect(historyPropsEqual(base, { ...base, view: { ...view, rev: 2, changed_at: 9 } as ContextView })).toBe(true);
    expect(historyPropsEqual(base, { ...base, view: { ...view, series: [...series, { ...series[0], n: 2, total: 20 }] } as ContextView })).toBe(false);
    expect(historyPropsEqual(base, { ...base, view: null })).toBe(false);
  });
  it("draws again for every other input", () => {
    for (const next of [{ navigationKey: 1 }, { changes: { ...base.changes } }, { changeId: 4 }, { changeAt: 3 }, { turn: 2 }, { onTurn: () => {} }, { onTrajectory: () => {} }])
      expect(historyPropsEqual(base, { ...base, ...next }), JSON.stringify(Object.keys(next))).toBe(false);
  });
});
