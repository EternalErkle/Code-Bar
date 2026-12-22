import { useEffect, useRef, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { create } from "zustand";

interface Choice {
  id: string;
  label: string;
  tone?: "primary" | "danger";
}

interface ChoiceRequest {
  title: string;
  message: string;
  /// 第一项获得初始焦点
  choices: Choice[];
}

interface PendingChoice extends ChoiceRequest {
  resolve: (id: string | null) => void;
}

const useChoiceStore = create<{ pending: PendingChoice | null }>()(() => ({ pending: null }));

/// 返回所选项的 id；按 Esc 或被新的询问取代时返回 null。
export function askChoice(request: ChoiceRequest): Promise<string | null> {
  return new Promise((resolve) => {
    useChoiceStore.getState().pending?.resolve(null);
    useChoiceStore.setState({ pending: { ...request, resolve } });
  });
}

function settle(pending: PendingChoice, id: string | null) {
  useChoiceStore.setState({ pending: null });
  pending.resolve(id);
}

function moveFocus(container: HTMLElement, step: number) {
  const buttons = [...container.querySelectorAll("button")];
  const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
  buttons[(index + step + buttons.length) % buttons.length]?.focus();
}

export function ChoiceDialogHost() {
  const pending = useChoiceStore((s) => s.pending);
  const dialogRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!pending) return;
    const previous = document.activeElement;
    dialogRef.current?.querySelector("button")?.focus();
    return () => {
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, [pending]);

  if (!pending) return null;

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    event.stopPropagation();
    if (event.key === "Escape") {
      settle(pending, null);
    } else if (event.key === "Tab" || event.key === "ArrowRight" || event.key === "ArrowLeft") {
      event.preventDefault();
      moveFocus(event.currentTarget, event.key === "ArrowLeft" || event.shiftKey ? -1 : 1);
    }
  };

  return createPortal(
    <div style={{ position: "fixed", inset: 0, zIndex: 10000, display: "flex", alignItems: "center", justifyContent: "center", background: "rgba(0,0,0,0.35)" }}>
      <div
        ref={dialogRef}
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="ci-choice-title"
        aria-describedby="ci-choice-message"
        onKeyDown={handleKeyDown}
        style={{ width: 380, maxWidth: "90vw", padding: 18, borderRadius: 12, border: "1px solid var(--ci-border-med)", background: "var(--ci-overlay-bg)", boxShadow: "var(--ci-card-shadow-strong)", color: "var(--ci-text)" }}
      >
        <div id="ci-choice-title" style={{ fontSize: 13, fontWeight: 700, overflowWrap: "anywhere" }}>{pending.title}</div>
        <div id="ci-choice-message" style={{ marginTop: 8, fontSize: 12, lineHeight: 1.6, color: "var(--ci-text-muted)", overflowWrap: "anywhere" }}>{pending.message}</div>
        <div style={{ marginTop: 16, display: "flex", justifyContent: "flex-end", gap: 8 }}>
          {pending.choices.map((choice) => (
            <button
              key={choice.id}
              type="button"
              onClick={() => settle(pending, choice.id)}
              style={{
                padding: "6px 12px",
                borderRadius: 7,
                border: "1px solid var(--ci-border)",
                background: choice.tone === "primary" ? "var(--ci-accent)" : "var(--ci-btn-ghost-bg)",
                color: choice.tone === "primary" ? "#fff" : choice.tone === "danger" ? "var(--ci-deleted-text)" : "var(--ci-text)",
                fontSize: 12,
                fontWeight: 600,
                cursor: "pointer",
              }}
            >
              {choice.label}
            </button>
          ))}
        </div>
      </div>
    </div>,
    document.body,
  );
}
