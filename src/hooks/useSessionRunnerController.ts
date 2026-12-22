import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { useAppI18n } from "../i18n";
import { resolvePermissionMode, useSessionStore, type PermissionMode } from "../store/sessionStore";
import { useSettingsStore, type RunnerType } from "../store/settingsStore";
import {
  buildRunnerContextEnv,
  buildRunnerLaunchArgs,
  checkRunnerAvailability,
  getRunnerBadge,
  getRunnerCliCommand,
  getRunnerInstallCommand,
  hasNativeResumeBinding,
  launchBypassesPermissions,
  switchRunnerForSession,
} from "../services/runnerCommands";

/// 一次已确定参数的启动。参数在发起时从当前会话状态计算，之后不再变化。
export interface RunnerLaunch {
  id: number;
  command: string;
  args: string[];
  workdir: string;
  env: [string, string][];
  prompt: string | null;
  bypassesPermissions: boolean;
}

/// 等待执行的启动请求。worktree 未就绪时会停留在这里。
interface LaunchRequest {
  prompt: string | null;
  resume: boolean;
}

function findSession(sessionId: string) {
  return useSessionStore.getState().sessions.find((item) => item.id === sessionId);
}

/// 有原生会话绑定，或上次仍在进行中的会话，打开时直接进入终端
function initialRequest(sessionId: string): LaunchRequest | null {
  const session = findSession(sessionId);
  if (!session) return null;
  const inProgress = session.status === "running" || session.status === "waiting" || session.status === "suspended";
  return inProgress || hasNativeResumeBinding(session) ? { prompt: null, resume: true } : null;
}

