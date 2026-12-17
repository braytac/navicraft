//! Start-up diagnostics.
//!
//! When the program cannot open its window it used to end without a word:
//! on Windows it is a GUI program with no console, so even started from
//! `cmd` nothing was printed. Now every start writes its steps to
//! `startup.log` (in the settings folder), and a failure — an error from the
//! window or OpenGL set-up, or a panic — prints a report with the steps
//! reached, the error and what usually causes it, to the console it was
//! started from and, on Windows, in a message box too.
//!
//! The steps are printed as they happen with `--debug` (and always on
//! Windows when started from a console, which is when someone is looking).

use crate::i18n::tr;
use crate::tf;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

struct State {
    started: Instant,
    log_path: PathBuf,
    steps: Mutex<Vec<String>>,
    live: bool,
}

static STATE: OnceLock<State> = OnceLock::new();
static FIRST_FRAME: AtomicBool = AtomicBool::new(false);
static REPORTED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "windows")]
mod win {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    /// Joins the console of the program that started this one (`cmd`,
    /// PowerShell), so what is printed reaches it. False when started from
    /// Explorer or a shortcut, which have no console.
    pub fn attach_parent_console() -> bool {
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) != 0 }
    }

    pub fn message_box(caption: &str, text: &str) {
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide(caption));
        const MB_ICONERROR: u32 = 0x10;
        unsafe {
            MessageBoxW(0, t.as_ptr(), c.as_ptr(), MB_ICONERROR);
        }
    }
}

/// Starts the log and the panic report. Call it first thing in `main`.
pub fn init() {
    #[cfg(target_os = "windows")]
    let console = win::attach_parent_console();
    #[cfg(not(target_os = "windows"))]
    let console = false;

    let debug = std::env::args().any(|a| a == "--debug");
    // The report is written in the user's language.
    let settings = crate::settings::load();
    crate::i18n::set_lang(crate::i18n::resolve(&settings.language));

    let log_path = crate::settings::app_dir().join("startup.log");
    if let Some(dir) = log_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A new log on each start: it tells about this one only.
    let _ = std::fs::write(&log_path, "");
    let _ = STATE.set(State {
        started: Instant::now(),
        log_path,
        steps: Mutex::new(Vec::new()),
        live: debug || console,
    });

    step(&format!(
        "navicraft {} · {} {} · {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        os_version()
    ));
    if let Ok(exe) = std::env::current_exe() {
        step(&format!("exe: {}", exe.display()));
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        step(&format!("args: {}", args.join(" ")));
    }
    step(&format!("config: {}", crate::settings::app_dir().display()));

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "?".to_string()
        };
        let place = info
            .location()
            .map(|l| format!(" ({}:{})", l.file(), l.line()))
            .unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let text = format!("panic [{thread}]: {msg}{place}");
        // A panic on a worker thread (a query, a transfer) is reported by
        // the program itself; after the first frame only the log keeps it.
        if thread == "main" && !FIRST_FRAME.load(Ordering::Relaxed) {
            fail(&text);
            default_hook(info);
        } else {
            step(&text);
            default_hook(info);
        }
    }));
}

/// Records one start-up step (and prints it with `--debug`).
pub fn step(msg: &str) {
    let Some(st) = STATE.get() else { return };
    let line = format!("[{:>6} ms] {msg}", st.started.elapsed().as_millis());
    if st.live {
        eprintln!("{line}");
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&st.log_path) {
        let _ = writeln!(f, "{line}");
    }
    if let Ok(mut v) = st.steps.lock() {
        v.push(line);
    }
}

/// Called from the first frame: the window is up, start-up went well.
pub fn first_frame() {
    if !FIRST_FRAME.swap(true, Ordering::Relaxed) {
        step("first frame drawn: start-up complete");
    }
}

/// Logs the OpenGL driver the window got (its absence is the usual failure).
pub fn log_gl(gl: Option<&eframe::glow::Context>) {
    use eframe::glow::HasContext;
    let Some(gl) = gl else {
        step("OpenGL: no context");
        return;
    };
    unsafe {
        step(&format!(
            "OpenGL: {} · {} · {}",
            gl.get_parameter_string(eframe::glow::VERSION),
            gl.get_parameter_string(eframe::glow::RENDERER),
            gl.get_parameter_string(eframe::glow::VENDOR),
        ));
    }
}

/// Reports a failed start: to the console (stderr and stdout), the log and,
/// on Windows, a message box (started with a double click there is no
/// console to read).
pub fn fail(error: &str) {
    if REPORTED.swap(true, Ordering::Relaxed) {
        return;
    }
    step(&format!("ERROR: {error}"));
    let log_path = STATE.get().map(|s| s.log_path.display().to_string()).unwrap_or_default();
    let steps = STATE
        .get()
        .and_then(|s| s.steps.lock().ok().map(|v| v.join("\n")))
        .unwrap_or_default();

    let mut report = String::new();
    report.push_str(tr("navicraft no pudo iniciarse."));
    report.push_str("\n\n");
    report.push_str(&tf!("Error: {}", error));
    report.push_str("\n\n");
    for h in hints(error) {
        report.push_str("• ");
        report.push_str(h);
        report.push('\n');
    }
    report.push('\n');
    report.push_str(&tf!("Registro completo: {}", log_path));

    let full = format!(
        "\n==== navicraft ====\n{report}\n\n{}\n{steps}\n===================\n",
        tr("Pasos del arranque:")
    );
    eprintln!("{full}");
    // Some consoles only show stdout of a GUI program.
    println!("{full}");
    let _ = std::io::stdout().flush();

    #[cfg(target_os = "windows")]
    win::message_box("navicraft", &report);
}

/// What usually causes an error like this one.
fn hints(error: &str) -> Vec<&'static str> {
    let e = error.to_ascii_lowercase();
    let mut out = Vec::new();
    let gl = ["opengl", "glutin", "gl context", "glow", "pixel format", "no suitable", "wgl", "egl", "glx"];
    if gl.iter().any(|k| e.contains(k)) {
        out.push(tr("navicraft necesita OpenGL 2.0 o superior. Windows sin el controlador de la tarjeta de video (el «Adaptador de pantalla básico de Microsoft»), algunas máquinas virtuales y el Escritorio remoto solo ofrecen OpenGL 1.1."));
        out.push(tr("Instale o actualice el controlador de video del fabricante (Intel, AMD, NVIDIA) desde su sitio, no desde Windows Update."));
        out.push(tr("Sin controlador, se puede usar OpenGL por software: copie el opengl32.dll de Mesa (llvmpipe, p. ej. el paquete «mesa-dist-win») junto a navicraft.exe."));
    }
    if e.contains("wayland") || e.contains("x11") || e.contains("display") || e.contains("xdg_runtime") {
        out.push(tr("No se encontró una sesión gráfica: revise las variables DISPLAY / WAYLAND_DISPLAY."));
    }
    if e.contains("panic") {
        out.push(tr("Es un error interno del programa: envíe este informe y el registro a los desarrolladores."));
    }
    if out.is_empty() {
        out.push(tr("Ejecute «navicraft --debug» desde una consola para ver cada paso del arranque."));
    }
    out
}

#[cfg(target_os = "windows")]
fn os_version() -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd")
        .args(["/C", "ver"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
fn os_version() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string()))
        })
        .unwrap_or_default()
}
