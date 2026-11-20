import { useLayoutEffect, useRef, useState } from "react";

/** An element's client size, kept current by a rAF-throttled ResizeObserver (no state change when rounded integer size did not move). */
export function useSize<T extends HTMLElement>(): [React.RefObject<T>, { w: number; h: number }] {
  const ref = useRef<T>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    let rafId: number | null = null;
    const read = () => {
      const w = Math.round(el.clientWidth);
      const h = Math.round(el.clientHeight);
      setSize((s) => (s.w === w && s.h === h ? s : { w, h }));
    };
    read();
    if (typeof ResizeObserver === "undefined") return;
    const schedule = () => {
      if (rafId !== null) cancelAnimationFrame(rafId);
      if (typeof requestAnimationFrame === "undefined") {
        read();
        return;
      }
      rafId = requestAnimationFrame(() => {
        rafId = null;
        read();
      });
    };
    const ro = new ResizeObserver(schedule);
    ro.observe(el);
    return () => {
      if (rafId !== null) cancelAnimationFrame(rafId);
      ro.disconnect();
    };
  }, []);
  return [ref, size];
}
