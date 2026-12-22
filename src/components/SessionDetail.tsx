import { useEffect, useRef, useState, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import { motion } from "framer-motion";
import { useAppI18n } from "../i18n";
import { useSessionStore } from "../store/sessionStore";
import { useSettingsStore, isGlassTheme } from "../store/settingsStore";
import { SessionPromptComposer } from "./session/SessionPromptComposer";
import { SessionRunnerSurface } from "./session/SessionRunnerSurface";
import { useSessionRunnerController } from "../hooks/useSessionRunnerController";

const SPRING = {
  type: "spring" as const,
  stiffness: 380,
  damping: 28,
  mass: 0.9,
};

function SessionDetailEmptyState({ message }: { message: ReactNode }) {
  return (
    <div style={{
      width: "100%",
      height: "100%",
      display: "flex",
      alignItems: "center",
      justifyContent: "center",
      padding: 24,
      color: "var(--ci-text-dim)",
      fontSize: 12,
      textAlign: "center",
      lineHeight: 1.7,
    }}>
      <div style={{
        maxWidth: 240,
        padding: "18px 20px",
        borderRadius: 16,
        background: "var(--ci-surface)",
        border: "1px solid var(--ci-toolbar-border)",
      }}>
        {message}
      </div>
    </div>
  );
}

function SessionPanel({ sessionId, isOpen }: { sessionId: string; isOpen: boolean }) {
  const isGlass = isGlassTheme(useSettingsStore((s) => s.settings.theme));
  const [hidden, setHidden] = useState(!isOpen);
  const promptInputRef = useRef<HTMLTextAreaElement>(null);
  const controller = useSessionRunnerController({ sessionId, isOpen });
  const showComposer = controller.showComposer && !controller.installing;

  useEffect(() => {
    if (isOpen) setHidden(false);
  }, [isOpen]);

  useEffect(() => {
    if (!isOpen || !showComposer) return;
    const timer = setTimeout(() => promptInputRef.current?.focus(), 350);
    return () => clearTimeout(timer);
  }, [isOpen, showComposer]);

  if (!controller.session) return null;

  return (
    <motion.div
      initial={false}
      animate={isOpen
        ? { opacity: 1, pointerEvents: "auto" as const }
        : { opacity: 0, pointerEvents: "none" as const }
      }
      transition={SPRING}
      onAnimationComplete={() => {
        if (!isOpen) setHidden(true);
      }}
      style={{
        position: "absolute",
        inset: 0,
        zIndex: hidden ? -1 : 1,
        overflow: "hidden",
        background: isGlass ? "transparent" : "var(--ci-pty-panel-bg)",
        visibility: hidden ? "hidden" : "visible",
        textShadow: isGlass ? "var(--ci-glass-text-shadow)" : "none",
      }}
    >
      <SessionRunnerSurface
        sessionId={sessionId}
        isGlass={isGlass}
        isOpen={isOpen}
        controller={controller}
      />

      {showComposer && (
        <motion.div
          initial={{ opacity: 0, scale: 0.96 }}
          animate={{ opacity: 1, scale: 1 }}
          transition={{ duration: 0.18 }}
          style={{ position: "absolute", inset: 0 }}
        >
          <SessionPromptComposer
            pendingQuery={controller.draft}
            setPendingQuery={controller.setDraft}
            queryInputRef={promptInputRef}
            waitingForPtyLaunch={controller.waitingForLaunch}
            permissionMode={controller.permissionMode}
            onPermissionModeChange={controller.setPermissionMode}
            runnerType={controller.runner.type}
            runnerBadge={controller.runnerBadge}
            cliAvailable={controller.cliAvailable}
            cliCommand={controller.cliCommand}
            installCmd={controller.installCmd}
            isGlass={isGlass}
            onSubmit={controller.handleSubmitDraft}
            onCancel={controller.canCancelNewTask ? controller.handleCancelNewTask : undefined}
            handleSwitchRunner={controller.handleSwitchRunner}
            handleInstall={controller.handleInstall}
          />
        </motion.div>
      )}
    </motion.div>
  );
}

export function SessionDetail({
  emptyState,
  openSessionId,
}: {
  emptyState?: ReactNode;
  openSessionId?: string | null;
}) {
  const { t } = useAppI18n();
  // 只订阅需要的字段：订阅整个 store 会让每次 git diff 刷新、状态翻转
  // 都重渲染这里，进而重渲染所有已挂载的 SessionPanel。
  const expandedSessionId = useSessionStore((s) => s.expandedSessionId);
  const sessionIds = useSessionStore(useShallow((s) => s.sessions.map((item) => item.id)));
  const visibleSessionId = openSessionId === undefined ? expandedSessionId : openSessionId;

  // A new count remounts the panel, which resumes the conversation
  const restartCounts = useSessionStore((s) => s.restartCounts);

  const [mountedIds, setMountedIds] = useState<string[]>([]);

  useEffect(() => {
    if (!visibleSessionId) return;
    setMountedIds((prev) =>
      prev.includes(visibleSessionId) ? prev : [...prev, visibleSessionId]
    );
  }, [visibleSessionId]);

  useEffect(() => {
    const liveSessionIds = new Set(sessionIds);
    setMountedIds((prev) => prev.filter((id) => liveSessionIds.has(id)));
  }, [sessionIds]);

  return (
    <div style={{ position: "relative", width: "100%", height: "100%", minHeight: 0, overflow: "hidden" }}>
      {mountedIds.map((sid) => (
        <SessionPanel key={`${sid}:${restartCounts[sid] ?? 0}`} sessionId={sid} isOpen={visibleSessionId === sid} />
      ))}
      {!visibleSessionId && (
        emptyState ? <>{emptyState}</> : <SessionDetailEmptyState message={t("session.emptyRightPanel")} />
      )}
    </div>
  );
}
