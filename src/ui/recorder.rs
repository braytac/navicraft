//! `--record <story> --record-dir <dir>`: plays a scripted walk through the
//! app (pointer moves, clicks, typing) on the real widgets and saves one PNG
//! per frame, to build the animated pictures of the README and the website.
//! Real mouse and keyboard input is ignored meanwhile; a drawn pointer and
//! captions are painted on top of every frame.

use super::*;
#[allow(unused_imports)]
use crate::i18n::n_;
use std::cell::{Cell, RefCell};

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static MARKS: RefCell<HashMap<String, Vec<Rect>>> = RefCell::new(HashMap::new());
}

/// Remembers where a widget was drawn, under a key made of its visible text
/// (`menu:Abrir Conexión`, `tree:tienda`…). Only while recording.
pub(crate) fn mark(key: impl FnOnce() -> String, rect: Rect) {
    if ON.with(|o| o.get()) {
        MARKS.with(|m| m.borrow_mut().entry(key()).or_default().push(rect));
    }
}

/// `mark` for a response, returned unchanged. The key is written in Spanish
/// and kept with its text translated, like the keys built from visible text.
pub(crate) fn mk(resp: egui::Response, key: &'static str) -> egui::Response {
    mark(|| shown_key(key), resp.rect);
    resp
}

fn shown_key(key: &'static str) -> String {
    match key.split_once(':') {
        Some((kind, text)) => format!("{kind}:{}", tr(text)),
        None => key.to_string(),
    }
}

/// Keys are written with the Spanish text; the marks hold the text shown,
/// so the text part is translated first (`menu:Abrir…` → `menu:Open…`).
fn find(key: &'static str, nth: usize) -> Option<Rect> {
    let key = shown_key(key);
    MARKS.with(|m| m.borrow().get(&key).and_then(|v| v.get(nth).copied()))
}

/// Seconds of GIF per frame (12.5 frames per second).
const TICK: f64 = 0.08;

#[derive(Clone, Copy)]
pub(super) enum Anchor {
    Center,
    /// Pixels from the left edge, vertically centred.
    Left(f32),
}

