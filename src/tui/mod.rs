//! Interactive terminal UI (`freemux tui`).

mod activity;
mod app;
mod mascot;
mod project;
mod question;
mod text;
mod theme;
mod transparency;
mod ui;
mod wallpaper;

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::config::AppConfig;

use app::{App, RunEvent};

const TICK: Duration = Duration::from_millis(120);
/// Longest gap between two events that still counts as one burst.
const BURST_GAP: Duration = Duration::from_millis(3);

/// Optional IDE session context pre-attached via `freemux attach <ide> [id]`.
#[derive(Debug, Clone)]
pub struct StartupAttach {
    pub ide_label: String,
    pub short_id: String,
    pub title: String,
    pub mode_label: String,
    pub context_file: PathBuf,
    pub cwd: Option<PathBuf>,
}

/// Run the interactive terminal UI until the user quits.
pub async fn run(
    cfg: AppConfig,
    startup_attach: Option<StartupAttach>,
    startup_wallpaper: Option<String>,
) -> Result<()> {
    let tui_thread = std::thread::current().id();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == tui_thread {
            let _ = disable_raw_mode();
            let _ = execute!(
                io::stdout(),
                LeaveAlternateScreen,
                DisableMouseCapture,
                DisableBracketedPaste
            );
            previous_hook(info);
        } else {
            // Never write to stderr while raw mode / alternate screen is active;
            // persist background worker panics cleanly for inspection.
            record_background_panic(info);
        }
    }));

    enable_raw_mode().context("Failed to enable raw mode")?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )
    .context("Failed to enter alternate screen")?;

    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))
        .context("Failed to initialize terminal backend")?;

    // Send events in bursts: everything the terminal has queued at once goes
    // together, so the app can tell a paste delivered as keystrokes (Windows
    // console has no bracketed paste) from typing. The short wait joins a
    // paste the terminal writes in chunks; keystrokes are far further apart.
    let (term_tx, mut term_rx) = mpsc::unbounded_channel::<Vec<Event>>();
    std::thread::spawn(move || {
        while let Ok(first) = crossterm::event::read() {
            let mut burst = vec![first];
            while matches!(crossterm::event::poll(BURST_GAP), Ok(true)) {
                match crossterm::event::read() {
                    Ok(event) => burst.push(event),
                    Err(_) => break,
                }
            }
            if term_tx.send(burst).is_err() {
                break;
            }
        }
    });

    let (run_tx, mut run_rx) = mpsc::unbounded_channel::<RunEvent>();
    let effective_quota = cfg.quota.enabled && crate::quota::load_quota_pref().unwrap_or(true);
    crate::quota::set_enabled(effective_quota);
    if crate::quota::is_enabled() {
        crate::quota::enable_background_refresh();
    }
    let session_guard = transparency::TuiSessionGuard::acquire();
    spawn_quota_forwarder(run_tx.clone());
    let mut app = App::new(cfg, run_tx);
    if crate::quota::is_enabled() {
        app.start_quota_refresh();
    }
    if let Some(attach) = startup_attach {
        app.apply_startup_attach(attach);
    }
    app.apply_startup_terminal_appearance(startup_wallpaper.as_deref());

    let result = event_loop(&mut terminal, &mut app, &mut term_rx, &mut run_rx).await;

    disable_raw_mode().ok();
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )
    .ok();
    terminal.show_cursor().ok();

    let is_last = session_guard
        .map(transparency::TuiSessionGuard::release_and_is_last)
        .unwrap_or(true);
    if !cfg!(test) && is_last {
        if app.keep_terminal_on_exit {
            transparency::discard_saved_originals();
            wallpaper::discard_saved_originals();
        } else {
            let _ = transparency::restore_profile_if_needed();
            let _ = wallpaper::restore_profile_if_needed();
        }
    }

    result
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    term_rx: &mut mpsc::UnboundedReceiver<Vec<Event>>,
    run_rx: &mut mpsc::UnboundedReceiver<RunEvent>,
) -> Result<()> {
    let mut ticker = tokio::time::interval(TICK);
    let stop = crate::shutdown::requested();
    tokio::pin!(stop);

    loop {
        terminal.draw(|frame| ui::draw(frame, app))?;
        if app.should_quit {
            return Ok(());
        }

        tokio::select! {
            maybe_event = term_rx.recv() => {
                match maybe_event {
                    Some(events) => app.handle_event_burst(events),
                    None => return Ok(()),
                }
            }
            maybe_run = run_rx.recv() => {
                if let Some(event) = maybe_run {
                    app.handle_run_event(event);
                    // Coalesce queued chunks into one redraw per burst during heavy streaming.
                    let mut drained = 0usize;
                    while drained < 63
                        && let Ok(next) = run_rx.try_recv()
                    {
                        app.handle_run_event(next);
                        drained += 1;
                    }
                }
            }
            _ = ticker.tick() => app.on_tick(),
            () = &mut stop => app.quit(),
        }
    }
}

/// Relay quota store updates into the UI event loop.
fn spawn_quota_forwarder(tx: mpsc::UnboundedSender<RunEvent>) {
    let mut rx = crate::quota::STORE.subscribe();
    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match rx.recv().await {
                Ok((backend, status)) => {
                    if tx.send(RunEvent::QuotaUpdated(backend, status)).is_err() {
                        break;
                    }
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });
}

fn format_panic_entry(info: &std::panic::PanicHookInfo<'_>, ts_unix: u64) -> String {
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("<unnamed>");
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "<unknown>".to_string());
    let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
        *s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.as_str()
    } else {
        "<non-string panic payload>"
    };
    format!("[{ts_unix}] thread '{thread_name}' panicked at {location}: {payload}\n")
}

fn record_background_panic(info: &std::panic::PanicHookInfo<'_>) {
    if cfg!(test) {
        return;
    }
    let Some(path) = theme::theme_file_path().map(|p| p.with_file_name("panic.log")) else {
        return;
    };
    let ts_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format_panic_entry(info, ts_unix);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = std::io::Write::write_all(&mut f, line.as_bytes());
    }
}
