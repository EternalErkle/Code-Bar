import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { getI18n } from "../i18n";
import { useSessionStore, type WaitingReason } from "../store/sessionStore";

interface WaitingPayload {
  session_id: string;
  // 终端文本检测发出的事件不带以下两个字段
  reason?: WaitingReason;
  notified?: boolean;
}

/// 会话状态的唯一监听处，在 App 中挂载一次，因此面板未打开的会话也会更新。
/// 终端小组件也会发出同名事件，它们的 id 不在 store 里，直接忽略。
export function useSessionStatusEvents() {
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;

    const findSession = (id: string) =>
      useSessionStore.getState().sessions.find((session) => session.id === id);
    const { updateSession } = useSessionStore.getState();

    const unlisteners = [
      listen<{ session_id: string }>("pty-running", ({ payload }) => {
        const status = findSession(payload.session_id)?.status;
        if (status === "running" || status === "suspended") return;
        updateSession(payload.session_id, { status: "running" });
      }),

      listen<WaitingPayload>("pty-waiting", ({ payload }) => {
        const session = findSession(payload.session_id);
        // A suspended session has no process, so this event is a late one
        if (!session || session.status === "suspended") return;
        const reason = payload.reason ?? "done";
        if (session.status === "waiting" && session.waitingReason === reason) return;
        updateSession(session.id, { status: "waiting", waitingReason: reason });

        // 只有正在执行的任务才算完成；恢复会话后首次就绪不通知
        if (session.status !== "running" || payload.notified || reason !== "done") return;
        const { t } = getI18n();
        const task = session.currentTask?.slice(0, 40) || t("session.genericTask");
        invoke("send_notification", {
          title: t("notifications.codeBarTitle"),
          body: t("session.waitingNextStepNotification", { task }),
          sessionId: session.id,
        }).catch(() => {});
      }),

      listen<{ session_id: string; error: string }>("pty-error", ({ payload }) => {
        updateSession(payload.session_id, { status: "error", currentTask: payload.error });
      }),
    ];

    return () => {
      unlisteners.forEach((p) => p.then((f) => f()).catch(() => {}));
    };
  }, []);
}
