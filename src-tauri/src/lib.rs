// ── 模块声明 ──────────────────────────────────────────────────────
mod attention;
mod cli_detect;
mod config_file;
mod git;
mod hook_auth;
mod hooks;
mod i18n;
#[cfg(windows)]
mod job_object;
mod integration_control;
mod notification;
mod projects;
mod provider_sessions;
mod pty;
mod quit;
mod runtime_scope;
mod session_files;
mod session_activity;
mod session_lifecycle;
mod session_search;
mod shared_mcp;
mod state;
mod tray;
mod ui_state;
mod usage;
mod util;
mod window;

use state::{
    GitWatcherMap,
};

// ── macOS PATH 修复 ───────────────────────────────────────────────

/// GUI .app 启动时 PATH 极度精简，补充 Homebrew 等常见路径
#[cfg(target_os = "macos")]
fn fix_path_env() {
    use std::env;
    let current = env::var("PATH").unwrap_or_default();
    let extra = ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"];
    let mut parts: Vec<&str> = current.split(':').collect();
    for dir in extra.iter().rev() {
        if !parts.contains(dir) {
            parts.insert(0, dir);
        }
    }
    env::set_var("PATH", parts.join(":"));
}

// ── Windows taskbar identity ─────────────────────────────────────

/// Groups the taskbar button with a pinned shortcut. Must run before any window exists.
/// The installer's shortcut carries the bundle identifier; dev builds stay separate.
#[cfg(windows)]
fn set_app_user_model_id(identifier: &str) {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    let id = if cfg!(debug_assertions) {
        format!("{identifier}.dev")
    } else {
        identifier.to_string()
    };
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(wide.as_ptr()) };
    if result < 0 {
        eprintln!("[window] setting the taskbar identity failed: {result:#x}");
    }
}

