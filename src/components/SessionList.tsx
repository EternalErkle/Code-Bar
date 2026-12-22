import { motion, AnimatePresence } from "framer-motion";
import { memo, useEffect, useMemo, useState, type CSSProperties, type ReactNode } from "react";
import { DndContext, KeyboardSensor, PointerSensor, closestCenter, useSensor, useSensors, type DragEndEvent } from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { useAppI18n } from "../i18n";
import { NewSessionForm } from "./NewSessionForm";
import { RemoveSessionsDialog } from "./RemoveSessionsDialog";
import { restartAndResume } from "../services/projectContext";
import { hasNativeResumeBinding } from "../services/runnerCommands";
import { refreshMissingFolders } from "../services/sessionLifecycle";
import { contextStateOf, useProjectStore } from "../store/projectStore";
import { ClaudeSession, SessionStatus, orderWorkspaceSessions, useSessionStore } from "../store/sessionStore";
import { useWorkspaceStore, getWorkspaceColor } from "../store/workspaceStore";
import { useWorkbenchStore } from "../store/workbenchStore";
import { useShallow } from "zustand/react/shallow";
import { useSettingsStore, RUNNER_LABELS, isGlassTheme } from "../store/settingsStore";
import { showExplorer, showSessionSurface } from "../services/workbenchCommands";
import { canSuspend, suspendSession } from "../services/sessionSuspend";

// ── 状态配置（使用 CSS 变量）────────────────────────────────
const STATUS_CONFIG: Record<SessionStatus, {
  dotColor: string;
  pulse: boolean;
  labelKey: string;
  badgeBg: string;
  badgeBorder: string;
  badgeText: string;
  leftAccent?: string;
}> = {
  running: {
    dotColor: "#34C759", pulse: true, labelKey: "status.running",
    badgeBg: "var(--ci-green-bg)",
    badgeBorder: "var(--ci-green-bdr)",
    badgeText: "var(--ci-green-dark)",
    leftAccent: "#34C759",
  },
  waiting: {
    dotColor: "#FF9F0A", pulse: true, labelKey: "status.waiting",
    badgeBg: "var(--ci-yellow-bg)",
    badgeBorder: "var(--ci-yellow-bdr)",
    badgeText: "var(--ci-yellow-dark)",
    leftAccent: "#FF9F0A",
  },
  suspended: {
    dotColor: "#6B7280", pulse: false, labelKey: "status.suspended",
    badgeBg: "var(--ci-btn-ghost-bg)",
    badgeBorder: "var(--ci-border-med)",
    badgeText: "var(--ci-text-dim)",
    leftAccent: "#6B7280",
  },
  idle: {
    dotColor: "rgba(120,120,128,0.3)", pulse: false, labelKey: "status.idle",
    badgeBg: "var(--ci-btn-ghost-bg)",
    badgeBorder: "var(--ci-border)",
    badgeText: "var(--ci-text-dim)",
  },
  done: {
    dotColor: "#007AFF", pulse: false, labelKey: "status.done",
    badgeBg: "var(--ci-accent-bg)",
    badgeBorder: "var(--ci-accent-bdr)",
    badgeText: "var(--ci-accent)",
  },
  error: {
    dotColor: "#FF3B30", pulse: false, labelKey: "status.error",
    badgeBg: "var(--ci-deleted-bg)",
    badgeBorder: "var(--ci-border-med)",
    badgeText: "var(--ci-deleted-text)",
    leftAccent: "#FF3B30",
  },
};

// ── 展开图标 ─────────────────────────────────────────────────
const ExpandIcon = () => (
  <svg width="11" height="11" viewBox="0 0 11 11" fill="none" style={{ display: "block" }}>
    <path d="M1.5 9.5L9.5 1.5M9.5 1.5H4.5M9.5 1.5V6.5"
      stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);

function StatusDot({ status }: { status: SessionStatus }) {
  const { dotColor } = STATUS_CONFIG[status];
  return <div style={{ width: 8, height: 8, borderRadius: "50%", background: dotColor, flexShrink: 0 }} />;
}

