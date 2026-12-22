export function isSameFolder(a: string, b: string): boolean {
  const normalize = (path: string) => {
    const unified = path.trim().replace(/\\/g, "/").replace(/\/+$/, "");
    return /^[a-z]:/i.test(unified) ? unified.toLowerCase() : unified;
  };
  return normalize(a) === normalize(b);
}
