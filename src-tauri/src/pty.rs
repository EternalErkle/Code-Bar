use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use tauri::{Emitter, Manager};

use crate::{
    cli_detect::resolve_command_path,
    state::{PtyKillerMap, PtySessionMeta, PtySessionMetaMap},
    util::{expand_path, home_dir, resolve_windows_pty_command},
};

/// PTY 启动代次计数器。全局唯一且只增不减，因此代次绝不会被复用。
static PTY_GENERATION: AtomicU64 = AtomicU64::new(1);

/// stop_pty_session 等待进程树清空的上限。
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// 退出应用时留给 CLI 自行收尾的时间，超时后强制终结。
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// 强制终结之后等待内核回收的时间。
const KILL_SETTLE: Duration = Duration::from_millis(500);
/// 命令行里能安全携带的 prompt 上限（Windows 整条命令行上限约 32K 个 UTF-16 单元）。
const MAX_PROMPT_ARG_UNITS: usize = 24_000;
/// 前端按错误码翻译，见 messages.ts 的 pty.error.*
const ERR_STOP_TIMEOUT: &str = "stopTimeout";
const ERR_UNSAFE_ARGUMENT: &str = "unsafeShellArgument";
const ERR_SHUTTING_DOWN: &str = "shuttingDown";
const ERR_NOT_RUNNING: &str = "notRunning";
const ERR_FOLDER_MISSING: &str = "folderMissing";

/// 获取锁并在中毒时恢复。
///
/// 一次 panic 会毒化 Mutex，之后每一条 PTY 命令都会跟着 panic。
/// 这些 map 里没有需要保护的跨字段不变量，恢复内部值是安全的。
fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 每个会话独立的数据事件名。
///
/// Tauri 的 emit 是广播：用统一事件名时，每条输出都会投递给所有已挂载的终端，
/// 开销随会话数线性放大。事件名只保留 Tauri 允许的字符集。
pub fn pty_data_event(session_id: &str) -> String {
    let safe: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("pty-data:{safe}")
}

// ── PTY 输出状态机 ────────────────────────────────────────────────

/// PTY 输出的可见文字状态，用于检测 CLI 等待/运行状态
struct AnsiStripper {
    state: u8, // 0=normal, 1=ESC, 2=CSI
    window: Vec<u8>,
}

impl AnsiStripper {
    fn new() -> Self {
        Self {
            state: 0,
            window: Vec::with_capacity(256),
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match self.state {
                0 => {
                    if byte == 0x1b {
                        self.state = 1;
                    } else if byte >= 0x20 || byte == b'\r' || byte == b'\n' {
                        self.window.push(byte);
                        if self.window.len() > 256 {
                            self.window.drain(..128);
                        }
                    }
                }
                1 => {
                    self.state = if byte == b'[' { 2 } else { 0 };
                }
                2 => {
                    if byte >= 0x40 && byte <= 0x7e {
                        self.state = 0;
                    }
                }
                _ => {
                    self.state = 0;
                }
            }
        }
    }

    fn visible(&self) -> &[u8] {
        &self.window
    }

    fn clear(&mut self) {
        self.window.clear();
    }
}

// ── 进程树 ────────────────────────────────────────────────────────

/// 一个 PTY 会话的进程树：顶层 CLI 加上它派生的所有子进程。
pub struct PtyProcess {
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// 顶层进程是否已退出，由等待线程置位
    exited: Arc<AtomicBool>,
    #[cfg(windows)]
    job: Option<crate::job_object::JobHandle>,
    /// portable-pty 在 Unix 上对子进程执行 setsid，因此 pid 就是进程组 id
    #[cfg(unix)]
    pgid: Option<i32>,
}