/// Shown on a running session whose project context changed, or could not be used at all.
function ContextNotice({ session }: { session: ClaudeSession }) {
  const { t, i18n } = useAppI18n();
  const state = useProjectStore((s) => contextStateOf(session, s));
  const error = useProjectStore((s) => s.applied[session.id]?.error);
  if (state === "current") return null;

  const canResume = hasNativeResumeBinding(session);
  const blocked = session.status === "running" ? "projects.restartBusy" : canResume ? null : "projects.restartUnbound";
  const errorKey = `projects.errors.${error?.code}`;
  const hint = state === "stale"
    ? t("projects.staleHint")
    : [t(i18n.exists(errorKey) ? errorKey : "projects.errors.io"), error?.detail].filter(Boolean).join("\n");
  return (
    <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 6, marginTop: 3, fontSize: 10 }}>
      <span role="status" title={hint} style={{ color: "var(--ci-yellow-dark)", fontWeight: 600 }}>
        {t(state === "stale" ? "projects.stale" : "projects.notApplied")}
      </span>
      <button
        type="button"
        disabled={!!blocked}
        title={blocked ? t(blocked) : undefined}
        onPointerDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          restartAndResume(session.id).catch((e) => console.warn("[projects] restart failed:", e));
        }}
        style={{
          background: "none",
          border: "none",
          padding: 0,
          fontSize: 10,
          fontWeight: 600,
          color: blocked ? "var(--ci-text-dim)" : "var(--ci-accent)",
          cursor: blocked ? "default" : "pointer",
        }}
      >
        {t("projects.restart")}
      </button>
    </div>
  );
}

