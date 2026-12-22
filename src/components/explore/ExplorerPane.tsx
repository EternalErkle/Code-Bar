import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { DndContext, DragOverlay, PointerSensor, pointerWithin, useDroppable, useSensor, useSensors, type DragEndEvent, type DragOverEvent } from "@dnd-kit/core";
import { useShallow } from "zustand/react/shallow";
import { ChevronsDownUp, Eye, EyeOff, FilePlus, FolderPlus, RefreshCw, Search, X } from "lucide-react";
import { useVirtualRows } from "../../hooks/useVirtualRows";
import { useAppI18n } from "../../i18n";
import { loadDirectory, openFile } from "../../services/editorCommands";
import { copyAbsolutePath, createEntry, renameEntry, revealInFileManager, trashEntry } from "../../services/fileCommands";
import { describeFileError } from "../../services/fileErrors";
import { showExplorerSearch } from "../../services/workbenchCommands";
import { useEditorBufferStore } from "../../store/editorBufferStore";
import { buildTabId } from "../../store/editorStore";
import { buildExplorerRows, joinPath, parentPathOf, useExplorerStore, visibleDirectories, type ExplorerEntry, type ExplorerRow } from "../../store/explorerStore";
import { refreshFileIndex, useFileIndexStore } from "../../store/fileIndexStore";
import { type ClaudeSession } from "../../store/sessionStore";
import { askChoice } from "../ui/ChoiceDialog";
import { ContextMenu, type ContextMenuItem, type ContextMenuState } from "../ui/ContextMenu";
import { ExplorerEntryRow, ExplorerNameInput, ROW_HEIGHT, rowId, rowIndent, type ExplorerRowActions } from "./ExplorerRowView";
import { useFileStatus } from "./fileStatus";
import "../ui/workbench.css";

const EMPTY_PATHS: string[] = [];
const MAX_FILTER_RESULTS = 500;
const EXPAND_ON_HOVER_DELAY = 700;

type Edit =
  | { type: "create"; dir: string; directory: boolean }
  | { type: "rename"; entry: ExplorerEntry };

type DisplayRow = ExplorerRow | { type: "create"; key: string; depth: number; dir: string; directory: boolean };

/// 把筛选出的路径重建成一棵全部展开的树
function buildFilterRows(paths: string[]): ExplorerRow[] {
  const children = new Map<string, Map<string, ExplorerEntry>>();
  const add = (path: string, kind: ExplorerEntry["kind"]) => {
    const parent = parentPathOf(path);
    const siblings = children.get(parent) ?? new Map<string, ExplorerEntry>();
    if (!children.has(parent)) {
      children.set(parent, siblings);
      if (parent) add(parent, "dir");
    }
    siblings.set(path, { name: path.slice(parent ? parent.length + 1 : 0), path, kind });
  };
  paths.forEach((path) => add(path, "file"));

  const rows: ExplorerRow[] = [];
  const walk = (dir: string, depth: number) => {
    [...(children.get(dir)?.values() ?? [])]
      .sort((a, b) => a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === "dir" ? -1 : 1)
      .forEach((entry) => {
        rows.push({ type: "entry", key: entry.path, entry, depth, parentPath: dir, ignored: false, loading: false });
        if (entry.kind === "dir") walk(entry.path, depth + 1);
      });
  };
  walk("", 0);
  return rows;
}

function withEditRow(rows: ExplorerRow[], edit: Edit | null): DisplayRow[] {
  if (edit?.type !== "create") return rows;
  const parentIndex = rows.findIndex((row) => row.type === "entry" && row.entry.path === edit.dir);
  const parent = rows[parentIndex];
  const input: DisplayRow = { type: "create", key: "create", depth: parent ? parent.depth + 1 : 0, dir: edit.dir, directory: edit.directory };
  return [...rows.slice(0, parentIndex + 1), input, ...rows.slice(parentIndex + 1)];
}

function RootDropArea({ children }: { children: React.ReactNode }) {
  const { setNodeRef } = useDroppable({ id: "drop-root", data: { dir: "" } });
  return <div ref={setNodeRef} style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}>{children}</div>;
}