pub(super) enum Step {
    /// Runs before recording starts (or between steps), not captured.
    Do(fn(&mut NavicraftApp, &egui::Context)),
    /// Waits, without capturing, until the condition holds.
    Settle(fn(&NavicraftApp) -> bool),
    /// Waits, capturing, until the condition holds (at most n frames).
    WaitFor(fn(&NavicraftApp) -> bool, u32),
    StartRec,
    Caption(&'static str),
    Wait(u32),
    Move(&'static str, usize, Anchor, u32),
    Click(egui::PointerButton, Modifiers),
    DoubleClick(Modifiers),
    Press(Key, Modifiers),
    Type(&'static str),
    /// Closes the suggestion list (if open) and types Enter: a new line.
    Newline,
}

pub(super) struct Recorder {
    steps: Vec<Step>,
    idx: usize,
    t: u32,
    pos: Pos2,
    from: Pos2,
    caption: String,
    ring: u32,
    dir: PathBuf,
    frame: u32,
    capturing: bool,
    pub pending: Vec<egui::Event>,
    pub modifiers: Modifiers,
    release: Vec<egui::Event>,
    /// Modifiers still held while the button or key is released.
    release_mods: Modifiers,
    last_tick: Option<std::time::Instant>,
    pub done: bool,
    saver: Option<std::sync::mpsc::Sender<(u32, egui::ColorImage)>>,
    saver_thread: Option<std::thread::JoinHandle<()>>,
    /// Frames sent to the saver and not written yet.
    backlog: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// Frames waiting to be written before the script pauses for the saver.
const MAX_BACKLOG: usize = 4;

fn save_png(path: &std::path::Path, img: &egui::ColorImage) {
    use image::ImageEncoder;
    let raw: Vec<u8> = img.pixels.iter().flat_map(|c| [c.r(), c.g(), c.b(), c.a()]).collect();
    let Ok(file) = std::fs::File::create(path) else { return };
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        std::io::BufWriter::new(file),
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    );
    let _ = enc.write_image(&raw, img.width() as u32, img.height() as u32, image::ExtendedColorType::Rgba8);
}

const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true };
const NONE: Modifiers = Modifiers::NONE;

impl Recorder {
    pub fn from_args() -> Option<Self> {
        let args: Vec<String> = std::env::args().collect();
        let story = args.iter().position(|a| a == "--record").and_then(|i| args.get(i + 1).cloned())?;
        let dir = args
            .iter()
            .position(|a| a == "--record-dir")
            .and_then(|i| args.get(i + 1).cloned())
            .unwrap_or_else(|| format!("record-{story}"));
        let steps = story_steps(&story);
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        let (tx, rx) = std::sync::mpsc::channel::<(u32, egui::ColorImage)>();
        let out = dir.clone();
        let backlog = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let left = backlog.clone();
        let saver_thread = std::thread::spawn(move || {
            for (n, img) in rx {
                save_png(&out.join(format!("f_{n:05}.png")), &img);
                left.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
        });
        ON.with(|o| o.set(true));
        Some(Self {
            steps,
            idx: 0,
            t: 0,
            pos: Pos2::new(600.0, 360.0),
            from: Pos2::new(600.0, 360.0),
            caption: String::new(),
            ring: 0,
            dir,
            frame: 0,
            capturing: false,
            pending: Vec::new(),
            modifiers: NONE,
            release: Vec::new(),
            release_mods: NONE,
            last_tick: None,
            done: false,
            saver: Some(tx),
            saver_thread: Some(saver_thread),
            backlog,
        })
    }
}

/// Keeps only the input that isn't the user's pointer or keyboard.
pub(super) fn filter_input(raw: &mut egui::RawInput) {
    raw.events.retain(|e| {
        !matches!(
            e,
            egui::Event::PointerMoved(_)
                | egui::Event::MouseMoved(_)
                | egui::Event::PointerButton { .. }
                | egui::Event::PointerGone
                | egui::Event::MouseWheel { .. }
                | egui::Event::Key { .. }
                | egui::Event::Text(_)
                | egui::Event::Copy
                | egui::Event::Cut
                | egui::Event::Paste(_)
                | egui::Event::Zoom(_)
        )
    });
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl NavicraftApp {
    pub(super) fn clear_record_marks(&mut self) {
        if self.recorder.is_some() {
            MARKS.with(|m| m.borrow_mut().clear());
        }
    }

    /// Called at the end of every frame: saves the screenshot of the last
    /// frame, plays the current step and paints the pointer and caption.
    pub(super) fn run_recorder(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.recorder.take() else { return };
        if r.done {
            self.recorder = Some(r);
            return;
        }
        // Screenshot of the previous frame.
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let (Some(img), Some(tx)) = (shot, r.saver.as_ref()) {
            r.frame += 1;
            r.backlog.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let _ = tx.send((r.frame, (*img).clone()));
        }
        // The saver is behind: let it catch up, keeping the window responsive
        // (never block this thread on the disk).
        if r.capturing && r.backlog.load(std::sync::atomic::Ordering::Relaxed) > MAX_BACKLOG {
            ctx.request_repaint_after(std::time::Duration::from_millis(15));
            self.recorder = Some(r);
            return;
        }
        // Real-time pace of the GIF, so delays (tooltips, queries) look natural.
        if r.capturing {
            if let Some(last) = r.last_tick {
                let el = last.elapsed().as_secs_f64();
                if el < TICK {
                    std::thread::sleep(std::time::Duration::from_secs_f64(TICK - el));
                }
            }
        }
        r.last_tick = Some(std::time::Instant::now());
        // Releases of the previous frame's presses.
        r.pending.append(&mut r.release);
        r.modifiers = std::mem::replace(&mut r.release_mods, NONE);

        let mut advance = true;
        let mut guard = 0;
        while advance && r.idx < r.steps.len() && guard < 50 {
            guard += 1;
            advance = false;
            let t = r.t;
            match &r.steps[r.idx] {
                Step::Do(f) => {
                    let f = *f;
                    f(self, ctx);
                    advance = true;
                }
                Step::Settle(f) => {
                    if f(self) || t > 1500 {
                        advance = true;
                    } else {
                        r.t += 1;
                    }
                }
                Step::WaitFor(f, max) => {
                    if f(self) || t >= *max {
                        advance = true;
                    } else {
                        r.t += 1;
                    }
                }
                Step::StartRec => {
                    r.capturing = true;
                    advance = true;
                }
                Step::Caption(c) => {
                    r.caption = if c.is_empty() { String::new() } else { tr(c).to_string() };
                    advance = true;
                }
                Step::Wait(n) => {
                    if t >= *n {
                        advance = true;
                    } else {
                        r.t += 1;
                    }
                }
                Step::Move(key, nth, anchor, n) => {
                    let (key, nth, anchor, n) = (*key, *nth, *anchor, *n);
                    match find(key, nth) {
                        None => {
                            if t > 150 {
                                eprintln!("record: target not found: {key} #{nth}");
                                advance = true;
                            } else {
                                r.t += 1;
                            }
                        }
                        Some(rect) => {
                            let to = match anchor {
                                Anchor::Center => rect.center(),
                                Anchor::Left(px) => Pos2::new(rect.left() + px, rect.center().y),
                            };
                            if t == 0 {
                                r.from = r.pos;
                            }
                            let k = ease((t + 1) as f32 / n.max(1) as f32);
                            let prev = r.pos;
                            r.pos = r.from + (to - r.from) * k;
                            // Several points per frame: egui only counts a move
                            // (velocity) with 3+ samples in its 0.1 s history,
                            // and without it hides tooltips after any click.
                            for f in [0.34, 0.67, 1.0] {
                                r.pending.push(egui::Event::PointerMoved(prev + (r.pos - prev) * f));
                            }
                            if t + 1 >= n {
                                advance = true;
                            } else {
                                r.t += 1;
                            }
                        }
                    }
                }
                Step::Click(button, m) => {
                    let (button, m) = (*button, *m);
                    r.modifiers = m;
                    r.pending.push(egui::Event::PointerButton { pos: r.pos, button, pressed: true, modifiers: m });
                    r.release.push(egui::Event::PointerButton { pos: r.pos, button, pressed: false, modifiers: m });
                    r.release_mods = m;
                    r.ring = 8;
                    advance = true;
                    // One click per frame.
                    r.idx += 1;
                    r.t = 0;
                    break;
                }
                Step::DoubleClick(m) => {
                    let m = *m;
                    r.modifiers = m;
                    let b = egui::PointerButton::Primary;
                    for pressed in [true, false, true, false] {
                        r.pending.push(egui::Event::PointerButton { pos: r.pos, button: b, pressed, modifiers: m });
                    }
                    r.ring = 8;
                    r.idx += 1;
                    r.t = 0;
                    break;
                }
                Step::Press(key, m) => {
                    let (key, m) = (*key, *m);
                    r.modifiers = m;
                    r.pending.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: m });
                    r.release.push(egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: m });
                    r.release_mods = m;
                    r.idx += 1;
                    r.t = 0;
                    break;
                }
                Step::Type(s) => {
                    let s = *s;
                    if let Some(c) = s.chars().nth(t as usize) {
                        r.pending.push(egui::Event::Text(c.to_string()));
                        r.t += 1;
                    } else {
                        advance = true;
                    }
                    if !advance {
                        break;
                    }
                }
                Step::Newline => {
                    if let Some(WorkspaceTab::SqlQuery { ac, .. }) = self.tabs.get_mut(self.active_tab_idx) {
                        ac.close();
                    }
                    let k = Key::Enter;
                    r.pending.push(egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: NONE });
                    r.release.push(egui::Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: NONE });
                    r.idx += 1;
                    r.t = 0;
                    break;
                }
            }
            if advance {
                r.idx += 1;
                r.t = 0;
            }
        }
        if r.idx >= r.steps.len() {
            if r.capturing {
                // Last frame captured: finish.
                r.capturing = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
                r.t = 0;
            } else {
                r.t += 1;
                if r.t > 6 {
                    // Close only when every frame is on disk; meanwhile the
                    // window keeps answering (no join on this thread).
                    drop(r.saver.take());
                    if r.saver_thread.as_ref().is_none_or(|h| h.is_finished()) {
                        r.done = true;
                        eprintln!("record: {} frames in {}", r.frame, r.dir.display());
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }

        if r.capturing {
            paint_overlay(ctx, &r);
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
        }
        if r.ring > 0 {
            r.ring -= 1;
        }
        ctx.request_repaint();
        self.recorder = Some(r);
    }
}

fn paint_overlay(ctx: &egui::Context, r: &Recorder) {
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::new("record_overlay")));
    // Caption, at the bottom centre.
    if !r.caption.is_empty() {
        let screen = ctx.screen_rect();
        let galley = p.layout_no_wrap(r.caption.clone(), egui::FontId::proportional(17.0), Color32::WHITE);
        let size = galley.size() + Vec2::new(36.0, 18.0);
        let rect = Rect::from_center_size(Pos2::new(screen.center().x + 100.0, screen.bottom() - 58.0), size);
        p.rect_filled(rect.translate(Vec2::new(0.0, 2.0)), 10.0, Color32::from_black_alpha(60));
        p.rect_filled(rect, 10.0, Color32::from_rgba_unmultiplied(24, 32, 48, 235));
        p.rect_filled(
            Rect::from_min_size(rect.min + Vec2::new(0.0, 6.0), Vec2::new(4.0, rect.height() - 12.0)),
            2.0,
            Color32::from_rgb(255, 170, 40),
        );
        p.galley(rect.min + Vec2::new(20.0, 9.0), galley, Color32::WHITE);
    }
    // Click ring.
    if r.ring > 0 {
        let k = 1.0 - r.ring as f32 / 8.0;
        p.circle_stroke(
            r.pos,
            6.0 + 14.0 * k,
            Stroke::new(3.0, Color32::from_rgba_unmultiplied(255, 170, 40, (220.0 * (1.0 - k)) as u8 + 30)),
        );
    }
    // Arrow pointer.
    let s = 1.15;
    let pts: Vec<Pos2> = [(0.0, 0.0), (0.0, 17.0), (4.2, 13.2), (7.2, 19.8), (10.0, 18.6), (7.1, 12.2), (12.6, 12.2)]
        .iter()
        .map(|(x, y)| r.pos + Vec2::new(x * s, y * s))
        .collect();
    let shadow: Vec<Pos2> = pts.iter().map(|q| *q + Vec2::new(1.5, 1.5)).collect();
    p.add(egui::Shape::convex_polygon(shadow, Color32::from_black_alpha(70), Stroke::NONE));
    p.add(egui::Shape::closed_line(pts.clone(), Stroke::new(1.4, Color32::BLACK)));
    // The arrow isn't convex: fill it as two convex parts.
    p.add(egui::Shape::convex_polygon(vec![pts[0], pts[1], pts[2], pts[5], pts[6]], Color32::WHITE, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![pts[2], pts[3], pts[4], pts[5]], Color32::WHITE, Stroke::NONE));
    p.add(egui::Shape::closed_line(pts, Stroke::new(1.2, Color32::BLACK)));
}

