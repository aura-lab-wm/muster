import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { RoutesDoc } from "../api/types";

const cache = new Map<string, Promise<RoutesDoc>>();

export function loadRoutes(agent: string): Promise<RoutesDoc> {
  let p = cache.get(agent);
  if (!p) {
    p = api.routes(agent);
    p.catch(() => cache.delete(agent));
    cache.set(agent, p);
  }
  return p;
}

export function useRoutes(agent: string | null | undefined): RoutesDoc | null {
  const [doc, setDoc] = useState<RoutesDoc | null>(null);
  useEffect(() => {
    let live = true;
    setDoc(null);
    if (agent) loadRoutes(agent).then((d) => live && setDoc(d)).catch(() => undefined);
    return () => { live = false; };
  }, [agent]);
  return doc;
}
