//! Linux/Wayland display enumeration.
//!
//! Wayland deliberately has no universal client-side monitor API. Each desktop
//! ships its own output-management surface, so this backend asks the installed
//! compositor tooling and normalizes the result:
//!
//! - KDE Plasma: `kscreen-doctor -j` (JSON).
//! - COSMIC: `cosmic-randr list --kdl` (KDL text).
//! - wlroots (sway, niri, ...): `wlr-randr --json` when installed.
//!
//! Change notification polls the same source. Enumeration is read-only; Oink
//! never rearranges the user's monitors on Linux.

mod cosmic;
mod kde;
mod wlr;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use oink_foundation::display::DisplayInfo;

use crate::{
    ChangeHandler, DisplayBackend, DisplayError,
    arrangement::{NativeConfiguration, NativeOrigin},
};

/// How often the watcher re-reads the compositor configuration.
const POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Most a compositor tool may print, and how long it may take. A hung or
/// chatty helper must not pin the display watcher that calls it.
const OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;
const OUTPUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Receives the parsing result of one compositor tool.
type Enumerate = fn(&[u8]) -> Result<Vec<DisplayInfo>, String>;

struct Source {
    program: &'static str,
    args: &'static [&'static str],
    parse: Enumerate,
}

/// Preference order. The desktop hint only decides which tool is tried first;
/// every installed backend remains a fallback because a user may run a nested
/// compositor or a non-default shell.
fn sources() -> Vec<Source> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_lowercase();
    let mut sources = Vec::new();
    let mut push = |source: Source| {
        if !sources.iter().any(|s: &Source| s.program == source.program) {
            sources.push(source);
        }
    };
    let kde = Source {
        program: "kscreen-doctor",
        args: &["-j"],
        parse: kde::parse,
    };
    let cosmic = Source {
        program: "cosmic-randr",
        args: &["list", "--kdl"],
        parse: cosmic::parse,
    };
    let wlr = Source {
        program: "wlr-randr",
        args: &["--json"],
        parse: wlr::parse,
    };
    if desktop.contains("kde") || desktop.contains("plasma") {
        push(kde);
        push(cosmic);
        push(wlr);
    } else if desktop.contains("cosmic") {
        push(cosmic);
        push(kde);
        push(wlr);
    } else {
        push(kde);
        push(cosmic);
        push(wlr);
    }
    sources
}

fn query(source: &Source) -> Result<Vec<DisplayInfo>, String> {
    let output = run(source.program, source.args)?;
    if !output.status.success() {
        return Err(format!(
            "{} exited {}: {}",
            source.program,
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    (source.parse)(&output.stdout)
}

struct Output {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// `Command::output` with a deadline and a cap on what is kept.
fn run(program: &str, args: &[&str]) -> Result<Output, String> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = std::time::Instant::now() + OUTPUT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} did not answer within {OUTPUT_TIMEOUT:?}"));
            }
            Err(error) => return Err(format!("{program}: {error}")),
        }
    };
    // The pipes close when the tool exits; a grandchild still holding one
    // must not hold this caller as well.
    let left = OUTPUT_TIMEOUT;
    Ok(Output {
        status,
        stdout: stdout.recv_timeout(left).unwrap_or_default(),
        stderr: stderr.recv_timeout(left).unwrap_or_default(),
    })
}

/// Reads a pipe on its own thread, keeping the first [`OUTPUT_LIMIT`] bytes
/// and discarding the rest so the writer never blocks on a full pipe. A
/// reader that could not start yields nothing.
fn drain<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = std::io::Read::read_to_end(&mut std::io::Read::take(&mut pipe, OUTPUT_LIMIT), &mut kept);
            let mut sink = [0u8; 8192];
            loop {
                match std::io::Read::read(&mut pipe, &mut sink) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
        let _ = tx.send(kept);
    });
    rx
}

