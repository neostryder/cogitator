//! The tray icon: the cabinet's state at a glance, for the person at the machine.
//!
//! The mark is the Patient Eye. The eye is shut while nothing is being served and open while a request is in flight, the ring
//! around it shows how much of the memory budget is in use, and a dot appears only when something needs the owner (amber) or has
//! failed (red). The tooltip and the menu carry the same few lines. Left click opens the cabinet; the menu can pause the GPU
//! loads for a while or free the GPU now.
//!
//! What to show is worked out by `summarize`, which is plain data in and out and runs everywhere. Only the Windows notification
//! area is wired up so far; the macOS menu bar follows.

use crate::icon::{Dot, Look};

/// Everything the tray needs from the running gateway, gathered in one pass.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub budget_mb: u64,
    pub used_mb: u64,
    /// Models with a request in flight right now.
    pub serving: Vec<String>,
    /// Models loaded right now, serving or idle.
    pub loaded: Vec<String>,
    /// Always-on services that are not running.
    pub down_services: Vec<String>,
    pub down_peers: Vec<String>,
    pub pending_installs: usize,
    /// Seconds left on a pause the owner set; absent when not paused.
    pub paused_secs: Option<u64>,
    /// Whether this machine has a load gate, which decides whether the pause items are offered.
    pub has_gate: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub look: Look,
    pub tooltip: String,
    /// The lines the menu shows above its actions, most important first.
    pub lines: Vec<String>,
}

fn gb(mb: u64) -> String {
    format!("{:.1} GB", mb as f64 / 1000.0)
}

