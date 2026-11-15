import { describe, expect, it } from "vitest";
import { createAnswers } from "./answers";

describe("answers cache", () => {
  it("a slow older request finishing last does not overwrite newer data (visits A, B, C)", () => {
    const a = createAnswers();
    const visitA = a.begin("money:7d"); // slow
    const visitB = a.begin("money:7d");
    expect(a.commit("money:7d", visitB, "newer")).toBe(true);
    expect(a.commit("money:7d", visitA, "older")).toBe(false); // A finishes afterwards
    expect(a.get("money:7d")).toBe("newer"); // so visit C paints the newer answer
  });
  it("keys are independent", () => {
    const a = createAnswers();
    const x = a.begin("x");
    a.begin("y");
    expect(a.commit("x", x, 1)).toBe(true);
  });
});
