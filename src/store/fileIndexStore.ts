import { invoke } from "@tauri-apps/api/core";
import { create } from "zustand";
import { describeFileError, toFileError } from "../services/fileErrors";

const EMPTY_PATHS: string[] = [];

interface FileIndexStore {
  /// 只保留一个 session 的清单，供快速打开与文件树筛选共用
  sessionId: string | null;
  paths: string[];
  truncated: boolean;
  loading: boolean;
  error: string | null;
}

export const useFileIndexStore = create<FileIndexStore>()(() => ({
  sessionId: null,
  paths: EMPTY_PATHS,
  truncated: false,
  loading: false,
  error: null,
}));

export async function refreshFileIndex(sessionId: string) {
  const current = useFileIndexStore.getState();
  if (current.sessionId === sessionId && current.loading) return;
  // 同一 session 刷新时先沿用旧清单，避免面板闪空
  const paths = current.sessionId === sessionId ? current.paths : EMPTY_PATHS;
  useFileIndexStore.setState({ sessionId, paths, truncated: false, loading: true, error: null });
  const settle = (patch: Partial<FileIndexStore>) => {
    if (useFileIndexStore.getState().sessionId !== sessionId) return;
    useFileIndexStore.setState({ loading: false, ...patch });
  };
  try {
    settle(await invoke<{ paths: string[]; truncated: boolean }>("list_session_files", { sessionId }));
  } catch (error) {
    settle({ error: toFileError(error).code === "cancelled" ? null : describeFileError(error) });
  }
}

export function clearFileIndex(sessionId: string) {
  if (useFileIndexStore.getState().sessionId !== sessionId) return;
  useFileIndexStore.setState({ sessionId: null, paths: EMPTY_PATHS, truncated: false, loading: false, error: null });
}
