//! Desktop notifications over `org.freedesktop.Notifications` — parity with
//! the original's `QSystemTrayIcon.showMessage(title, message, icon, 4000)`.
//! Fire-and-forget: each call spawns a thread with a blocking session-bus
//! connection (notifications are rare; the UI never waits).

use std::collections::HashMap;

use crate::paths;

/// Show a notification (4-second timeout like the original). `title` is the
/// service name in the original; we use the app name as the notification app
/// and the given title as the summary.
pub fn notify(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        let _ = send(&title, &body);
    });
}

fn send(summary: &str, body: &str) -> Result<(), String> {
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    // Replaces-id: monotonically increasing so notifications group.
    static NEXT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let hints: HashMap<String, zbus::zvariant::OwnedValue> = HashMap::new();
    conn.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &(
            paths::APP_NAME, // app_name
            id,              // replaces_id
            "",              // app_icon
            summary,         // summary
            body,            // body
            Vec::<String>::new(), // actions
            hints,           // hints
            4000u32,         // timeout, msecs
        ),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn notify_does_not_panic_without_bus() {
        // In a headless test env the session bus may be missing; the call must
        // not panic (the spawned thread swallows the error).
        super::notify("t", "b");
    }
}