fn names(list: &[String]) -> String {
    match list {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Windows cuts a tooltip at 127 characters.
const TOOLTIP_MAX: usize = 127;

pub fn summarize(i: &Inputs) -> Summary {
    let mut lines = Vec::new();
    lines.push(if !i.serving.is_empty() {
        format!("Serving {}", names(&i.serving))
    } else if !i.loaded.is_empty() {
        format!("Idle, {} loaded", names(&i.loaded))
    } else {
        "Idle, nothing loaded".to_string()
    });
    if i.budget_mb > 0 {
        lines.push(format!("Memory {} of {} in use", gb(i.used_mb), gb(i.budget_mb)));
    }
    if i.pending_installs > 0 {
        lines.push(format!("{} for your approval", plural(i.pending_installs, "install waits", "installs wait")));
    }
    for peer in &i.down_peers {
        lines.push(format!("{peer} is not answering"));
    }
    for service in &i.down_services {
        lines.push(format!("{service} is not running"));
    }
    if let Some(left) = i.paused_secs {
        lines.push(format!("GPU loads paused, {} min left", left.div_ceil(60)));
    }

    let dot = if !i.down_peers.is_empty() || !i.down_services.is_empty() {
        Dot::Red
    } else if i.pending_installs > 0 {
        Dot::Amber
    } else {
        Dot::None
    };
    // The ring moves in twentieths so a model loading does not repaint the icon every second.
    let ledger = if i.budget_mb == 0 { 0.0 } else { ((i.used_mb as f32 / i.budget_mb as f32).clamp(0.0, 1.0) * 20.0).round() / 20.0 };
    let mut tooltip = format!("Cogitator: {}", lines.join(". "));
    if tooltip.chars().count() > TOOLTIP_MAX {
        tooltip = tooltip.chars().take(TOOLTIP_MAX - 3).collect::<String>() + "...";
    }
    Summary { look: Look::tray(!i.serving.is_empty(), ledger, dot), tooltip, lines }
}

#[cfg(windows)]
pub use win::spawn;

/// No tray on this platform yet.
#[cfg(not(windows))]
pub fn spawn(_state: crate::gateway::AppState, _rt: tokio::runtime::Handle, _url: String) {}

#[cfg(windows)]
mod win {
    use super::{Summary, summarize};
    use crate::gateway::AppState;
    use std::time::Duration;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, SW_SHOWNORMAL, SetTimer, TranslateMessage, WM_TIMER};

    /// Starts the tray on its own thread, which owns the icon and runs the message loop the notification area needs.
    pub fn spawn(state: AppState, rt: tokio::runtime::Handle, url: String) {
        let started = std::thread::Builder::new().name("tray".into()).spawn(move || {
            if let Err(e) = run(&state, &rt, &url) {
                tracing::warn!(error = %e, "the tray icon could not start");
            }
        });
        if let Err(e) = started {
            tracing::warn!(error = %e, "the tray thread could not start");
        }
    }

    fn icon_for(summary: &Summary) -> Result<Icon, String> {
        let rgba = crate::icon::rgba(&summary.look, 64).ok_or("the icon did not render")?;
        Icon::from_rgba(rgba, 64, 64).map_err(|e| e.to_string())
    }

    fn menu_for(summary: &Summary, has_gate: bool, paused: bool) -> Result<Menu, String> {
        let menu = Menu::new();
        let add = |item: &dyn tray_icon::menu::IsMenuItem| menu.append(item).map_err(|e| e.to_string());
        for line in &summary.lines {
            add(&MenuItem::new(line, false, None))?;
        }
        add(&PredefinedMenuItem::separator())?;
        add(&MenuItem::with_id("open", "Open the cabinet", true, None))?;
        if has_gate {
            if paused {
                add(&MenuItem::with_id("resume", "Resume GPU loads", true, None))?;
            } else {
                add(&MenuItem::with_id("pause1", "Pause GPU loads for 1 hour", true, None))?;
                add(&MenuItem::with_id("pause4", "Pause GPU loads for 4 hours", true, None))?;
            }
        }
        add(&MenuItem::with_id("free", "Free the GPU now", true, None))?;
        Ok(menu)
    }

    fn open(url: &str) {
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (verb, target) = (wide("open"), wide(url));
        // SAFETY: both strings are NUL-terminated and outlive the call; the other arguments are documented as optional.
        unsafe {
            ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
        }
    }

    fn act(id: &str, state: &AppState, rt: &tokio::runtime::Handle, url: &str) {
        let pause = |minutes: u64| {
            if let Some(gate) = state.manager.gate() {
                gate.pause(Duration::from_secs(minutes * 60));
                let manager = state.manager.clone();
                rt.spawn(async move {
                    manager.unload_gated_idle().await;
                });
            }
        };
        match id {
            "open" => open(url),
            "pause1" => pause(60),
            "pause4" => pause(240),
            "resume" => {
                if let Some(gate) = state.manager.gate() {
                    gate.resume();
                }
            }
            "free" => {
                let manager = state.manager.clone();
                rt.spawn(async move {
                    manager.yield_all().await;
                });
            }
            _ => {}
        }
    }

    fn run(state: &AppState, rt: &tokio::runtime::Handle, url: &str) -> Result<(), String> {
        let inputs = state.tray_inputs();
        let mut summary = summarize(&inputs);
        let tray = TrayIconBuilder::new()
            .with_icon(icon_for(&summary)?)
            .with_tooltip(&summary.tooltip)
            .with_menu(Box::new(menu_for(&summary, inputs.has_gate, inputs.paused_secs.is_some())?))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| e.to_string())?;
        tracing::info!("the tray icon is up");

        // A thread timer wakes the loop each second to refresh the icon; menu and click events arrive as messages in between.
        // SAFETY: a null window handle makes this a thread timer, which posts WM_TIMER to this thread's queue.
        unsafe { SetTimer(std::ptr::null_mut(), 1, 1000, None) };
        // SAFETY: MSG is plain data for which all-zero is a valid empty value.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        // SAFETY: standard message loop on the thread that created the tray icon.
        while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                act(event.id.as_ref(), state, rt, url);
            }
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                    open(url);
                }
            }
            if msg.message == WM_TIMER {
                let inputs = state.tray_inputs();
                let next = summarize(&inputs);
                if next != summary {
                    if next.look != summary.look
                        && let Ok(icon) = icon_for(&next)
                    {
                        let _ = tray.set_icon(Some(icon));
                    }
                    let _ = tray.set_tooltip(Some(&next.tooltip));
                    if let Ok(menu) = menu_for(&next, inputs.has_gate, inputs.paused_secs.is_some()) {
                        tray.set_menu(Some(Box::new(menu)));
                    }
                    summary = next;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> Inputs {
        Inputs { budget_mb: 11000, used_mb: 7000, serving: vec!["gemma-12b".into()], loaded: vec!["gemma-12b".into(), "nomic-embed".into()], has_gate: true, ..Inputs::default() }
    }

    #[test]
    fn serving_opens_the_eye_and_names_what_is_served() {
        let s = summarize(&busy());
        assert!(s.look.open && s.look.dot == Dot::None);
        assert_eq!(s.lines[0], "Serving gemma-12b");
        assert_eq!(s.lines[1], "Memory 7.0 GB of 11.0 GB in use");
        assert!(s.tooltip.starts_with("Cogitator: Serving gemma-12b. Memory 7.0 GB"));
    }

    #[test]
    fn an_idle_cabinet_keeps_its_eye_shut() {
        let s = summarize(&Inputs { serving: Vec::new(), ..busy() });
        assert!(!s.look.open);
        assert_eq!(s.lines[0], "Idle, gemma-12b and nomic-embed loaded");
        let empty = summarize(&Inputs { budget_mb: 11000, ..Inputs::default() });
        assert_eq!(empty.lines[0], "Idle, nothing loaded");
        assert_eq!(empty.look.ledger, 0.0);
    }

    #[test]
    fn the_dot_is_amber_when_something_waits_and_red_when_something_failed() {
        let waiting = summarize(&Inputs { pending_installs: 2, ..busy() });
        assert_eq!(waiting.look.dot, Dot::Amber);
        assert!(waiting.lines.contains(&"2 installs wait for your approval".to_string()));
        let one = summarize(&Inputs { pending_installs: 1, ..busy() });
        assert!(one.lines.contains(&"1 install waits for your approval".to_string()));
        let down = summarize(&Inputs { pending_installs: 2, down_peers: vec!["bilbo".into()], ..busy() });
        assert_eq!(down.look.dot, Dot::Red, "a failure outranks a request");
        assert!(down.lines.contains(&"bilbo is not answering".to_string()));
        let service = summarize(&Inputs { down_services: vec!["laya-lora".into()], ..busy() });
        assert_eq!(service.look.dot, Dot::Red);
    }

    #[test]
    fn a_pause_is_said_but_is_not_an_alarm() {
        let s = summarize(&Inputs { paused_secs: Some(3100), ..busy() });
        assert_eq!(s.look.dot, Dot::None);
        assert_eq!(s.lines.last().unwrap(), "GPU loads paused, 52 min left");
    }

    #[test]
    fn the_ring_moves_in_twentieths_and_never_leaves_the_circle() {
        let at = |used| summarize(&Inputs { budget_mb: 1000, used_mb: used, ..Inputs::default() }).look.ledger;
        assert_eq!(at(500), 0.5);
        assert_eq!(at(503), 0.5, "a few MB does not repaint the icon");
        assert_eq!(at(5000), 1.0);
    }

    #[test]
    fn a_long_summary_still_fits_the_tooltip() {
        let many = Inputs { down_peers: (0..12).map(|n| format!("machine-number-{n}")).collect(), ..busy() };
        let s = summarize(&many);
        assert!(s.tooltip.chars().count() <= TOOLTIP_MAX && s.tooltip.ends_with("..."));
        assert!(s.lines.len() > 12, "the menu still lists every line");
    }

    #[test]
    fn many_models_are_summarized_by_count() {
        let loaded: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(names(&loaded), "a, b and 2 more");
    }
}
