import type { KeyboardEvent } from "react";

/// Arrow-key navigation for a role="tablist" element. Moves focus to the neighbouring tab
/// and activates it through its own click handler.
export function handleTabListKeyDown(event: KeyboardEvent<HTMLElement>) {
  const tabs = [...event.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]')];
  const index = tabs.indexOf(event.target as HTMLElement);
  if (index < 0) return;

  const forward = getComputedStyle(event.currentTarget).direction === "rtl" ? "ArrowLeft" : "ArrowRight";
  const backward = forward === "ArrowRight" ? "ArrowLeft" : "ArrowRight";
  const next = event.key === forward ? (index + 1) % tabs.length
    : event.key === backward ? (index - 1 + tabs.length) % tabs.length
    : event.key === "Home" ? 0
    : event.key === "End" ? tabs.length - 1
    : -1;
  if (next < 0) return;

  event.preventDefault();
  tabs[next].focus();
  tabs[next].click();
}
