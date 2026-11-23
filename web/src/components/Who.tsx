import { maskEmail } from "../state/accounts";

/** An email, masked (first letter and the domain). The API sends no full address, so there is nothing to reveal. */
export function Email({ value }: { value: string }) {
  const masked = maskEmail(value);
  return <span className="em" title={masked}>{masked}</span>;
}

/**
 * An account's words (`AURA Lab (Team)`) with its masked email beside it when it has one. `accountKey` is accepted for
 * callers that hold only a plan window's account (key and label); a key never holds an address, so it adds nothing shown.
 */
export function Who({ label, email }: { label: string; email?: string | null; accountKey?: string | null }) {
  const e = email ? maskEmail(email) : null;
  const bare = e != null && label === e;
  return (
    <span className="who-a">
      {!bare && <span>{label}</span>}
      {e && (
        <>
          {!bare && " "}
          <Email value={e} />
        </>
      )}
    </span>
  );
}