/// Swaps dimensions for quarter-turn rotations so pixel and logical sizes
/// describe the output as the user sees it.
fn rotated(w: f64, h: f64, rotation_deg: u16) -> (f64, f64) {
    if rotation_deg == 90 || rotation_deg == 270 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Physical extent in millimetres → reference units (metres / reference diagonal).
fn reference_extent(mm_w: f64, mm_h: f64, rotation_deg: u16) -> Option<oink_foundation::geom::Size> {
    if !(mm_w.is_finite() && mm_h.is_finite()) || mm_w <= 0.0 || mm_h <= 0.0 {
        return None;
    }
    let (w, h) = rotated(mm_w, mm_h, rotation_deg);
    let diagonal = oink_foundation::display::REFERENCE_DIAGONAL_METERS;
    Some(oink_foundation::geom::Size::new(
        w * 0.001 / diagonal,
        h * 0.001 / diagonal,
    ))
}

fn builtin_connector(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["edp", "lvds", "dsi"].iter().any(|prefix| lower.starts_with(prefix))
}

fn virtual_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("virtual") || lower.starts_with("wl-") || lower.contains("headless")
}

fn enumerate() -> Result<Vec<DisplayInfo>, DisplayError> {
    let mut errors = Vec::new();
    for source in sources() {
        match query(&source) {
            Ok(displays) if !displays.is_empty() => return Ok(displays),
            Ok(_) => errors.push(format!("{}: no outputs", source.program)),
            Err(error) => errors.push(error),
        }
    }
    Err(DisplayError::Platform(format!(
        "no Wayland display tool answered ({})",
        errors.join("; ")
    )))
}

pub(crate) struct Backend {
    handlers: Arc<Mutex<Vec<ChangeHandler>>>,
    watcher: Mutex<Option<Watch>>,
}

impl Backend {
    pub(crate) fn new() -> Result<Self, DisplayError> {
        // Surface a missing tool at startup instead of pretending a headless
        // session has no monitors.
        let _ = enumerate()?;
        Ok(Self {
            handlers: Arc::new(Mutex::new(Vec::new())),
            watcher: Mutex::new(None),
        })
    }
}

struct Watch {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl DisplayBackend for Backend {
    fn displays(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
        enumerate()
    }

    fn watch(&self, on_change: ChangeHandler) -> Result<(), DisplayError> {
        self.handlers
            .lock()
            .map_err(|_| DisplayError::Platform("display callback lock poisoned".into()))?
            .push(on_change);
        let mut watcher = self
            .watcher
            .lock()
            .map_err(|_| DisplayError::Platform("display watcher lock poisoned".into()))?;
        if watcher.is_none() {
            let stop = Arc::new(AtomicBool::new(false));
            let handlers = Arc::clone(&self.handlers);
            let thread_stop = Arc::clone(&stop);
            let thread = std::thread::Builder::new()
                .name("oink-displays".into())
                .spawn(move || {
                    let mut previous = enumerate().ok();
                    while !thread_stop.load(Ordering::Relaxed) {
                        std::thread::sleep(POLL);
                        if thread_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let Ok(current) = enumerate() else {
                            continue;
                        };
                        if previous.as_ref() != Some(&current) {
                            previous = Some(current);
                            let callbacks: Vec<_> = handlers
                                .lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .clone();
                            for callback in callbacks {
                                callback();
                            }
                        }
                    }
                })
                .map_err(|error| DisplayError::Platform(format!("display watcher: {error}")))?;
            *watcher = Some(Watch {
                stop,
                thread: Some(thread),
            });
        }
        Ok(())
    }

    // Native rearrangement is intentionally unsupported: Linux desktop
    // configuration belongs to the compositor's own settings UI.
    fn apply_native_origins(
        &self,
        _expected: &NativeConfiguration,
        _origins: &[NativeOrigin],
    ) -> Result<NativeConfiguration, DisplayError> {
        Err(DisplayError::Unsupported)
    }
}
