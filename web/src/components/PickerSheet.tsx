import { useLayoutEffect, useRef, type KeyboardEvent, type ReactNode } from "react";
import { useEscape } from "./overlay";

/** Native modal focus containment plus the application's shared Escape ordering. */
export function PickerSheet({
  title,
  subtitle,
  close,
  children,
}: {
  title: string;
  subtitle?: string;
  close: () => void;
  children: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEscape(true, close);
  useLayoutEffect(() => {
    const el = dialog.current!;
    const from = document.activeElement as HTMLElement | null;
    el.showModal();
    const selected = el.querySelector<HTMLElement>('[role=radio][aria-checked=true], a[aria-current=true]');
    selected?.focus({ preventScroll: true });
    selected?.scrollIntoView({ block: "nearest" });
    return () => {
      el.close();
      if (from?.isConnected) from.focus({ preventScroll: true });
    };
  }, []);
  return (
    <dialog
      ref={dialog}
      className="picker-sheet"
      role="dialog"
      aria-label={title}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
      onClick={(e) => {
        if (e.target === dialog.current) close();
      }}
    >
      <div className="picker-inner">
        <header className="picker-head">
          <div className="picker-title-wrap">
            <h2>{title}</h2>
            {subtitle && <span className="picker-sub">{subtitle}</span>}
          </div>
          <button className="btn sm" type="button" onClick={close}>
            Done
          </button>
        </header>
        <div className="picker-content">{children}</div>
      </div>
    </dialog>
  );
}

export function radioKeys(e: KeyboardEvent<HTMLElement>) {
  if (!["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
  const buttons = [...e.currentTarget.querySelectorAll<HTMLButtonElement>('button[role=radio]:not(:disabled)')];
  if (!buttons.length) return;
  const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
  const direction = e.key === "ArrowUp" || e.key === "ArrowLeft" ? -1 : 1;
  const index =
    e.key === "Home"
      ? 0
      : e.key === "End"
        ? buttons.length - 1
        : (current + direction + buttons.length) % buttons.length;
  e.preventDefault();
  buttons[index].focus();
  buttons[index].click();
}
