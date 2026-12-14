/// 固定目录失败时不能借助 WebView 显示错误，否则 SDK 可能先创建系统缓存目录。
#[cfg(windows)]
pub(crate) fn show_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let title_array = "Agent Dock 启动失败\0".encode_utf16().collect::<Vec<_>>();
    let message_array = message
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // 两个缓冲区在同步对话框返回前均有效，且以 NUL 结束。
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message_array.as_ptr(),
            title_array.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// 与 Tauri 共用同一 GTK 版本；必须在主线程、数据库和路由启动前调用。
#[cfg(target_os = "linux")]
pub(crate) fn initialize_display() -> Result<(), crate::domain::CommandError> {
    gtk::init().map_err(|_| {
        crate::domain::CommandError::new(
            crate::domain::ErrorCode::RuntimeUnconfirmed,
            "无法初始化 Linux 图形会话，请在可用的 X11/Wayland 桌面中启动 Agent Dock。",
        )
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn show_error(message: &str) {
    use gtk::prelude::*;

    if let Err(error) = initialize_display() {
        eprintln!("Agent Dock 启动失败：{} {message}", error.message);
        return;
    }
    let dialog = gtk::MessageDialog::builder()
        .title("Agent Dock 启动失败")
        .text("Agent Dock 启动失败")
        .secondary_text(message)
        .message_type(gtk::MessageType::Error)
        .buttons(gtk::ButtonsType::Ok)
        .modal(true)
        .build();
    dialog.run();
    dialog.close();
}
