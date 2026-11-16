/**
 * The session Money panel's charged line. A metered session whose agent reported no cost (DSH
 * over ACP sends context only) is not "$0 from the ledger": its spend is in the meter ledger and
 * the Money screen counts it under Outside aura.
 */
export function chargedLine(
  billing: string,
  cost: { charged_usd: number; est_usd: number } | null | undefined,
): { usd: number | null; note: string } {
  if (billing === "metered") {
    return cost ? { usd: cost.charged_usd, note: "charged · from the ledger" } : { usd: null, note: "not reported by the agent · counted under Outside aura on the Money screen" };
  }
  return { usd: cost?.charged_usd ?? 0, note: billing === "plan" ? "charged · on your plan" : "charged · no charge" };
}
