import { oneDark } from "@codemirror/theme-one-dark";
import { EditorView } from "@codemirror/view";
import { useSyncExternalStore } from "react";
import { useSettingsStore } from "../../store/settingsStore";

const LIGHT_THEME = EditorView.theme({
  "&": {
    backgroundColor: "var(--ci-code-bg)",
    color: "var(--ci-text)",
  },
  ".cm-content": {
    caretColor: "var(--ci-accent)",
  },
  ".cm-gutters": {
    backgroundColor: "var(--ci-surface)",
    color: "var(--ci-text-dim)",
    borderRight: "1px solid var(--ci-toolbar-border)",
  },
  ".cm-activeLine": {
    backgroundColor: "rgba(0,122,255,0.06)",
  },
  ".cm-activeLineGutter": {
    backgroundColor: "rgba(0,122,255,0.08)",
  },
});

export const BASE_THEME = EditorView.theme({
  "&": { height: "100%", fontSize: "12px" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "'JetBrains Mono', 'Fira Code', 'SF Mono', Consolas, monospace" },
});

const systemDark = window.matchMedia("(prefers-color-scheme: dark)");

function onSystemThemeChange(notify: () => void) {
  systemDark.addEventListener("change", notify);
  return () => systemDark.removeEventListener("change", notify);
}

export function useEditorTheme() {
  const systemIsDark = useSyncExternalStore(onSystemThemeChange, () => systemDark.matches);
  const mode = useSettingsStore((s) => s.settings.theme);
  const dark = mode === "dark" || (mode === "system" && systemIsDark);
  return dark ? oneDark : LIGHT_THEME;
}
