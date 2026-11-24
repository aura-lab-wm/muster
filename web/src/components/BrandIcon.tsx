import { memo } from "react";
import { agentBrand, brandUrl, isGateway, modelBrand, providerBrand, serviceBrand, type Brand } from "../brand";

export type BrandKind = "agent" | "model" | "provider" | "service";

/** Decorative: the name is always written next to it. */
export interface BrandIconProps {
  kind: BrandKind;
  /** Agent id, model label or id, provider id or display label, or local service id. */
  id: string | null | undefined;
  /** What the monogram shows when there is no logo; defaults to `id`. */
  name?: string | null;
  /** 16-20 in lists, 22-28 in headers and cards. */
  size?: number;
}

function lookup(kind: BrandKind, id: string | null | undefined): Brand | null {
  if (kind === "agent") return agentBrand(id);
  if (kind === "model") return modelBrand(id);
  if (kind === "service") return serviceBrand(id);
  return providerBrand(id);
}

/** Small server glyph for the rocco GPU gateway. */
const ServerGlyph = memo(function ServerGlyph({ size }: { size: number }) {
  return (
    <span className="bi bi-glyph" style={{ width: size, height: size }} aria-hidden="true">
      <svg viewBox="0 0 16 16" width={size} height={size} fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round">
        <rect x="2" y="2.5" width="12" height="4.5" rx="1" />
        <rect x="2" y="9" width="12" height="4.5" rx="1" />
        <path d="M4.5 4.75h.01M4.5 11.25h.01" strokeLinecap="round" strokeWidth="1.8" />
      </svg>
    </span>
  );
});

export const BrandIcon = memo(function BrandIcon({ kind, id, name, size = 18 }: BrandIconProps) {
  const brand = lookup(kind, id);
  const url = brand ? brandUrl(brand.key) : null;
  if (brand && url) {
    if (!brand.mono) return <img className="bi bi-img" data-brand={brand.key} src={url} alt="" aria-hidden="true" width={size} height={size} />;
    // The mark is a mask over the current text colour, so it follows the theme.
    const m = `url("${url}")`;
    return <span className="bi bi-mono" aria-hidden="true" style={{ width: size, height: size, WebkitMaskImage: m, maskImage: m }} />;
  }
  if (kind === "provider" && (isGateway(id) || isGateway(name))) return <ServerGlyph size={size} />;
  const letter = ((name ?? id ?? "").trim().match(/[A-Za-z0-9]/)?.[0] ?? "?").toUpperCase();
  return <span className="bi bi-tile" aria-hidden="true" style={{ width: size, height: size, fontSize: Math.round(size * 0.56) }}>{letter}</span>;
});
