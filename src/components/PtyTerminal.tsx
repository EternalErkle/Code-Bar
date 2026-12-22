import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon, type ISearchOptions } from "@xterm/addon-search";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import { ChevronDown, ChevronUp, RotateCw, Search, X } from "lucide-react";
import "@xterm/xterm/css/xterm.css";
import { useAppI18n } from "../i18n";
import { useSettingsStore, isGlassTheme, type ThemeMode } from "../store/settingsStore";

interface PtyStartResult {
  generation: number;
  promptDelivered: boolean;
}

interface Props {
  sessionId: string;
  command: string;     // e.g. "claude"
  args?: string[];
  workdir: string;
  active: boolean;     // 是否可见/激活
  /// 每个新值启动一次进程。进程退出后递增它即可重启；同一个值不会重复启动。
  launchId?: number;
  /// 首条指令。后端优先放进命令行，做不到时通过 onReady 告知。
  prompt?: string | null;
  // 额外注入的环境变量，透传给 start_pty_session（如 CODE_BAR_* context 信息）
  env?: [string, string][];
  onReady?: (promptDelivered: boolean) => void; // PTY 进程启动成功
  onLaunchFailed?: () => void;
  onExit?: () => void;
  onWaiting?: () => void; // CLI 完成任务、等待下一条 query 时回调
  onRunning?: () => void; // CLI 开始处理 query 时回调
  onError?: (error: string) => void; // API 错误中断回调
  onNotification?: (title: string, message: string, notification_type: string) => void; // CLI hook 通知回调
  /// 退出后显示在终端下方的操作；缺省为一个「重新启动」按钮
  exitActions?: ReactNode;
}

const USER_AGENT = navigator.userAgent.toLowerCase();
const IS_MAC = USER_AGENT.includes("mac");
const IS_WINDOWS = USER_AGENT.includes("windows");

// 每个终端保留的回滚行数。隐藏的会话面板不会卸载，缓冲区会一直占着内存。
const TERMINAL_SCROLLBACK = 1500;

// ── xterm 主题定义 ─────────────────────────────────────────────
const TERM_THEME_DARK = {
  background:           "#0a0a0c",
  foreground:           "#e2e8f0",
  cursor:               "#60a5fa",
  cursorAccent:         "#0a0a0c",
  selectionBackground:  "rgba(96,165,250,0.3)",
  black:                "#1e1e2e",
  red:                  "#f87171",
  green:                "#4ade80",
  yellow:               "#fbbf24",
  blue:                 "#60a5fa",
  magenta:              "#c084fc",
  cyan:                 "#34d399",
  white:                "#e2e8f0",
  brightBlack:          "#374151",
  brightRed:            "#fc8181",
  brightGreen:          "#6ee7b7",
  brightYellow:         "#fde68a",
  brightBlue:           "#93c5fd",
  brightMagenta:        "#d8b4fe",
  brightCyan:           "#6ee7b7",
  brightWhite:          "#f1f5f9",
};

// 浅色模式：终端背景改为暖白/米色，前景改为深色，但保留足够对比度
const TERM_THEME_LIGHT = {
  background:           "#1e1e2e",   // 浅色模式也保持深色终端背景（可读性好）
  foreground:           "#e2e8f0",
  cursor:               "#007AFF",
  cursorAccent:         "#1e1e2e",
  selectionBackground:  "rgba(0,122,255,0.25)",
  black:                "#1e1e2e",
  red:                  "#f87171",
  green:                "#4ade80",
  yellow:               "#fbbf24",
  blue:                 "#60a5fa",
  magenta:              "#c084fc",
  cyan:                 "#34d399",
  white:                "#e2e8f0",
  brightBlack:          "#4b5563",
  brightRed:            "#fc8181",
  brightGreen:          "#6ee7b7",
  brightYellow:         "#fde68a",
  brightBlue:           "#93c5fd",
  brightMagenta:        "#d8b4fe",
  brightCyan:           "#6ee7b7",
  brightWhite:          "#f1f5f9",
};

