//! Desktop completion notifications and taskbar/dock dot badge.
//!
//! When an agent run finishes while the AjelixCode window is not focused:
//! - Shows a native OS notification (Windows bottom-right toast / macOS banner).
//! - Places a small red dot badge on the taskbar (Windows overlay icon) or dock
//!   (macOS badge count), which clears automatically when the window regains focus.

use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_notification::NotificationExt;

/// Render a crisp 16x16 anti-aliased red notification dot with a thin white rim
/// so it stays sharp on both light and dark Windows taskbars.
#[cfg(target_os = "windows")]
fn badge_dot_image() -> tauri::image::Image<'static> {
    const SIZE: u32 = 16;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let center = (SIZE as f32 - 1.0) / 2.0; // 7.5
    let outer_r = 6.8_f32;
    let inner_r = 5.4_f32;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * SIZE + x) * 4) as usize;
            if dist <= inner_r {
                // Crisp red (#EF4444)
                rgba[idx] = 239;
                rgba[idx + 1] = 68;
                rgba[idx + 2] = 68;
                rgba[idx + 3] = 255;
            } else if dist <= outer_r {
                // Anti-aliased white rim for contrast
                let alpha = ((outer_r - dist).clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = alpha;
            }
        }
    }
    tauri::image::Image::new_owned(rgba, SIZE, SIZE)
}

/// Set the small notification dot on the taskbar/dock icon.
pub fn set_badge(window: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        let _ = window.set_overlay_icon(Some(badge_dot_image()));
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window.set_badge_count(Some(1));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = window;
    }
}

/// Clear the notification dot from the taskbar/dock icon (called on focus).
pub fn clear_badge(window: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        let _ = window.set_overlay_icon(None);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window.set_badge_count(None);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = window;
    }
}

/// Notify the user that an agent run finished (respecting settings and focus).
pub fn notify_run_finished(
    app: &AppHandle,
    chat_title: &str,
    succeeded: bool,
    desktop_toast: bool,
    taskbar_badge: bool,
) {
    if !desktop_toast && !taskbar_badge {
        return;
    }

    let window = app.get_webview_window("main");
    let focused = window
        .as_ref()
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false);
    if focused {
        return;
    }

    if taskbar_badge {
        if let Some(ref w) = window {
            set_badge(w);
        }
    }

    if desktop_toast {
        let title = if succeeded {
            "AjelixCode — Agent finished"
        } else {
            "AjelixCode — Agent needs attention"
        };
        let clean_chat = chat_title.trim();
        let body = if clean_chat.is_empty() || clean_chat.eq_ignore_ascii_case("new chat") {
            if succeeded {
                "Your task is ready to review.".to_owned()
            } else {
                "The run stopped with an error.".to_owned()
            }
        } else if succeeded {
            format!("Finished: {clean_chat}")
        } else {
            format!("Stopped with an error: {clean_chat}")
        };

        let _ = app.notification().builder().title(title).body(body).show();
    }
}

/// Send a custom notification from a scheduled playbook (e.g. `notify_user` tool
/// or `always` / `on_error` policy). Sets the taskbar dot badge if unfocused.
pub fn notify_custom(
    app: &AppHandle,
    title: &str,
    body: &str,
    desktop_toast: bool,
    taskbar_badge: bool,
) {
    if taskbar_badge {
        if let Some(w) = app.get_webview_window("main") {
            let focused = w.is_focused().unwrap_or(false);
            if !focused {
                set_badge(&w);
            }
        }
    }
    if desktop_toast {
        let _ = app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show();
    }
}

/// Trigger a preview notification + taskbar dot immediately (even while focused)
/// so the user can test notifications from Settings.
pub fn send_test(app: &AppHandle, desktop_toast: bool, taskbar_badge: bool) {
    if taskbar_badge {
        if let Some(w) = app.get_webview_window("main") {
            set_badge(&w);
        }
    }
    if desktop_toast {
        let _ = app
            .notification()
            .builder()
            .title("AjelixCode — Agent finished")
            .body("Notifications are working. You'll see this when a run finishes in the background.")
            .show();
    }
}