// ── Session 卡片 ─────────────────────────────────────────────
// memo：列表里每张卡片都会因为父组件任意一次重渲染而重建。
// 所有 prop 都是原始值或稳定回调，浅比较足够。
const SessionCard = memo(function SessionCard({
  session, isSelected, isOpened, accentColor, isGlass, showExpandButton, folderMissing, onClick, onExpand, onOpenExplore, onRemove, onRotateSuspend,
}: {
  session: ClaudeSession;
  isSelected: boolean;
  isOpened: boolean;
  accentColor: string;
  isGlass: boolean;
  showExpandButton: boolean;
  folderMissing: boolean;
  onClick: () => void;
  onExpand: () => void;
  onOpenExplore: () => void;
  onRemove: () => void;
  onRotateSuspend: () => void;
}) {
  const { t } = useAppI18n();
  const [hovered, setHovered] = useState(false);
  const runnerLabel = RUNNER_LABELS[session.runner.type];
  const cfg = STATUS_CONFIG[session.status];
  const isWaiting = session.status === "waiting";
  const isSuspended = session.status === "suspended";
  const isRunning = session.status === "running";
  const isError   = session.status === "error";
  const textShadow = isGlass ? "var(--ci-glass-text-shadow)" : "none";
  const showActions = hovered || isSelected || isOpened;
  const showSecondary = hovered || isSelected || isOpened || folderMissing;
  const rowBackground = isOpened
    ? "var(--ci-list-active-bg)"
    : hovered || isSelected
    ? "var(--ci-list-hover-bg)"
    : "transparent";
  const nameColor = isOpened || isSelected || hovered || isWaiting ? "var(--ci-text)" : "var(--ci-text-muted)";
  const showRunner = hovered || isSelected || isOpened;
  const runnerColor = hovered || isSelected || isOpened ? "var(--ci-text-muted)" : "var(--ci-text-dim)";
  const runnerOpacity = hovered || isSelected || isOpened ? 0.95 : 0;
  const iconButtonStyle = {
    background: "var(--ci-btn-ghost-bg)",
    border: "1px solid transparent",
    color: "var(--ci-text-dim)",
    cursor: "pointer",
    padding: "3px 5px",
    borderRadius: 5,
    flexShrink: 0,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
  } as const;
  return (
    <motion.div
      // 去掉 layout / layoutId：它们会在每次渲染时测量每张卡片的盒模型，
      // 而卡片会随状态翻转和 diff 刷新频繁重渲染。
      // 进入/退出动画保留，重排由 dnd-kit 负责。
      initial={{ opacity: 0, x: -6 }}
      animate={{ opacity: 1, x: 0 }}
      exit={{ opacity: 0, x: -6, height: 0 }}
      transition={{ duration: 0.16 }}
      onClick={onClick}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      style={{
        display: "flex",
        alignItems: "center",
        gap: 6,
        padding: "6px 8px 6px 10px",
        borderRadius: 7,
        background: rowBackground,
        border: "1px solid transparent",
        cursor: "pointer",
        position: "relative",
        overflow: "hidden",
        transition: "background 0.12s, border-color 0.12s",
        textShadow,
      }}
    >
      {isOpened && (
        <div style={{
          position: "absolute",
          insetInlineStart: 0,
          top: 4,
          bottom: 4,
          width: 2,
          borderRadius: 99,
          background: accentColor,
        }} />
      )}

      <StatusDot status={session.status} />

      <div style={{ flex: 1, minWidth: 0 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 5, minWidth: 0 }}>
          <span style={{
            color: nameColor,
            fontSize: 11.5,
            fontWeight: isOpened ? 700 : 600,
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
            minWidth: 0,
          }}>
            {session.name}
          </span>
          <span style={{
            fontSize: 9.5,
            color: runnerColor,
            opacity: runnerOpacity,
            maxWidth: showRunner ? 80 : 0,
            overflow: "hidden",
            whiteSpace: "nowrap",
            flexShrink: 0,
            // 只过渡 opacity / color：max-width 是布局属性，
            // 过渡它会在每次悬停时逐帧触发重排，而每张卡片都有这个标签。
            // 宽度瞬时变化，淡入仍然由 opacity 承担。
            transition: "opacity 0.12s, color 0.12s",
          }}>
            {runnerLabel}
          </span>
          {session.status !== "idle" && (
            <span style={{
              fontSize: 8.5,
              padding: "1px 5px",
              borderRadius: 99,
              background: cfg.badgeBg,
              border: `1px solid ${cfg.badgeBorder}`,
              color: cfg.badgeText,
              flexShrink: 0,
              fontWeight: 600,
            }}>
              {t(cfg.labelKey)}
            </span>
          )}
        </div>

        {showSecondary && (folderMissing ? (
          <p title={session.workdir} style={{
            margin: "1px 0 0",
            fontSize: 10,
            color: "var(--ci-deleted-text)",
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
          }}>
            {t("isolation.folderMissing")}
          </p>
        ) : session.currentTask ? (
          <p style={{
            margin: "1px 0 0",
            fontSize: 10,
            color: isError ? "var(--ci-deleted-text)" : "var(--ci-text-dim)",
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
          }}>
            {isRunning && <span style={{ marginRight: 3 }}>›</span>}
            {session.currentTask}
          </p>
        ) : session.branchName ? (
          <p style={{
            margin: "1px 0 0",
            fontSize: 9.5,
            color: "var(--ci-text-dim)",
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
          }}>
            <span style={{ fontFamily: "monospace" }}>⎇ s-{session.id}</span>
          </p>
        ) : null)}
        <ContextNotice session={session} />
      </div>

        <div style={{
          display: "flex",
          alignItems: "center",
          gap: 4,
          flexShrink: 0,
          opacity: showActions ? 1 : 0,
          pointerEvents: showActions ? "auto" : "none",
          transition: "opacity 0.12s",
        }}>
          {((canSuspend(session) && !isOpened) || isSuspended) && (
            <button
              onClick={(e) => { e.stopPropagation(); onRotateSuspend(); }}
              onMouseDown={(e) => {
                e.preventDefault();
                e.stopPropagation();
              }}
              onMouseEnter={e => {
                e.currentTarget.style.color = "var(--ci-text)";
                e.currentTarget.style.opacity = "0.8";
              }}
              onMouseLeave={e => {
                e.currentTarget.style.color = isSuspended ? "#6B7280" : "var(--ci-text-dim)";
                e.currentTarget.style.opacity = "1";
              }}
              title={isWaiting ? t("session.suspendHint") : t("session.resumeHint")}
              style={{
                background: "none",
                border: "none",
                padding: "3px 2px",
                color: isSuspended ? "#6B7280" : "var(--ci-text-dim)",
                fontSize: 10,
                fontWeight: 600,
                cursor: "pointer",
                transition: "color 0.12s, opacity 0.12s",
              }}
            >
              {isWaiting ? t("session.suspend") : t("session.resume")}
            </button>
          )}

          {(isSelected || isOpened) && (
            <button
              onClick={(e) => { e.stopPropagation(); onOpenExplore(); }}
              onMouseDown={(e) => {
                e.preventDefault();
                e.stopPropagation();
              }}
              title={t("session.openFileTree")}
              style={iconButtonStyle}
            >
              <svg width="12" height="12" viewBox="0 0 16 16" fill="none" style={{ display: "block" }}>
                <path d="M1.75 3.75A1.25 1.25 0 0 1 3 2.5h3.1c.32 0 .63.13.85.35l.8.8c.23.22.53.35.85.35H13a1.25 1.25 0 0 1 1.25 1.25v6.5A1.25 1.25 0 0 1 13 13H3a1.25 1.25 0 0 1-1.25-1.25v-8Z" stroke="currentColor" strokeWidth="1.25" strokeLinejoin="round"/>
              </svg>
            </button>
          )}

          {showExpandButton && (
            <button
              onClick={(e) => { e.stopPropagation(); onExpand(); }}
              onMouseDown={(e) => {
                e.preventDefault();
                e.stopPropagation();
              }}
              title={t("session.expandTerminal")}
              style={{
                ...iconButtonStyle,
                background: isWaiting ? "var(--ci-yellow-bg)" : "var(--ci-btn-ghost-bg)",
                border: isWaiting ? "1px solid var(--ci-yellow-bdr)" : "1px solid transparent",
                color: isWaiting ? "var(--ci-yellow-dark)" : "var(--ci-text-dim)",
              }}
            >
              <ExpandIcon />
            </button>
          )}

          <button
            onClick={(e) => { e.stopPropagation(); onRemove(); }}
            onMouseDown={(e) => {
              e.preventDefault();
              e.stopPropagation();
            }}
            title={t("session.removeSession")}
            style={{
              ...iconButtonStyle,
              background: "transparent",
              padding: "2px 4px",
            }}
          >
            ✕
          </button>
        </div>
    </motion.div>
  );
});

