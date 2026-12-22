import { memo, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { type DiffHunk, type DiffLine } from "../store/sessionStore";
import { useAppI18n } from "../i18n";

/// 与 scm.css 中 .diff-row 和 .diff-hunk 的高度一致
const ROW_HEIGHT = 20;
/// 行数不多时全部渲染，跨屏选择和复制照常可用；超过后只渲染可见部分
const WINDOW_THRESHOLD = 1000;
const OVERSCAN = 30;

type Row = { hunk: DiffHunk } | { line: DiffLine };

/// 只渲染可见行时，横向滚动范围不能随内容变化，因此按最长行估算
function columnCount(text: string) {
  let columns = 0;
  for (const char of text) {
    columns += char === "\t" ? 4 : char.charCodeAt(0) > 0x2e7f ? 2 : 1;
  }
  return columns;
}

const LineRow = memo(function LineRow({ line, noNewline }: { line: DiffLine; noNewline: string }) {
  return (
    <div className={`diff-row ${line.type}`}>
      <span className="diff-no">{line.oldLineNo ?? ""}</span>
      <span className="diff-no">{line.newLineNo ?? ""}</span>
      <span className="diff-sign">{line.type === "added" ? "+" : line.type === "deleted" ? "-" : " "}</span>
      <span style={{ paddingInline: 8 }}>
        {line.content}
        {line.noNewline && <span className="scm-dim" style={{ userSelect: "none" }}>  {noNewline}</span>}
      </span>
    </div>
  );
});

export function DiffViewer({ hunks, renderHunkActions }: {
  hunks: DiffHunk[];
  renderHunkActions?: (hunkId: string) => ReactNode;
}) {
  const { t } = useAppI18n();
  const containerRef = useRef<HTMLDivElement>(null);
  const [viewport, setViewport] = useState({ top: 0, height: 800 });

  const { rows, columns } = useMemo(() => {
    const rows: Row[] = [];
    let columns = 0;
    for (const hunk of hunks) {
      rows.push({ hunk });
      for (const line of hunk.lines) {
        rows.push({ line });
        columns = Math.max(columns, columnCount(line.content));
      }
    }
    return { rows, columns };
  }, [hunks]);
  const windowed = rows.length > WINDOW_THRESHOLD;

  useEffect(() => {
    const container = containerRef.current;
    if (!container || !windowed) return;
    const update = () => setViewport({ top: container.scrollTop, height: container.clientHeight });
    const observer = new ResizeObserver(update);
    observer.observe(container);
    container.addEventListener("scroll", update, { passive: true });
    return () => {
      observer.disconnect();
      container.removeEventListener("scroll", update);
    };
  }, [windowed]);

  const first = windowed ? Math.max(0, Math.floor(viewport.top / ROW_HEIGHT) - OVERSCAN) : 0;
  const last = windowed ? Math.ceil((viewport.top + viewport.height) / ROW_HEIGHT) + OVERSCAN : rows.length;

  return (
    <div ref={containerRef} className="diff-view" tabIndex={0}>
      <div style={{ height: rows.length * ROW_HEIGHT, width: `calc(${columns}ch + 140px)`, minWidth: "100%" }}>
        <div style={{ transform: first > 0 ? `translateY(${first * ROW_HEIGHT}px)` : undefined }}>
          {rows.slice(first, last).map((row, index) => "line" in row
            ? <LineRow key={first + index} line={row.line} noNewline={t("diff.noNewline")} />
            : (
              // 行号会随滚动复用，内容指纹才能让“确认丢弃”留在原来的 hunk 上
              <div key={row.hunk.id ?? `hunk-${first + index}`} className="diff-hunk">
                <div className="diff-hunk-inner" style={{ width: "min(100%, 100cqw)" }}>
                  <span className="scm-grow" style={{ flex: "0 1 auto" }}>{row.hunk.header}</span>
                  {row.hunk.id && renderHunkActions?.(row.hunk.id)}
                </div>
              </div>
            ))}
        </div>
      </div>
    </div>
  );
}
