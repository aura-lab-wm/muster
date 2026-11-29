import { usd } from "../format";
/** Billing classes (the server's `live::map_billing`) that charge nothing: a free route, this Mac, the GPU server. */
const NO_CHARGE = ["free", "local", "gpu"];

/**
 * The session Money panel's charged line. A metered session whose agent reported no cost (DSH
 * over ACP sends context only) is not "$0 from the ledger": its spend is in the meter ledger and
 * the Money screen counts it under Outside Partita. An unpriced session (an endpoint whose billing is
 * unknown) or a class this screen does not know is an unknown amount, never "$0 · no charge".
 */
export function chargedLine(
  billing: string,
  cost: { charged_usd: number; est_usd: number } | null | undefined,
): { usd: number | null; note: string } {
  if (billing === "metered") {
    return cost ? { usd: cost.charged_usd, note: "charged · from the ledger" } : { usd: null, note: "not reported by the agent · counted under Outside Partita on the Money screen" };
  }
  if (billing === "plan") return { usd: cost?.charged_usd ?? 0, note: "charged · on your plan" };
  if (NO_CHARGE.includes(billing)) return { usd: cost?.charged_usd ?? 0, note: "charged · no charge" };
  return { usd: null, note: "charge not known · this route's billing is unknown, so Partita cannot say what it charged" };
}

/**
 * Today's charged total as every surface shows it: the amount and, when the server says the total is a floor, its
 * own words for why (`note`). One place, so the top bar, Routes, Start and the menu bar cannot disagree.
 */
export function chargedToday(money: { charged: { total_usd: number; incomplete?: boolean; incomplete_note?: string | null } } | null | undefined): { text: string; note: string | null } {
  if (!money) return { text: "–", note: null };
  const note = money.charged.incomplete === true ? (money.charged.incomplete_note ?? "Incomplete: part of this period is not in the meter's ledger, so this total may be low.") : null;
  return { text: usd(money.charged.total_usd), note };
}