impl PtyProcess {
    /// 立即结束整棵进程树（Unix 先发 SIGHUP，由 kill_hard 兜底）。
    fn terminate(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            unsafe {
                libc::killpg(pgid, libc::SIGHUP);
            }
            return;
        }
        // 没有 Job / 进程组时至少结束顶层进程
        if !self.exited.load(Ordering::SeqCst) {
            let _ = self.killer.kill();
        }
    }

    fn kill_hard(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            unsafe {
                libc::killpg(pgid, libc::SIGKILL);
            }
            return;
        }
        self.terminate();
    }

    fn is_gone(&self) -> bool {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            if job.active_processes() != 0 {
                return false;
            }
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            if unsafe { libc::killpg(pgid, 0) } == 0 {
                return false;
            }
        }
        self.exited.load(Ordering::SeqCst)
    }

    /// 轮询直到进程树清空或到达截止时间
    fn wait_gone(&self, deadline: Instant) -> bool {
        loop {
            if self.is_gone() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

// ── 会话注册表 ────────────────────────────────────────────────────

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;
type EventSink = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

struct PtyIo {
    writer: SharedWriter,
    master: Box<dyn MasterPty + Send>,
    /// CLI 是否开启了 bracketed paste（输出里出现过 ESC[?2004h）
    bracketed_paste: Arc<AtomicBool>,
}

/// 正在清理中的会话计数。
///
/// 会话从表中摘除之后进程树还要一小段时间才真正消失。
/// 第二个 stop 调用者（例如删除 worktree 前）必须等到这次清理完成，
/// 而不是因为「表里已经没有了」就立刻得到成功。
#[derive(Default)]
struct Teardowns {
    active: Mutex<HashMap<String, usize>>,
    changed: Condvar,
}

impl Teardowns {
    fn begin(&self, session_id: &str) {
        *lock_or_recover(&self.active)
            .entry(session_id.to_string())
            .or_insert(0) += 1;
    }

    fn end(&self, session_id: &str) {
        let mut active = lock_or_recover(&self.active);
        if let Some(count) = active.get_mut(session_id) {
            *count -= 1;
            if *count == 0 {
                active.remove(session_id);
            }
        }
        self.changed.notify_all();
    }

    fn wait(&self, session_id: &str, timeout: Duration) -> bool {
        let active = lock_or_recover(&self.active);
        let (active, _) = self
            .changed
            .wait_timeout_while(active, timeout, |map| map.contains_key(session_id))
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !active.contains_key(session_id)
    }
}

/// 从注册表中摘下来的会话，由持有者负责清理
struct TakenSession {
    process: Option<PtyProcess>,
    io: Option<PtyIo>,
    generation: u64,
}

/// 全部 PTY 会话。锁序固定为 meta → processes → io；
/// 终结进程、关闭伪控制台、写入 PTY 都可能阻塞，一律在锁外进行。
#[derive(Clone, Default)]
pub struct PtyRegistry {
    pub meta: PtySessionMetaMap,
    pub processes: PtyKillerMap,
    io: Arc<Mutex<HashMap<String, PtyIo>>>,
    teardowns: Arc<Teardowns>,
    shutting_down: Arc<AtomicBool>,
    shutdown_lock: Arc<Mutex<()>>,
}

struct LaunchSpec {
    session_id: String,
    runner_type: String,
    workdir: String,
    cols: u16,
    rows: u16,
    command: CommandBuilder,
}

fn exit_payload(session_id: &str, generation: u64, exit_code: Option<u32>) -> serde_json::Value {
    serde_json::json!({
        "session_id": session_id,
        "generation": generation,
        "exit_code": exit_code,
    })
}

impl PtyRegistry {
    /// 摘除会话并登记一次清理。必须在持有 meta 锁时调用，
    /// 这样其它线程要么看到会话还在，要么看到清理正在进行。
    fn take_locked(
        &self,
        meta: &mut HashMap<String, PtySessionMeta>,
        session_id: &str,
    ) -> Option<TakenSession> {
        let info = meta.remove(session_id)?;
        let process = lock_or_recover(&self.processes).remove(session_id);
        let io = lock_or_recover(&self.io).remove(session_id);
        crate::session_activity::exited(session_id, info.generation);
        self.teardowns.begin(session_id);
        Some(TakenSession {
            process,
            io,
            generation: info.generation,
        })
    }

    /// 摘除会话；给定 generation 时只在仍是该代次时才摘除
    fn take(&self, session_id: &str, generation: Option<u64>) -> Option<TakenSession> {
        let mut meta = lock_or_recover(&self.meta);
        let current = meta.get(session_id)?.generation;
        if generation.is_some_and(|expected| expected != current) {
            return None;
        }
        self.take_locked(&mut meta, session_id)
    }

    /// 结束进程树并关闭伪控制台，然后等到进程树清空。会阻塞，不可持锁调用。
    ///
    /// 先终结进程再关闭控制台：Windows 10 上 ClosePseudoConsole 会等待
    /// 仍然存活的客户端处理关闭事件，最长约 5 秒。
    fn teardown(&self, session_id: &str, mut taken: TakenSession, on_closed: impl FnOnce()) {
        if let Some(process) = taken.process.as_mut() {
            process.terminate();
        }
        drop(taken.io.take());
        on_closed();
        if let Some(mut process) = taken.process.take() {
            if !process.wait_gone(Instant::now() + Duration::from_secs(1)) {
                process.kill_hard();
                if !process.wait_gone(Instant::now() + Duration::from_secs(60)) {
                    eprintln!("[pty] process tree still alive after kill, session={session_id}");
                }
            }
        }
        self.teardowns.end(session_id);
    }

    fn teardown_in_background(&self, session_id: &str, taken: TakenSession) {
        let registry = self.clone();
        let id = session_id.to_string();
        std::thread::spawn(move || registry.teardown(&id, taken, || {}));
    }

    /// 停止会话，直到进程树清空才返回。会话不存在时等待进行中的清理后返回成功。
    fn stop(
        &self,
        emit: &EventSink,
        session_id: &str,
        generation: Option<u64>,
        timeout: Duration,
    ) -> Result<(), String> {
        if let Some(taken) = self.take(session_id, generation) {
            // 先上报再清理：同 id 的新会话只可能在这之后启动，
            // 旧会话的退出事件不会被误认成新会话的。
            emit(
                "pty-exit",
                exit_payload(session_id, taken.generation, None),
            );
            self.teardown_in_background(session_id, taken);
        }
        if self.teardowns.wait(session_id, timeout) {
            Ok(())
        } else {
            Err(ERR_STOP_TIMEOUT.to_string())
        }
    }

    /// 启动会话并返回本次启动的代次
    fn launch(&self, emit: EventSink, spec: LaunchSpec) -> Result<u64, String> {
        let LaunchSpec {
            session_id,
            runner_type,
            workdir,
            cols,
            rows,
            command,
        } = spec;

        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(ERR_SHUTTING_DOWN.to_string());
        }

        // 同 id 的旧会话先清理干净，避免两个 CLI 同时操作一个目录
        if let Some(old) = self.take(&session_id, None) {
            self.teardown_in_background(&session_id, old);
        }
        if !self.teardowns.wait(&session_id, STOP_TIMEOUT) {
            return Err(ERR_STOP_TIMEOUT.to_string());
        }

        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("openpty: {e}"))?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("clone reader: {e}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("take writer: {e}"))?;

        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| format!("spawn: {e}"))?;

        // 紧跟在 spawn 之后、任何加锁之前加入 Job：这段间隔里派生的子进程不受管理。
        #[cfg(windows)]
        let job = child
            .process_id()
            .ok_or_else(|| "process id unavailable".to_string())
            .and_then(crate::job_object::JobHandle::attach)
            .map_err(|e| eprintln!("[pty] job attach failed, session={session_id}: {e}"))
            .ok();

        // slave 持有伪控制台的引用，不释放的话丢弃 master 也关不掉它
        drop(pair.slave);

        let generation = PTY_GENERATION.fetch_add(1, Ordering::SeqCst);
        let exited = Arc::new(AtomicBool::new(false));
        let bracketed_paste = Arc::new(AtomicBool::new(false));
        let process = PtyProcess {
            killer: child.clone_killer(),
            exited: exited.clone(),
            #[cfg(windows)]
            job,
            #[cfg(unix)]
            pgid: child.process_id().map(|pid| pid as i32),
        };
        let io = PtyIo {
            writer: Arc::new(Mutex::new(writer)),
            master: pair.master,
            bracketed_paste: bracketed_paste.clone(),
        };

        // 在 meta 锁内检查关闭标志：shutdown 先置位再取锁，两者不会互相漏掉
        let (superseded, refused) = {
            let mut meta = lock_or_recover(&self.meta);
            let superseded = self.take_locked(&mut meta, &session_id);
            lock_or_recover(&self.processes).insert(session_id.clone(), process);
            lock_or_recover(&self.io).insert(session_id.clone(), io);
            meta.insert(
                session_id.clone(),
                PtySessionMeta {
                    runner_type,
                    workdir,
                    generation,
                },
            );
            crate::session_activity::launched(&session_id, generation);
            let refused = if self.shutting_down.load(Ordering::SeqCst) {
                self.take_locked(&mut meta, &session_id)
            } else {
                None
            };
            (superseded, refused)
        };
        if let Some(old) = superseded {
            self.teardown_in_background(&session_id, old);
        }
        let was_refused = refused.is_some();
        if let Some(taken) = refused {
            self.teardown_in_background(&session_id, taken);
        }

        // 输出管线分成两级：
        //   读取线程 —— 只做阻塞 read，尽快把数据交给通道，避免 PTY 缓冲区回压；
        //   派发线程 —— 在一个短窗口内合并多次读取，再一次性 emit。
        // 合并是关键：CLI 重绘满屏时每秒产生上百次小块读取，
        // 逐块 emit 会让事件分发和 webview 重绘成为瓶颈。
        let (chunk_tx, chunk_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if chunk_tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        // 派发线程结束时 drained_tx 被丢弃，等待线程由此得知输出已全部送出
        let (drained_tx, drained_rx) = std::sync::mpsc::channel::<()>();
        {
            let emit = emit.clone();
            let id = session_id.clone();
            std::thread::spawn(move || {
                dispatch_output(&emit, &id, chunk_rx, &bracketed_paste);
                drop(drained_tx);
            });
        }

        // 等待线程：Windows 的 ConPTY 在关闭之前不会给读取端 EOF，
        // 所以 CLI 自行退出只能靠等待进程发现。
        {
            let registry = self.clone();
            let id = session_id.clone();
            std::thread::spawn(move || {
                let exit_code = child.wait().ok().map(|status| status.exit_code());
                exited.store(true, Ordering::SeqCst);
                // 已被 stop / 重启 / 关闭流程摘走时由对方负责清理和上报
                let Some(taken) = registry.take(&id, Some(generation)) else {
                    return;
                };
                registry.teardown(&id, taken, || {
                    let _ = drained_rx.recv_timeout(Duration::from_secs(2));
                    emit("pty-exit", exit_payload(&id, generation, exit_code));
                });
            });
        }

        if was_refused {
            return Err(ERR_SHUTTING_DOWN.to_string());
        }
        Ok(generation)
    }

    /// 应用退出：关闭所有伪控制台让 CLI 自行收尾，超时后强制终结。
    /// 幂等；并发调用会等第一次完成。此后不再允许启动新会话。
    fn shutdown(&self) {
        let _running = lock_or_recover(&self.shutdown_lock);
        self.shutting_down.store(true, Ordering::SeqCst);

        let taken: Vec<(String, TakenSession)> = {
            let mut meta = lock_or_recover(&self.meta);
            let ids: Vec<String> = meta.keys().cloned().collect();
            ids.into_iter()
                .filter_map(|id| self.take_locked(&mut meta, &id).map(|taken| (id, taken)))
                .collect()
        };
        if taken.is_empty() {
            return;
        }

        let mut processes = Vec::with_capacity(taken.len());
        for (id, mut session) in taken {
            // 关闭控制台会向 CLI 发送关闭事件，但调用本身可能阻塞数秒
            if let Some(io) = session.io.take() {
                std::thread::spawn(move || drop(io));
            }
            if let Some(process) = session.process.take() {
                #[cfg(unix)]
                let process = {
                    let mut process = process;
                    process.terminate();
                    process
                };
                processes.push((id, process));
            }
        }

        let deadline = Instant::now() + SHUTDOWN_GRACE;
        let mut all_gone = true;
        for (_, process) in &processes {
            all_gone &= process.wait_gone(deadline);
        }
        if !all_gone {
            for (_, process) in &mut processes {
                if !process.is_gone() {
                    process.kill_hard();
                }
            }
            let deadline = Instant::now() + KILL_SETTLE;
            for (id, process) in &processes {
                if !process.wait_gone(deadline) {
                    eprintln!("[pty] process tree still alive at shutdown, session={id}");
                }
            }
        }
        for (id, _) in &processes {
            self.teardowns.end(id);
        }
    }

    fn writer(&self, session_id: &str) -> Option<(SharedWriter, Arc<AtomicBool>)> {
        lock_or_recover(&self.io)
            .get(session_id)
            .map(|io| (io.writer.clone(), io.bracketed_paste.clone()))
    }
}

/// 合并输出、转发给前端，并从屏幕文字推断 CLI 状态。通道关闭时返回。
fn dispatch_output(
    emit: &EventSink,
    session_id: &str,
    chunks: std::sync::mpsc::Receiver<Vec<u8>>,
    bracketed_paste: &AtomicBool,
) {
    use base64::Engine;
    const FLUSH_WINDOW: Duration = Duration::from_millis(8);
    const MAX_BATCH: usize = 512 * 1024;

    let data_event = pty_data_event(session_id);
    let mut stripper = AnsiStripper::new();
    // 0 = unknown, 1 = running, 2 = waiting
    let mut last_status: u8 = 0;

    while let Ok(mut batch) = chunks.recv() {
        let deadline = Instant::now() + FLUSH_WINDOW;
        while batch.len() < MAX_BATCH {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match chunks.recv_timeout(deadline - now) {
                Ok(next) => batch.extend_from_slice(&next),
                Err(_) => break,
            }
        }

        if let Some(enabled) = last_bracketed_paste_mode(&batch) {
            bracketed_paste.store(enabled, Ordering::Relaxed);
        }

        let b64 = base64::engine::general_purpose::STANDARD.encode(&batch);
        emit(
            &data_event,
            serde_json::json!({ "session_id": session_id, "data": b64 }),
        );

        crate::session_activity::output(session_id);

        // 检测 CLI 状态特征
        if crate::session_lifecycle::take_permission_prompt(session_id) {
            stripper.clear();
            last_status = 0;
        }
        stripper.feed(&batch);
        let visible = String::from_utf8_lossy(stripper.visible());
        let new_status = if visible.contains("? for shortcuts") {
            2u8 // waiting
        } else if visible.contains("esc to interrupt") {
            1u8 // running
        } else {
            0u8
        };

        if new_status != 0 && new_status != last_status {
            last_status = new_status;
            stripper.clear();
            let event = if new_status == 2 {
                "pty-waiting"
            } else {
                "pty-running"
            };
            emit(event, serde_json::json!({ "session_id": session_id }));
        }
    }
}

/// 这批输出里最后一次 bracketed paste 开关；没有出现则返回 None
fn last_bracketed_paste_mode(batch: &[u8]) -> Option<bool> {
    const PREFIX: &[u8] = b"\x1b[?2004";
    batch
        .windows(PREFIX.len() + 1)
        .rev()
        .find(|window| window.starts_with(PREFIX) && matches!(window[PREFIX.len()], b'h' | b'l'))
        .map(|window| window[PREFIX.len()] == b'h')
}

// ── 启动计划 ──────────────────────────────────────────────────────

#[derive(Debug, PartialEq)]
struct LaunchPlan {
    program: String,
    args: Vec<String>,
    /// prompt 是否已放进命令行。为 false 时由前端在 CLI 就绪后经 PTY 发送。
    prompt_delivered: bool,
}

fn is_batch_file(command: &str) -> bool {
    std::path::Path::new(command)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// cmd.exe 会解释这些字符，引号也不能可靠地屏蔽它们
fn has_cmd_metacharacter(value: &str) -> bool {
    value
        .chars()
        .any(|c| matches!(c, '&' | '|' | '<' | '>' | '^' | '%' | '!' | '"') || c.is_control())
}

/// 决定实际启动的程序和参数。
///
/// prompt 是不可信文本，绝不能经过 cmd.exe：只能靠批处理启动的 CLI
/// 先不带 prompt 启动，其余参数里若含 cmd 元字符则拒绝启动。
fn plan_launch(
    resolved_command: &str,
    args: &[String],
    prompt: Option<&str>,
) -> Result<LaunchPlan, String> {
    let (program, mut args) = resolve_windows_pty_command(resolved_command, args);
    let prompt = prompt.map(str::trim).filter(|prompt| !prompt.is_empty());

    if cfg!(windows) && is_batch_file(&program) {
        if has_cmd_metacharacter(&program) || args.iter().any(|arg| has_cmd_metacharacter(arg)) {
            return Err(ERR_UNSAFE_ARGUMENT.to_string());
        }
        // 用 call 开头，避免 cmd /c 在首字符是引号时剥掉首尾引号
        let mut shell_args = vec!["/d".into(), "/c".into(), "call".into(), program];
        shell_args.append(&mut args);
        return Ok(LaunchPlan {
            program: "cmd.exe".to_string(),
            args: shell_args,
            prompt_delivered: prompt.is_none(),
        });
    }

    let prompt_delivered = match prompt {
        None => true,
        Some(prompt)
            if prompt.encode_utf16().count() > MAX_PROMPT_ARG_UNITS || prompt.contains('\0') =>
        {
            false
        }
        Some(prompt) => {
            // `--` 之后的内容一律按位置参数处理，以 - 开头的 prompt 不会被当成选项
            args.push("--".to_string());
            args.push(prompt.to_string());
            true
        }
    };
    Ok(LaunchPlan {
        program,
        args,
        prompt_delivered,
    })
}

fn build_command(
    plan: &LaunchPlan,
    workdir: &str,
    runner_type: &str,
    env: Option<Vec<(String, String)>>,
) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(&plan.program);
    cmd.args(&plan.args);
    cmd.cwd(workdir);

    // 继承基础环境变量
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let codebar_tmp = crate::util::codebar_tmp_dir()
        .to_string_lossy()
        .to_string();
    cmd.env("TMPDIR", &codebar_tmp);
    cmd.env("TEMP", &codebar_tmp);
    cmd.env("TMP", &codebar_tmp);
    if let Some(home) = home_dir() {
        cmd.env("HOME", home.to_string_lossy().to_string());
        #[cfg(windows)]
        cmd.env("USERPROFILE", home.to_string_lossy().to_string());
    }

    // 构建子进程 PATH（补充 node 所在目录，供 claude/codex 等 Node.js 脚本使用）
    {
        let base_path = std::env::var("PATH").unwrap_or_default();
        let node_path = resolve_command_path("node");
        let node_dir = std::path::Path::new(&node_path)
            .parent()
            .map(|dir| dir.to_string_lossy().to_string());
        let sep = if cfg!(windows) { ';' } else { ':' };
        let enriched_path = match node_dir {
            Some(dir) if !base_path.split(sep).any(|s| s == dir) => {
                format!("{dir}{sep}{base_path}")
            }
            _ => base_path,
        };
        cmd.env("PATH", enriched_path);
    }

    // 注入调用方传入的额外环境变量
    for (k, v) in env.into_iter().flatten() {
        cmd.env(k, v);
    }

    // hook 鉴权令牌。必须排在调用方环境变量之后注入，这样前端即使传入同名变量
    // 也无法覆盖真实令牌；前端自始至终不接触该值，避免 webview 被注入后泄露。
    // 生成失败时不注入：监听端会因此拒绝全部请求（fail closed）。
    if let Some(token) = crate::hook_auth::run_token() {
        cmd.env(crate::hook_auth::HOOK_TOKEN_ENV, token);
    }
    if let Some(address) = crate::hooks::listener_address(runner_type) {
        cmd.env(crate::hooks::HOOK_ADDRESS_ENV, address);
    }
    cmd
}

// ── Tauri Commands ────────────────────────────────────────────────

fn registry(app: &tauri::AppHandle) -> PtyRegistry {
    app.state::<PtyRegistry>().inner().clone()
}

fn event_sink(app: &tauri::AppHandle) -> EventSink {
    let app = app.clone();
    Arc::new(move |event, payload| {
        let _ = app.emit(event, payload);
    })
}

/// 应用退出前调用：让所有 CLI 收尾，约 2 秒后强制结束剩余进程树。
/// 同步且幂等；返回后不再接受新的 PTY 会话，因此只能在确定要退出时调用。
pub fn shutdown_all(app: &tauri::AppHandle) {
    registry(app).shutdown();
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyStartResult {
    /// 传给 stop_pty_session 可只停止这一次启动；pty-exit 事件也会带上它
    generation: u64,
    prompt_delivered: bool,
}

/// 启动 PTY 会话
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn start_pty_session(
    app: tauri::AppHandle,
    session_id: String,
    workdir: String,
    command: String,
    mut args: Vec<String>,
    prompt: Option<String>,
    cols: u16,
    rows: u16,
    mut env: Option<Vec<(String, String)>>,
) -> Result<PtyStartResult, String> {
    let registry = registry(&app);
    let emit = event_sink(&app);
    // 解析 CLI 路径和清理旧会话都会阻塞
    tokio::task::spawn_blocking(move || {
        let workdir = expand_path(&workdir);
        // portable-pty would silently use the home folder instead.
        if !std::path::Path::new(&workdir).is_dir() {
            return Err(ERR_FOLDER_MISSING.to_string());
        }
        let runner_type = env
            .as_ref()
            .and_then(|pairs| {
                pairs
                    .iter()
                    .find(|(k, _)| k == "CODE_BAR_RUNNER_TYPE")
                    .map(|(_, v)| v.clone())
            })
            .unwrap_or_else(|| {
                std::path::Path::new(&command)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| match name {
                        "claude" => "claude-code",
                        other => other,
                    })
                    .unwrap_or_default()
                    .to_string()
            });

        // Hook events of a CLI started in a side terminal must not be matched to the session
        // that runs in the same folder.
        let pairs = env.get_or_insert_with(Vec::new);
        if !pairs.iter().any(|(k, _)| k == "CODE_BAR_SESSION_ID") {
            pairs.push(("CODE_BAR_SESSION_ID".to_string(), session_id.clone()));
        }

        // Puts its own arguments in front, so it has to run before the command line is planned.
        crate::projects::apply_to_launch(&app, &session_id, &runner_type, &mut args, &mut env);
        let plan = plan_launch(&resolve_command_path(&command), &args, prompt.as_deref())?;
        let command = build_command(&plan, &workdir, &runner_type, env);
        let generation = registry.launch(
            emit,
            LaunchSpec {
                session_id,
                runner_type,
                command,
                workdir,
                cols,
                rows,
            },
        )?;
        Ok(PtyStartResult {
            generation,
            prompt_delivered: plan.prompt_delivered,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 解析用户真实的交互式 shell，供通用终端组件使用。
///
/// 之前终端组件硬编码 `exec zsh -i`：bash / fish 用户会被强制切到 zsh，
/// 未安装 zsh 的机器上则直接启动失败。
#[tauri::command]
pub fn resolve_user_shell() -> String {
    #[cfg(windows)]
    {
        return std::env::var("COMSPEC")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "cmd.exe".to_string());
    }

    #[cfg(not(windows))]
    {
        if let Ok(shell) = std::env::var("SHELL") {
            let shell = shell.trim();
            if !shell.is_empty() && std::path::Path::new(shell).exists() {
                return shell.to_string();
            }
        }

        for candidate in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
            if std::path::Path::new(candidate).exists() {
                return candidate.to_string();
            }
        }

        "/bin/sh".to_string()
    }
}

/// 向 PTY 写入数据（键盘输入，base64 编码）
///
/// 必须是 async + spawn_blocking：CLI 忙于处理、没有读取 stdin 时，
/// write_all 会阻塞。只锁住该会话自己的 writer，不影响其它会话。
#[tauri::command]
pub async fn write_pty(
    app: tauri::AppHandle,
    session_id: String,
    data: String,
) -> Result<(), String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .map_err(|e| format!("base64 decode: {e}"))?;
    let Some((writer, _)) = registry(&app).writer(&session_id) else {
        return Ok(());
    };
    crate::session_activity::input(&session_id, &bytes);
    tokio::task::spawn_blocking(move || {
        lock_or_recover(&writer)
            .write_all(&bytes)
            .map_err(|e| format!("write: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 把一段文本整理成终端粘贴的形式。多行文本在 CLI 支持时加上 bracketed paste
/// 标记，否则换行会被当成逐行提交。文本自带的 ESC 会被去掉，防止提前结束粘贴。
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\x1b', "");
    if bracketed && text.contains('\n') {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

/// 向 PTY 发送一段文本并提交。会话不存在时返回错误，不会静默丢弃。
#[tauri::command]
pub async fn send_pty_query(
    app: tauri::AppHandle,
    session_id: String,
    query: String,
) -> Result<(), String> {
    let Some((writer, bracketed)) = registry(&app).writer(&session_id) else {
        return Err(ERR_NOT_RUNNING.to_string());
    };
    crate::session_activity::input(&session_id, query.as_bytes());
    tokio::task::spawn_blocking(move || {
        let bytes = paste_bytes(&query, bracketed.load(Ordering::Relaxed));
        let mut writer = lock_or_recover(&writer);
        let write = |writer: &mut Box<dyn Write + Send>, data: &[u8]| {
            writer
                .write_all(data)
                .and_then(|_| writer.flush())
                .map_err(|e| format!("write: {e}"))
        };
        write(&mut writer, &bytes)?;
        // 回车单独发送：和正文同一批到达时，CLI 会把它当成粘贴内容里的换行
        std::thread::sleep(Duration::from_millis(80));
        write(&mut writer, b"\r")
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 调整 PTY 大小（cols/rows 至少为 20/5，防止 SIGWINCH 异常）
#[tauri::command]
pub async fn resize_pty(
    app: tauri::AppHandle,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let registry = registry(&app);
    tokio::task::spawn_blocking(move || {
        if let Some(io) = lock_or_recover(&registry.io).get(&session_id) {
            io.master
                .resize(PtySize {
                    rows: rows.max(5),
                    cols: cols.max(20),
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|e| format!("resize: {e}"))?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 停止 PTY 会话，整棵进程树清空后才返回；5 秒内没有清空则返回 "stopTimeout"。
///
/// 传入 generation 时只停止那一次启动。会话不存在时返回成功，
/// 但若它正在清理中，仍会等清理完成。
#[tauri::command]
pub async fn stop_pty_session(
    app: tauri::AppHandle,
    session_id: String,
    generation: Option<u64>,
) -> Result<(), String> {
    let registry = registry(&app);
    let emit = event_sink(&app);
    tokio::task::spawn_blocking(move || {
        registry.stop(&emit, &session_id, generation, STOP_TIMEOUT)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── 图片粘贴 ──────────────────────────────────────────────────────

const MAX_PASTED_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const PASTED_IMAGE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

fn pasted_image_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

/// 把剪贴板图片存成临时文件并返回路径。终端无法传输图片，
/// 而 Claude Code 和 Codex 都会把粘贴的图片路径识别为附件。
#[tauri::command]
pub async fn save_pasted_image(data: String) -> Result<String, String> {
    use base64::Engine;
    tokio::task::spawn_blocking(move || {
        if data.len() > MAX_PASTED_IMAGE_BYTES * 4 / 3 + 4 {
            return Err("imageTooLarge".to_string());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&data)
            .map_err(|e| format!("base64 decode: {e}"))?;
        let ext = pasted_image_extension(&bytes).ok_or("imageUnsupported")?;

        let dir = crate::util::codebar_tmp_dir().join("pasted-images");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let expired = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > PASTED_IMAGE_MAX_AGE);
            if expired {
                let _ = std::fs::remove_file(entry.path());
            }
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let path = dir.join(format!("paste-{stamp}.{ext}"));
        std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE_PROMPTS: [&str; 5] = [
        "fix a&hostname",
        "say \" & echo INJECTED",
        "print %PATHEXT% and !VAR!",
        "first line\nsecond line\r\nthird",
        "--version",
    ];

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn prompt_is_the_last_positional_argument() {
        for prompt in HOSTILE_PROMPTS {
            let plan = plan_launch("claude.exe", &args(&["--resume", "abc"]), Some(prompt)).unwrap();
            assert_eq!(plan.program, "claude.exe");
            assert_eq!(plan.args, args(&["--resume", "abc", "--", prompt]));
            assert!(plan.prompt_delivered);
        }
    }

    #[test]
    fn oversized_prompt_is_left_for_the_terminal() {
        let prompt = "x".repeat(MAX_PROMPT_ARG_UNITS + 1);
        let plan = plan_launch("claude.exe", &[], Some(&prompt)).unwrap();
        assert!(plan.args.is_empty());
        assert!(!plan.prompt_delivered);
    }

    #[test]
    fn paste_keeps_newlines_inside_one_paste() {
        assert_eq!(paste_bytes("a\r\nb\rc", true), b"\x1b[200~a\nb\nc\x1b[201~");
        assert_eq!(paste_bytes("a\nb", false), b"a\nb");
        assert_eq!(paste_bytes("one", true), b"one");
        assert_eq!(paste_bytes("a\x1b[201~\nb", true), b"\x1b[200~a[201~\nb\x1b[201~");
    }

    #[test]
    fn bracketed_paste_mode_uses_the_latest_switch() {
        assert_eq!(last_bracketed_paste_mode(b"hello"), None);
        assert_eq!(last_bracketed_paste_mode(b"\x1b[?2004hx"), Some(true));
        assert_eq!(last_bracketed_paste_mode(b"\x1b[?2004h..\x1b[?2004l"), Some(false));
    }

    #[test]
    fn image_type_comes_from_the_content() {
        assert_eq!(pasted_image_extension(b"\x89PNG\r\n"), Some("png"));
        assert_eq!(pasted_image_extension(b"MZ\x90"), None);
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::sync::mpsc::{channel, Receiver};

        #[test]
        fn batch_only_cli_never_receives_the_prompt() {
            for prompt in HOSTILE_PROMPTS {
                let plan = plan_launch(r"C:\no such dir\tool.cmd", &args(&["--flag"]), Some(prompt)).unwrap();
                assert_eq!(plan.program, "cmd.exe");
                assert_eq!(
                    plan.args,
                    args(&["/d", "/c", "call", r"C:\no such dir\tool.cmd", "--flag"])
                );
                assert!(!plan.prompt_delivered);
            }
        }

        #[test]
        fn batch_only_cli_rejects_shell_metacharacters() {
            for arg in ["a&b", "%PATH%", "a\"b", "a\nb", "a|b", "a^b"] {
                assert_eq!(
                    plan_launch(r"C:\x\tool.cmd", &args(&[arg]), None),
                    Err(ERR_UNSAFE_ARGUMENT.to_string())
                );
            }
        }

        fn sink() -> (EventSink, Receiver<(String, serde_json::Value)>) {
            let (tx, rx) = channel();
            let tx = Mutex::new(tx);
            let sink: EventSink = Arc::new(move |event, payload| {
                let _ = lock_or_recover(&tx).send((event.to_string(), payload));
            });
            (sink, rx)
        }

        fn spec(id: &str, program: &str, args: &[&str]) -> LaunchSpec {
            let mut command = CommandBuilder::new(program);
            command.args(args);
            LaunchSpec {
                session_id: id.into(),
                runner_type: "test".into(),
                workdir: String::new(),
                cols: 80,
                rows: 24,
                command,
            }
        }

        fn wait_exit(rx: &Receiver<(String, serde_json::Value)>) -> (serde_json::Value, String) {
            use base64::Engine;
            let mut output = Vec::new();
            loop {
                let (event, payload) = rx
                    .recv_timeout(Duration::from_secs(20))
                    .expect("pty-exit not received");
                if event == "pty-exit" {
                    return (payload, String::from_utf8_lossy(&output).into_owned());
                }
                if let Some(data) = payload["data"].as_str() {
                    output.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .unwrap(),
                    );
                }
            }
        }

        #[test]
        fn natural_exit_is_reported_after_the_output() {
            let registry = PtyRegistry::default();
            let (sink, rx) = sink();
            let generation = registry
                .launch(sink, spec("t", "cmd.exe", &["/d", "/c", "echo final-line& exit 7"]))
                .unwrap();
            let (payload, output) = wait_exit(&rx);
            assert_eq!(payload["generation"], generation);
            assert_eq!(payload["exit_code"], 7);
            assert!(output.contains("final-line"), "{output:?}");
            assert!(registry.teardowns.wait("t", STOP_TIMEOUT));
            assert!(lock_or_recover(&registry.processes).is_empty());
            assert!(lock_or_recover(&registry.io).is_empty());
        }

        #[test]
        fn stop_empties_the_process_tree() {
            let registry = PtyRegistry::default();
            let (sink, rx) = sink();
            let generation = registry
                .launch(sink.clone(), spec("t", "cmd.exe", &["/d", "/c", "ping -n 60 127.0.0.1"]))
                .unwrap();
            std::thread::sleep(Duration::from_millis(500));

            // 过期代次不影响当前会话
            registry.stop(&sink, "t", Some(generation + 1), STOP_TIMEOUT).unwrap();
            assert!(lock_or_recover(&registry.meta).contains_key("t"));

            let started = Instant::now();
            registry.stop(&sink, "t", Some(generation), STOP_TIMEOUT).unwrap();
            assert!(started.elapsed() < Duration::from_secs(3));
            assert!(lock_or_recover(&registry.meta).is_empty());
            wait_exit(&rx);
            registry.stop(&sink, "t", None, STOP_TIMEOUT).unwrap();
        }

        #[test]
        fn restart_replaces_the_previous_generation() {
            let registry = PtyRegistry::default();
            let (sink, _rx) = sink();
            let long = ["/d", "/c", "ping -n 60 127.0.0.1"];
            let first = registry.launch(sink.clone(), spec("t", "cmd.exe", &long)).unwrap();
            let second = registry.launch(sink.clone(), spec("t", "cmd.exe", &long)).unwrap();
            assert!(second > first);
            assert_eq!(lock_or_recover(&registry.meta)["t"].generation, second);
            registry.stop(&sink, "t", None, STOP_TIMEOUT).unwrap();
        }

        #[test]
        fn shutdown_is_idempotent_and_refuses_new_sessions() {
            let registry = PtyRegistry::default();
            let (sink, _rx) = sink();
            for id in ["a", "b"] {
                registry
                    .launch(sink.clone(), spec(id, "cmd.exe", &["/d", "/c", "ping -n 60 127.0.0.1"]))
                    .unwrap();
            }
            let started = Instant::now();
            registry.shutdown();
            assert!(started.elapsed() < Duration::from_secs(4));
            assert!(lock_or_recover(&registry.processes).is_empty());
            assert!(registry.teardowns.wait("a", Duration::ZERO));
            registry.shutdown();
            assert_eq!(
                registry.launch(sink, spec("c", "cmd.exe", &["/d", "/c", "exit"])),
                Err(ERR_SHUTTING_DOWN.to_string())
            );
        }

        /// 完整链路：npm 风格的 shim 指向 .exe，危险文本必须逐字到达目标程序
        #[test]
        fn shim_target_receives_hostile_prompts_verbatim() {
            let node = resolve_command_path("node");
            if !std::path::Path::new(&node).is_file() {
                eprintln!("node not found, skipping");
                return;
            }
            let dir = std::env::temp_dir().join(format!("codebar-shim-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            // 目标是 node.exe 的副本，改名后等价于 npm 包自带的原生 CLI
            let target = dir.join("tool.exe");
            std::fs::copy(&node, &target).unwrap();
            let shim = dir.join("tool.cmd");
            std::fs::write(&shim, "@ECHO off\r\n\"%dp0%\\tool.exe\"   %*\r\n").unwrap();
            let script = dir.join("dump.js");
            std::fs::write(
                &script,
                "require('fs').writeFileSync(process.argv[2], JSON.stringify(process.argv.slice(3)))",
            )
            .unwrap();

            for prompt in HOSTILE_PROMPTS {
                let out = dir.join("out.json");
                let _ = std::fs::remove_file(&out);
                let plan = plan_launch(
                    &shim.to_string_lossy(),
                    &args(&[&script.to_string_lossy(), &out.to_string_lossy()]),
                    Some(prompt),
                )
                .unwrap();
                assert!(plan.program.ends_with("tool.exe"), "{}", plan.program);
                let registry = PtyRegistry::default();
                let (sink, rx) = sink();
                let mut command = CommandBuilder::new(&plan.program);
                command.args(&plan.args);
                let mut launch = spec("t", "", &[]);
                launch.command = command;
                registry.launch(sink, launch).unwrap();
                wait_exit(&rx);
                let received: Vec<String> =
                    serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
                assert_eq!(received, args(&["--", prompt]));
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
