import { lazy, Suspense, useCallback, useEffect, useState } from "react";
import { useAppI18n } from "../../i18n";
import { editDraft, loadFile, reconcileFromWatcher, saveTab } from "../../services/editorCommands";
import { useEditorBufferStore, type EditorBufferState } from "../../store/editorBufferStore";
import { useEditorStore } from "../../store/editorStore";
import { useScmStore } from "../../store/scmStore";
import { type ClaudeSession, type DiffFile } from "../../store/sessionStore";
import { CodeEditorSurface } from "./CodeEditorSurfaceLazy";
import { ConflictDetailSurface } from "./ConflictDetailSurface";
import { DiffEditorSurface } from "./DiffEditorSurface";
import { ImagePreview, isPreviewableImage } from "./ImagePreview";

const DiskCompareSurface = lazy(() => import("./DiskCompareSurface"));

const EMPTY_DIFF_FILES: DiffFile[] = [];

function EmptyEditorState({ message, action }: { message: string; action?: { label: string; onClick: () => void } }) {
  return (
    <div style={{
      width: "100%",
      height: "100%",
      minHeight: 0,
      display: "flex",
      alignItems: "center",
      justifyContent: "center",
      padding: 24,
      boxSizing: "border-box",
      overflow: "hidden",
    }}>
      <div style={{
        maxWidth: 280,
        padding: "22px 24px",
        borderRadius: 18,
        border: "1px solid var(--ci-toolbar-border)",
        background: "var(--ci-surface)",
        color: "var(--ci-text-dim)",
        fontSize: 12,
        textAlign: "center",
        lineHeight: 1.7,
      }}>
        {message}
        {action && <div style={{ marginTop: 10 }}><BannerButton {...action} /></div>}
      </div>
    </div>
  );
}

function BannerButton({ label, onClick, disabled = false }: { label: string; onClick: () => void; disabled?: boolean }) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      style={{ padding: "3px 9px", borderRadius: 6, border: "1px solid var(--ci-border)", background: "var(--ci-btn-ghost-bg)", color: "var(--ci-text)", fontSize: 11, fontWeight: 600, cursor: disabled ? "default" : "pointer", opacity: disabled ? 0.6 : 1 }}
    >
      {label}
    </button>
  );
}

/// 磁盘冲突、保存失败与只读原因。草稿始终留在下方可见。
function EditorBanner({ buffer, comparing, onCompare, onReload, onOverwrite, onRetry }: {
  buffer: EditorBufferState;
  comparing: boolean;
  onCompare: () => void;
  onReload: () => void;
  onOverwrite: () => void;
  onRetry: () => void;
}) {
  const { t } = useAppI18n();
  const failure = buffer.saveError ?? buffer.loadError;
  const message = failure
    ?? (buffer.diskState === "changed"
      ? t("editor.changedOnDisk")
      : buffer.diskState === "deleted"
      ? t("editor.deletedOnDisk")
      : buffer.readOnlyReason
      ? t(buffer.readOnlyReason === "large" ? "editor.readOnlyLarge" : "editor.readOnlyEncoding")
      : null);
  if (!message) return null;

  return (
    <div role="status" style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8, padding: "7px 14px", borderBottom: "1px solid var(--ci-toolbar-border)", background: "var(--ci-yellow-bg)", color: failure ? "var(--ci-deleted-text)" : "var(--ci-text)", fontSize: 11, lineHeight: 1.5 }}>
      <span style={{ flex: 1, minWidth: 160, overflowWrap: "anywhere" }}>{message}</span>
      {buffer.diskState === "changed" && (
        <>
          <BannerButton label={t(comparing ? "editor.backToEditing" : "editor.compare")} onClick={onCompare} />
          <BannerButton label={t("editor.reload")} onClick={onReload} disabled={buffer.saving} />
          <BannerButton label={t("editor.overwrite")} onClick={onOverwrite} disabled={buffer.saving} />
        </>
      )}
      {buffer.diskState === "deleted" && (
        <BannerButton label={t("editor.recreate")} onClick={onOverwrite} disabled={buffer.saving} />
      )}
      {failure && buffer.diskState === "synced" && (
        <BannerButton label={t("editor.retry")} onClick={onRetry} disabled={buffer.saving || buffer.loading} />
      )}
    </div>
  );
}

