import { memo, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent, type RefObject } from "react";
import { useDraggable, useDroppable } from "@dnd-kit/core";
import { ChevronDown, ChevronRight, File, Folder, FolderOpen } from "lucide-react";
import type { ExplorerEntry, ExplorerRow } from "../../store/explorerStore";
import type { ScmStatusKind } from "../../store/scmStore";
import { STATUS_DISPLAY } from "./fileStatus";

export const ROW_HEIGHT = 23;

export const rowId = (path: string) => `ci-explorer:${path}`;
export const rowIndent = (depth: number) => 8 + depth * 13;

export interface ExplorerRowActions {
  activate: (entry: ExplorerEntry) => void;
  pin: (entry: ExplorerEntry) => void;
  openMenu: (event: ReactMouseEvent, entry: ExplorerEntry) => void;
}

interface EntryRowProps {
  row: Extract<ExplorerRow, { type: "entry" }>;
  top: number;
  isOpen: boolean;
  isSelected: boolean;
  isDirty: boolean;
  isDropTarget: boolean;
  status: ScmStatusKind | null;
  actionsRef: RefObject<ExplorerRowActions>;
}

export const ExplorerEntryRow = memo(function ExplorerEntryRow({
  row, top, isOpen, isSelected, isDirty, isDropTarget, status, actionsRef,
}: EntryRowProps) {
  const { entry } = row;
  const isDir = entry.kind === "dir";
  const drag = useDraggable({ id: entry.path, data: { entry } });
  const drop = useDroppable({ id: `drop:${entry.path}`, data: { dir: isDir ? entry.path : row.parentPath } });
  const display = status ? STATUS_DISPLAY[status] : null;

  return (
    <div
      ref={(element) => {
        drag.setNodeRef(element);
        drop.setNodeRef(element);
      }}
      {...drag.listeners}
      id={rowId(entry.path)}
      role="treeitem"
      aria-level={row.depth + 1}
      aria-expanded={isDir ? isOpen : undefined}
      aria-selected={isSelected}
      className="ci-tree-row"
      data-ignored={row.ignored}
      data-drop-target={isDropTarget}
      title={entry.path}
      onClick={() => actionsRef.current.activate(entry)}
      onDoubleClick={() => actionsRef.current.pin(entry)}
      onContextMenu={(event) => actionsRef.current.openMenu(event, entry)}
      style={{ top, height: ROW_HEIGHT, paddingInlineStart: rowIndent(row.depth), opacity: drag.isDragging ? 0.4 : undefined }}
    >
      <span style={{ width: 12, display: "flex", flexShrink: 0, color: "var(--ci-text-dim)" }}>
        {isDir && (isOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} className="rtl:rotate-180" />)}
      </span>
      <span style={{ display: "flex", flexShrink: 0, color: "var(--ci-text-dim)" }}>
        {!isDir ? <File size={12} /> : isOpen ? <FolderOpen size={12} /> : <Folder size={12} />}
      </span>
      <span style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", color: display?.color }}>{entry.name}</span>
      {row.loading && <span style={{ color: "var(--ci-text-dim)" }}>…</span>}
      {isDirty && <span style={{ color: "var(--ci-accent)", fontSize: 10 }}>●</span>}
      {display && (
        <span style={{ width: 10, textAlign: "center", fontSize: 10, fontWeight: 700, color: display.color }}>
          {isDir ? "•" : display.letter}
        </span>
      )}
    </div>
  );
});

/// 内联新建 / 重命名。提交失败时保持打开，由 onSubmit 返回是否成功。
export function ExplorerNameInput({ top, depth, directory, initialName, label, onSubmit, onCancel }: {
  top: number;
  depth: number;
  directory: boolean;
  initialName: string;
  label: string;
  onSubmit: (name: string) => Promise<boolean>;
  onCancel: () => void;
}) {
  const [name, setName] = useState(initialName);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const settledRef = useRef(false);

  useEffect(() => {
    const input = inputRef.current;
    if (!input) return;
    input.focus();
    const dot = directory ? -1 : initialName.lastIndexOf(".");
    input.setSelectionRange(0, dot > 0 ? dot : initialName.length);
  }, [directory, initialName]);

  const submit = async () => {
    if (settledRef.current) return;
    const trimmed = name.trim();
    settledRef.current = true;
    if (!trimmed || trimmed === initialName) {
      onCancel();
      return;
    }
    if (await onSubmit(trimmed)) return;
    settledRef.current = false;
    inputRef.current?.focus();
  };

  return (
    <div style={{ position: "absolute", insetInline: 0, top, height: ROW_HEIGHT, display: "flex", alignItems: "center", gap: 5, boxSizing: "border-box", paddingInlineStart: rowIndent(depth) + 17, paddingInlineEnd: 8 }}>
      <span style={{ display: "flex", flexShrink: 0, color: "var(--ci-text-dim)" }}>
        {directory ? <Folder size={12} /> : <File size={12} />}
      </span>
      <input
        ref={inputRef}
        className="ci-text-input"
        style={{ height: 20, padding: "0 5px" }}
        value={name}
        aria-label={label}
        spellCheck={false}
        onChange={(event) => setName(event.target.value)}
        onBlur={() => void submit()}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.nativeEvent.isComposing) return;
          if (event.key === "Enter") void submit();
          if (event.key === "Escape") {
            settledRef.current = true;
            onCancel();
          }
        }}
      />
    </div>
  );
}