// 根据 settings.theme + 系统媒体查询，计算是否为深色模式
function getIsDark(theme: ThemeMode): boolean {
  if (theme === "dark") return true;
  if (theme === "light") return false;
  if (theme === "glass") return true;
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

function getTerminalLook(theme: ThemeMode) {
  const isDark = getIsDark(theme);
  return {
    termTheme: isDark ? TERM_THEME_DARK : TERM_THEME_LIGHT,
    termBg: isDark ? "#0a0a0c" : "#1e1e2e",
  };
}

function getTerminalMetrics(fontSize: number) {
  return {
    fontSize,
    lineHeight: 1.4,
  };
}

function getClampedTerminalSize(term: Terminal) {
  return {
    cols: Math.max(term.cols, 20),
    rows: Math.max(term.rows, 5),
  };
}

function writePtyData(sessionId: string, data: string) {
  const bytes = new TextEncoder().encode(data);
  // 分块拼接：整段 spread 在大段粘贴时会超出函数参数上限并抛 RangeError
  const CHUNK = 0x8000;
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + CHUNK));
  }
  return invoke("write_pty", { sessionId, data: btoa(binary) });
}

function stopGeneration(sessionId: string, generation: number) {
  invoke("stop_pty_session", { sessionId, generation })
    .catch((error) => console.warn("[pty] stop failed", sessionId, error));
}

const PTY_ERROR_CODES = [
  "stopTimeout", "unsafeShellArgument", "shuttingDown", "notRunning", "imageTooLarge", "imageUnsupported",
];

/// 后端以错误码返回可预期的失败，其余情况原样显示
function describePtyError(t: (key: string) => string, error: unknown): string {
  const code = String(error);
  return PTY_ERROR_CODES.includes(code) ? t(`pty.error.${code}`) : code;
}

/// 不可见终端最多缓冲的输出字节数
const MAX_PENDING_BYTES = 4 * 1024 * 1024;

/// 每个会话独立的数据事件名，必须与 Rust 侧 pty_data_event 保持一致。
/// 统一事件名时每条输出都会分发给所有已挂载的终端，开销随会话数放大。
export function ptyDataEvent(sessionId: string) {
  return `pty-data:${sessionId.replace(/[^a-zA-Z0-9_-]/g, "_")}`;
}

