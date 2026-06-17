//! ltbox-tui — terminal front-end for the LTBox flash/root pipeline.
//!
//! Headless EDL flashing & rooting for Lenovo Qualcomm tablets: same
//! `ltbox-core` / `ltbox-device` / `ltbox-patch` engine the GUI drives, with a
//! matrix-green ratatui dashboard instead of `iced`. Renders to **stderr** so
//! the backend's `println!` chatter (captured off stdout into the live log)
//! never corrupts the screen.

mod app;
mod cli;
mod device;
mod i18n;
mod ops;
mod theme;
mod ui;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use app::App;

/// Redirect the process stdout into a pipe whose lines are forwarded to the UI,
/// so the engine's heavy `println!` logging (and any third-party chatter from
/// qdl / magiskboot) lands in the live pane instead of over the rendered TUI
/// (which lives on stderr). Restored on drop.
#[cfg(unix)]
mod capture {
    use std::os::unix::io::AsRawFd;
    use std::sync::mpsc::Sender;

    pub struct Capture {
        saved: i32,
    }

    pub fn start(tx: Sender<String>) -> Option<Capture> {
        let saved = unsafe { libc::dup(libc::STDOUT_FILENO) };
        if saved < 0 {
            return None;
        }
        let (reader, writer) = os_pipe::pipe().ok()?;
        unsafe {
            libc::dup2(writer.as_raw_fd(), libc::STDOUT_FILENO);
        }
        drop(writer); // fd 1 now holds the only handle to the write end
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            let mut r = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let t = line.trim_end_matches(['\r', '\n']).to_string();
                        if !t.is_empty() && tx.send(t).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Some(Capture { saved })
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            unsafe {
                libc::dup2(self.saved, libc::STDOUT_FILENO);
                libc::close(self.saved);
            }
        }
    }
}

#[cfg(not(unix))]
mod capture {
    use std::sync::mpsc::Sender;
    pub struct Capture;
    pub fn start(_tx: Sender<String>) -> Option<Capture> {
        None
    }
}

fn main() -> anyhow::Result<()> {
    i18n::install();
    ltbox_device::driver::set_qcom_driver_mode(ltbox_device::driver::QcomDriverMode::Userspace);

    // Headless command mode: `ltbox-tui <cmd> …` runs one op and exits.
    // No arguments → the interactive TUI below.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(cli::run(&args));
    }

    let (log_tx, log_rx) = mpsc::channel::<String>();
    let _capture = capture::start(log_tx);
    let captured = _capture.is_some();

    enable_raw_mode()?;
    let mut out = io::stderr();
    execute!(out, EnterAlternateScreen, Hide)?;
    let backend = CrosstermBackend::new(out);
    let mut terminal = Terminal::new(backend)?;

    // Restore the terminal even on panic, so a backend crash doesn't strand the
    // shell in raw mode.
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stderr(), LeaveAlternateScreen, Show);
        orig_hook(info);
    }));

    let stop = Arc::new(AtomicBool::new(false));
    let (dev_tx, dev_rx) = mpsc::channel();
    device::spawn(dev_tx, stop.clone());

    let (op_tx, op_rx) = mpsc::channel();
    let mut app = App::new(op_tx);

    let res = run(&mut terminal, &mut app, &dev_rx, &op_rx, &log_rx, captured);

    stop.store(true, Ordering::Relaxed);
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen, Show);
    drop(_capture);
    res
}

fn run(
    terminal: &mut Terminal<CrosstermBackend<io::Stderr>>,
    app: &mut App,
    dev_rx: &mpsc::Receiver<device::Device>,
    op_rx: &mpsc::Receiver<ops::OpResult>,
    log_rx: &mpsc::Receiver<String>,
    captured: bool,
) -> anyhow::Result<()> {
    while app.running {
        terminal.draw(|f| ui::render(f, app))?;

        while let Ok(d) = dev_rx.try_recv() {
            app.device = d;
        }
        if captured {
            while let Ok(l) = log_rx.try_recv() {
                app.push_log(l);
            }
            // The `live!` macro also pushes a direct copy into the sink; drop it
            // so the captured-stdout feed is the single source of truth.
            let _ = ltbox_core::live_sink::drain();
        } else {
            for l in ltbox_core::live_sink::drain() {
                app.push_log(l);
            }
        }
        while let Ok(r) = op_rx.try_recv() {
            app.finish_op(r);
        }

        if event::poll(Duration::from_millis(80))? {
            if let Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Release {
                    app.on_key(k);
                }
            }
        }
        app.tick();
    }
    Ok(())
}
