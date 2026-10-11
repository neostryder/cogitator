//! A desktop notice for the person at the machine. Only Windows shows one; elsewhere it is a log line.

#[cfg(windows)]
pub fn toast(title: &str, body: &str) {
    use tauri_winrt_notification::Toast;
    let (title, body) = (title.to_string(), body.to_string());
    // Showing a notice can block on the shell, so it never runs on an async worker.
    std::thread::spawn(move || {
        if let Err(e) = Toast::new(Toast::POWERSHELL_APP_ID).title(&title).text1(&body).show() {
            tracing::warn!(error = %e, "could not show the notice");
        }
    });
}

#[cfg(not(windows))]
pub fn toast(title: &str, body: &str) {
    tracing::info!(%title, %body, "notice");
}
