/// 查询字符按顺序出现在文本中时，返回首尾匹配之间的跨度；否则返回 -1。
function subsequenceSpan(text: string, query: string) {
  let first = -1;
  let position = -1;
  for (const char of query) {
    position = text.indexOf(char, position + 1);
    if (position === -1) return -1;
    if (first === -1) first = position;
  }
  return position - first;
}

function scorePath(path: string, query: string): number | null {
  const lower = path.toLowerCase();
  const base = lower.slice(lower.lastIndexOf("/") + 1);
  const length = Math.min(path.length, 200) / 10;
  if (base === query) return 1000 - length;
  if (base.startsWith(query)) return 900 - length;
  if (base.includes(query)) return 800 - length;
  if (lower.includes(query)) return 700 - length;
  const baseSpan = subsequenceSpan(base, query);
  if (baseSpan !== -1) return 500 - Math.min(baseSpan, 100) - length;
  const span = subsequenceSpan(lower, query);
  return span === -1 ? null : 300 - Math.min(span, 200) - length;
}

export function rankPaths(paths: string[], rawQuery: string, limit: number): string[] {
  const query = rawQuery.toLowerCase().replace(/\\/g, "/").replace(/\s+/g, "");
  if (!query) return paths.slice(0, limit);
  const scored: Array<{ path: string; score: number }> = [];
  paths.forEach((path) => {
    const score = scorePath(path, query);
    if (score !== null) scored.push({ path, score });
  });
  return scored
    .sort((a, b) => b.score - a.score || a.path.localeCompare(b.path))
    .slice(0, limit)
    .map(({ path }) => path);
}
