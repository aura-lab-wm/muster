/** Billing classes (the server's `live::map_billing`) that charge nothing: a free route, this Mac, the GPU server. */
const NO_CHARGE = ["free", "local", "gpu"];

/**
 * The session Money panel's charged line. A metered session whose agent reported no cost (DSH
 * over ACP sends context only) is not "$0 from the ledger": its spend is in the meter ledger and
 * the Money screen counts it under Outside aura. An unpriced session (an endpoint whose billing is
 * unknown) or a class this screen does not know is an unknown amount, never "$0 · no charge".
 */
export function chargedLine(
  billing: string,
  cost: { charged_usd: number; est_usd: number } | null | undefined,
): { usd: number | null; note: string } {
  if (billing === "metered") {
    return cost ? { usd: cost.charged_usd, note: "charged · from the ledger" } : { usd: null, note: "not reported by the agent · counted under Outside aura on the Money screen" };
  }
  if (billing === "plan") return { usd: cost?.charged_usd ?? 0, note: "charged · on your plan" };
  if (NO_CHARGE.includes(billing)) return { usd: cost?.charged_usd ?? 0, note: "charged · no charge" };
  return { usd: null, note: "charge not known · this route's billing is unknown, so aura cannot say what it charged" };
}
