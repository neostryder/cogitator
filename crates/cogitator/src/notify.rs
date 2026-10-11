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

#[cfg(test)]
mod tests {
    /// Shows a real notice; run by hand with `cargo test shows_a_notice -- --ignored` to see the desktop toast.
    #[test]
    #[ignore = "shows a desktop notice"]
    fn shows_a_notice() {
        super::toast("Cogitator is still using the GPU", "gemma-4-12b (6.8 GB) is idle and releases in about 1 min 40 s. Nothing new loads until the machine has been quiet for 5 min.");
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}
