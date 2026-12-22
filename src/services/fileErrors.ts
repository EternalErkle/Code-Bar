import { getI18n } from "../i18n/config";

export interface FileError {
  code: string;
  message: string;
}

/// 后端文件命令以 { code, message } 形式拒绝；其他异常归为 unknown。
export function toFileError(error: unknown): FileError {
  if (error && typeof error === "object" && "code" in error && "message" in error) {
    return { code: String(error.code), message: String(error.message) };
  }
  return { code: "unknown", message: error instanceof Error ? error.message : String(error) };
}

export function describeFileError(error: unknown): string {
  const { code, message } = toFileError(error);
  const i18n = getI18n();
  const key = `fileErrors.${code}`;
  return i18n.t(i18n.exists(key) ? key : "fileErrors.unknown", { detail: message });
}
