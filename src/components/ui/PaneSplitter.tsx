import { useRef, type KeyboardEvent, type PointerEvent as ReactPointerEvent } from "react";
import { useAppI18n } from "../../i18n";

const KEY_STEP = 16;

/// Vertical splitter that sizes the pane on one side of it.
/// Works with the pointer, the arrow keys and Home/End, and mirrors itself in RTL layouts.
export function PaneSplitter({ label, value, min, max, pane, onChange }: {
  label: string;
  value: number;
  min: number;
  max: number;
  /// Which neighbour `value` measures.
  pane: "start" | "end";
  onChange: (value: number) => void;
}) {
  const { isRtl } = useAppI18n();
  const dragRef = useRef<{ startX: number; startValue: number; next: number; frame: number | null } | null>(null);
  // Moving right grows a start pane in LTR; each of the other cases flips the sign once.
  const sign = (pane === "start" ? 1 : -1) * (isRtl ? -1 : 1);
  const clamp = (next: number) => Math.min(max, Math.max(min, Math.round(next)));

  const handlePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    dragRef.current = { startX: event.clientX, startValue: value, next: value, frame: null };
  };

  const handlePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag) return;
    drag.next = clamp(drag.startValue + (event.clientX - drag.startX) * sign);
    // Each change writes to a persisted store, so apply at most one per frame.
    drag.frame ??= requestAnimationFrame(() => {
      drag.frame = null;
      onChange(drag.next);
    });
  };

  const handlePointerEnd = () => {
    const drag = dragRef.current;
    if (!drag) return;
    dragRef.current = null;
    if (drag.frame !== null) cancelAnimationFrame(drag.frame);
    if (drag.next !== value) onChange(drag.next);
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const next = {
      ArrowRight: value + KEY_STEP * sign,
      ArrowLeft: value - KEY_STEP * sign,
      Home: min,
      End: max,
    }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    onChange(clamp(next));
  };

  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      aria-valuenow={value}
      aria-valuemin={min}
      aria-valuemax={max}
      tabIndex={0}
      title={label}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerEnd}
      onPointerCancel={handlePointerEnd}
      onKeyDown={handleKeyDown}
      style={{
        width: 10,
        marginInlineStart: -5,
        marginInlineEnd: -5,
        cursor: "col-resize",
        zIndex: 3,
        touchAction: "none",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        flexShrink: 0,
      }}
    >
      <div style={{ width: 2, height: "100%", background: "var(--ci-toolbar-border)", borderRadius: 999 }} />
    </div>
  );
}
