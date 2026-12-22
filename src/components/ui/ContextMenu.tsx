import "./workbench.css";
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { createPortal } from "react-dom";

export type ContextMenuItem =
  | { label: string; shortcut?: string; danger?: boolean; onSelect: () => void }
  | "separator";

export interface ContextMenuState {
  x: number;
  y: number;
  items: ContextMenuItem[];
}

export function ContextMenu({ menu, onClose }: { menu: ContextMenuState; onClose: () => void }) {
  const ref = useRef<HTMLDivElement | null>(null);
  const [position, setPosition] = useState({ left: menu.x, top: menu.y });

  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    setPosition({
      left: Math.max(4, Math.min(menu.x, window.innerWidth - element.offsetWidth - 4)),
      top: Math.max(4, Math.min(menu.y, window.innerHeight - element.offsetHeight - 4)),
    });
    element.querySelector("button")?.focus();
  }, [menu]);

  useEffect(() => {
    const handlePointerDown = (event: PointerEvent) => {
      if (!ref.current?.contains(event.target as Node)) onClose();
    };
    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("blur", onClose);
    window.addEventListener("resize", onClose);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("blur", onClose);
      window.removeEventListener("resize", onClose);
    };
  }, [onClose]);

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    event.stopPropagation();
    if (event.key === "Escape" || event.key === "Tab") {
      event.preventDefault();
      onClose();
      return;
    }
    const buttons = [...event.currentTarget.querySelectorAll("button")];
    const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const target = event.key === "ArrowDown"
      ? (index + 1) % buttons.length
      : event.key === "ArrowUp"
      ? (index - 1 + buttons.length) % buttons.length
      : event.key === "Home"
      ? 0
      : event.key === "End"
      ? buttons.length - 1
      : null;
    if (target === null) return;
    event.preventDefault();
    buttons[target]?.focus();
  };

  return createPortal(
    <div
      ref={ref}
      role="menu"
      onKeyDown={handleKeyDown}
      onContextMenu={(event) => event.preventDefault()}
      style={{ position: "fixed", ...position, zIndex: 9000, minWidth: 190, padding: 4, borderRadius: 8, border: "1px solid var(--ci-border-med)", background: "var(--ci-overlay-bg)", boxShadow: "var(--ci-card-shadow-strong)" }}
    >
      {menu.items.map((item, index) => item === "separator" ? (
        <div key={index} role="separator" style={{ height: 1, margin: "4px 6px", background: "var(--ci-toolbar-border)" }} />
      ) : (
        <button
          key={index}
          type="button"
          role="menuitem"
          tabIndex={-1}
          className="ci-menu-item"
          onClick={() => {
            onClose();
            item.onSelect();
          }}
          style={{ color: item.danger ? "var(--ci-deleted-text)" : "var(--ci-text)" }}
        >
          <span>{item.label}</span>
          {item.shortcut && <span style={{ color: "var(--ci-text-dim)", fontSize: 10 }}>{item.shortcut}</span>}
        </button>
      ))}
    </div>,
    document.body,
  );
}
