import { describe, expect, it } from "vitest";
import { emptyView } from "./emptyView";

describe("which empty state the Sessions screen shows", () => {
  it("a session asked for by its link that is not in the history any more is 'gone', not 'no sessions'", () => {
    expect(emptyView("0270d97b-gone", [{ id: "dd88dbe0-mine" }])).toBe("gone");
    expect(emptyView("0270d97b-gone", [])).toBe("gone");
  });
  it("no link and no sessions at all is 'none'", () => {
    expect(emptyView(null, [])).toBe("none");
  });
  it("a session that is in the list shows no empty state", () => {
    expect(emptyView("dd88dbe0-mine", [{ id: "dd88dbe0-mine" }])).toBeNull();
    expect(emptyView(null, [{ id: "dd88dbe0-mine" }])).toBeNull();
  });
});