function SortableSessionCard({ id, children }: { id: string; children: ReactNode }) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id });
  const style: CSSProperties = {
    transform: CSS.Transform.toString(transform),
    transition,
    zIndex: isDragging ? 3 : 1,
    position: "relative",
    touchAction: "none",
  };
  return (
    <div ref={setNodeRef} style={style} {...attributes} {...listeners}>
      {children}
    </div>
  );
}

// ── 主组件：SessionList ───────────────────────────────────────
export function SessionList() {
  const { t } = useAppI18n();
  // 只订阅真正用到的字段。整店订阅会让 splitDetailItemId、worktreeReadyIds
  // 等无关字段的变化也触发整个列表重渲染。
  const {
    sessions,
    activeSessionId,
    expandedSessionId,
    sessionOrderByWorkspace,
    reorderWorkspaceSessionsByVisibleMove,
  } = useSessionStore(
    useShallow((s) => ({
      sessions: s.sessions,
      activeSessionId: s.activeSessionId,
      expandedSessionId: s.expandedSessionId,
      sessionOrderByWorkspace: s.sessionOrderByWorkspace,
      reorderWorkspaceSessionsByVisibleMove: s.reorderWorkspaceSessionsByVisibleMove,
    }))
  );
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  const activeWorkspace = useWorkspaceStore((s) =>
    s.workspaces.find((w) => w.id === activeWorkspaceId)
  );
  const settings = useSettingsStore((s) => s.settings);
  const isGlass = isGlassTheme(settings.theme);
  const [sessionToRemove, setSessionToRemove] = useState<ClaudeSession | null>(null);
  const textShadow = isGlass ? "var(--ci-glass-text-shadow)" : "none";

  const accentColor = activeWorkspace ? getWorkspaceColor(activeWorkspace.color) : "var(--ci-accent)";
  const wsSessions = useMemo(() => {
    if (!activeWorkspace) return [];
    return orderWorkspaceSessions(sessions, activeWorkspace.id, sessionOrderByWorkspace);
  }, [activeWorkspace, sessions, sessionOrderByWorkspace]);

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 6 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates })
  );

  const handleDragEnd = (event: DragEndEvent) => {
    if (!activeWorkspace) return;
    const { active, over } = event;
    if (!over || active.id === over.id) return;

    reorderWorkspaceSessionsByVisibleMove(
      activeWorkspace.id,
      String(active.id),
      String(over.id)
    );
  };

  const [showNewSessionForm, setShowNewSessionForm] = useState(false);
  const missingFolderIds = useSessionStore((s) => s.missingFolderIds);
  const sessionIdsKey = sessions.map((session) => session.id).join(",");
  useEffect(() => {
    const check = () => { void refreshMissingFolders(); };
    check();
    window.addEventListener("focus", check);
    return () => window.removeEventListener("focus", check);
  }, [sessionIdsKey]);
  const newSessionRequested = useWorkbenchStore((s) => s.newSessionRequested);
  useEffect(() => {
    if (!newSessionRequested) return;
    setShowNewSessionForm(true);
    useWorkbenchStore.getState().clearNewSessionRequest();
  }, [newSessionRequested]);

  if (!activeWorkspace) return null;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
      {/* 区域头 */}
      <div style={{
        display: "flex", alignItems: "center", justifyContent: "space-between",
        padding: "8px 0 8px",
        marginTop: 4,
      }}>
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <div style={{
            width: 7, height: 7, borderRadius: "50%",
            background: accentColor, flexShrink: 0,
          }} />
          <span style={{
            fontSize: 11, color: "var(--ci-text-dim)",
            fontWeight: 700,
            letterSpacing: "0.08em",
            textTransform: "uppercase",
          }}>
            {t("session.listTitle")}
          </span>
        </div>

        <button
          onClick={() => setShowNewSessionForm((open) => !open)}
          style={{
            background: "none",
            border: "none",
            borderRadius: 0,
            padding: "6px 2px",
            color: "var(--ci-accent)",
            fontSize: 12,
            cursor: "pointer",
            display: "flex",
            alignItems: "center",
            gap: 4,
            fontWeight: 600,
            transition: "color 0.12s, opacity 0.12s",
          }}
          onMouseEnter={e => {
            e.currentTarget.style.color = "var(--ci-accent)";
            e.currentTarget.style.opacity = "0.78";
          }}
          onMouseLeave={e => {
            e.currentTarget.style.color = "var(--ci-accent)";
            e.currentTarget.style.opacity = "1";
          }}
        >
          <span style={{ fontSize: 13, lineHeight: 1 }}>+</span>
          <span>{t("session.createNew")}</span>
        </button>
      </div>

          <AnimatePresence>
            {showNewSessionForm && (
              <NewSessionForm
                key={activeWorkspace.id}
                workspace={activeWorkspace}
                onClose={() => setShowNewSessionForm(false)}
              />
            )}
          </AnimatePresence>

          {/* Session 列表 */}
          <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
            <SortableContext items={wsSessions.map((s) => s.id)} strategy={verticalListSortingStrategy}>
              <AnimatePresence>
                {wsSessions.map((session) => (
                  <SortableSessionCard key={session.id} id={session.id}>
                    <SessionCard
                      session={session}
                      isSelected={session.id === activeSessionId}
                      isOpened={session.id === expandedSessionId}
                      accentColor={accentColor}
                      isGlass={isGlass}
                      showExpandButton={false}
                      folderMissing={missingFolderIds.includes(session.id)}
                      onClick={() => {
                        showSessionSurface(session.id);
                      }}
                      onExpand={() => {
                        showSessionSurface(session.id);
                      }}
                      onOpenExplore={() => {
                        showExplorer(session.id);
                      }}
                      onRemove={() => {
                        setSessionToRemove(session);
                      }}
                      onRotateSuspend={() => {
                        if (session.status === "suspended") showSessionSurface(session.id);
                        else void suspendSession(session.id);
                      }}
                    />
                  </SortableSessionCard>
                ))}
              </AnimatePresence>
            </SortableContext>
          </DndContext>

      {sessionToRemove && (
        <RemoveSessionsDialog
          workspace={activeWorkspace}
          sessions={[sessionToRemove]}
          onClose={() => setSessionToRemove(null)}
        />
      )}

      {wsSessions.length === 0 && (
        <div
          style={{
          textAlign: "center", padding: "12px 0 6px",
          color: "var(--ci-text-dim)", fontSize: 12,
          textShadow,
        }}>
          {t("session.emptyList")}
        </div>
      )}
    </div>
  );
}
