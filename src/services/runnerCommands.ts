import { invoke } from "@tauri-apps/api/core";
import { useSessionStore, type ClaudeSession, type PermissionMode } from "../store/sessionStore";
import { useSettingsStore, RUNNER_LABELS, type RunnerConfig, type RunnerType } from "../store/settingsStore";
import { useWorkspaceStore } from "../store/workspaceStore";

export const CLI_INSTALL_CMD: Partial<Record<RunnerType, string>> = {
  "claude-code": "npm install -g @anthropic-ai/claude-code",
  "codex": "npm install -g @openai/codex",
};

export function hasNativeResumeBinding(
  session: { runner: { type: RunnerType }; providerSessionId?: string } | undefined
): boolean {
  if (!session?.providerSessionId?.trim()) return false;
  const runnerType = session.runner.type;
  return runnerType === "claude-code" || runnerType === "codex";
}

export function getRunnerBadge(runnerType: RunnerType): string {
  return RUNNER_LABELS[runnerType];
}

export function getRunnerInstallCommand(runnerType: RunnerType): string | undefined {
  return CLI_INSTALL_CMD[runnerType];
}

export function getRunnerCliCommand(runner: RunnerConfig): string {
  return runner.type === "claude-code" ? runner.cliPath || "claude" : runner.cliPath || "codex";
}

const PERMISSION_ARGS: Record<RunnerType, Record<PermissionMode, string[]>> = {
  "claude-code": {
    default: ["--permission-mode", "default"],
    plan: ["--permission-mode", "plan"],
    acceptEdits: ["--permission-mode", "acceptEdits"],
    bypass: ["--dangerously-skip-permissions"],
  },
  // Codex 没有同名模式，用沙箱范围加审批策略表达：
  // default 保留用户自己的沙箱设置，只保证需要时询问；plan 只读；acceptEdits 可写工作区。
  codex: {
    default: ["--ask-for-approval", "on-request"],
    plan: ["--sandbox", "read-only", "--ask-for-approval", "on-request"],
    acceptEdits: ["--sandbox", "workspace-write", "--ask-for-approval", "on-request"],
    bypass: ["--dangerously-bypass-approvals-and-sandbox"],
  },
};

const PERMISSION_FLAG = /^(--permission-mode|--dangerously-|--ask-for-approval|--sandbox|--full-auto|--yolo|-a$|-s$)/;
const BYPASS_FLAG = /^(--dangerously-|--yolo$)/;

/// 按空白拆分用户填写的附加参数，支持单双引号
function splitCliArgs(value: string | undefined): string[] {
  return (value?.match(/(?:[^\s"']+|"[^"]*"|'[^']*')+/g) ?? [])
    .map((part) => part.replace(/"([^"]*)"|'([^']*)'/g, (_, a, b) => a ?? b ?? ""));
}

/// 每次启动都重新计算，确保用的是当前的会话绑定和权限模式。
/// prompt 不在这里拼接，由后端决定放进命令行还是经 PTY 发送。
export function buildRunnerLaunchArgs(
  runner: RunnerConfig,
  permissionMode: PermissionMode,
  resumeSessionId: string,
): string[] {
  const extra = splitCliArgs(runner.cliArgs);
  const extraSetsPermissions = extra.some((arg) => PERMISSION_FLAG.test(arg));
  // 附加参数自带权限设置时以它为准，重复传入会让 Codex 直接报错
  const options = extraSetsPermissions
    ? extra
    : [...PERMISSION_ARGS[runner.type][permissionMode], ...extra];

  if (!resumeSessionId) return options;
  return runner.type === "claude-code"
    ? ["--resume", resumeSessionId, ...options]
    : ["resume", ...options, resumeSessionId];
}

export function launchBypassesPermissions(args: string[]): boolean {
  return args.some((arg) => BYPASS_FLAG.test(arg));
}

export async function checkRunnerAvailability(command: string): Promise<boolean> {
  return invoke<boolean>("check_cli", { command });
}

export function switchRunnerForSession(sessionId: string, type: RunnerType) {
  const nextRunner = useSettingsStore.getState().getRunnerConfigForType(type);
  const session = useSessionStore.getState().sessions.find((item) => item.id === sessionId);
  if (session) {
    useSessionStore.getState().updateSession(session.id, { runner: { ...nextRunner } });
  }
  useSettingsStore.getState().patchRunner({ type });
  return nextRunner;
}

export function buildRunnerContextEnv(session: ClaudeSession, runner: RunnerConfig): [string, string][] {
  const workspaces = useWorkspaceStore.getState().workspaces;
  const workspace = workspaces.find((w) => w.id === session.workspaceId);
  const allSessions = useSessionStore.getState().sessions;
  const siblingSessions = allSessions.filter(
    (s) => s.workspaceId === session.workspaceId && s.id !== session.id && s.status === "running"
  );

  const env: [string, string][] = [
    ["CODE_BAR_SESSION_ID", session.id],
    ["CODE_BAR_RUNNER_TYPE", runner.type],
    ["CODE_BAR_SESSION_NAME", session.name],
    ["CODE_BAR_WORKDIR", session.workdir],
    ["CODE_BAR_WORKSPACE_ID", session.workspaceId],
    ["CODE_BAR_WORKSPACE_NAME", workspace?.name ?? ""],
    ["CODE_BAR_CONCURRENT_SESSIONS", String(siblingSessions.length)],
    ["CODE_BAR_SUGGESTED_BRANCH", session.branchName ?? `ci/session-${session.id}`],
    ...(session.worktreePath ? [
      ["CODE_BAR_WORKTREE_PATH", session.worktreePath] as [string, string],
      ["CODE_BAR_BASE_BRANCH", session.baseBranch ?? ""] as [string, string],
      ["CODE_BAR_BRANCH", session.branchName ?? ""] as [string, string],
    ] : []),
  ];

  const apiKey = runner.apiKeyOverride?.trim() || "";
  const apiBaseUrl = runner.apiBaseUrl?.trim() ?? "";

  if (runner.type === "claude-code") {
    if (apiKey) env.push(["ANTHROPIC_API_KEY", apiKey]);
    if (apiBaseUrl) env.push(["ANTHROPIC_BASE_URL", apiBaseUrl]);
  } else {
    if (apiKey) env.push(["OPENAI_API_KEY", apiKey]);
    if (apiBaseUrl) env.push(["OPENAI_BASE_URL", apiBaseUrl]);
  }

  return env;
}
