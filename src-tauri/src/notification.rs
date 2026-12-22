//! System notifications. Clicking one opens the session it belongs to.
//!
//! `tauri-plugin-notification` drops click events on desktop, so macOS and Windows talk
//! to their native crates directly. Linux uses the plugin and has no click handling.

#[cfg(target_os = "macos")]
pub mod macos {
    use std::sync::OnceLock;

    static MAC_NOTIFICATION_APP_INIT: OnceLock<Result<(), String>> = OnceLock::new();

    /// 发送一条支持点击回调的原生 macOS 通知。
    ///
    /// - 在独立线程中调用 `mac_notification_sys::send_notification`，
    ///   该调用会**阻塞**直到用户对通知做出响应（点击 / 关闭 / 忽略）。
    /// - 用户点击通知正文后，统一走 `window::show_session(session_id)`。
    ///
    /// `subtitle` 可传 `None`；`sound` 传 `true` 时播放默认提示音。
    pub fn send_with_click_callback(
        app: tauri::AppHandle,
        title: String,
        body: String,
        subtitle: Option<String>,
        sound: bool,
        session_id: Option<String>,
    ) {
        std::thread::spawn(move || {
            use mac_notification_sys::{set_application, Notification, Sound};

            // set_application 只允许成功设置一次；后续重复调用会报错。
            // 用 OnceLock 保证进程内只初始化一次，避免“有时成功有时失败”。
            let bundle_id = app.config().identifier.clone();
            let init_result = MAC_NOTIFICATION_APP_INIT.get_or_init(|| {
                set_application(&bundle_id).map_err(|e| e.to_string())
            });
            if let Err(e) = init_result {
                // dev 场景下临时 identifier 可能未注册到 LaunchServices，
                // set_application 会失败。此时继续使用 mac_notification_sys
                // 发送通知（系统会回退到默认 app），仍可保留点击回调能力。
                eprintln!(
                    "[notification] set_application({bundle_id}) 失败，继续使用默认 app 发送通知: {e}"
                );
            }

            // 使用 Notification builder API：
            //   .wait_for_click(true) —— 阻塞等待用户点击，返回 Click 而非 None
            //   .asynchronous(false)  —— 同步模式，配合 wait_for_click 使用
            let mut notif = Notification::new();
            notif.title(&title);
            notif.message(&body);
            notif.wait_for_click(true);
            notif.asynchronous(false);
            if sound {
                notif.sound(Sound::Default);
            }
            if let Some(ref sub) = subtitle {
                notif.subtitle(sub.as_str());
            }

            eprintln!("[notification] sending notification, waiting for click...");
            let response = notif.send();

            match response {
                Ok(mac_notification_sys::NotificationResponse::Click) => {
                    eprintln!("[notification] user clicked notification: {title}");
                    let sid = session_id.clone();
                    let app_for_focus = app.clone();
                    if let Err(err) = app.run_on_main_thread(move || {
                        crate::window::show_session(&app_for_focus, sid);
                    }) {
                        eprintln!("[notification] run_on_main_thread(show_session) 失败: {err}");
                    }
                }
                Ok(mac_notification_sys::NotificationResponse::ActionButton(ref action)) => {
                    eprintln!("[notification] action button clicked: {action}");
                    let sid = session_id.clone();
                    let app_for_focus = app.clone();
                    if let Err(err) = app.run_on_main_thread(move || {
                        crate::window::show_session(&app_for_focus, sid);
                    }) {
                        eprintln!("[notification] run_on_main_thread(show_session) 失败: {err}");
                    }
                }
                Ok(other) => {
                    eprintln!("[notification] notification dismissed/ignored: {other:?}");
                }
                Err(e) => {
                    eprintln!("[notification] send 失败: {e:?}");
                }
            }
        });
    }
}

#[cfg(windows)]
fn send_windows(
    app: &tauri::AppHandle,
    title: &str,
    body: &str,
    sound: bool,
    session_id: Option<String>,
) -> Result<(), String> {
    use tauri_winrt_notification::{Sound, Toast};

    // Windows only shows toasts for registered identities. The installer registers ours;
    // a dev build borrows PowerShell's.
    let app_id = if cfg!(debug_assertions) {
        Toast::POWERSHELL_APP_ID.to_string()
    } else {
        app.config().identifier.clone()
    };
    let handle = app.clone();
    Toast::new(&app_id)
        .title(title)
        .text1(body)
        .sound(sound.then_some(Sound::Default))
        .on_activated(move |_| {
            // Called on a WinRT thread.
            let target = handle.clone();
            let session_id = session_id.clone();
            let _ = handle.run_on_main_thread(move || {
                crate::window::show_session(&target, session_id);
            });
            Ok(())
        })
        .show()
        .map_err(|e| e.to_string())
}

/// Sends a notification unless the user turned notifications off.
pub fn send_notification_with_callback(
    app: tauri::AppHandle,
    title: String,
    body: String,
    subtitle: Option<String>,
    sound: Option<bool>,
    session_id: Option<String>,
) -> Result<(), String> {
    if !crate::integration_control::notifications_and_hooks_enabled(&app) {
        eprintln!("[notification] skipped because notifications and hooks are disabled");
        return Ok(());
    }

    let sound = sound.unwrap_or(true);

    #[cfg(target_os = "macos")]
    {
        macos::send_with_click_callback(app, title, body, subtitle, sound, session_id);
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    {
        use tauri::Manager;
        let _ = subtitle;

        #[cfg(windows)]
        let sent = send_windows(&app, &title, &body, sound, session_id);
        #[cfg(not(windows))]
        let sent = {
            use tauri_plugin_notification::NotificationExt;
            let _ = (sound, session_id);
            app.notification()
                .builder()
                .title(&title)
                .body(&body)
                .show()
                .map_err(|e| e.to_string())
        };

        sent.map_err(|e| {
            crate::i18n::translate(
                crate::i18n::current_locale(&app.state::<crate::i18n::LocaleState>()),
                "notifications.send_failed",
                &[("error", &e)],
            )
        })
    }
}
