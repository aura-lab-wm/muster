import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { BYTES_PER_TOKEN_X100, familyOf, newLive, perCallDriver, report, reportIsPerCall, streamText, textTokens, utf8Bytes, view, type Family, type Kind } from "./tokest";

// The same file the Rust twin (crates/muster-core/src/tokest.rs) reads: both must give these exact numbers.
interface Vectors {
  utf8_bytes_per_token_x100: Record<Family, number>;
  families: { model: string | null; agent: string | null; family: Family }[];
  texts: { text: string; bytes: number; tokens: Record<Family, number> }[];
  turns: { name: string; family: Family; per_call_agent: boolean; steps: ({ stream: [Kind, string] } | { usage: { output?: number | null; thought?: number | null; cost_usd?: number | null; context_size?: number | null } } | { expect: { out: number; think: number; estimated: boolean; think_estimated: boolean } })[] }[];
}
const V = JSON.parse(readFileSync(resolve(__dirname, "../../../tests/fixtures/tokest.json"), "utf8")) as Vectors;

describe("tokest: the shared vectors (C4)", () => {
  it("has the ratio table of the vectors file", () => {
    expect(BYTES_PER_TOKEN_X100).toEqual(V.utf8_bytes_per_token_x100);
  });

  it("picks the family of each model", () => {
    for (const c of V.families) expect([c.model, c.agent, familyOf(c.model, c.agent)]).toEqual([c.model, c.agent, c.family]);
  });

  it("counts UTF-8 bytes like TextEncoder and estimates each text", () => {
    for (const c of V.texts) {
      expect(utf8Bytes(c.text)).toBe(c.bytes);
      expect(utf8Bytes(c.text)).toBe(new TextEncoder().encode(c.text).length);
      for (const f of Object.keys(c.tokens) as Family[]) expect([c.text, f, textTokens(c.text, f)]).toEqual([c.text, f, c.tokens[f]]);
    }
  });

  it("follows every turn step by step", () => {
    for (const t of V.turns) {
      const c = newLive();
      t.steps.forEach((s, i) => {
        if ("stream" in s) streamText(c, s.stream[0], s.stream[1]);
        else if ("usage" in s) report(c, s.usage.output, s.usage.thought, reportIsPerCall(t.per_call_agent, s.usage.cost_usd, s.usage.context_size));
        else {
          const v = view(c, t.family);
          expect([t.name, i, { out: v.out, think: v.think, estimated: v.estimated, think_estimated: v.thinkEstimated }]).toEqual([t.name, i, s.expect]);
        }
      });
    }
  });
});

describe("tokest: the rest", () => {
  it("a lone surrogate is three bytes, as TextEncoder writes U+FFFD", () => {
    expect(utf8Bytes("a\ud800b")).toBe(new TextEncoder().encode("a\ud800b").length);
  });
  it("only the Claude stream driver reports per call", () => {
    expect(perCallDriver("claude", {})).toBe(true);
    expect(perCallDriver("fake", { claude_code_version: "0.0.0-fake" })).toBe(true);
    expect(perCallDriver("codex", { tools: 3 })).toBe(false);
    expect(perCallDriver("grok", null)).toBe(false);
  });
});
