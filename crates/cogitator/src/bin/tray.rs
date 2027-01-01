//! `cogitator-tray`: the Cogitator tray icon as a program of its own. It connects to a gateway like any other client (by default the
//! public cabinet, through Cloudflare Access) and shows the fleet in the notification area, so it runs on any machine, starts at
//! login, and keeps going when a gateway restarts.
//!
//!   cogitator-tray setup --url http://127.0.0.1:8470 --url https://cogitator.example.com --access-id <client id>
//!   cogitator-tray status       reads the fleet once and prints what the icon would show
//!   cogitator-tray install      copies the program to the per-user folder, starts it at login, and starts it now
//!   cogitator-tray uninstall    stops starting it at login
//!   cogitator-tray              runs the icon (what login starts)

#![cfg_attr(windows, windows_subsystem = "windows")]

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use cogitator::tray::summarize;
use cogitator::tray_link::{self, Config, Link};
use std::io::{BufRead, IsTerminal};

#[derive(Parser)]
#[command(name = "cogitator-tray", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Save the gateway addresses and the secrets. A manage key is read from COGITATOR_TRAY_KEY or asked for; an Access service
    /// token secret from COGITATOR_TRAY_ACCESS_SECRET or asked for when an https address and an --access-id are given.
    Setup {
        /// A gateway address, most preferred first. Repeat for more; the first that answers is used.
        #[arg(long = "url", required = true)]
        urls: Vec<String>,
        /// The Cloudflare Access service token's client id, for an https address behind Access.
        #[arg(long)]
        access_id: Option<String>,
    },
    /// Read the fleet once and print what the icon would show.
    Status,
    /// Copy this program to the per-user folder, start it at login, and start it now.
    Install,
    /// Stop starting the icon at login.
    Uninstall,
}

fn main() -> Result<()> {
    let cli = Cli::parse_from(std::env::args_os());
    match cli.command {
        None => run_icon(),
        Some(cmd) => {
            #[cfg(windows)]
            win::attach_console();
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
            match cmd {
                Cmd::Setup { urls, access_id } => setup(urls, access_id),
                Cmd::Status => rt.block_on(status()),
                Cmd::Install => install(),
                Cmd::Uninstall => uninstall(),
            }
        }
    }
}

fn ask(label: &str, env: &str) -> Result<Option<String>> {
    if let Ok(value) = std::env::var(env) {
        return Ok(Some(value.trim().to_string()).filter(|v| !v.is_empty()));
    }
    let value = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("{label} (blank keeps what is saved): "))?
    } else {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        line
    };
    Ok(Some(value.trim().to_string()).filter(|v| !v.is_empty()))
}

fn setup(urls: Vec<String>, access_id: Option<String>) -> Result<()> {
    let urls = urls.iter().map(|u| tray_link::normalize_url(u)).collect::<Result<Vec<_>, _>>().map_err(anyhow::Error::msg)?;
    let before = tray_link::load_config();
    let config = Config { access_id: access_id.unwrap_or(before.access_id), urls };
    if let Some(key) = ask("Manage key", "COGITATOR_TRAY_KEY")? {
        tray_link::store_key(&key).map_err(anyhow::Error::msg)?;
    }
    if config.urls.iter().any(|u| u.starts_with("https://"))
        && !config.access_id.is_empty()
        && let Some(secret) = ask("Access service token secret", "COGITATOR_TRAY_ACCESS_SECRET")?
    {
        tray_link::store_access_secret(&secret).map_err(anyhow::Error::msg)?;
    }
    tray_link::save_config(&config).map_err(anyhow::Error::msg)?;
    println!("Saved {} gateway address(es) to {}.", config.urls.len(), tray_link::config_path().display());
    if tray_link::load_key().is_none() {
        println!("No manage key is saved yet; run setup again with one.");
    }
    Ok(())
}

async fn status() -> Result<()> {
    let link = Link::from_saved().map_err(anyhow::Error::msg)?;
    match link.probe().await {
        Ok((url, inputs)) => {
            let summary = summarize(&inputs);
            println!("Connected to {url}");
            for line in &summary.lines {
                println!("  {line}");
            }
            println!("Gate: {}", if inputs.has_gate { "yes (pause items offered)" } else { "none on this machine" });
            Ok(())
        }
        Err(fault) => bail!("{}", fault.say()),
    }
}

#[cfg(windows)]
fn install() -> Result<()> {
    win::install()
}

