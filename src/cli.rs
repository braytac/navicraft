//! Command-line options.
//!
//! Without any option navicraft behaves as always. The options below only
//! exist to work around graphics problems on a particular machine (a driver
//! that draws the window dim, a blank window, a freeze) without a new build:
//! try one, and if it helps, keep it in the shortcut.
//!
//! Options of the form `--name value` and `--name=value` are both accepted.
//! Unknown options are ignored here (other modules read their own, such as
//! `--theme`, `--lang`, `--screenshot` or `--demo`); a bad value for one of
//! the options of this module is reported in `startup.log` and ignored.

use std::io::Write;

/// What to do with the sRGB extensions that the Mesa OpenGL driver reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SrgbMode {
    /// Default: hidden on Windows (where Mesa guests need it), untouched elsewhere.
    Auto,
    /// Always hidden, on any platform.
    Hide,
    /// Never touched.
    Keep,
}

pub struct Options {
    pub srgb: SrgbMode,
    /// Raw value for `MESA_EXTENSION_OVERRIDE` (wins over `srgb`).
    pub mesa_extensions: Option<String>,
    pub dithering: bool,
    pub vsync: bool,
    pub hw_accel: eframe::HardwareAcceleration,
    /// Problems found while reading the arguments (logged at start-up).
    pub warnings: Vec<String>,
}

const HIDE_SRGB: &str = "-GL_EXT_texture_sRGB -GL_EXT_texture_sRGB_decode -GL_ARB_framebuffer_sRGB \
     -GL_EXT_framebuffer_sRGB -GL_EXT_texture_sRGB_R8 -GL_EXT_texture_sRGB_RG8 \
     -GL_EXT_sRGB_write_control -GL_EXT_sRGB -GL_EXT_texture_compression_s3tc_srgb";

/// Value of `--name value` / `--name=value`, if the option is present.
fn value_of(args: &[String], name: &str) -> Option<Option<String>> {
    for (i, a) in args.iter().enumerate() {
        if a == name {
            return Some(args.get(i + 1).filter(|v| !v.starts_with("--")).cloned());
        }
        if let Some(v) = a.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
            return Some(Some(v.to_string()));
        }
    }
    None
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" | "si" | "sí" => Some(true),
        "off" | "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

impl Options {
    pub fn parse(args: &[String]) -> Options {
        let mut o = Options {
            srgb: SrgbMode::Auto,
            mesa_extensions: None,
            dithering: true,
            vsync: false,
            hw_accel: eframe::HardwareAcceleration::Preferred,
            warnings: Vec::new(),
        };

        if let Some(v) = value_of(args, "--srgb") {
            match v.as_deref().map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("auto") => o.srgb = SrgbMode::Auto,
                Some("hide") => o.srgb = SrgbMode::Hide,
                Some("keep") => o.srgb = SrgbMode::Keep,
                other => o.warnings.push(format!("--srgb: invalid value {other:?} (auto|hide|keep); ignored")),
            }
        }
        if let Some(v) = value_of(args, "--mesa-extensions") {
            match v {
                Some(list) if !list.trim().is_empty() => o.mesa_extensions = Some(list),
                _ => o.warnings.push("--mesa-extensions: a list is needed; ignored".to_string()),
            }
        }
        if let Some(v) = value_of(args, "--dithering") {
            match v.as_deref().and_then(parse_bool) {
                Some(b) => o.dithering = b,
                None => o.warnings.push("--dithering: invalid value (on|off); ignored".to_string()),
            }
        }
        if let Some(v) = value_of(args, "--vsync") {
            match v.as_deref().and_then(parse_bool) {
                Some(b) => o.vsync = b,
                None => o.warnings.push("--vsync: invalid value (on|off); ignored".to_string()),
            }
        }
        if let Some(v) = value_of(args, "--hw-accel") {
            match v.as_deref().map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("required") => o.hw_accel = eframe::HardwareAcceleration::Required,
                Some("preferred") => o.hw_accel = eframe::HardwareAcceleration::Preferred,
                Some("off") => o.hw_accel = eframe::HardwareAcceleration::Off,
                other => o.warnings.push(format!("--hw-accel: invalid value {other:?} (required|preferred|off); ignored")),
            }
        }
        o
    }

    /// Sets the environment the OpenGL driver reads. Call it before the
    /// window is created. Returns a line for the start-up log.
    pub fn apply_environment(&self) -> String {
        let user_set = std::env::var_os("MESA_EXTENSION_OVERRIDE").is_some();
        if let Some(list) = &self.mesa_extensions {
            std::env::set_var("MESA_EXTENSION_OVERRIDE", list);
            return format!("MESA_EXTENSION_OVERRIDE = {list} (from --mesa-extensions)");
        }
        match self.srgb {
            SrgbMode::Keep => "sRGB extensions: left as the driver reports them (--srgb keep)".to_string(),
            SrgbMode::Hide => {
                std::env::set_var("MESA_EXTENSION_OVERRIDE", HIDE_SRGB);
                "sRGB extensions: hidden (--srgb hide)".to_string()
            }
            SrgbMode::Auto => {
                // Default: Mesa guests on Windows (VirtualBox, VMware) sample sRGB
                // textures wrongly and the window looks dim. Other platforms are
                // left exactly as they were; a value set by the user is respected.
                if cfg!(target_os = "windows") && !user_set {
                    std::env::set_var("MESA_EXTENSION_OVERRIDE", HIDE_SRGB);
                    "sRGB extensions: hidden (default on Windows)".to_string()
                } else {
                    "sRGB extensions: left as the driver reports them (default)".to_string()
                }
            }
        }
    }

    pub fn describe(&self) -> String {
        let hw = match self.hw_accel {
            eframe::HardwareAcceleration::Required => "required",
            eframe::HardwareAcceleration::Preferred => "preferred",
            eframe::HardwareAcceleration::Off => "off",
        };
        format!(
            "options: srgb={:?} dithering={} vsync={} hw-accel={}",
            self.srgb,
            if self.dithering { "on" } else { "off" },
            if self.vsync { "on" } else { "off" },
            hw
        )
    }
}

