use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AppLocale {
    ZhCn,
    EnUs,
    Ar,
}

impl Default for AppLocale {
    fn default() -> Self {
        Self::EnUs
    }
}

impl AppLocale {

    pub fn parse(value: &str) -> Self {
        let value = value.trim().to_ascii_lowercase();
        match value.split(['-', '_']).next() {
            Some("zh") => Self::ZhCn,
            Some("ar") => Self::Ar,
            _ => Self::default(),
        }
    }
}

#[derive(Default)]
pub struct LocaleState(pub Mutex<AppLocale>);

pub fn current_locale(state: &tauri::State<'_, LocaleState>) -> AppLocale {
    *state.0.lock().unwrap()
}

pub fn translate(locale: AppLocale, key: &str, vars: &[(&str, &str)]) -> String {
    let template = match (locale, key) {
        (AppLocale::ZhCn, "notifications.codex_turn_complete") => "Codex 已完成当前回合",
        (AppLocale::ZhCn, "notifications.codex_generic") => "Codex 通知: {{type}}",
        (AppLocale::ZhCn, "notifications.send_failed") => "通知发送失败: {{error}}",
        (AppLocale::ZhCn, "notifications.unknown_error") => "未知错误",
        (AppLocale::ZhCn, "session.default_name") => "会话 {{id}}",
        (AppLocale::ZhCn, "session.continue_session") => "继续会话",
        (AppLocale::ZhCn, "tray.quit") => "退出 Code Bar",
        (AppLocale::ZhCn, "tray.show") => "显示 Code Bar",
        (AppLocale::ZhCn, "tray.new_session") => "新建会话",
        (AppLocale::ZhCn, "tray.waiting") => "等待中的会话",
        (AppLocale::ZhCn, "quit.cancel") => "取消",
        (AppLocale::ZhCn, "quit.unresponsive") => "Code Bar 界面没有响应。现在退出会结束所有会话，未保存的文件更改将丢失。",
        (AppLocale::ZhCn, "dialog.pick_folder") => "选择项目文件夹",
        (AppLocale::ZhCn, "dialog.pick_knowledge") => "选择要复制到项目的文件",
        (AppLocale::EnUs, "notifications.codex_turn_complete") => "Codex finished the current turn",
        (AppLocale::EnUs, "notifications.codex_generic") => "Codex notification: {{type}}",
        (AppLocale::EnUs, "notifications.send_failed") => "Failed to send notification: {{error}}",
        (AppLocale::EnUs, "notifications.unknown_error") => "Unknown error",
        (AppLocale::EnUs, "session.default_name") => "Session {{id}}",
        (AppLocale::EnUs, "session.continue_session") => "Continue session",
        (AppLocale::EnUs, "tray.quit") => "Quit Code Bar",
        (AppLocale::EnUs, "tray.show") => "Show Code Bar",
        (AppLocale::EnUs, "tray.new_session") => "New session",
        (AppLocale::EnUs, "tray.waiting") => "Waiting sessions",
        (AppLocale::EnUs, "quit.cancel") => "Cancel",
        (AppLocale::EnUs, "quit.unresponsive") => "The Code Bar window is not responding. Quitting now ends all sessions and loses unsaved file changes.",
        (AppLocale::EnUs, "dialog.pick_folder") => "Choose a project folder",
        (AppLocale::EnUs, "dialog.pick_knowledge") => "Choose files to copy into the project",
        (AppLocale::Ar, "notifications.codex_turn_complete") => "أنهى Codex الدور الحالي",
        (AppLocale::Ar, "notifications.codex_generic") => "إشعار Codex: {{type}}",
        (AppLocale::Ar, "notifications.send_failed") => "فشل إرسال الإشعار: {{error}}",
        (AppLocale::Ar, "notifications.unknown_error") => "خطأ غير معروف",
        (AppLocale::Ar, "session.default_name") => "الجلسة {{id}}",
        (AppLocale::Ar, "session.continue_session") => "متابعة الجلسة",
        (AppLocale::Ar, "tray.quit") => "إنهاء Code Bar",
        (AppLocale::Ar, "tray.show") => "إظهار Code Bar",
        (AppLocale::Ar, "tray.new_session") => "جلسة جديدة",
        (AppLocale::Ar, "tray.waiting") => "جلسات بانتظارك",
        (AppLocale::Ar, "quit.cancel") => "إلغاء",
        (AppLocale::Ar, "quit.unresponsive") => "نافذة Code Bar لا تستجيب. الإنهاء الآن يوقف كل الجلسات وتضيع تغييرات الملفات غير المحفوظة.",
        (AppLocale::Ar, "dialog.pick_folder") => "اختر مجلد المشروع",
        (AppLocale::Ar, "dialog.pick_knowledge") => "اختر الملفات لنسخها إلى المشروع",
        _ => key,
    };

    vars.iter().fold(template.to_string(), |acc, (name, value)| {
        acc.replace(&format!("{{{{{name}}}}}"), value)
    })
}

#[tauri::command]
pub fn set_app_locale(
    app: tauri::AppHandle,
    locale: String,
    state: tauri::State<'_, LocaleState>,
) {
    let parsed = AppLocale::parse(&locale);
    let changed = std::mem::replace(&mut *state.0.lock().unwrap(), parsed) != parsed;
    // The tray menu is built before the UI reports its language.
    if changed {
        crate::tray::refresh(&app);
    }
}
