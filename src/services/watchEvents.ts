/// 文件监听批次的登记点。App 收到后端事件后调用 notifyWatchBatch，
/// 需要跟随磁盘变化的模块（例如编辑器缓冲区）在这里订阅。
///
/// paths 相对于会话目录；空数组表示“任何文件都可能变了”
/// （监听器丢失事件，或切换分支、拉取之类只报告了 git 状态变化）。
export type WatchBatchHandler = (sessionId: string, paths: string[]) => void;

const handlers = new Set<WatchBatchHandler>();

export function onWatchBatch(handler: WatchBatchHandler) {
  handlers.add(handler);
  return () => {
    handlers.delete(handler);
  };
}

export function notifyWatchBatch(sessionId: string, paths: string[]) {
  handlers.forEach((handler) => handler(sessionId, paths));
}