export function ExplorerPane({
  session,
  onRefreshDiff,
}: {
  session: ClaudeSession;
  onRefreshDiff: (sessionId?: string | null, options?: { reloadExplorer?: boolean }) => void;
}) {
  const { t, isRtl } = useAppI18n();
  const sessionId = session.id;
  const statusOf = useFileStatus(session);

  // 只订阅未保存的 tab id：订阅整张缓冲区表会让每次按键都重渲染文件树
  const dirtyTabIds = useEditorBufferStore(useShallow((s) =>
    Object.keys(s.buffersByTabId).filter((id) => s.buffersByTabId[id]?.dirty)));
  const directories = useExplorerStore((s) => s.directoriesBySession[sessionId]);
  const expandedDirs = useExplorerStore((s) => s.expandedDirsBySession[sessionId] ?? EMPTY_PATHS);
  const selectedPath = useExplorerStore((s) => s.selectedPathBySession[sessionId] ?? null);
  const reveal = useExplorerStore((s) => s.revealBySession[sessionId]);
  const showIgnored = useExplorerStore((s) => s.showIgnored);
  const { setSelectedPath, toggleDir, setExpandedDirs, setShowIgnored, releaseDirectories } = useExplorerStore.getState();

  const [filter, setFilter] = useState("");
  const [edit, setEdit] = useState<Edit | null>(null);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [dragged, setDragged] = useState<ExplorerEntry | null>(null);
  const [dropDir, setDropDir] = useState<string | null>(null);
  const treeRef = useRef<HTMLDivElement | null>(null);

  const query = filter.trim().toLowerCase().replace(/\\/g, "/");
  const filtering = query.length > 0;
  const fileIndex = useFileIndexStore();
  const expandedSet = useMemo(() => new Set(expandedDirs), [expandedDirs]);
  const { rows, filterTruncated } = useMemo(() => {
    if (!filtering) {
      return { rows: withEditRow(buildExplorerRows(directories, expandedSet, showIgnored), edit), filterTruncated: false };
    }
    const matches = fileIndex.paths.filter((path) => path.toLowerCase().includes(query));
    return {
      rows: withEditRow(buildFilterRows(matches.slice(0, MAX_FILTER_RESULTS)), edit),
      filterTruncated: matches.length > MAX_FILTER_RESULTS || fileIndex.truncated,
    };
  }, [directories, edit, expandedSet, fileIndex.paths, fileIndex.truncated, filtering, query, showIgnored]);

  const { containerRef, start, end, totalHeight, scrollToRow, isRowVisible } = useVirtualRows(rows.length, ROW_HEIGHT);
  const selectedIndex = useMemo(
    () => rows.findIndex((row) => row.type === "entry" && row.entry.path === selectedPath),
    [rows, selectedPath],
  );
  const selectedRow = rows[selectedIndex];
  const selectedEntry = selectedRow?.type === "entry" ? selectedRow.entry : null;

  // 目录内容只在文件树显示期间保留；展开与选中状态不受影响
  useEffect(() => () => releaseDirectories(sessionId), [releaseDirectories, sessionId]);

  useEffect(() => {
    const cached = useExplorerStore.getState().directoriesBySession[sessionId];
    visibleDirectories(expandedDirs).forEach((dir) => {
      if (!cached?.[dir]) void loadDirectory(sessionId, dir);
    });
  }, [directories, expandedDirs, sessionId]);

  useEffect(() => {
    if (filtering) void refreshFileIndex(sessionId);
  }, [filtering, sessionId]);

  const handledRevealRef = useRef<unknown>(null);
  useEffect(() => {
    if (!reveal || handledRevealRef.current === reveal) return;
    const index = rows.findIndex((row) => row.type === "entry" && row.entry.path === reveal.path);
    // 祖先目录可能还在加载，等它出现再滚动
    if (index === -1) return;
    handledRevealRef.current = reveal;
    if (reveal.force || !isRowVisible(index)) scrollToRow(index, true);
  }, [reveal, rows, isRowVisible, scrollToRow]);

  const createIndex = edit?.type === "create" ? rows.findIndex((row) => row.type === "create") : -1;
  useEffect(() => {
    if (createIndex !== -1) scrollToRow(createIndex);
  }, [createIndex, scrollToRow]);

  /// 执行会改动磁盘的操作；失败时显示原因并返回 false
  const run = async (action: () => Promise<unknown>) => {
    setNotice(null);
    try {
      await action();
      onRefreshDiff(sessionId);
      return true;
    } catch (error) {
      setNotice(describeFileError(error));
      return false;
    }
  };

  const copy = (action: () => Promise<unknown>) => {
    action().catch((error) => setNotice(describeFileError(error)));
  };

  const startCreate = (dir: string, directory: boolean) => {
    if (dir && !expandedSet.has(dir)) toggleDir(sessionId, dir);
    setFilter("");
    setEdit({ type: "create", dir, directory });
  };

  const finishEdit = () => {
    setEdit(null);
    treeRef.current?.focus();
  };

  const submitCreate = async (dir: string, directory: boolean, name: string) => {
    const path = joinPath(dir, name.replace(/\\/g, "/"));
    if (!(await run(() => createEntry(sessionId, path, directory)))) return false;
    finishEdit();
    if (directory) setSelectedPath(sessionId, path);
    else openFile(sessionId, path, false, true, "command");
    return true;
  };

  const submitRename = async (entry: ExplorerEntry, name: string) => {
    if (/[\\/]/.test(name)) {
      setNotice(describeFileError({ code: "invalid-name", message: name }));
      return false;
    }
    const target = joinPath(parentPathOf(entry.path), name);
    if (!(await run(() => renameEntry(sessionId, entry.path, target)))) return false;
    finishEdit();
    return true;
  };

  const remove = async (entry: ExplorerEntry) => {
    const choice = await askChoice({
      title: t("explorer.deleteTitle", { name: entry.name }),
      message: t(entry.kind === "dir" ? "explorer.deleteFolderMessage" : "explorer.deleteFileMessage"),
      choices: [
        { id: "delete", label: t("explorer.delete"), tone: "danger" },
        { id: "cancel", label: t("common.cancel") },
      ],
    });
    if (choice === "delete") await run(() => trashEntry(sessionId, entry.path));
  };

  const move = async (entry: ExplorerEntry, dir: string) => {
    if (parentPathOf(entry.path) === dir || dir === entry.path || dir.startsWith(`${entry.path}/`)) return;
    const choice = await askChoice({
      title: t("explorer.moveTitle", { name: entry.name }),
      message: t("explorer.moveMessage", { target: dir || t("explorer.rootFolder") }),
      choices: [
        { id: "move", label: t("explorer.move"), tone: "primary" },
        { id: "cancel", label: t("common.cancel") },
      ],
    });
    if (choice === "move") await run(() => renameEntry(sessionId, entry.path, joinPath(dir, entry.name)));
  };

  const openMenu = (x: number, y: number, entry: ExplorerEntry | null) => {
    const path = entry?.path ?? "";
    const dir = !entry ? "" : entry.kind === "dir" ? entry.path : parentPathOf(entry.path);
    const items: ContextMenuItem[] = [];
    if (entry?.kind === "file") {
      items.push({ label: t("explorer.open"), onSelect: () => openFile(sessionId, path, false) }, "separator");
    }
    items.push(
      { label: t("explorer.newFile"), onSelect: () => startCreate(dir, false) },
      { label: t("explorer.newFolder"), onSelect: () => startCreate(dir, true) },
      { label: t("explorer.searchInFolder"), onSelect: () => showExplorerSearch(sessionId, dir) },
      "separator",
      { label: t("explorer.copyPath"), onSelect: () => copy(() => copyAbsolutePath(sessionId, path)) },
    );
    if (entry) {
      items.push({ label: t("explorer.copyRelativePath"), onSelect: () => copy(() => navigator.clipboard.writeText(path)) });
    }
    items.push({ label: t("explorer.revealInFileManager"), onSelect: () => copy(() => revealInFileManager(sessionId, path)) });
    if (entry) {
      items.push(
        "separator",
        { label: t("explorer.rename"), shortcut: "F2", onSelect: () => setEdit({ type: "rename", entry }) },
        { label: t("explorer.delete"), shortcut: "Del", danger: true, onSelect: () => void remove(entry) },
      );
    }
    setMenu({ x, y, items });
  };

  const toggle = (entry: ExplorerEntry) => {
    if (!filtering) toggleDir(sessionId, entry.path);
  };

  const actions: ExplorerRowActions = {
    activate: (entry) => {
      treeRef.current?.focus();
      if (entry.kind === "dir") {
        setSelectedPath(sessionId, entry.path, false);
        toggle(entry);
      } else {
        openFile(sessionId, entry.path, true);
      }
    },
    pin: (entry) => {
      if (entry.kind === "file") openFile(sessionId, entry.path, false);
    },
    openMenu: (event, entry) => {
      event.preventDefault();
      event.stopPropagation();
      setSelectedPath(sessionId, entry.path, false);
      openMenu(event.clientX, event.clientY, entry);
    },
  };
  const actionsRef = useRef(actions);
  actionsRef.current = actions;

  const selectRow = (index: number, step: 1 | -1) => {
    for (let next = Math.max(0, Math.min(rows.length - 1, index)); next >= 0 && next < rows.length; next += step) {
      const row = rows[next];
      if (row?.type !== "entry") continue;
      setSelectedPath(sessionId, row.entry.path, false);
      scrollToRow(next);
      return;
    }
  };

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.target !== event.currentTarget || event.ctrlKey || event.metaKey || event.altKey) return;
    const page = Math.max(1, Math.floor((containerRef.current?.clientHeight ?? 0) / ROW_HEIGHT) - 1);
    const isOpen = selectedEntry?.kind === "dir" && (filtering || expandedSet.has(selectedEntry.path));
    const key = isRtl && event.key === "ArrowLeft" ? "ArrowRight" : isRtl && event.key === "ArrowRight" ? "ArrowLeft" : event.key;
    switch (key) {
      case "ArrowDown": selectRow(selectedIndex + 1, 1); break;
      case "ArrowUp": selectRow(selectedIndex === -1 ? rows.length - 1 : selectedIndex - 1, -1); break;
      case "PageDown": selectRow(selectedIndex + page, -1); break;
      case "PageUp": selectRow(selectedIndex - page, 1); break;
      case "Home": selectRow(0, 1); break;
      case "End": selectRow(rows.length - 1, -1); break;
      case "ArrowRight":
        if (selectedEntry?.kind !== "dir") break;
        if (isOpen) selectRow(selectedIndex + 1, 1);
        else toggle(selectedEntry);
        break;
      case "ArrowLeft":
        if (selectedEntry && isOpen && !filtering) toggle(selectedEntry);
        else if (selectedRow?.type === "entry" && selectedRow.parentPath) {
          selectRow(rows.findIndex((row) => row.type === "entry" && row.entry.path === selectedRow.parentPath), 1);
        }
        break;
      case "Enter":
      case " ":
        if (selectedEntry?.kind === "dir") toggle(selectedEntry);
        else if (selectedEntry) openFile(sessionId, selectedEntry.path, key === " ");
        break;
      case "F2":
        if (selectedEntry) setEdit({ type: "rename", entry: selectedEntry });
        break;
      case "Delete":
        if (selectedEntry) void remove(selectedEntry);
        break;
      case "ContextMenu":
      case "F10": {
        if (key === "F10" && !event.shiftKey) return;
        const bounds = (selectedEntry && document.getElementById(rowId(selectedEntry.path)) || event.currentTarget).getBoundingClientRect();
        openMenu(bounds.left + 24, bounds.top + ROW_HEIGHT, selectedEntry);
        break;
      }
      default: return;
    }
    event.preventDefault();
  };

  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 8 } }));
  const hoverTimerRef = useRef<number | undefined>(undefined);
  const stopHoverTimer = useCallback(() => window.clearTimeout(hoverTimerRef.current), []);
  useEffect(() => stopHoverTimer, [stopHoverTimer]);

  const handleDragOver = (event: DragOverEvent) => {
    const dir = (event.over?.data.current as { dir?: string } | undefined)?.dir ?? null;
    if (dir === dropDir) return;
    setDropDir(dir);
    stopHoverTimer();
    if (dir && !filtering && !expandedSet.has(dir)) {
      hoverTimerRef.current = window.setTimeout(() => toggleDir(sessionId, dir), EXPAND_ON_HOVER_DELAY);
    }
  };
  const endDrag = () => {
    stopHoverTimer();
    setDragged(null);
    setDropDir(null);
  };
  const handleDragEnd = (event: DragEndEvent) => {
    const dir = (event.over?.data.current as { dir?: string } | undefined)?.dir;
    const entry = dragged;
    endDrag();
    if (entry && dir !== undefined) void move(entry, dir);
  };

  const createDir = !selectedEntry ? "" : selectedEntry.kind === "dir" ? selectedEntry.path : parentPathOf(selectedEntry.path);
  const root = directories?.[""];
  const placeholder = rows.length > 0
    ? null
    : filtering
    ? fileIndex.error ?? (fileIndex.loading ? t("common.loading") : t("explorer.noMatches"))
    : root?.entries
    ? t("explorer.emptyDirectory")
    : t("explorer.loadingProjectFiles");

  const toolButton = (label: string, icon: React.ReactNode, onClick: () => void, pressed?: boolean) => (
    <button type="button" className="ci-tool-button" title={label} aria-label={label} aria-pressed={pressed} onClick={onClick}>{icon}</button>
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div role="toolbar" aria-label={t("explorer.files")} style={{ display: "flex", alignItems: "center", gap: 2, padding: "5px 8px" }}>
        {toolButton(t("explorer.newFile"), <FilePlus size={13} />, () => startCreate(createDir, false))}
        {toolButton(t("explorer.newFolder"), <FolderPlus size={13} />, () => startCreate(createDir, true))}
        {toolButton(t("explorer.refreshChanges"), <RefreshCw size={13} />, () => {
          onRefreshDiff(sessionId, { reloadExplorer: true });
          if (filtering) void refreshFileIndex(sessionId);
        })}
        {toolButton(t("explorer.collapseAll"), <ChevronsDownUp size={13} />, () => setExpandedDirs(sessionId, []))}
        {toolButton(t("explorer.showIgnored"), showIgnored ? <Eye size={13} /> : <EyeOff size={13} />, () => setShowIgnored(!showIgnored), showIgnored)}
        <span style={{ flex: 1 }} />
        {toolButton(`${t("explorer.searchInFiles")} (Ctrl+Shift+F)`, <Search size={13} />, () => showExplorerSearch(sessionId))}
      </div>
      <div style={{ position: "relative", padding: "0 8px 6px", borderBottom: "1px solid var(--ci-toolbar-border)" }}>
        <input
          className="ci-text-input"
          value={filter}
          placeholder={t("explorer.filterPlaceholder")}
          aria-label={t("explorer.filterPlaceholder")}
          spellCheck={false}
          onChange={(event) => {
            setEdit(null);
            setFilter(event.target.value);
          }}
          onKeyDown={(event) => {
            if (event.key === "Escape") setFilter("");
            if (event.key === "ArrowDown") {
              event.preventDefault();
              treeRef.current?.focus();
              selectRow(0, 1);
            }
          }}
        />
      </div>

      {(notice || filterTruncated) && (
        <div role={notice ? "alert" : "status"} style={{ display: "flex", alignItems: "flex-start", gap: 6, padding: "6px 10px", borderBottom: "1px solid var(--ci-toolbar-border)", fontSize: 11, lineHeight: 1.5, color: notice ? "var(--ci-deleted-text)" : "var(--ci-text-dim)" }}>
          <span style={{ flex: 1, minWidth: 0, overflowWrap: "anywhere" }}>{notice ?? t("explorer.resultsTruncated")}</span>
          {notice && toolButton(t("common.close"), <X size={12} />, () => setNotice(null))}
        </div>
      )}

      <DndContext
        sensors={sensors}
        collisionDetection={pointerWithin}
        onDragStart={(event) => setDragged((event.active.data.current as { entry: ExplorerEntry }).entry)}
        onDragOver={handleDragOver}
        onDragEnd={handleDragEnd}
        onDragCancel={endDrag}
      >
        <RootDropArea>
          <div
            ref={(element) => {
              treeRef.current = element;
              containerRef.current = element;
            }}
            role="tree"
            aria-label={t("explorer.files")}
            aria-activedescendant={selectedEntry && selectedIndex >= start && selectedIndex < end ? rowId(selectedEntry.path) : undefined}
            tabIndex={0}
            className="ci-tree"
            onKeyDown={handleKeyDown}
            onContextMenu={(event) => {
              event.preventDefault();
              openMenu(event.clientX, event.clientY, null);
            }}
            style={{ flex: 1, minHeight: 0, overflowY: "auto", boxShadow: dropDir === "" ? "inset 0 0 0 1px var(--ci-accent-bdr)" : undefined }}
          >
            {placeholder && <div style={{ padding: "16px 12px", fontSize: 12, color: "var(--ci-text-dim)", lineHeight: 1.7 }}>{placeholder}</div>}
            <div role="presentation" style={{ position: "relative", height: totalHeight }}>
              {rows.slice(start, end).map((row, offset) => {
                const top = (start + offset) * ROW_HEIGHT;
                if (row.type === "message") {
                  const text = row.message === "error" ? row.detail : t("explorer.folderTruncated");
                  return (
                    <div key={row.key} title={text} style={{ position: "absolute", insetInline: 0, top, height: ROW_HEIGHT, lineHeight: `${ROW_HEIGHT}px`, boxSizing: "border-box", paddingInlineStart: rowIndent(row.depth) + 17, paddingInlineEnd: 8, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", fontSize: 10, color: row.message === "error" ? "var(--ci-deleted-text)" : "var(--ci-text-dim)" }}>
                      {text}
                    </div>
                  );
                }
                if (row.type === "create") {
                  return (
                    <ExplorerNameInput
                      key={`${row.key}:${row.dir}:${row.directory}`}
                      top={top}
                      depth={row.depth}
                      directory={row.directory}
                      initialName=""
                      label={t(row.directory ? "explorer.newFolder" : "explorer.newFile")}
                      onSubmit={(name) => submitCreate(row.dir, row.directory, name)}
                      onCancel={finishEdit}
                    />
                  );
                }
                const { entry } = row;
                if (edit?.type === "rename" && edit.entry.path === entry.path) {
                  return (
                    <ExplorerNameInput
                      key={`rename:${row.key}`}
                      top={top}
                      depth={row.depth}
                      directory={entry.kind === "dir"}
                      initialName={entry.name}
                      label={t("explorer.rename")}
                      onSubmit={(name) => submitRename(entry, name)}
                      onCancel={finishEdit}
                    />
                  );
                }
                return (
                  <ExplorerEntryRow
                    key={row.key}
                    row={row}
                    top={top}
                    isOpen={entry.kind === "dir" && (filtering || expandedSet.has(entry.path))}
                    isSelected={selectedPath === entry.path}
                    isDirty={entry.kind === "file" && dirtyTabIds.includes(buildTabId(sessionId, entry.path, "code"))}
                    isDropTarget={!!dropDir && dropDir === entry.path}
                    status={statusOf(entry.path)}
                    actionsRef={actionsRef}
                  />
                );
              })}
            </div>
          </div>
        </RootDropArea>
        <DragOverlay dropAnimation={null}>
          {dragged && (
            <span style={{ padding: "3px 8px", borderRadius: 6, border: "1px solid var(--ci-accent-bdr)", background: "var(--ci-overlay-bg)", color: "var(--ci-text)", fontSize: 11, whiteSpace: "nowrap" }}>
              {dragged.name}
            </span>
          )}
        </DragOverlay>
      </DndContext>

      {menu && <ContextMenu menu={menu} onClose={() => setMenu(null)} />}
    </div>
  );
}
