import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "./client";

afterEach(() => vi.unstubAllGlobals());

describe("doctor", () => {
  it("asks to run the check again with the flag spelling the server parses (refresh=true)", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (u: string) => {
      urls.push(u);
      return { ok: true, json: async () => ({}) } as Response;
    });
    await api.doctor(true);
    await api.doctor();
    expect(urls).toEqual(["api/v1/doctor?refresh=true", "api/v1/doctor"]);
  });
});