/// base64 → 字节。Uint8Array.from(bin, cb) 会为每个字节调用一次回调，
/// 在满屏重绘的数据量下这是渲染进程里最热的一段代码。
export function decodePtyChunk(b64: string): Uint8Array {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

const SEARCH_OPTIONS: ISearchOptions = {
  decorations: {
    matchBackground: "#4b5563",
    matchOverviewRuler: "#9ca3af",
    activeMatchBackground: "#b45309",
    activeMatchColorOverviewRuler: "#f59e0b",
  },
};

function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      resolve(url.slice(url.indexOf(",") + 1));
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

export const terminalActionButtonStyle: React.CSSProperties = {
  display: "flex", alignItems: "center", gap: 6,
  padding: "5px 14px", borderRadius: 8,
  border: "1px solid rgba(96,165,250,0.35)",
  background: "rgba(96,165,250,0.1)",
  color: "#60a5fa", fontSize: 12, fontWeight: 600,
  cursor: "pointer",
};

const searchButtonStyle: React.CSSProperties = {
  display: "flex", alignItems: "center", justifyContent: "center",
  width: 24, height: 24, padding: 0, borderRadius: 6,
  border: "none", background: "transparent", color: "#cbd5e1", cursor: "pointer",
};

export function PtyTerminal({
  sessionId,
  command,
  args = [],
  workdir,
  active,
  launchId = 0,
  prompt,
  env,
  onReady,
  onLaunchFailed,
  onExit,
  onWaiting,
  onRunning,
  onError,
  onNotification,
  exitActions,
}: Props) {
  const { t } = useAppI18n();
  const containerRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const searchRef = useRef<SearchAddon | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  // 每次启动或卸载都会递增，令在途的旧启动失效
  const launchTokenRef = useRef(0);
  const launchedKeyRef = useRef<string | null>(null);
  // 当前存活进程的代次；null 表示没有进程
  const generationRef = useRef<number | null>(null);
  // 退出事件可能先于 start_pty_session 的返回值到达
  const lastExitRef = useRef<{ generation: number; exitCode: number | null } | null>(null);
  const listenersReadyRef = useRef<Promise<unknown>>(Promise.resolve());
  // 不可见时缓冲输出，激活时一次性回放：
  // 隐藏的标签页过去照样解析并重绘每一个字节。
  const pendingWriteRef = useRef<Uint8Array[]>([]);
  const pendingBytesRef = useRef(0);
  const webglRef = useRef<WebglAddon | null>(null);
  // active ref：供事件回调访问（避免闭包过时）
  const activeRef = useRef(active);
  activeRef.current = active;

  const [exited, setExited] = useState(false);
  const [restartCount, setRestartCount] = useState(0);
  const [hovered, setHovered] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchText, setSearchText] = useState("");
  const [searchResult, setSearchResult] = useState<{ index: number; count: number }>({ index: -1, count: 0 });

  // 用 ref 保存最新的 props，避免加入依赖导致重启进程或重复注册监听
  const latest = useRef({ t, command, args, workdir, prompt, env, onReady, onLaunchFailed, onExit, onWaiting, onRunning, onError, onNotification });
  latest.current = { t, command, args, workdir, prompt, env, onReady, onLaunchFailed, onExit, onWaiting, onRunning, onError, onNotification };

  // 读取当前主题
  const theme = useSettingsStore((s) => s.settings.theme);
  const ptyFontSize = useSettingsStore((s) => s.settings.ptyFontSize);

  // ── 初始化 xterm ──────────────────────────────────────────
  useEffect(() => {
    if (!containerRef.current) return;
    const container = containerRef.current;

    const { termTheme, termBg } = getTerminalLook(theme);
    const { fontSize, lineHeight } = getTerminalMetrics(ptyFontSize);

    const term = new Terminal({
      theme: termTheme,
      fontFamily: "'JetBrains Mono', 'Fira Code', 'Cascadia Code', monospace",
      fontSize,
      lineHeight,
      cursorBlink: true,
      cursorStyle: "bar",
      // 会话面板从不卸载，所以每个隐藏终端的回滚缓冲区会一直驻留。
      // 5000 行在终端满载时约 7MB/个，十个终端就是几十 MB。
      scrollback: TERMINAL_SCROLLBACK,
      allowTransparency: false,
      convertEol: true,
      // 搜索高亮依赖 registerDecoration，它仍属于 proposed API
      allowProposedApi: true,
    });

    const fit = new FitAddon();
    term.loadAddon(fit);
    const search = new SearchAddon();
    term.loadAddon(search);
    search.onDidChangeResults(({ resultIndex, resultCount }) => {
      setSearchResult({ index: resultIndex, count: resultCount });
    });

    // 输出内容不可信：只打开 http(s)，并要求按住修饰键点击
    const openLink = (event: MouseEvent, uri: string) => {
      if (!(IS_MAC ? event.metaKey : event.ctrlKey) || !/^https?:\/\//i.test(uri)) return;
      event.preventDefault();
      openUrl(uri).catch((error) => console.warn("[pty] open link failed", error));
    };
    const showLinkHint = (_event: MouseEvent, uri: string) => {
      container.title = `${uri}\n${latest.current.t("pty.openLinkHint", { modifier: IS_MAC ? "Cmd" : "Ctrl" })}`;
    };
    const hideLinkHint = () => { container.title = ""; };
    term.loadAddon(new WebLinksAddon(openLink, { hover: showLinkHint, leave: hideLinkHint }));
    term.options.linkHandler = { activate: openLink, hover: showLinkHint, leave: hideLinkHint };

    term.open(container);

    // WebGL 渲染器不在这里加载：每个实例会占一个 GPU 上下文，
    // 而浏览器上限约 16 个，SplitSwapLayout 又会让所有标签页常驻挂载。
    // 改为首次变为可见时再加载（见下方 active effect）。

    fit.fit();

    termRef.current = term;
    fitRef.current = fit;
    searchRef.current = search;

    // 更新容器背景色
    container.style.background = termBg;

    term.attachCustomKeyEventHandler((event: KeyboardEvent) => {
      if (event.type !== "keydown" || event.altKey) return true;
      const key = event.key.toLowerCase();

      const isSearch = key === "f"
        && (IS_MAC ? event.metaKey && !event.shiftKey : event.ctrlKey && event.shiftKey);
      if (isSearch) {
        event.preventDefault();
        event.stopPropagation();
        setSearchOpen(true);
        return false;
      }

      // macOS 的 Cmd+C / Cmd+V 由系统菜单处理。
      // Ctrl+C / Ctrl+V 只在 Windows 下接管，Ctrl+Shift 组合在 Windows 和 Linux 都可用。
      if (IS_MAC || !event.ctrlKey || event.metaKey || (!IS_WINDOWS && !event.shiftKey)) return true;
      if (key === "c") {
        if (!term.hasSelection()) return !event.shiftKey;
        event.preventDefault();
        event.stopPropagation();
        void navigator.clipboard.writeText(term.getSelection()).catch(() => {});
        // 清掉选区，下一次 Ctrl+C 才会中断程序
        term.clearSelection();
        return false;
      }
      // 不调用 preventDefault：浏览器随后触发原生 paste 事件，
      // 由 xterm 处理 bracketed paste，也不需要剪贴板读取权限。
      return key !== "v";
    });

    // 终端无法接收图片：存成文件后粘贴路径，CLI 会把它识别为附件
    const pasteHandler = (event: ClipboardEvent) => {
      const data = event.clipboardData;
      if (!data || data.getData("text/plain")) return;
      const image = [...data.items].find((item) => item.type.startsWith("image/"))?.getAsFile();
      if (!image) return;
      event.preventDefault();
      event.stopPropagation();
      void blobToBase64(image)
        .then((base64) => invoke<string>("save_pasted_image", { data: base64 }))
        .then((path) => termRef.current?.paste(/\s/.test(path) ? `"${path}"` : path))
        .catch((error) => {
          const { t } = latest.current;
          termRef.current?.writeln(
            `\r\n\x1b[31m${t("pty.imagePasteFailed", { error: describePtyError(t, error) })}\x1b[0m`
          );
        });
    };
    container.addEventListener("paste", pasteHandler, true);

    // 键盘输入 → 发给 PTY（base64 编码）
    term.onData((data: string) => {
      writePtyData(sessionId, data).catch(() => {});
    });

    return () => {
      container.removeEventListener("paste", pasteHandler, true);
      // term.dispose() 会连带释放 addon，这里只清掉引用
      webglRef.current = null;
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
      searchRef.current = null;
    };
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId]);

  // 卸载时停掉进程。只停自己启动的那一代，不影响同 id 的新会话；
  // 启动尚未返回时由启动回调根据 token 停止。
  useEffect(() => {
    return () => {
      launchTokenRef.current += 1;
      launchedKeyRef.current = null;
      const generation = generationRef.current;
      generationRef.current = null;
      if (generation !== null) stopGeneration(sessionId, generation);
    };
  }, [sessionId]);

  /// 重新计算行列数，可见时同步给 PTY。
  /// 不可见时不同步，防止收起时的极小尺寸使 CLI 异常；激活时会再同步一次。
  const syncSize = useCallback(() => {
    const term = termRef.current;
    if (!term) return;
    fitRef.current?.fit();
    if (!activeRef.current || generationRef.current === null) return;
    invoke("resize_pty", { sessionId, ...getClampedTerminalSize(term) }).catch(() => {});
  }, [sessionId]);

  // ── 主题切换时动态更新 xterm 颜色 ────────────────────────
  useEffect(() => {
    const term = termRef.current;
    if (!term) return;

    const { termTheme, termBg } = getTerminalLook(theme);
    const { fontSize, lineHeight } = getTerminalMetrics(ptyFontSize);

    // xterm 5.x 支持直接更新 options.theme
    term.options.theme = termTheme;
    term.options.fontSize = fontSize;
    term.options.lineHeight = lineHeight;

    if (containerRef.current) {
      containerRef.current.style.background = termBg;
    }

    requestAnimationFrame(syncSize);

    // system 模式：监听系统颜色变化
    if (theme === "system") {
      const mq = window.matchMedia("(prefers-color-scheme: dark)");
      const listener = (e: MediaQueryListEvent) => {
        const t = termRef.current;
        if (!t) return;
        t.options.theme = e.matches ? TERM_THEME_DARK : TERM_THEME_LIGHT;
        t.options.fontSize = ptyFontSize;
        t.options.lineHeight = 1.4;
        const bg = e.matches ? "#0a0a0c" : "#1e1e2e";
        if (containerRef.current) containerRef.current.style.background = bg;
        requestAnimationFrame(syncSize);
      };
      mq.addEventListener("change", listener);
      return () => mq.removeEventListener("change", listener);
    }
  }, [ptyFontSize, theme, syncSize]);

  const markExited = useCallback((exitCode: number | null) => {
    generationRef.current = null;
    const term = termRef.current;
    const code = exitCode ? ` (${exitCode})` : "";
    const line = `\r\n\x1b[0m\x1b[90m${latest.current.t("pty.processExited")}${code}\x1b[0m\r\n`;
    // 隐藏期间的输出还在缓冲区里，退出提示必须排在它们后面
    if (activeRef.current) term?.write(line);
    else pendingWriteRef.current.push(new TextEncoder().encode(line));
    setExited(true);
    latest.current.onExit?.();
  }, []);

  // ── 监听 PTY 数据事件 ─────────────────────────────────────
  useEffect(() => {
    const u1 = listen<{ session_id: string; data: string }>(
      ptyDataEvent(sessionId),
      ({ payload }) => {
        if (payload.session_id !== sessionId) return;
        const term = termRef.current;
        if (!term) return;
        try {
          const bytes = decodePtyChunk(payload.data);
          if (activeRef.current) {
            term.write(bytes);
            return;
          }
          // 面板不可见：先攒着，激活时回放。上限保护内存，
          // 超出后丢弃最旧的数据（CLI 的整屏重绘会覆盖掉丢失的部分）。
          pendingWriteRef.current.push(bytes);
          pendingBytesRef.current += bytes.length;
          while (pendingBytesRef.current > MAX_PENDING_BYTES && pendingWriteRef.current.length > 1) {
            const dropped = pendingWriteRef.current.shift();
            pendingBytesRef.current -= dropped?.length ?? 0;
          }
        } catch {}
      }
    );

    const u2 = listen<{ session_id: string; generation: number; exit_code: number | null }>(
      "pty-exit",
      ({ payload }) => {
        if (payload.session_id !== sessionId) return;
        lastExitRef.current = { generation: payload.generation, exitCode: payload.exit_code };
        if (generationRef.current === payload.generation) markExited(payload.exit_code);
      }
    );

    // CLI 完成任务，等待下一条 query（检测到 "? for shortcuts"）
    const u3 = listen<{ session_id: string }>(
      "pty-waiting",
      ({ payload }) => {
        if (payload.session_id !== sessionId) return;
        latest.current.onWaiting?.();
      }
    );

    // CLI 开始处理 query（检测到 "esc to interrupt"）
    const u4 = listen<{ session_id: string }>(
      "pty-running",
      ({ payload }) => {
        if (payload.session_id !== sessionId) return;
        latest.current.onRunning?.();
      }
    );

    // API 错误中断（如 Claude StopFailure hook）
    const u5 = listen<{ session_id: string; error: string }>(
      "pty-error",
      ({ payload }) => {
        if (payload.session_id !== sessionId) return;
        latest.current.onError?.(payload.error);
      }
    );

    // CLI hook: Notification（当前主要来自 Claude，需要用户确认/输入）
    const u6 = listen<{ session_id: string; title: string; message: string; notification_type: string }>(
      "pty-notification",
      ({ payload }) => {
        if (payload.session_id !== sessionId) return;
        latest.current.onNotification?.(payload.title, payload.message, payload.notification_type);
      }
    );

    listenersReadyRef.current = Promise.allSettled([u1, u2, u3, u4, u5, u6]);

    return () => {
      u1.then((f) => f()).catch(() => {});
      u2.then((f) => f()).catch(() => {});
      u3.then((f) => f()).catch(() => {});
      u4.then((f) => f()).catch(() => {});
      u5.then((f) => f()).catch(() => {});
      u6.then((f) => f()).catch(() => {});
    };
  }, [sessionId, markExited]);

  // ── 启动 PTY 进程 ─────────────────────────────────────────
  // 每个 launchKey 只启动一次，之后常驻直到退出
  const launchKey = `${launchId}:${restartCount}`;
  useEffect(() => {
    if (!active || launchedKeyRef.current === launchKey) return;

    // 稍等布局稳定，容器达到目标尺寸后再确定行列数
    const timer = setTimeout(() => {
      launchedKeyRef.current = launchKey;
      launchTokenRef.current += 1;
      const launchToken = launchTokenRef.current;
      const { command, args, workdir, prompt, env } = latest.current;
      const term = termRef.current;
      setExited(false);
      term?.reset();
      fitRef.current?.fit();
      // 打印启动提示，方便调试确认实际启动的命令
      term?.writeln(`\x1b[90m$ ${[command, ...args, ...(prompt ? ["<prompt>"] : [])].join(" ")}\x1b[0m`);

      void listenersReadyRef.current
        .then(() => {
          if (launchTokenRef.current !== launchToken) return null;
          return invoke<PtyStartResult>("start_pty_session", {
            sessionId,
            workdir,
            command,
            args,
            prompt: prompt || null,
            cols: Math.max(term?.cols ?? 80, 40),
            rows: Math.max(term?.rows ?? 24, 12),
            env: env ?? null,
          });
        })
        .then((result) => {
          if (!result) return;
          if (launchTokenRef.current !== launchToken) {
            // 启动期间组件已卸载或又发起了新的启动
            stopGeneration(sessionId, result.generation);
            return;
          }
          generationRef.current = result.generation;
          const exit = lastExitRef.current;
          if (exit?.generation === result.generation) {
            markExited(exit.exitCode);
            return;
          }
          syncSize();
          latest.current.onReady?.(result.promptDelivered);
        })
        .catch((error) => {
          if (launchTokenRef.current !== launchToken) return;
          const { t } = latest.current;
          termRef.current?.writeln(
            `\x1b[31m${t("pty.launchFailed", { error: describePtyError(t, error) })}\x1b[0m`
          );
          setExited(true);
          latest.current.onLaunchFailed?.();
        });
    }, 100);

    return () => clearTimeout(timer);
  }, [active, launchKey, sessionId, markExited, syncSize]);

  // ── 可见时 fit + focus（重新展开时恢复焦点，不重启 PTY）──
  useEffect(() => {
    if (!active) {
      // 光标闪烁是一个常驻定时器，会让不可见的终端持续触发重绘
      const hidden = termRef.current;
      if (hidden) hidden.options.cursorBlink = false;
      return;
    }

    const term = termRef.current;
    if (term) {
      term.options.cursorBlink = true;

      // 首次可见时才创建 GPU 上下文。浏览器的 WebGL 上下文上限约 16 个，
      // 超出后最早的会被强制丢弃，终端会变黑。
      if (!webglRef.current) {
        try {
          const webgl = new WebglAddon();
          webgl.onContextLoss(() => {
            webgl.dispose();
            webglRef.current = null;
          });
          term.loadAddon(webgl);
          webglRef.current = webgl;
        } catch {
          // 没有可用 GPU：继续使用 DOM 渲染
        }
      }
    }

    // 回放隐藏期间缓冲的输出
    if (term && pendingWriteRef.current.length > 0) {
      const pending = pendingWriteRef.current;
      pendingWriteRef.current = [];
      pendingBytesRef.current = 0;
      for (const chunk of pending) {
        term.write(chunk);
      }
    }

    const t = setTimeout(() => {
      syncSize();
      termRef.current?.focus();
    }, 80);
    return () => clearTimeout(t);
  }, [active, syncSize]);

  // ── ResizeObserver：自动 fit + 同步 PTY 大小给 Rust ─────
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    // 防抖：拖拽窗口/分栏时 ResizeObserver 每帧都会触发，
    // 而 fit() 要重算全部字符尺寸，resize_pty 还要走一次 IPC。
    let timer: ReturnType<typeof setTimeout> | null = null;
    const ro = new ResizeObserver(() => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        syncSize();
      }, 60);
    });
    ro.observe(el);
    return () => {
      if (timer) clearTimeout(timer);
      ro.disconnect();
    };
  }, [syncSize]);

  const findMatch = (direction: "next" | "previous", text = searchText, incremental = false) => {
    if (!text) {
      searchRef.current?.clearDecorations();
      setSearchResult({ index: -1, count: 0 });
      return;
    }
    if (direction === "next") searchRef.current?.findNext(text, { ...SEARCH_OPTIONS, incremental });
    else searchRef.current?.findPrevious(text, SEARCH_OPTIONS);
  };

  const closeSearch = () => {
    setSearchOpen(false);
    searchRef.current?.clearDecorations();
    termRef.current?.focus();
  };

  useEffect(() => {
    if (searchOpen) searchInputRef.current?.select();
  }, [searchOpen]);

  const isGlass = isGlassTheme(theme);
  const { termBg } = getTerminalLook(theme);

  return (
    <div
      className="ci-pty-terminal"
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        overflow: "hidden",
        display: "flex",
        flexDirection: "column",
        background: termBg,
      }}
    >
      {/* xterm canvas */}
      <div
        ref={containerRef}
        style={{ width: "100%", flex: 1, minHeight: 0, background: termBg }}
      />

      {!searchOpen && hovered && (
        <button
          type="button"
          onClick={() => setSearchOpen(true)}
          title={t("pty.search", { shortcut: IS_MAC ? "Cmd+F" : "Ctrl+Shift+F" })}
          aria-label={t("pty.searchPlaceholder")}
          style={{ ...searchButtonStyle, position: "absolute", top: 6, right: 16, background: "rgba(30,41,59,0.85)" }}
        >
          <Search size={13} />
        </button>
      )}

      {searchOpen && (
        <div
          role="search"
          style={{
            position: "absolute", top: 6, right: 16, zIndex: 5,
            display: "flex", alignItems: "center", gap: 2,
            padding: "3px 4px 3px 8px", borderRadius: 8,
            background: "#1e293b", border: "1px solid rgba(148,163,184,0.35)",
          }}
        >
          <input
            ref={searchInputRef}
            autoFocus
            value={searchText}
            placeholder={t("pty.searchPlaceholder")}
            aria-label={t("pty.searchPlaceholder")}
            onChange={(event) => {
              setSearchText(event.target.value);
              findMatch("next", event.target.value, true);
            }}
            onKeyDown={(event) => {
              if (event.nativeEvent.isComposing) return;
              if (event.key === "Enter") {
                event.preventDefault();
                findMatch(event.shiftKey ? "previous" : "next");
              } else if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                closeSearch();
              }
            }}
            style={{ width: 160, border: "none", outline: "none", background: "transparent", color: "#e2e8f0", fontSize: 12 }}
          />
          <span aria-live="polite" style={{ minWidth: 44, textAlign: "center", fontSize: 11, color: "#94a3b8" }}>
            {searchText && (searchResult.count > 0
              ? t("pty.searchCount", { current: searchResult.index + 1, total: searchResult.count })
              : t("pty.searchEmpty"))}
          </span>
          <button type="button" style={searchButtonStyle} aria-label={t("pty.searchPrevious")} title={t("pty.searchPrevious")} onClick={() => findMatch("previous")}>
            <ChevronUp size={14} />
          </button>
          <button type="button" style={searchButtonStyle} aria-label={t("pty.searchNext")} title={t("pty.searchNext")} onClick={() => findMatch("next")}>
            <ChevronDown size={14} />
          </button>
          <button type="button" style={searchButtonStyle} aria-label={t("common.close")} title={t("common.close")} onClick={closeSearch}>
            <X size={14} />
          </button>
        </div>
      )}

      {/* 退出后终端内容保持可见，操作栏放在终端下方而不是盖住最后几行输出 */}
      {exited && (
        <div style={{
          flexShrink: 0,
          padding: "8px 16px",
          borderTop: "1px solid rgba(148,163,184,0.18)",
          display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "center", gap: 10,
        }}>
          <span style={{
            fontSize: 11,
            color: isGlass ? "var(--ci-text-dim)" : "rgba(255,255,255,0.55)",
            fontFamily: "monospace",
          }}>
            {t("pty.sessionEnded")}
          </span>
          {exitActions ?? (
            <button type="button" style={terminalActionButtonStyle} onClick={() => setRestartCount((count) => count + 1)}>
              <RotateCw size={12} />
              {t("common.restart")}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