/// 每个 sessionId 对应一个独立的组件实例（SessionPanel 以 id 为 key）
export function useSessionRunnerController({
  sessionId,
  isOpen,
}: {
  sessionId: string;
  isOpen: boolean;
}) {
  const { t } = useAppI18n();
  const session = useSessionStore((s) => s.sessions.find((x) => x.id === sessionId));
  const worktreeReady = useSessionStore((s) => s.worktreeReadyIds.has(sessionId));
  const updateSession = useSessionStore((s) => s.updateSession);
  const fallbackRunner = useSettingsStore((s) => s.settings.runner);

  const [draft, setDraft] = useState("");
  const [request, setRequest] = useState<LaunchRequest | null>(() => initialRequest(sessionId));
  const [launch, setLaunch] = useState<RunnerLaunch | null>(null);
  // 会话已有终端，但用户选择了「新任务」
  const [composing, setComposing] = useState(false);
  // 未能随命令行送达的首条指令，等 CLI 就绪后经 PTY 发送
  const [queuedPrompt, setQueuedPrompt] = useState<string | null>(null);
  const queuedPromptRef = useRef<string | null>(null);
  const sendingRef = useRef(false);
  // 启动失败时保留指令，重新启动会再次带上它
  const failedPromptRef = useRef<string | null>(null);
  const launchCountRef = useRef(0);

  const [installing, setInstalling] = useState(false);
  const installCountRef = useRef(0);
  const [installId, setInstallId] = useState("");
  const [cliAvailable, setCliAvailable] = useState<boolean | null>(null);

  const runner = session ? session.runner : fallbackRunner;
  const permissionMode = resolvePermissionMode(session?.permissionMode);
  const canResume = hasNativeResumeBinding(session);
  const cliCommand = getRunnerCliCommand(runner);
  const installCmd = getRunnerInstallCommand(runner.type);

  const requestReady = !!request && (worktreeReady || (request.resume && canResume));
  const waitingForLaunch = !!request && !requestReady;
  const showComposer = composing || waitingForLaunch || (!launch && !request);

  const queuePrompt = useCallback((prompt: string | null) => {
    queuedPromptRef.current = prompt;
    setQueuedPrompt(prompt);
  }, []);

  // ── 发起启动 ──────────────────────────────────────────────
  useEffect(() => {
    if (!request || !requestReady) return;
    const current = findSession(sessionId);
    if (!current) return;

    const resumeSessionId = request.resume && hasNativeResumeBinding(current)
      ? current.providerSessionId!.trim()
      : "";
    if (!resumeSessionId && current.providerSessionId) {
      // 新对话会带来新的 provider 会话 ID，旧绑定不清除就会挡住它
      updateSession(sessionId, { providerSessionId: undefined });
    }

    const args = buildRunnerLaunchArgs(
      current.runner,
      resolvePermissionMode(current.permissionMode),
      resumeSessionId,
    );
    launchCountRef.current += 1;
    queuePrompt(null);
    failedPromptRef.current = null;
    setLaunch({
      id: launchCountRef.current,
      command: getRunnerCliCommand(current.runner),
      args,
      workdir: current.workdir,
      env: buildRunnerContextEnv(current, current.runner),
      prompt: request.prompt,
      bypassesPermissions: launchBypassesPermissions(args),
    });
    setRequest(null);
  }, [request, requestReady, sessionId, updateSession, queuePrompt]);

  // 绑定可能在组件挂载之后才由启动恢复流程补上
  useEffect(() => {
    if (!isOpen || launch || request || !canResume) return;
    setRequest({ prompt: null, resume: true });
  // 只在打开面板时检查：用户正在填写新任务时不能被打断
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen]);

  // ── PTY 回调 ──────────────────────────────────────────────
  const sendQueuedPrompt = useCallback(() => {
    const prompt = queuedPromptRef.current;
    if (!prompt || sendingRef.current) return;
    sendingRef.current = true;
    invoke("send_pty_query", { sessionId, query: prompt })
      .then(() => {
        if (queuedPromptRef.current === prompt) queuePrompt(null);
      })
      .catch((error) => console.warn("[runner] send prompt failed", error))
      .finally(() => { sendingRef.current = false; });
  }, [sessionId, queuePrompt]);

  const handlePtyReady = useCallback((promptDelivered: boolean) => {
    if (!promptDelivered && launch?.prompt) queuePrompt(launch.prompt);
  }, [launch, queuePrompt]);

  // 没送达的指令退回输入框，不会发给已经退出的进程
  const handlePtyExit = useCallback(() => {
    const unsent = queuedPromptRef.current;
    if (unsent) setDraft(unsent);
    queuePrompt(null);
  }, [queuePrompt]);

  const handleLaunchFailed = useCallback(() => {
    failedPromptRef.current = launch?.prompt ?? null;
    updateSession(sessionId, { status: "error" });
  }, [launch, sessionId, updateSession]);

  const handlePtyWaiting = useCallback(() => {
    if (queuedPromptRef.current) {
      sendQueuedPrompt();
      return;
    }
    const current = findSession(sessionId);
    if (!current || current.status === "waiting") return;
    updateSession(sessionId, { status: "waiting" });
    // 恢复会话后首次就绪并不代表完成了任务
    if (current.status !== "running") return;
    invoke("send_notification", {
      title: t("notifications.codeBarTitle"),
      body: t("session.waitingNextStepNotification", {
        task: current.currentTask.slice(0, 40) || t("session.genericTask"),
      }),
      sessionId,
    }).catch(() => {});
  }, [sendQueuedPrompt, sessionId, t, updateSession]);

  const handlePtyRunning = useCallback(() => {
    updateSession(sessionId, { status: "running" });
  }, [sessionId, updateSession]);

  const handlePtyError = useCallback((error: string) => {
    updateSession(sessionId, { status: "error", currentTask: error });
  }, [sessionId, updateSession]);

  // ── 用户操作 ──────────────────────────────────────────────
  const handleSubmitDraft = useCallback(() => {
    const prompt = draft.trim();
    if (!prompt || !session || waitingForLaunch) return;
    updateSession(sessionId, {
      // 用户自定义的名称要保留，只有默认名才被首条消息覆盖
      ...(session.nameIsCustom ? {} : { name: prompt.length > 24 ? `${prompt.slice(0, 24)}…` : prompt }),
      currentTask: prompt,
      status: "running",
    });
    setDraft("");
    setComposing(false);
    setRequest({ prompt, resume: false });
  }, [draft, session, sessionId, updateSession, waitingForLaunch]);

  const handleResume = useCallback(() => setRequest({ prompt: null, resume: true }), []);
  const handleRestart = useCallback(() => {
    setRequest({ prompt: failedPromptRef.current, resume: false });
  }, []);
  const handleNewTask = useCallback(() => {
    if (failedPromptRef.current) setDraft(failedPromptRef.current);
    setComposing(true);
  }, []);
  const handleCancelNewTask = useCallback(() => setComposing(false), []);

  const setPermissionMode = useCallback((mode: PermissionMode) => {
    updateSession(sessionId, { permissionMode: mode });
  }, [sessionId, updateSession]);

  const handleSwitchRunner = useCallback((type: RunnerType) => {
    if (type === runner.type) return;
    // 卸载终端会停掉它的进程；绑定属于旧运行器，不能带过去
    setLaunch(null);
    setComposing(false);
    queuePrompt(null);
    updateSession(sessionId, { providerSessionId: undefined });
    switchRunnerForSession(sessionId, type);
  }, [queuePrompt, runner.type, sessionId, updateSession]);

  // ── CLI 检测与安装 ────────────────────────────────────────
  const recheckCli = useCallback(() => {
    setCliAvailable(null);
    checkRunnerAvailability(cliCommand)
      .then((ok) => {
        setCliAvailable(ok);
        if (ok) setInstalling(false);
      })
      .catch(() => setCliAvailable(false));
  }, [cliCommand]);

  useEffect(() => {
    recheckCli();
    setInstalling(false);
  }, [recheckCli]);

  const handleInstall = useCallback(() => {
    if (!installCmd) return;
    installCountRef.current += 1;
    setInstallId(`install-${sessionId}-${installCountRef.current}`);
    setInstalling(true);
  }, [installCmd, sessionId]);

  const handleCancelInstall = useCallback(() => {
    setInstalling(false);
    recheckCli();
  }, [recheckCli]);

  return {
    session,
    runner,
    runnerBadge: getRunnerBadge(runner.type),
    permissionMode,
    setPermissionMode,
    draft,
    setDraft,
    launch,
    showComposer,
    waitingForLaunch,
    canResume,
    canCancelNewTask: composing && !!launch,
    queuedPrompt,
    sendQueuedPrompt,
    installing,
    installId,
    installCmd,
    cliAvailable,
    cliCommand,
    recheckCli,
    handlePtyReady,
    handlePtyExit,
    handleLaunchFailed,
    handlePtyWaiting,
    handlePtyRunning,
    handlePtyError,
    handleSubmitDraft,
    handleResume,
    handleRestart,
    handleNewTask,
    handleCancelNewTask,
    handleSwitchRunner,
    handleInstall,
    handleCancelInstall,
  };
}

export type SessionRunnerController = ReturnType<typeof useSessionRunnerController>;