pub fn wants_help(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h" || a == "-?")
}

pub fn wants_version(args: &[String]) -> bool {
    args.iter().any(|a| a == "--version" || a == "-V")
}

pub fn print_version() {
    emit("navicraft", &format!("navicraft {}\n", env!("CARGO_PKG_VERSION")));
}

pub fn print_help(args: &[String]) {
    use crate::i18n::{resolve, Lang};
    let setting = match value_of(args, "--lang") {
        Some(Some(l)) => l,
        _ => crate::settings::load().language,
    };
    let text = match resolve(&setting) {
        Lang::Es => HELP_ES,
        Lang::En => HELP_EN,
    };
    emit("navicraft --help", &text.replace("{VERSION}", env!("CARGO_PKG_VERSION")));
}

/// Writes text where the person who asked for it can read it. navicraft is a
/// GUI program on Windows (no console of its own), so there it joins the
/// console it was started from, or shows a message box when started from
/// Explorer or a shortcut.
fn emit(caption: &str, text: &str) {
    #[cfg(target_os = "windows")]
    {
        win::emit(caption, text);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = caption;
        let mut out = std::io::stdout();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::io::Write;

    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(which: u32) -> isize;
        fn GetFileType(handle: isize) -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    pub fn emit(caption: &str, text: &str) {
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const FILE_TYPE_DISK: u32 = 1;
        const FILE_TYPE_PIPE: u32 = 3;
        let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) != 0 };

        // Output redirected to a file or a pipe (`navicraft --help > help.txt`).
        let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if handle != 0 && handle != -1 {
            let kind = unsafe { GetFileType(handle) };
            if kind == FILE_TYPE_DISK || kind == FILE_TYPE_PIPE {
                let mut out = std::io::stdout();
                let _ = out.write_all(text.as_bytes());
                let _ = out.flush();
                return;
            }
        }
        // Started from cmd / PowerShell: write straight to its console.
        if attached {
            if let Ok(mut con) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
                let text = text.replace('\n', "\r\n");
                if con.write_all(text.as_bytes()).is_ok() {
                    return;
                }
            }
        }
        // No console (Explorer, a shortcut): a message box.
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide(caption));
        const MB_ICONINFORMATION: u32 = 0x40;
        unsafe {
            MessageBoxW(0, t.as_ptr(), c.as_ptr(), MB_ICONINFORMATION);
        }
    }
}

const HELP_EN: &str = "\
navicraft {VERSION} - MySQL / MariaDB / PostgreSQL desktop manager

Usage: navicraft [options]

