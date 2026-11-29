// Official brand marks for agents, models and providers. Pure lookups: a function returns the key of a
// bundled SVG (or null when there is no official logo); `brandUrl` turns a key into the asset URL.
// Icons: Lobe Icons (MIT) and Simple Icons (CC0); see public/licenses. A key ending in "-color" is a colour
// mark; the others are single-colour marks drawn in the current text colour.

export interface Brand { key: string; mono: boolean }

const urls = import.meta.glob("./assets/brands/*.svg", { eager: true, query: "?url", import: "default" }) as Record<string, string>;

/** The asset URL of a brand key, or null when the key is unknown. */
export function brandUrl(key: string): string | null {
  return urls[`./assets/brands/${key}.svg`] ?? null;
}

const mk = (key: string): Brand => ({ key, mono: !key.endsWith("-color") });

const AGENTS: Record<string, string> = {
  claude: "claudecode-color",
  codex: "codex-color",
  grok: "grok",
  agy: "antigravity-color",
  qwen: "qwen-color",
  kimi: "kimi-color",
  copilot: "githubcopilot",
  muse: "metaai-color",
};

/** An agent by its id (`claude`, `codex`, ...). `dsh` and unknown ids have no official logo. */
export function agentBrand(id: string | null | undefined): Brand | null {
  const k = id ? AGENTS[id.trim().toLowerCase()] : undefined;
  return k ? mk(k) : null;
}

// The more specific model families first, so "claude-rocco-qwen" shows the model that answers.
const MODELS: [RegExp, string][] = [
  [/qwen|qwq/, "qwen-color"],
  [/kimi/, "kimi-color"],
  [/glm/, "zhipu-color"],
  [/llama/, "meta-color"],
  // Muse is Meta's own model family (Muse Spark, Wonder, Ember): the Meta mark, as for Llama.
  [/\bmuse-/, "meta-color"],
  [/mistral/, "mistral-color"],
  [/intern(vl|lm)/, "internlm-color"],
  [/gemma/, "gemma-color"],
  [/gemini/, "gemini-color"],
  [/grok/, "grok"],
  [/opus|sonnet|haiku|claude/, "claude-color"],
  [/\bgpt|\bo\d|codex/, "openai"],
];

/** A model family by its label or id, case-insensitive. Anything else has no official logo. */
export function modelBrand(label: string | null | undefined): Brand | null {
  const s = (label ?? "").toLowerCase();
  if (!s) return null;
  for (const [re, key] of MODELS) if (re.test(s)) return mk(key);
  return null;
}

const PROVIDERS: [RegExp, string][] = [
  [/anthropic/, "anthropic"],
  [/openai|chatgpt/, "openai"],
  [/google/, "google-color"],
  [/\bxai\b|x\.ai/, "xai"],
  [/moonshot/, "moonshot"],
  [/alibaba/, "alibaba-color"],
  [/github/, "github"],
  [/\bmeta\b/, "meta-color"],
  [/ollama/, "ollama"],
  [/\bnear\b/, "near"],
  [/this mac|\bmac\b|\bmlx\b|\blocal\b|apple/, "apple"],
];

/** Where it runs, by provider id or display label ("Anthropic plan", "NEAR AI", "this Mac"). */
export function providerBrand(idOrLabel: string | null | undefined): Brand | null {
  const s = (idOrLabel ?? "").toLowerCase();
  if (!s) return null;
  for (const [re, key] of PROVIDERS) if (re.test(s)) return mk(key);
  return null;
}

const SERVICES: Record<string, string> = {
  "agent-patcher": "agent-patcher-color",
  agent_patcher: "agent-patcher-color",
  patcher: "agent-patcher-color",
  hub: "hub",
  meter_front_door: "meter",
  meter: "meter",
};

/** Local Muster services & companion tools (`agent-patcher`, `hub`, `meter_front_door`). */
export function serviceBrand(id: string | null | undefined): Brand | null {
  const k = id ? SERVICES[id.trim().toLowerCase()] : undefined;
  return k ? mk(k) : null;
}

/** The rocco GPU gateway has no logo; it is drawn as a small server glyph. */
export function isGateway(idOrLabel: string | null | undefined): boolean {
  return /\brocco\b/i.test(idOrLabel ?? "");
}