#[cfg(windows)]
fn uninstall() -> Result<()> {
    win::uninstall()
}

#[cfg(windows)]
fn run_icon() -> Result<()> {
    win::run()
}

#[cfg(not(windows))]
fn install() -> Result<()> {
    bail!("start-at-login is Windows only so far; the macOS menu bar follows")
}

#[cfg(not(windows))]
fn uninstall() -> Result<()> {
    install()
}

#[cfg(not(windows))]
fn run_icon() -> Result<()> {
    bail!("the tray icon is Windows only so far; the macOS menu bar follows")
}

#[cfg(windows)]
mod win {
    use super::*;
    use cogitator::tray::Summary;
    use cogitator::tray_link::{Action, Shared};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, PostQuitMessage, SW_SHOWNORMAL, SetTimer, TranslateMessage, WM_TIMER};

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN_VALUE: &str = "CogitatorTray";

    /// The program has no console of its own (so login starts it with no window); a command run from a terminal borrows that
    /// terminal to print.
    pub fn attach_console() {
        // SAFETY: plain Win32 calls with NUL-terminated input; the handle is intentionally kept for the life of the process.
        unsafe {
            // Output that is already redirected (to a file or a pipe) is left alone.
            let current = GetStdHandle(STD_OUTPUT_HANDLE);
            if (current.is_null() || current == INVALID_HANDLE_VALUE) && AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
                let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
                let out = CreateFileW(name.as_ptr(), GENERIC_WRITE, FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
                if out != INVALID_HANDLE_VALUE {
                    SetStdHandle(STD_OUTPUT_HANDLE, out);
                    SetStdHandle(STD_ERROR_HANDLE, out);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open(url: &str) {
        let (verb, target) = (wide("open"), wide(url));
        // SAFETY: both strings are NUL-terminated and outlive the call; the other arguments are documented as optional.
        unsafe {
            ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
        }
    }

    fn data_dir() -> PathBuf {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Cogitator")
    }

    fn installed_exe() -> PathBuf {
        data_dir().join("bin").join("cogitator-tray.exe")
    }

    fn reg(args: &[&str]) -> Result<()> {
        let status = std::process::Command::new("reg").args(args).creation_flags(CREATE_NO_WINDOW).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status()?;
        if !status.success() {
            bail!("reg {} failed", args.first().unwrap_or(&""));
        }
        Ok(())
    }

    pub fn install() -> Result<()> {
        let target = installed_exe();
        let me = std::env::current_exe()?;
        if me != target {
            std::fs::create_dir_all(target.parent().unwrap())?;
            std::fs::copy(&me, &target).with_context(|| format!("copying to {} (quit the running icon first)", target.display()))?;
        }
        reg(&["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &format!("\"{}\"", target.display()), "/f"])?;
        std::process::Command::new(&target).creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS).spawn().context("starting the icon")?;
        println!("Installed {} and set it to start at login. The icon is starting now.", target.display());
        Ok(())
    }

    pub fn uninstall() -> Result<()> {
        reg(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])?;
        println!("The icon no longer starts at login. Quit a running one from its menu.");
        Ok(())
    }

    fn icon_for(summary: &Summary) -> Result<Icon, String> {
        let rgba = cogitator::icon::rgba(&summary.look, 64).ok_or("the icon did not render")?;
        Icon::from_rgba(rgba, 64, 64).map_err(|e| e.to_string())
    }

    fn menu_for(summary: &Summary, shown: &Shown) -> Result<Menu, String> {
        let menu = Menu::new();
        let add = |item: &dyn tray_icon::menu::IsMenuItem| menu.append(item).map_err(|e| e.to_string());
        for line in &summary.lines {
            add(&MenuItem::new(line, false, None))?;
        }
        add(&PredefinedMenuItem::separator())?;
        add(&MenuItem::with_id("open", "Open the cabinet", true, None))?;
        if !shown.offline {
            if shown.has_gate {
                if shown.paused {
                    add(&MenuItem::with_id("resume", "Resume GPU loads", true, None))?;
                } else {
                    add(&MenuItem::with_id("pause1", "Pause GPU loads for 1 hour", true, None))?;
                    add(&MenuItem::with_id("pause4", "Pause GPU loads for 4 hours", true, None))?;
                }
            }
            add(&MenuItem::with_id("free", "Free the GPU now", true, None))?;
            for (id, holder) in &shown.loans {
                // Menus read a single ampersand as an underline for the next letter, so it has to be doubled to show.
                let holder = holder.replace('&', "&&");
                add(&MenuItem::with_id(format!("end:{id}"), format!("End lease for {holder}"), true, None))?;
            }
        }
        add(&PredefinedMenuItem::separator())?;
        add(&MenuItem::with_id("quit", "Quit", true, None))?;
        Ok(menu)
    }

    /// The parts of the picture that change which menu items exist.
    #[derive(PartialEq, Clone)]
    struct Shown {
        offline: bool,
        has_gate: bool,
        paused: bool,
        /// Id and holder of each lease that has a menu item.
        loans: Vec<(String, String)>,
    }

    fn shown(i: &cogitator::tray::Inputs) -> Shown {
        Shown { offline: i.offline.is_some(), has_gate: i.has_gate, paused: i.paused_secs.is_some(), loans: i.loans.iter().map(|l| (l.id.clone(), l.holder.clone())).collect() }
    }

    fn log_file() -> Option<std::fs::File> {
        std::fs::create_dir_all(data_dir()).ok()?;
        std::fs::OpenOptions::new().create(true).append(true).open(data_dir().join("tray.log")).ok()
    }

    pub fn run() -> Result<()> {
        // One icon per person: a second start leaves quietly.
        let name = wide("Local\\CogitatorTray");
        // SAFETY: a NUL-terminated name and no security attributes; the handle lives as long as the process.
        let _single = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        // SAFETY: reads the calling thread's last error immediately after the call above.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        if let Some(file) = log_file() {
            tracing_subscriber::fmt().with_writer(Mutex::new(file)).with_ansi(false).init();
        }

        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let link = match Link::from_saved() {
            Ok(link) => {
                let link = Arc::new(link);
                rt.spawn(link.clone().watch(shared.clone()));
                Some(link)
            }
            Err(why) => {
                tracing::warn!(%why, "the tray has nothing to connect to");
                shared.lock().unwrap().inputs = cogitator::tray::Inputs::offline(why);
                None
            }
        };

        let snapshot = || shared.lock().unwrap().clone();
        let first = snapshot();
        let mut summary = summarize(&first.inputs);
        let mut seen = shown(&first.inputs);
        let tray = TrayIconBuilder::new()
            .with_icon(icon_for(&summary).map_err(anyhow::Error::msg)?)
            .with_tooltip(&summary.tooltip)
            .with_menu(Box::new(menu_for(&summary, &seen).map_err(anyhow::Error::msg)?))
            .with_menu_on_left_click(false)
            .build()?;
        tracing::info!("the tray icon is up");

        let cabinet = |s: &Shared| link.as_ref().map(|l| l.cabinet_url(s.url.as_deref())).unwrap_or_default();
        let act = |action: Action| {
            let Some(link) = link.clone() else { return };
            let now = snapshot();
            let Some(base) = now.url.or_else(|| link.config().urls.first().cloned()) else { return };
            rt.spawn(async move {
                if let Err(why) = link.act(&base, action.clone()).await {
                    tracing::warn!(?action, %why, "the request failed");
                }
            });
        };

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
                match event.id.as_ref() {
                    "open" => open(&cabinet(&snapshot())),
                    "pause1" => act(Action::PauseGate(60)),
                    "pause4" => act(Action::PauseGate(240)),
                    "resume" => act(Action::ResumeGate),
                    "free" => act(Action::FreeGpu),
                    end if end.starts_with("end:") => act(Action::EndLease(end["end:".len()..].to_string())),
                    // SAFETY: ends this thread's message loop.
                    "quit" => unsafe { PostQuitMessage(0) },
                    _ => {}
                }
            }
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                    open(&cabinet(&snapshot()));
                }
            }
            if msg.message == WM_TIMER {
                let now = snapshot();
                let next = summarize(&now.inputs);
                let next_shown = shown(&now.inputs);
                if next != summary || next_shown != seen {
                    if next.look != summary.look
                        && let Ok(icon) = icon_for(&next)
                    {
                        let _ = tray.set_icon(Some(icon));
                    }
                    let _ = tray.set_tooltip(Some(&next.tooltip));
                    if let Ok(menu) = menu_for(&next, &next_shown) {
                        tray.set_menu(Some(Box::new(menu)));
                    }
                    summary = next;
                    seen = next_shown;
                }
            }
        }
        Ok(())
    }
}