// ---------------------------------------------------------------------------
// Stories. Connections (see `record/` in the repo): "produccion" sees the
// databases `comercial` and `rrhh`; "desarrollo" sees `sandbox`.

const PROD: &str = "rec_prod";
const DEV: &str = "rec_dev";

fn connected(app: &NavicraftApp, id: &str) -> bool {
    app.active.contains_key(id)
}

fn db_loaded(app: &NavicraftApp, id: &str, db: &str) -> bool {
    app.active.get(id).is_some_and(|s| s.objects_by_db.contains_key(db))
}

fn open_db(app: &mut NavicraftApp, ctx: &egui::Context, id: &str, db: &str) {
    app.expanded_conns.insert(id.to_string());
    app.expanded_dbs.insert((id.to_string(), db.to_string()));
    app.select_database(ctx, id, db, false);
}

fn tab_is_query_done(app: &NavicraftApp) -> bool {
    matches!(app.tabs.get(app.active_tab_idx), Some(WorkspaceTab::SqlQuery { running: false, result: Some(_), .. }))
}

fn story_steps(story: &str) -> Vec<Step> {
    use Anchor::*;
    use Step::*;
    let left = egui::PointerButton::Primary;
    let right = egui::PointerButton::Secondary;
    match story {
        "dual" => vec![
            Do(|a, ctx| {
                a.start_connect(ctx, PROD);
                a.start_connect(ctx, DEV);
            }),
            Settle(|a| connected(a, PROD) && connected(a, DEV)),
            Do(|a, ctx| {
                a.expanded_conns.insert(DEV.into());
                open_db(a, ctx, PROD, "comercial");
            }),
            Settle(|a| db_loaded(a, PROD, "comercial")),
            Wait(6),
            StartRec,
            Caption(n_("Panel doble (F3): dos bases de datos lado a lado")),
            Wait(10),
            Move("tool:Panel doble", 0, Center, 16),
            Wait(3),
            Click(left, NONE),
            Wait(14),
            Caption(n_("El árbol abre cada base en el panel que elijas")),
            Move("tree:sandbox", 0, Left(70.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(8),
            Move("menu:Abrir en panel derecho", 0, Left(50.0), 12),
            Wait(4),
            Click(left, NONE),
            WaitFor(|a| db_loaded(a, DEV, "sandbox"), 60),
            Wait(14),
            Caption(n_("Selecciona tablas con Ctrl+clic y envíalas al otro panel")),
            Move("obj:clientes", 0, Left(40.0), 18),
            Wait(2),
            Click(left, NONE),
            Wait(6),
            Move("obj:productos", 0, Left(40.0), 8),
            Click(left, CTRL),
            Wait(6),
            Move("obj:pedidos", 0, Left(40.0), 8),
            Click(left, CTRL),
            Wait(8),
            Click(right, NONE),
            Wait(8),
            Move("menu:Copiar estructura y datos", 0, Left(60.0), 12),
            Wait(4),
            Click(left, NONE),
            Wait(10),
            Caption(n_("Entre conexiones distintas se abre la Transferencia de datos")),
            Move("btn:Siguiente", 0, Center, 18),
            Wait(4),
            Click(left, NONE),
            Wait(16),
            Move("btn:Siguiente", 0, Center, 8),
            Wait(4),
            Click(left, NONE),
            Wait(8),
            Move("btn:Iniciar", 0, Center, 12),
            Wait(6),
            Click(left, NONE),
            WaitFor(|a| a.transfer_dialog.as_ref().is_some_and(|t| t.done.is_some() && !t.running), 200),
            Wait(24),
            Move("btn:Cerrar", 0, Center, 14),
            Wait(3),
            Click(left, NONE),
            Do(|a, ctx| {
                // The target panel shows the new tables.
                if let Some(p) = a.other_pane.as_ref() {
                    if p.conn_id.as_deref() == Some(DEV) {
                        a.refresh_target_db(ctx, DEV, "sandbox");
                    }
                }
            }),
            Wait(14),
            Caption(n_("Al cambiar de panel, el árbol sigue su conexión y resalta la tabla")),
            Move("obj:clientes", 1, Left(40.0), 18),
            Wait(3),
            Click(left, NONE),
            Wait(26),
            Move("obj:pedidos", 0, Left(40.0), 18),
            Wait(3),
            Click(left, NONE),
            Wait(26),
            Caption(n_("Cada pestaña indica de qué conexión es")),
            DoubleClick(NONE),
            Wait(14),
            Move("tab:pedidos @comercial", 0, Center, 16),
            Wait(30),
        ],
        "readonly" => vec![
            Do(|a, _| {
                a.expanded_conns.clear();
            }),
            Wait(4),
            StartRec,
            Caption(n_("Abrir (Solo lectura): menú contextual o Shift+doble clic")),
            Wait(8),
            Move("tree:produccion", 0, Left(70.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(10),
            Move("menu:Abrir (Solo lectura)", 0, Left(70.0), 14),
            Wait(8),
            Click(left, NONE),
            WaitFor(|a| connected(a, PROD), 80),
            Do(|a, _| {
                a.expanded_conns.insert(PROD.into());
            }),
            Wait(10),
            Move("tree:comercial", 0, Left(70.0), 14),
            Wait(3),
            DoubleClick(NONE),
            WaitFor(|a| db_loaded(a, PROD, "comercial"), 60),
            Wait(8),
            Caption(n_("Se ve, se copia y se exporta; escribir está deshabilitado")),
            Move("obj:clientes", 0, Left(40.0), 16),
            Wait(3),
            DoubleClick(NONE),
            Wait(18),
            Move("btn:grid-add", 0, Center, 16),
            Wait(26),
            Caption(n_("El editor SQL acepta lecturas y rechaza las escrituras")),
            Move("tool:Nueva Consulta", 0, Center, 16),
            Wait(3),
            Click(left, NONE),
            Wait(8),
            Move("sql:editor", 0, Left(120.0), 12),
            Click(left, NONE),
            Wait(3),
            Press(Key::A, CTRL),
            Wait(2),
            Type("UPDATE clientes SET ciudad = 'Ushuaia' WHERE id = 7;"),
            Do(|a, _| {
                if let Some(WorkspaceTab::SqlQuery { ac, .. }) = a.tabs.get_mut(a.active_tab_idx) {
                    ac.close();
                }
            }),
            Wait(6),
            Move("btn:Ejecutar", 0, Center, 14),
            Wait(3),
            Click(left, NONE),
            WaitFor(tab_is_query_done, 60),
            Wait(30),
            Caption(n_("Cambiar a Lectura/Escritura: en caliente, sin perder la consulta")),
            Move("btn:switch-rw-query", 0, Center, 18),
            Wait(6),
            Click(left, NONE),
            Wait(14),
            Move("btn:Ejecutar", 0, Center, 16),
            Wait(3),
            Click(left, NONE),
            WaitFor(tab_is_query_done, 60),
            Wait(34),
        ],
        "autocomplete" => vec![
            Do(|a, ctx| a.start_connect(ctx, PROD)),
            Settle(|a| connected(a, PROD)),
            Do(|a, ctx| open_db(a, ctx, PROD, "comercial")),
            Settle(|a| db_loaded(a, PROD, "comercial")),
            Do(|a, ctx| {
                // Tables and columns for the suggestions, before recording.
                a.open_new_query_tab(None);
                let _ = ctx;
            }),
            Wait(30),
            StartRec,
            Caption(n_("Autocompletado: palabras SQL, tablas, campos y alias")),
            Move("sql:editor", 0, Left(120.0), 16),
            Click(left, NONE),
            Wait(4),
            Press(Key::A, CTRL),
            Wait(2),
            Type("SELECT c.nombre, c.ciudad, COUNT(p.id) AS pedidos, SUM(p.total) AS total"),
            Newline,
            Type("FROM cli"),
            Wait(14),
            Press(Key::Enter, NONE),
            Wait(4),
            Type(" c"),
            Newline,
            Type("JOIN ped"),
            Wait(14),
            Press(Key::Enter, NONE),
            Wait(4),
            Type(" p ON p.cli"),
            Wait(14),
            Press(Key::Enter, NONE),
            Wait(4),
            Type(" = c.id"),
            Newline,
            Caption(n_("alias. lista los campos de su tabla")),
            Type("WHERE p.est"),
            Wait(14),
            Press(Key::Enter, NONE),
            Type(" <> 'cancelado'"),
            Newline,
            Type("GROUP BY c."),
            Wait(18),
            Press(Key::Enter, NONE),
            Wait(3),
            Newline,
            Type("ORDER BY total DESC;"),
            Do(|a, _| {
                if let Some(WorkspaceTab::SqlQuery { ac, .. }) = a.tabs.get_mut(a.active_tab_idx) {
                    ac.close();
                }
            }),
            Wait(8),
            Caption(n_("Ctrl+R ejecuta; los resultados se exportan a txt, csv o xlsx")),
            Press(Key::R, CTRL),
            WaitFor(tab_is_query_done, 60),
            Wait(40),
        ],
        "dba" => vec![
            Do(|a, ctx| a.start_connect(ctx, PROD)),
            Settle(|a| connected(a, PROD)),
            Do(|a, ctx| open_db(a, ctx, PROD, "comercial")),
            Settle(|a| db_loaded(a, PROD, "comercial")),
            Wait(6),
            StartRec,
            Caption(n_("Diseño de tablas: campos, índices, claves foráneas y DDL")),
            Move("obj:pedidos", 0, Left(40.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(8),
            Move("menu:Diseñar Tabla", 0, Left(50.0), 12),
            Wait(3),
            Click(left, NONE),
            Wait(18),
            Move("subtab:Índices", 0, Center, 14),
            Click(left, NONE),
            Wait(18),
            Move("subtab:Claves foráneas", 0, Center, 12),
            Click(left, NONE),
            Wait(18),
            Move("subtab:DDL actual", 0, Center, 12),
            Click(left, NONE),
            Wait(26),
            Caption(n_("Usuarios y roles, con privilegios de servidor y por objeto")),
            Move("tab:Objetos", 0, Center, 14),
            Click(left, NONE),
            Wait(4),
            Move("tool:Usuario", 0, Left(20.0), 14),
            Click(left, NONE),
            Wait(8),
            Move("menu:Usuario", 0, Left(30.0), 8),
            Wait(3),
            Click(left, NONE),
            Wait(18),
            Move("acct:app_web@%", 0, Left(40.0), 14),
            Wait(3),
            Click(left, NONE),
            Wait(8),
            Move("btn:Gestión de privilegios", 0, Center, 14),
            Wait(3),
            Click(left, NONE),
            Wait(34),
            Caption(n_("F1: todos los atajos de teclado y ratón")),
            Press(Key::F1, NONE),
            Wait(40),
            Press(Key::Escape, NONE),
            Wait(6),
        ],
        "transfer" => vec![
            Do(|a, ctx| {
                a.start_connect(ctx, PROD);
                a.start_connect(ctx, DEV);
            }),
            Settle(|a| connected(a, PROD) && connected(a, DEV)),
            Do(|a, ctx| open_db(a, ctx, PROD, "comercial")),
            Settle(|a| db_loaded(a, PROD, "comercial")),
            Wait(6),
            StartRec,
            Caption(n_("Transferencia de datos inteligente para tablas grandes")),
            Wait(8),
            Move("obj:movimientos", 0, Left(40.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(8),
            Move("menu:Copiar", 0, Left(40.0), 10),
            Wait(3),
            Click(left, NONE),
            Wait(6),
            Move("tree:sandbox", 0, Left(70.0), 18),
            Wait(3),
            Click(right, NONE),
            Wait(8),
            Move("menu:Pegar estructura y datos", 0, Left(60.0), 12),
            Wait(3),
            Click(left, NONE),
            Wait(14),
            Move("btn:Siguiente", 0, Center, 16),
            Wait(4),
            Click(left, NONE),
            Wait(16),
            Move("btn:Siguiente", 0, Center, 8),
            Wait(4),
            Click(left, NONE),
            Wait(8),
            Caption(n_("Tabla grande detectada: índices al final, páginas adaptativas y reconexión")),
            Move("btn:Iniciar", 0, Center, 16),
            Wait(4),
            Click(left, NONE),
            WaitFor(|a| a.transfer_dialog.as_ref().is_some_and(|t| t.done.is_some() && !t.running), 400),
            Wait(50),
        ],
        _ => {
            eprintln!("record: unknown story {story} (dual, readonly, autocomplete, dba, transfer)");
            vec![]
        }
    }
}
