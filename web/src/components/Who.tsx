import { emailOfKey, maskEmail } from "../state/accounts";

/**
 * An email shown masked (first letter and the domain); the full address appears on hover or keyboard focus.
 * Only the operator's own local app renders it.
 */
export function Email({ value }: { value: string }) {
  return (
    <span className="em" tabIndex={0} aria-label={`email ${maskEmail(value)}, show full address on focus`}>
      <span className="em-m">{maskEmail(value)}</span>
      <span className="em-f">{value}</span>
    </span>
  );
}

/** An account's words (`AuraLAB (Team)`) with its email masked beside it when it has one. */
export function Who({ label, email, accountKey }: { label: string; email?: string | null; accountKey?: string | null }) {
  const e = email ?? emailOfKey(accountKey);
  const bare = e != null && label === maskEmail(e);
  return <span className="who-a"><span>{bare ? null : label}</span>{e && <>{bare ? null : " "}<Email value={e} /></>}</span>;
}
