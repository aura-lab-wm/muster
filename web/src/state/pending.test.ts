import { describe, expect, it } from "vitest";
import { createPending } from "./pending";

describe("createPending", () => {
  it("refuses a second start of the same key until it ends", () => {
    const p = createPending();
    expect(p.begin("allow")).toBe(true);
    expect(p.has("allow")).toBe(true);
    expect(p.begin("allow")).toBe(false);
    p.end("allow");
    expect(p.has("allow")).toBe(false);
    expect(p.begin("allow")).toBe(true);
  });
  it("keeps keys independent and lists what is in flight", () => {
    const p = createPending();
    p.begin("a"); p.begin("b");
    expect(p.keys().sort()).toEqual(["a", "b"]);
    p.end("a");
    expect(p.keys()).toEqual(["b"]);
    p.end("zzz"); // ending an unknown key is harmless
    expect(p.keys()).toEqual(["b"]);
  });
});
