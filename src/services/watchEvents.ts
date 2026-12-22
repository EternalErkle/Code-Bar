/// 文件监听批次的注册点。`paths` 为相对 session 根目录的路径；
/// 为空表示“有变化但不知道是哪些文件”。
type WatchBatchListener = (sessionId: string, paths: string[]) => void;

const listeners = new Set<WatchBatchListener>();

export function onWatchBatch(listener: WatchBatchListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function emitWatchBatch(sessionId: string, paths: string[]): void {
  listeners.forEach((listener) => listener(sessionId, paths));
}