export function EditorHost({
  session,
  groupId,
  onRefreshDiff,
}: {
  session: ClaudeSession | null;
  groupId: string;
  onRefreshDiff: (sessionId?: string | null, options?: { reloadExplorer?: boolean }) => void;
}) {
  const { t } = useAppI18n();
  const group = useEditorStore((s) => s.groupsById[groupId]);
  const setActiveTab = useEditorStore((s) => s.setActiveTab);
  const setReveal = useEditorStore((s) => s.setReveal);
  const isFocusedGroup = useEditorStore((s) => !!session && s.activeGroupIdBySessionId[session.id] === groupId);

  const tabIds = group?.tabIds ?? [];
  const activeTabId = group?.activeTabId && tabIds.includes(group.activeTabId)
    ? group.activeTabId
    : (tabIds[tabIds.length - 1] ?? null);
  const activeTab = useEditorStore((s) => activeTabId ? s.tabsById[activeTabId] ?? null : null);
  const reveal = useEditorStore((s) => activeTabId ? s.revealByTabId[activeTabId] ?? null : null);
  const buffer = useEditorBufferStore((s) => activeTabId ? s.buffersByTabId[activeTabId] ?? null : null);
  const scmFiles = useScmStore((s) => session ? (s.snapshotBySessionId[session.id]?.files ?? session.diffFiles) : EMPTY_DIFF_FILES);
  const selectedScmEntry = useScmStore((s) => session ? (s.selectedEntryBySessionId[session.id] ?? null) : null);
  const diffOverride = useScmStore((s) => session ? (s.diffOverrideBySessionId[session.id] ?? null) : null);
  const [comparingTabId, setComparingTabId] = useState<string | null>(null);

  const sessionId = session?.id ?? null;
  const path = activeTab?.path ?? "";
  const isCodeTab = !!activeTab && activeTab.sessionId === sessionId && activeTab.viewMode === "code";
  const needsLoad = isCodeTab && (!buffer || (!buffer.loaded && !buffer.loading && !buffer.loadError));

  useEffect(() => {
    if (activeTabId && group && activeTabId !== group.activeTabId) {
      setActiveTab(group.id, activeTabId);
    }
  }, [group, activeTabId, setActiveTab]);

  useEffect(() => {
    if (needsLoad && activeTabId) void loadFile(activeTabId);
  }, [needsLoad, activeTabId]);

  // 切回标签时补查一次：监听器会忽略部分目录，也可能漏事件
  useEffect(() => {
    if (isCodeTab && sessionId) void reconcileFromWatcher(sessionId, [path]);
  }, [isCodeTab, sessionId, path]);

  const save = useCallback((overwrite = false) => {
    if (!activeTabId) return;
    void saveTab(activeTabId, { overwrite }).then((saved) => {
      if (saved) onRefreshDiff(sessionId);
    });
  }, [activeTabId, onRefreshDiff, sessionId]);

  useEffect(() => {
    if (!isFocusedGroup || !isCodeTab) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.shiftKey || event.altKey || event.key.toLowerCase() !== "s") return;
      if (event.target instanceof Element && event.target.closest(".xterm")) return;
      event.preventDefault();
      save();
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [isFocusedGroup, isCodeTab, save]);

  const handleChange = useCallback((value: string) => {
    if (activeTabId) editDraft(activeTabId, value);
  }, [activeTabId]);

  const handleRevealed = useCallback(() => {
    if (activeTabId) setReveal(activeTabId, null);
  }, [activeTabId, setReveal]);

  if (!session || !group || !activeTab || activeTab.sessionId !== session.id) {
    return <EmptyEditorState message={session ? t("session.emptyOpenFileOrSession") : t("session.emptyChooseSessionWorkbench")} />;
  }

  if (activeTab.viewMode === "diff") {
    if (selectedScmEntry?.group === "conflicts" && selectedScmEntry.path === path) {
      return <ConflictDetailSurface sessionId={session.id} path={path} />;
    }
    const file = diffOverride?.path === path ? diffOverride : scmFiles.find((item) => item.path === path) ?? null;
    return <DiffEditorSurface sessionId={session.id} file={file} selectedEntry={selectedScmEntry} />;
  }

  // 有草稿时无论读取结果如何都要显示编辑器
  if (!buffer?.dirty) {
    if (buffer?.loadError && !buffer.loaded) {
      return (
        <EmptyEditorState
          message={buffer.loadError}
          action={{ label: t("editor.retry"), onClick: () => void loadFile(activeTab.id, { force: true }) }}
        />
      );
    }
    if (!buffer?.loaded) return <EmptyEditorState message={t("session.loadingFile")} />;
    if (buffer.missing) return <EmptyEditorState message={t("session.deletedReadonly", { path })} />;
    if (isPreviewableImage(path) && (buffer.isBinary || buffer.readOnlyReason === "encoding")) {
      return <ImagePreview key={activeTab.id} sessionId={session.id} path={path} version={buffer.diskVersionToken} />;
    }
    if (buffer.isBinary) return <EmptyEditorState message={t("session.binaryReadonly", { path })} />;
  }

  const comparing = comparingTabId === activeTab.id && buffer.diskState === "changed";
  const canSave = buffer.dirty && !buffer.saving && !buffer.readOnlyReason;
  const details = [
    buffer.encoding === "utf-8" ? null : buffer.encoding.toUpperCase(),
    buffer.eol === "mixed" ? t("editor.mixedLineEndings") : buffer.eol.toUpperCase(),
  ].filter(Boolean).join(" · ");

  return (
    <div style={{ display: "flex", flexDirection: "column", width: "100%", height: "100%", minHeight: 0, overflow: "hidden" }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, padding: "8px 14px", borderBottom: "1px solid var(--ci-toolbar-border)" }}>
        <div style={{ minWidth: 0 }}>
          <div title={path} style={{ fontSize: 12, color: "var(--ci-text)", fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {path}
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8, marginTop: 3, fontSize: 10, color: "var(--ci-text-dim)" }}>
            {buffer.dirty ? <span style={{ color: "var(--ci-accent)" }}>{t("session.unsaved")}</span> : <span>{t("session.synced")}</span>}
            <span>{t("session.saveShortcut")}</span>
            <span>{details}</span>
          </div>
        </div>
        <button
          type="button"
          onClick={() => save()}
          disabled={!canSave}
          style={{ background: "none", border: "none", color: canSave ? "var(--ci-accent)" : "var(--ci-text-dim)", cursor: canSave ? "pointer" : "default", padding: "4px 2px", fontSize: 11, fontWeight: 600, flexShrink: 0, opacity: canSave ? 1 : 0.7 }}
        >
          {buffer.saving ? t("common.saving") : t("common.save")}
        </button>
      </div>

      <EditorBanner
        buffer={buffer}
        comparing={comparing}
        onCompare={() => setComparingTabId(comparing ? null : activeTab.id)}
        onReload={() => void loadFile(activeTab.id, { force: true, discardDraft: true })}
        onOverwrite={() => save(true)}
        onRetry={() => buffer.saveError ? save() : void loadFile(activeTab.id, { force: true })}
      />

      {comparing ? (
        <Suspense fallback={null}>
          <DiskCompareSurface disk={buffer.originalContent} draft={buffer.content} />
        </Suspense>
      ) : (
        <CodeEditorSurface
          stateId={activeTab.id}
          path={path}
          value={buffer.content}
          onChange={handleChange}
          readOnly={!!buffer.readOnlyReason}
          reveal={reveal}
          onRevealed={handleRevealed}
        />
      )}
    </div>
  );
}
