import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowLeft, CaseSensitive, ChevronDown, ChevronRight, Regex, WholeWord, X } from "lucide-react";
import { useVirtualRows } from "../../hooks/useVirtualRows";
import { useAppI18n } from "../../i18n";
import { openFileAt } from "../../services/editorCommands";
import { describeFileError, toFileError } from "../../services/fileErrors";
import { useWorkbenchStore } from "../../store/workbenchStore";
import "../ui/workbench.css";

const ROW_HEIGHT = 22;
const SEARCH_DELAY = 250;

interface SearchMatch {
  line: number;
  column: number;
  length: number;
  preview: string;
  previewStart: number;
}

interface SearchResult {
  files: Array<{ path: string; matches: SearchMatch[] }>;
  truncated: boolean;
}

interface SearchOptions {
  caseSensitive: boolean;
  wholeWord: boolean;
  regex: boolean;
}

/// 切到文件树再回来时沿用上次的条件；结果不保留，重新搜索
let lastSearch: { query: string; options: SearchOptions } = {
  query: "",
  options: { caseSensitive: false, wholeWord: false, regex: false },
};

export function SearchPane({ sessionId }: { sessionId: string }) {
  const { t } = useAppI18n();
  const searchDir = useWorkbenchStore((s) => s.searchDir);
  const setSearchDir = useWorkbenchStore((s) => s.setSearchDir);
  const showExplorerFiles = useWorkbenchStore((s) => s.showExplorerFiles);
  const [query, setQuery] = useState(lastSearch.query);
  const [options, setOptions] = useState(lastSearch.options);
  const [result, setResult] = useState<SearchResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [searching, setSearching] = useState(false);
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(new Set());
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    inputRef.current?.select();
  }, [searchDir]);

  useEffect(() => {
    lastSearch = { query, options };
    if (!query) {
      setResult(null);
      setError(null);
      setSearching(false);
      return;
    }
    let stale = false;
    setSearching(true);
    const timer = window.setTimeout(() => {
      invoke<SearchResult>("search_session_files", { sessionId, relativeDir: searchDir, query, options })
        .then((next) => {
          if (stale) return;
          setResult(next);
          setCollapsed(new Set());
          setError(null);
          setSearching(false);
        })
        .catch((reason) => {
          if (stale || toFileError(reason).code === "cancelled") return;
          setResult(null);
          setError(describeFileError(reason));
          setSearching(false);
        });
    }, SEARCH_DELAY);
    return () => {
      stale = true;
      window.clearTimeout(timer);
      void invoke("cancel_session_search").catch(() => {});
    };
  }, [query, options, searchDir, sessionId]);

  const rows = useMemo(() => (result?.files ?? []).flatMap((file) => [
    { path: file.path, count: file.matches.length, match: null },
    ...(collapsed.has(file.path) ? [] : file.matches.map((match) => ({ path: file.path, count: 0, match }))),
  ]), [collapsed, result]);
  const { containerRef, start, end, totalHeight } = useVirtualRows(rows.length, ROW_HEIGHT);
  const matchCount = useMemo(() => (result?.files ?? []).reduce((sum, file) => sum + file.matches.length, 0), [result]);

  const toggleFile = (path: string) => setCollapsed((current) => {
    const next = new Set(current);
    if (!next.delete(path)) next.add(path);
    return next;
  });

  const optionButton = (key: keyof SearchOptions, label: string, icon: React.ReactNode) => (
    <button type="button" className="ci-tool-button" title={label} aria-label={label} aria-pressed={options[key]} onClick={() => setOptions({ ...options, [key]: !options[key] })}>{icon}</button>
  );

  const status = error
    ?? (searching
      ? t("explorer.searching")
      : result
      ? [
          matchCount === 0 ? t("explorer.noMatches") : t("explorer.searchSummary", { matches: matchCount, files: result.files.length }),
          result.truncated ? t("explorer.resultsTruncated") : "",
        ].filter(Boolean).join(" ")
      : null);

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 2, padding: "6px 8px" }}>
        <button type="button" className="ci-tool-button" title={t("explorer.backToFiles")} aria-label={t("explorer.backToFiles")} onClick={showExplorerFiles}>
          <ArrowLeft size={13} className="rtl:rotate-180" />
        </button>
        <input
          ref={inputRef}
          autoFocus
          className="ci-text-input"
          value={query}
          placeholder={t("explorer.searchInFiles")}
          aria-label={t("explorer.searchInFiles")}
          spellCheck={false}
          onChange={(event) => setQuery(event.target.value)}
        />
        {optionButton("caseSensitive", t("explorer.matchCase"), <CaseSensitive size={14} />)}
        {optionButton("wholeWord", t("explorer.wholeWord"), <WholeWord size={14} />)}
        {optionButton("regex", t("explorer.useRegex"), <Regex size={13} />)}
      </div>
      {searchDir && (
        <div style={{ display: "flex", alignItems: "center", gap: 4, padding: "0 12px 6px", fontSize: 10, color: "var(--ci-text-muted)" }}>
          <span style={{ minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{t("explorer.searchScope", { dir: searchDir })}</span>
          <button type="button" className="ci-tool-button" title={t("explorer.searchEverywhere")} aria-label={t("explorer.searchEverywhere")} onClick={() => setSearchDir("")}><X size={11} /></button>
        </div>
      )}
      {status && (
        <div role={error ? "alert" : "status"} style={{ padding: "0 12px 6px", fontSize: 10, lineHeight: 1.5, color: error ? "var(--ci-deleted-text)" : "var(--ci-text-dim)", overflowWrap: "anywhere" }}>{status}</div>
      )}
      <div ref={containerRef} style={{ flex: 1, minHeight: 0, overflowY: "auto", borderTop: "1px solid var(--ci-toolbar-border)", opacity: searching ? 0.6 : 1 }}>
        <div style={{ position: "relative", height: totalHeight }}>
          {rows.slice(start, end).map(({ path, count, match }, offset) => {
            const style = { top: (start + offset) * ROW_HEIGHT, height: ROW_HEIGHT, border: "none", textAlign: "start" as const };
            if (!match) {
              const split = path.lastIndexOf("/") + 1;
              return (
                <button key={path} type="button" className="ci-tree-row" aria-expanded={!collapsed.has(path)} title={path} onClick={() => toggleFile(path)} style={{ ...style, paddingInlineStart: 8 }}>
                  {collapsed.has(path) ? <ChevronRight size={12} className="rtl:rotate-180" /> : <ChevronDown size={12} />}
                  <span style={{ color: "var(--ci-text)", flexShrink: 0 }}>{path.slice(split)}</span>
                  <span style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", fontSize: 10, color: "var(--ci-text-dim)" }}>{path.slice(0, split)}</span>
                  <span style={{ fontSize: 10, color: "var(--ci-text-dim)" }}>{count}</span>
                </button>
              );
            }
            const matchEnd = match.previewStart + match.length;
            const target = { line: match.line, column: match.column, length: match.length };
            return (
              <button
                key={`${path}:${match.line}:${match.column}`}
                type="button"
                className="ci-tree-row"
                title={`${path}:${match.line}`}
                onClick={() => openFileAt(sessionId, path, target)}
                onDoubleClick={() => openFileAt(sessionId, path, target, false)}
                style={{ ...style, paddingInlineStart: 26 }}
              >
                <span dir="ltr" style={{ minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "pre", fontFamily: "monospace" }}>
                  {match.preview.slice(0, match.previewStart).trimStart()}
                  <mark style={{ background: "var(--ci-yellow-bg)", color: "var(--ci-text)", boxShadow: "0 0 0 1px var(--ci-yellow-bdr)" }}>{match.preview.slice(match.previewStart, matchEnd)}</mark>
                  {match.preview.slice(matchEnd)}
                </span>
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}
