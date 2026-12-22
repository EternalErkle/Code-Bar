use std::{
    collections::HashMap,
    io::Write,
    sync::{Arc, Mutex},
};

use notify::RecommendedWatcher;

// ── 子进程注册表 ───────────────────────────────────────────────
pub type ProcessMap = Arc<Mutex<HashMap<String, std::process::Child>>>;

// ── PTY 注册表 ────────────────────────────────────────────────
/// session_id → PTY master writer
pub type PtyWriterMap = Arc<Mutex<HashMap<String, Box<dyn Write + Send>>>>;
/// session_id → PTY child 进程（用于 kill/wait）
pub type PtyKillerMap = Arc<Mutex<HashMap<String, Box<dyn portable_pty::Child + Send>>>>;
/// session_id → MasterPty（用于 resize）
pub type PtyMasterMap = Arc<Mutex<HashMap<String, Box<dyn portable_pty::MasterPty + Send>>>>;

#[derive(Debug, Clone, Default)]
pub struct PtySessionMeta {
    pub runner_type: String,
    pub workdir: String,
    /// 全局单调递增的启动代次。读取线程用它判断自己是否已被同 id 的新会话取代。
    pub generation: u64,
}

/// session_id → PTY 会话元信息（用于 hooks 事件精确路由）
pub type PtySessionMetaMap = Arc<Mutex<HashMap<String, PtySessionMeta>>>;

/// session_id → Windows Job Object 句柄（仅 Windows）。
/// 用来在关闭 PTY 会话 / 退出应用时，把 shell 派生出的整棵子进程树
/// （例如用户在终端里跑的 python 脚本）一并杀掉，而不只是杀顶层 shell。
#[cfg(windows)]
pub type JobObjectMap = crate::job_object::JobObjectMap;

/// session_id → Git watcher（用于 SCM 自动刷新）
pub type GitWatcherMap = Arc<Mutex<HashMap<String, RecommendedWatcher>>>;
