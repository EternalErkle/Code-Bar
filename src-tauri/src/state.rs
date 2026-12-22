use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use notify::RecommendedWatcher;

// ── PTY 注册表 ────────────────────────────────────────────────
/// session_id → PTY 进程树。键集合即当前存活的会话。
/// 由 pty::PtyRegistry 维护，其它模块只应读取。
pub type PtyKillerMap = Arc<Mutex<HashMap<String, crate::pty::PtyProcess>>>;

#[derive(Debug, Clone, Default)]
pub struct PtySessionMeta {
    pub runner_type: String,
    pub workdir: String,
    /// 全局单调递增的启动代次。读取线程用它判断自己是否已被同 id 的新会话取代。
    pub generation: u64,
}

/// session_id → PTY 会话元信息（用于 hooks 事件精确路由）
pub type PtySessionMetaMap = Arc<Mutex<HashMap<String, PtySessionMeta>>>;

/// session_id → Git watcher（用于 SCM 自动刷新）
pub type GitWatcherMap = Arc<Mutex<HashMap<String, RecommendedWatcher>>>;
