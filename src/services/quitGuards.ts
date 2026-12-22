/// 退出前需要用户确认的事项。每个 guard 返回当前待处理的数量，0 表示可以直接退出。
const guards = new Map<string, () => number>();

export function registerQuitGuard(name: string, count: () => number): () => void {
  guards.set(name, count);
  return () => {
    if (guards.get(name) === count) guards.delete(name);
  };
}

export function getQuitGuardCounts(): Record<string, number> {
  return Object.fromEntries([...guards].map(([name, count]) => [name, count()]));
}
