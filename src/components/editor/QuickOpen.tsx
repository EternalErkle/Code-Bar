import { useDeferredValue, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { useAppI18n } from "../../i18n";
import { openFile, openFileAt } from "../../services/editorCommands";
import { rankPaths } from "../../services/fuzzyMatch";
import { useEditorStore } from "../../store/editorStore";
import { refreshFileIndex, useFileIndexStore } from "../../store/fileIndexStore";
import "../ui/workbench.css";

const MAX_RESULTS = 60;

export function QuickOpen({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const { t } = useAppI18n();
  const index = useFileIndexStore();
  const [input, setInput] = useState("");
  const [selected, setSelected] = useState(0);
  const listRef = useRef<HTMLDivElement | null>(null);
  const [previousFocus] = useState(() => document.activeElement);

  useEffect(() => {
    void refreshFileIndex(sessionId);
  }, [sessionId]);

  const lineMatch = /^(.*):(\d+)$/.exec(input.trim());
  const query = useDeferredValue(lineMatch?.[1] ?? input);
  const results = useMemo(() => {
    if (query.trim()) return rankPaths(index.paths, query, MAX_RESULTS);
    // 还没输入时先给出已打开的文件
    const open = Object.values(useEditorStore.getState().tabsById)
      .filter((tab) => tab.sessionId === sessionId && tab.viewMode === "code")
      .map((tab) => tab.path)
      .reverse();
    return [...new Set([...open, ...index.paths.slice(0, MAX_RESULTS)])].slice(0, MAX_RESULTS);
  }, [index.paths, query, sessionId]);

  useEffect(() => setSelected(0), [query]);
  useEffect(() => {
    listRef.current?.children[selected]?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  const cancel = () => {
    onClose();
    if (previousFocus instanceof HTMLElement) previousFocus.focus();
  };

  const open = (path: string | undefined, preview: boolean) => {
    if (!path) return;
    onClose();
    if (lineMatch) openFileAt(sessionId, path, { line: Number(lineMatch[2]), column: 0, length: 0 }, preview);
    else openFile(sessionId, path, preview, true, "command");
  };

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    event.stopPropagation();
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") {
      cancel();
    } else if (event.key === "Enter") {
      event.preventDefault();
      open(results[selected], !event.ctrlKey);
    } else if ((event.key === "ArrowDown" || event.key === "ArrowUp") && results.length > 0) {
      event.preventDefault();
      setSelected((selected + (event.key === "ArrowDown" ? 1 : -1) + results.length) % results.length);
    }
  };

  const status = index.error
    ?? (results.length > 0
      ? index.truncated ? t("explorer.indexTruncated") : null
      : index.loading ? t("common.loading") : t("explorer.noMatches"));

  return createPortal(
    <div
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) cancel();
      }}
      style={{ position: "fixed", inset: 0, zIndex: 8000, display: "flex", justifyContent: "center", alignItems: "flex-start", paddingTop: 60 }}
    >
      <div
        role="dialog"
        aria-label={t("explorer.quickOpen")}
        onKeyDown={handleKeyDown}
        style={{ width: 560, maxWidth: "90vw", maxHeight: "60vh", display: "flex", flexDirection: "column", padding: 8, borderRadius: 10, border: "1px solid var(--ci-border-med)", background: "var(--ci-overlay-bg)", boxShadow: "var(--ci-card-shadow-strong)" }}
      >
        <input
          autoFocus
          className="ci-text-input"
          style={{ height: 30, fontSize: 13 }}
          value={input}
          onChange={(event) => setInput(event.target.value)}
          placeholder={t("explorer.quickOpenPlaceholder")}
          role="combobox"
          aria-expanded="true"
          aria-controls="ci-quick-open-list"
          aria-activedescendant={results.length > 0 ? `ci-quick-open-${selected}` : undefined}
          spellCheck={false}
        />
        <div ref={listRef} id="ci-quick-open-list" role="listbox" style={{ marginTop: 6, overflowY: "auto", minHeight: 0 }}>
          {results.map((path, position) => {
            const split = path.lastIndexOf("/") + 1;
            return (
              <div
                key={path}
                id={`ci-quick-open-${position}`}
                role="option"
                aria-selected={position === selected}
                onPointerMove={() => setSelected(position)}
                onClick={() => open(path, true)}
                style={{ display: "flex", alignItems: "baseline", gap: 8, padding: "5px 8px", borderRadius: 5, cursor: "pointer", background: position === selected ? "var(--ci-accent-bg)" : "transparent", whiteSpace: "nowrap" }}
              >
                <span style={{ fontSize: 12, color: "var(--ci-text)" }}>{path.slice(split)}</span>
                <span style={{ fontSize: 10, color: "var(--ci-text-dim)", overflow: "hidden", textOverflow: "ellipsis" }}>{path.slice(0, split)}</span>
              </div>
            );
          })}
        </div>
        {status && <div role="status" style={{ padding: "6px 8px 2px", fontSize: 11, color: "var(--ci-text-dim)" }}>{status}</div>}
      </div>
    </div>,
    document.body,
  );
}