With no options navicraft starts normally. The graphics options below are
meant to work around a problem on one machine (a window that looks dim or
\"ghosted\", a blank window, a freeze); each says when it may help. Options
accept `--name value` or `--name=value`. Unknown options are ignored and a bad
value is noted in startup.log and ignored.

General
  -h, --help              Show this list and exit.
  -V, --version           Show the version and exit.
  --debug                 Print every start-up step (window, OpenGL driver) to
                          the console. Helps when the program does not open or
                          to report which driver is in use.
  --theme light|dark      Theme for this run only (also claro|oscuro). Helps to
                          check whether a colour problem comes from the theme.
  --lang es|en            Interface language for this run only.
  --show-options          Open Tools > Options at start.
  --screenshot FILE.png   Draw the window, save it to FILE.png and exit. Helps
                          to see what the program really draws when the screen
                          shows something odd: if the PNG is fine, the problem
                          is in the window system, not in navicraft.

Graphics (default: the behaviour described in each line)
  --srgb auto|hide|keep   What to do with the sRGB extensions that the Mesa
                          OpenGL driver reports.
                            auto (default): hidden on Windows, untouched on
                                  Linux and macOS.
                            hide: hidden on any platform. Try it when the
                                  window looks dim, washed out or with ghost
                                  text, mainly on virtual machines, remote
                                  desktops or software OpenGL (Mesa).
                            keep: never touched. Try it if hiding them on
                                  Windows makes colours look wrong on a
                                  machine with a real graphics driver.
  --mesa-extensions LIST  Raw value for MESA_EXTENSION_OVERRIDE, e.g.
                          \"-GL_EXT_texture_sRGB -GL_ARB_framebuffer_sRGB\".
                          Wins over --srgb. For drivers where other
                          extensions misbehave. Only Mesa reads it.
  --dithering on|off      Dithering of the final colours (default on). Turn it
                          off if gradients or flat areas look noisy or blotchy.
  --vsync on|off          Wait for the screen refresh when drawing (default
                          off; the program limits its own frame rate). Turn it
                          on if you see tearing; leave it off if the window
                          freezes when hidden or on another workspace.
  --hw-accel required|preferred|off
                          Graphics card use when creating the OpenGL context
                          (default preferred). off asks for a software
                          renderer, which can help when the video driver is
                          broken; required fails if there is no hardware.

Developer options (screenshots and animated demos)
  --demo SCENE, --demo-db DB, --demo-conn NAME, --demo-ro,
  --record STORY, --record-dir DIR

Examples
  navicraft --debug
  navicraft --srgb hide
  navicraft --srgb=keep --dithering=off
  navicraft --hw-accel off --vsync on
  navicraft --mesa-extensions \"-GL_EXT_texture_sRGB\"

The start-up log is startup.log in the settings folder (%APPDATA%\\navicraft
on Windows, ~/.config/navicraft on Linux).
";

const HELP_ES: &str = "\
navicraft {VERSION} - gestor de escritorio MySQL / MariaDB / PostgreSQL

Uso: navicraft [opciones]

Sin opciones navicraft arranca con normalidad. Las opciones gráficas de abajo
sirven para sortear un problema en una máquina concreta (una ventana opaca o
«fantasma», una ventana en blanco, un bloqueo); cada una dice cuándo puede
ayudar. Las opciones aceptan `--nombre valor` o `--nombre=valor`. Las opciones
desconocidas se ignoran y un valor incorrecto se anota en startup.log y se
ignora.

General
  -h, --help              Muestra este listado y termina.
  -V, --version           Muestra la versión y termina.
  --debug                 Imprime cada paso del arranque (ventana, controlador
                          OpenGL) en la consola. Ayuda cuando el programa no
                          abre o para informar qué controlador se usa.
  --theme light|dark      Tema solo para esta ejecución (también claro|oscuro).
                          Ayuda a ver si un problema de color viene del tema.
  --lang es|en            Idioma de la interfaz solo para esta ejecución.
  --show-options          Abre Herramientas > Opciones al iniciar.
  --screenshot ARCHIVO.png
                          Dibuja la ventana, la guarda en ARCHIVO.png y
                          termina. Ayuda a saber qué dibuja realmente el
                          programa cuando la pantalla muestra algo raro: si el
                          PNG sale bien, el problema está en el sistema de
                          ventanas y no en navicraft.

Gráficos (por defecto: el comportamiento indicado en cada línea)
  --srgb auto|hide|keep   Qué hacer con las extensiones sRGB que informa el
                          controlador OpenGL Mesa.
                            auto (por defecto): ocultas en Windows, sin tocar
                                  en Linux y macOS.
                            hide: ocultas en cualquier plataforma. Pruébela si
                                  la ventana se ve oscura, apagada o con texto
                                  fantasma, sobre todo en máquinas virtuales,
                                  escritorio remoto u OpenGL por software
                                  (Mesa).
                            keep: nunca se tocan. Pruébela si ocultarlas en
                                  Windows deja los colores mal en una máquina
                                  con controlador de video real.
  --mesa-extensions LISTA Valor directo de MESA_EXTENSION_OVERRIDE, p. ej.
                          \"-GL_EXT_texture_sRGB -GL_ARB_framebuffer_sRGB\".
                          Tiene prioridad sobre --srgb. Para controladores en
                          los que fallan otras extensiones. Solo lo lee Mesa.
  --dithering on|off      Tramado de los colores finales (por defecto on).
                          Desactívelo si los degradados o las zonas lisas se
                          ven con ruido o manchas.
  --vsync on|off          Esperar al refresco de la pantalla al dibujar (por
                          defecto off; el programa limita sus propios
                          fotogramas). Actívelo si ve cortes en la imagen;
                          déjelo apagado si la ventana se congela al estar
                          oculta o en otro espacio de trabajo.
  --hw-accel required|preferred|off
                          Uso de la tarjeta gráfica al crear el contexto
                          OpenGL (por defecto preferred). off pide un
                          renderizador por software, que puede ayudar cuando
                          el controlador de video está dañado; required falla
                          si no hay aceleración por hardware.

Opciones de desarrollo (capturas y demos animadas)
  --demo ESCENA, --demo-db BD, --demo-conn NOMBRE, --demo-ro,
  --record HISTORIA, --record-dir CARPETA

Ejemplos
  navicraft --debug
  navicraft --srgb hide
  navicraft --srgb=keep --dithering=off
  navicraft --hw-accel off --vsync on
  navicraft --mesa-extensions \"-GL_EXT_texture_sRGB\"

El registro de arranque es startup.log en la carpeta de ajustes
(%APPDATA%\\navicraft en Windows, ~/.config/navicraft en Linux).
";
