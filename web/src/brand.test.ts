import { describe, expect, it } from "vitest";
import { agentBrand, brandUrl, isGateway, modelBrand, providerBrand, serviceBrand } from "./brand";

const key = (b: { key: string } | null) => b?.key ?? null;

describe("agentBrand", () => {
  it("maps the known agent ids", () => {
    expect(key(agentBrand("claude"))).toBe("claudecode-color");
    expect(key(agentBrand("codex"))).toBe("codex-color");
    expect(agentBrand("grok")).toEqual({ key: "grok", mono: true });
    expect(key(agentBrand("agy"))).toBe("antigravity-color");
    expect(key(agentBrand("qwen"))).toBe("qwen-color");
    expect(key(agentBrand("kimi"))).toBe("kimi-color");
    expect(agentBrand("copilot")).toEqual({ key: "githubcopilot", mono: true });
    expect(key(agentBrand("muse"))).toBe("metaai-color");
  });
  it("has no logo for dsh or unknown ids", () => {
    expect(agentBrand("dsh")).toBeNull();
    expect(agentBrand("nope")).toBeNull();
    expect(agentBrand(undefined)).toBeNull();
  });
});

describe("modelBrand", () => {
  it("recognises families case-insensitively", () => {
    expect(key(modelBrand("Opus 5.5"))).toBe("claude-color");
    expect(key(modelBrand("claude-sonnet-5-5"))).toBe("claude-color");
    expect(key(modelBrand("Haiku"))).toBe("claude-color");
    expect(modelBrand("gpt-6-astra")).toEqual({ key: "openai", mono: true });
    expect(key(modelBrand("o3-mini"))).toBe("openai");
    expect(key(modelBrand("gpt-5-codex"))).toBe("openai");
    expect(key(modelBrand("Gemini 3 Pro"))).toBe("gemini-color");
    // the ids an agent offers over ACP, as the route rack shows them
    expect(key(modelBrand("gemini-4-carbon-medium"))).toBe("gemini-color");
    expect(key(modelBrand("claude-opus-5-5-high"))).toBe("claude-color");
    expect(key(modelBrand("grok-4.7-build-fast"))).toBe("grok");
    expect(key(modelBrand("Gemma-3-27b"))).toBe("gemma-color");
    expect(key(modelBrand("grok-4.7"))).toBe("grok");
    expect(key(modelBrand("Qwen3.8-27B"))).toBe("qwen-color");
    expect(key(modelBrand("kimi-k2"))).toBe("kimi-color");
    expect(key(modelBrand("GLM-5.3"))).toBe("zhipu-color");
    expect(key(modelBrand("Llama 3.1 70B"))).toBe("meta-color");
    expect(key(modelBrand("mistral-large"))).toBe("mistral-color");
    expect(key(modelBrand("InternVL3"))).toBe("internlm-color");
    expect(key(modelBrand("internlm2"))).toBe("internlm-color");
  });
  it("does not match inside other words", () => {
    expect(modelBrand("secgpt-pentest")).toBeNull();
    expect(modelBrand("Whiterabbitneo-70b")).toBeNull();
    expect(modelBrand("foo3")).toBeNull();
    expect(modelBrand("")).toBeNull();
    expect(modelBrand(null)).toBeNull();
  });
  it("prefers the answering family over a claude- id prefix", () => {
    expect(key(modelBrand("claude-rocco-qwen38-flash-next"))).toBe("qwen-color");
  });
});

describe("providerBrand", () => {
  it("maps ids and display labels", () => {
    expect(providerBrand("anthropic")).toEqual({ key: "anthropic", mono: true });
    expect(key(providerBrand("Anthropic plan"))).toBe("anthropic");
    expect(key(providerBrand("OpenAI"))).toBe("openai");
    expect(key(providerBrand("ChatGPT plan"))).toBe("openai");
    expect(key(providerBrand("google"))).toBe("google-color");
    expect(key(providerBrand("xAI"))).toBe("xai");
    expect(key(providerBrand("moonshot"))).toBe("moonshot");
    expect(key(providerBrand("Alibaba"))).toBe("alibaba-color");
    expect(key(providerBrand("GitHub"))).toBe("github");
    expect(key(providerBrand("meta"))).toBe("meta-color");
    expect(key(providerBrand("Ollama cloud"))).toBe("ollama");
    expect(key(providerBrand("Mac Ollama"))).toBe("ollama");
    expect(key(providerBrand("NEAR AI"))).toBe("near");
    expect(providerBrand("this Mac")).toEqual({ key: "apple", mono: true });
    expect(key(providerBrand("local"))).toBe("apple");
  });
  it("has no logo for abliteration.ai, rocco and vague labels", () => {
    expect(providerBrand("abliteration.ai")).toBeNull();
    expect(providerBrand("rocco")).toBeNull();
    expect(providerBrand("metered")).toBeNull();
    expect(providerBrand("vendor plan")).toBeNull();
    expect(providerBrand(undefined)).toBeNull();
  });
  it("knows the gateway", () => {
    expect(isGateway("rocco")).toBe(true);
    expect(isGateway("Rocco GPU")).toBe(true);
    expect(isGateway("Anthropic")).toBe(false);
  });
});

describe("serviceBrand", () => {
  it("maps local services and companion tools", () => {
    expect(serviceBrand("agent-patcher")).toEqual({ key: "agent-patcher-color", mono: false });
    expect(serviceBrand("agent_patcher")).toEqual({ key: "agent-patcher-color", mono: false });
    expect(serviceBrand("hub")).toEqual({ key: "hub", mono: true });
    expect(serviceBrand("meter_front_door")).toEqual({ key: "meter", mono: true });
    expect(serviceBrand("nope")).toBeNull();
  });
});

describe("brandUrl", () => {
  it("resolves every mapped key to a bundled svg", () => {
    for (const k of ["claudecode-color", "codex-color", "grok", "antigravity-color", "qwen-color", "kimi-color", "githubcopilot", "metaai-color", "gemini-color", "claude-color", "openai", "gemma-color", "zhipu-color", "meta-color", "mistral-color", "internlm-color", "anthropic", "google-color", "xai", "moonshot", "alibaba-color", "github", "ollama", "near", "apple", "agent-patcher-color", "hub", "meter"]) {
      expect(brandUrl(k), k).toBeTruthy();
    }
    expect(brandUrl("nope")).toBeNull();
  });
});
