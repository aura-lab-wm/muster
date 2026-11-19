import { useEffect, useState } from "react";
import { api } from "../../api/client";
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
        if (current) setReport(result);
      },
      (err) => {
        if (current) setError(err instanceof Error ? err.message : String(err));
      },
    );
    return () => {
      current = false;
    };
  }, [id, active, revision, live, attempt]);
  return { report, error, retry: () => setAttempt((n) => n + 1) };
}

export type ChangesState = ReturnType<typeof useContextChanges>;
