import { AnimatePresence, motion } from "framer-motion";
import { MessageSquarePlus, RotateCw, ShieldOff, Undo2 } from "lucide-react";
import { useAppI18n } from "../../i18n";
import type { SessionRunnerController } from "../../hooks/useSessionRunnerController";
import { PtyTerminal, terminalActionButtonStyle } from "../PtyTerminal";
import { PermissionModeDropdown } from "./PermissionModeSelect";

const IS_WINDOWS = navigator.userAgent.toLowerCase().includes("windows");

export function SessionRunnerSurface({
  sessionId,
  isGlass,
  isOpen,
  controller,
}: {
  sessionId: string;
  isGlass: boolean;
  isOpen: boolean;
  controller: SessionRunnerController;
}) {
  const { t } = useAppI18n();
  const { launch, installing, installId, installCmd, showComposer, queuedPrompt } = controller;
  const visible = !showComposer && !installing;

  return (
    <>
      <AnimatePresence>
        {installing && installId && installCmd && (
          <motion.div
            key="install-terminal"
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 8 }}
            transition={{ duration: 0.18 }}
            style={{
              position: "absolute", inset: 0, zIndex: 10,
              display: "flex", flexDirection: "column",
              background: isGlass ? "transparent" : "var(--ci-pty-panel-bg)",
            }}
          >
            <div style={{
              flexShrink: 0,
              padding: "8px 14px",
              borderBottom: isGlass ? "none" : "1px solid var(--ci-pty-titlebar-bdr)",
              background: isGlass ? "var(--ci-toolbar-bg)" : "transparent",
              display: "flex", alignItems: "center", gap: 8,
            }}>
              <code style={{
                flex: 1, fontSize: 11,
                color: "var(--ci-yellow-dark)",
                fontFamily: "'JetBrains Mono', monospace",
              }}>
                $ {installCmd}
              </code>
              <button type="button" style={terminalActionButtonStyle} onClick={controller.handleCancelInstall}>
                {t("common.cancel")}
              </button>
            </div>
            <div style={{ flex: 1, minHeight: 0 }}>
              <PtyTerminal
                key={installId}
                sessionId={installId}
                command={IS_WINDOWS ? "cmd.exe" : "sh"}
                args={IS_WINDOWS ? ["/d", "/c", installCmd] : ["-c", installCmd]}
                workdir="~"
                active={isOpen}
                onExit={controller.recheckCli}
              />
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      {launch && (
        <div style={{
          position: "absolute",
          inset: 0,
          overflow: "hidden",
          display: "flex",
          flexDirection: "column",
          padding: isGlass ? 0 : "8px 4px 4px",
          opacity: visible ? 1 : 0,
          visibility: visible ? "visible" : "hidden",
        }}>
          {launch.bypassesPermissions && (
            <div
              role="status"
              title={t("permission.bypassHint")}
              style={{
                flexShrink: 0,
                display: "flex", alignItems: "center", gap: 6,
                padding: "4px 12px",
                fontSize: 11, fontWeight: 600,
                color: "#fecaca", background: "#7f1d1d",
              }}
            >
              <ShieldOff size={12} aria-hidden />
              {t("permission.bypassBadge")}
            </div>
          )}

          {queuedPrompt && (
            <div role="status" style={{
              flexShrink: 0,
              display: "flex", alignItems: "center", gap: 10,
              padding: "6px 12px",
              fontSize: 11,
              color: "#fde68a", background: "#422006",
            }}>
              <span style={{ flex: 1 }}>{t("session.promptQueued")}</span>
              <button type="button" style={terminalActionButtonStyle} onClick={controller.sendQueuedPrompt}>
                {t("session.sendNow")}
              </button>
            </div>
          )}

          <div style={{ flex: 1, minHeight: 0 }}>
            <PtyTerminal
              sessionId={sessionId}
              launchId={launch.id}
              command={launch.command}
              args={launch.args}
              workdir={launch.workdir}
              prompt={launch.prompt}
              env={launch.env}
              active={isOpen && visible}
              onReady={controller.handlePtyReady}
              onLaunchFailed={controller.handleLaunchFailed}
              onExit={controller.handlePtyExit}
              onWaiting={controller.handlePtyWaiting}
              onRunning={controller.handlePtyRunning}
              onError={controller.handlePtyError}
              exitActions={
                <>
                  <PermissionModeDropdown value={controller.permissionMode} onChange={controller.setPermissionMode} />
                  {controller.canResume && (
                    <button type="button" style={terminalActionButtonStyle} onClick={controller.handleResume}>
                      <Undo2 size={12} />
                      {t("pty.resume")}
                    </button>
                  )}
                  <button type="button" style={terminalActionButtonStyle} title={t("pty.restartHint")} onClick={controller.handleRestart}>
                    <RotateCw size={12} />
                    {t("common.restart")}
                  </button>
                  <button type="button" style={terminalActionButtonStyle} onClick={controller.handleNewTask}>
                    <MessageSquarePlus size={12} />
                    {t("pty.newTask")}
                  </button>
                </>
              }
            />
          </div>
        </div>
      )}
    </>
  );
}
