import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "../../api/client";
import { keepSame } from "../../api/query";
import type { ContextChangesReport } from "../../api/types";

export function useContextChanges(id: string, active: boolean, revision?: number, live?: boolean) {
  const [report, setReport] = useState<ContextChangesReport | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!active) return;
    let current = true;
    setError("");
    api.compactions(id).then(
      (result) => {
        // the same document again (a refetch after a push that moved nothing here) is the held one: nothing below redraws
        if (current) setReport((held) => keepSame(held, result));
      },
      (err) => {
        if (current) setError(err instanceof Error ? err.message : String(err));
      },
    );
    return () => {
      current = false;
    };
  }, [id, active, revision, live, attempt]);
  const retry = useCallback(() => setAttempt((n) => n + 1), []);
  // one object while nothing changed, so the history section below can be memoized on it
  return useMemo(() => ({ report, error, retry }), [report, error, retry]);
}

export type ChangesState = ReturnType<typeof useContextChanges>;
