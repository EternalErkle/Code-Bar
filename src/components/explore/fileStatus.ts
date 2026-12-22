import { useMemo } from "react";
import { EMPTY_SCM_GROUPS, useScmStore, type ScmStatusKind } from "../../store/scmStore";
import { parentPathOf } from "../../store/explorerStore";
import { type ClaudeSession } from "../../store/sessionStore";

export const STATUS_DISPLAY: Record<ScmStatusKind, { letter: string; color: string }> = {
  conflicted: { letter: "!", color: "var(--ci-red)" },
  modified: { letter: "M", color: "var(--ci-yellow-dark)" },
  deleted: { letter: "D", color: "var(--ci-red)" },
  renamed: { letter: "R", color: "var(--ci-purple)" },
  added: { letter: "A", color: "var(--ci-green)" },
  untracked: { letter: "U", color: "var(--ci-green)" },
};

/// 目录显示其中最需要注意的一种状态，越靠前优先级越高
const ROLLUP_ORDER: ScmStatusKind[] = ["conflicted", "modified", "deleted", "renamed", "added", "untracked"];

export function buildStatusLookup(entries: Array<{ path: string; kind: ScmStatusKind }>) {
  const files = new Map<string, ScmStatusKind>();
  const untrackedDirs = new Set<string>();
  entries.forEach(({ path, kind }) => {
    // git 默认把整个未跟踪目录折叠成一条以 / 结尾的记录
    const normalized = path.replace(/\/+$/, "");
    files.set(normalized, kind);
    if (kind === "untracked" && normalized !== path) untrackedDirs.add(normalized);
  });

  const dirs = new Map<string, ScmStatusKind>();
  files.forEach((kind, path) => {
    const rank = ROLLUP_ORDER.indexOf(kind);
    for (let dir = parentPathOf(path); dir; dir = parentPathOf(dir)) {
      const current = dirs.get(dir);
      if (current && ROLLUP_ORDER.indexOf(current) <= rank) break;
      dirs.set(dir, kind);
    }
  });

  return (path: string): ScmStatusKind | null => {
    const known = files.get(path) ?? dirs.get(path);
    if (known) return known;
    if (untrackedDirs.size === 0) return null;
    for (let dir = parentPathOf(path); dir; dir = parentPathOf(dir)) {
      if (untrackedDirs.has(dir)) return "untracked";
    }
    return null;
  };
}

export function useFileStatus(session: ClaudeSession) {
  const diffFiles = useScmStore((s) => s.snapshotBySessionId[session.id]?.files ?? session.diffFiles);
  const groups = useScmStore((s) => s.statusBySessionId[session.id] ?? EMPTY_SCM_GROUPS);
  return useMemo(() => buildStatusLookup([
    ...diffFiles.map((file) => ({
      path: file.path,
      kind: file.type === "added" || file.type === "deleted" ? file.type : "modified" as const,
    })),
    ...groups.staged,
    ...groups.unstaged,
    ...groups.untracked,
    ...groups.conflicts.map((entry) => ({ path: entry.path, kind: "conflicted" as const })),
  ]), [diffFiles, groups]);
}
