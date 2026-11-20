import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ContextChange, ContextPoint } from "../../api/types";
import { ChangeDetail, pointAtChange } from "./ContextHistory";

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