// ── 应用入口 ──────────────────────────────────────────────────────

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "macos")]
    fix_path_env();

    let context = tauri::generate_context!();
    #[cfg(windows)]
    set_app_user_model_id(&context.config().identifier);

    let ptys = pty::PtyRegistry::default();
    let builder = tauri::Builder::default();
    #[cfg(not(debug_assertions))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
        // 多次点击 exe 时复用已运行实例并唤起窗口。
        window::show_main(app);
    }));

    let builder = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_liquid_glass::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(window::saved_state_flags())
                .with_filename(window::saved_state_filename())
                .build(),
        )
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .arg(window::START_MINIMIZED_ARG)
                .app_name(if cfg!(debug_assertions) { "Code Bar Dev" } else { "Code Bar" })
                .build(),
        )
        .manage(i18n::LocaleState::default())
        .manage(ptys.processes.clone())
        .manage(ptys.meta.clone())
        .manage(ptys)
        .manage(GitWatcherMap::default())
        .manage(window::WindowPrefs::default())
        .manage(quit::QuitState::default())
        .manage(attention::AttentionState::default())
        .manage(tray::TraySessions::default())
        .manage(shared_mcp::SharedServers::default());

    let builder = builder
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Regular);

            // 启动 CLI hook 接收器（Unix Socket / Windows Loopback TCP）
            hooks::start_hook_socket_servers(app.handle().clone());

            // 启动时按持久化偏好协调通知与 hooks 配置。
            //
            // 放到后台线程：它要读写 settings.json，还要解析 node 的绝对路径
            // （最坏情况退化成 3 秒的 shell 探测）。这些都不该挡在窗口出现之前。
            {
                let reconcile_handle = app.handle().clone();
                std::thread::spawn(move || {
                    match hooks::reconcile_integrations_on_startup(&reconcile_handle) {
                        Ok(message) => eprintln!("[hooks] startup reconcile ok: {message}"),
                        Err(e) => eprintln!("[hooks] startup reconcile failed: {e}"),
                    }
                });
            }

            // tauri.conf.json declares no windows: a default one would load the whole
            // frontend a second time.
            window::open_at_startup(app.handle())?;
            tray::create(app.handle())?;

            // 后台预热 CLI 路径缓存（消除冷启动延迟）
            std::thread::spawn(|| {
                for cli in &["node", "claude", "codex"] {
                    let _ = cli_detect::resolve_command_path(cli);
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // 窗口控制
            window::window_ready,
            window::show_main_window,
            window::set_keep_in_tray,
            window::get_start_with_system,
            window::set_start_with_system,
            window::pick_folder,
            attention::set_waiting_sessions,
            quit::acknowledge_quit,
            quit::finish_quit,
            // API Key 安全存储
            // CLI 检测
            cli_detect::check_cli,
            // Source control
            git::exec::scm_cancel_operation,
            git::status::scm_refresh,
            git::diff::scm_file_diff,
            git::actions::scm_stage_paths,
            git::actions::scm_unstage_paths,
            git::actions::scm_discard_paths,
            git::actions::scm_apply_hunk,
            git::actions::scm_commit,
            git::actions::scm_undo_last_commit,
            git::actions::scm_list_stashes,
            git::actions::scm_stash_push,
            git::actions::scm_stash_action,
            git::branch::scm_list_branches,
            git::branch::scm_switch_branch,
            git::branch::scm_create_branch,
            git::branch::scm_merge_into_base,
            git::branch::scm_update_from_base,
            git::conflict::scm_read_conflict,
            git::conflict::scm_resolve_conflict,
            git::conflict::scm_continue_operation,
            git::conflict::scm_abort_operation,
            git::history::scm_history,
            git::history::scm_session_branch,
            git::history::scm_commit_files,
            git::remote::scm_push,
            git::remote::scm_fetch,
            git::remote::scm_pull,
            git::remote::scm_create_pull_request,
            git::message::scm_generate_message,
            git::watch::start_git_watch,
            git::watch::stop_git_watch,
            // Session files
            session_files::remember_session_workdir,
            session_files::remove_session_workdir,
            session_files::read_session_file,
            session_files::write_session_file,
            session_files::list_session_directory,
            session_files::read_session_image,
            session_files::stat_session_files,
            session_files::create_session_entry,
            session_files::rename_session_entry,
            session_files::trash_session_entry,
            session_files::locate_session_entry,
            session_search::list_session_files,
            session_search::search_session_files,
            session_search::cancel_session_search,
            // Git Worktree 管理
            git::worktree::setup_session_worktree,
            git::worktree::teardown_session_worktree,
            git::worktree::list_repo_options,
            git::worktree::preflight_session_removal,
            git::worktree::find_missing_folders,
            // PTY 终端
            pty::start_pty_session,
            session_activity::list_idle_sessions,
            pty::resolve_user_shell,
            pty::write_pty,
            pty::resize_pty,
            pty::stop_pty_session,
            pty::send_pty_query,
            pty::save_pasted_image,
            // 通知 & Hooks
            hooks::send_notification,
            i18n::set_app_locale,
            hooks::set_notifications_and_hooks_enabled,
            hooks::get_notifications_and_hooks_status,
            hooks::trust_workspace,
            ui_state::load_ui_states,
            ui_state::load_deleted_ui_state,
            ui_state::mark_deleted_items,
            ui_state::clear_deleted_items,
            ui_state::save_ui_state,
            ui_state::remove_ui_state,
            ui_state::reserve_session_id,
            ui_state::bootstrap_workspace_sessions,
            ui_state::save_recovery_binding,
            ui_state::take_state_notices,
            usage::refresh_runner_usage,
            // Project context
            projects::load_project_context,
            projects::record_closed_session,
            projects::save_project_instructions,
            projects::read_project_memory,
            projects::save_project_memory,
            projects::remove_project_memory,
            projects::pick_project_knowledge,
            projects::remove_project_knowledge,
            projects::delete_project_context,
            projects::find_claude_memory,
            projects::copy_claude_memory,
            projects::list_mcp_servers,
        ]);

    let app = builder
        .build(context)
        .expect("error while building tauri application");

    app.run(|app, event| match event {
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => window::show_main(app),
        // Only `app.exit(code)` ends the process. Losing the window does not.
        tauri::RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
        tauri::RunEvent::Exit => quit::end_all_sessions(app),
        _ => {}
    });
}
