import { useEffect } from "react";
import { showExplorerSearch } from "../../services/workbenchCommands";
import { useSettingsStore } from "../../store/settingsStore";
import { type ClaudeSession } from "../../store/sessionStore";
import { useWorkbenchStore } from "../../store/workbenchStore";
import { ChoiceDialogHost } from "../ui/ChoiceDialog";
import { QuickOpen } from "./QuickOpen";

/// 工作台级的浮层与快捷键：Ctrl+P 快速打开，Ctrl+Shift+F 在文件中搜索。
export function EditorOverlays({ session }: { session: ClaudeSession | null }) {
  const quickOpenSessionId = useWorkbenchStore((s) => s.quickOpenSessionId);
  const setQuickOpenSession = useWorkbenchStore((s) => s.setQuickOpenSession);
  const settingsOpen = useSettingsStore((s) => s.settingsOpen);
  const sessionId = session?.id ?? null;

  useEffect(() => {
    if (!sessionId || settingsOpen) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
      // 终端里的 Ctrl+P 属于 shell / CLI
      if (event.target instanceof Element && event.target.closest(".xterm")) return;
      const key = event.key.toLowerCase();
      if (key === "p" && !event.shiftKey) {
        event.preventDefault();
        setQuickOpenSession(sessionId);
      } else if (key === "f" && event.shiftKey) {
        event.preventDefault();
        setQuickOpenSession(null);
        showExplorerSearch(sessionId);
      }
    };
    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [sessionId, settingsOpen, setQuickOpenSession]);

  return (
    <>
      {quickOpenSessionId && quickOpenSessionId === sessionId && (
        <QuickOpen sessionId={quickOpenSessionId} onClose={() => setQuickOpenSession(null)} />
      )}
      <ChoiceDialogHost />
    </>
  );
}
