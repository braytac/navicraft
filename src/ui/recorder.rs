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
    /// Frames a widget with an orange outline until `Unmark`.
    Mark(&'static str, usize),
    Unmark,
    /// One notch of the mouse wheel (positive = up) at the pointer.
    Wheel(f32),
    /// Saves one clean picture (no pointer or caption) as `<dir>/<name>.png`.
    Shot(&'static str),
}

pub(super) struct Recorder {
    steps: Vec<Step>,
    idx: usize,
    t: u32,
    pos: Pos2,
    from: Pos2,
    caption: String,
    marked: Vec<(&'static str, usize)>,
    ring: u32,
    shot_wait: bool,
    shot_img: Option<std::sync::Arc<egui::ColorImage>>,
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
            marked: Vec::new(),
            ring: 0,
            shot_wait: false,
            shot_img: None,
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
        let mut shot = shot;
        if r.shot_wait {
            // A clean picture asked by `Step::Shot`: it is saved by that step.
            r.shot_img = shot.take();
        }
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
                                if std::env::var_os("NAVICRAFT_REC_DEBUG").is_some() {
                                    MARKS.with(|m| {
                                        let mut k: Vec<_> = m.borrow().keys().cloned().collect();
                                        k.sort();
                                        eprintln!("record: marks: {k:?}");
                                    });
                                }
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
                                if std::env::var_os("NAVICRAFT_REC_DEBUG").is_some() {
                                    let all = MARKS.with(|m| m.borrow().get(&shown_key(key)).cloned().unwrap_or_default());
                                    eprintln!("record: move {key} #{nth} -> {rect:?} (all {all:?})");
                                }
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
                Step::Mark(key, nth) => {
                    r.marked.push((*key, *nth));
                    advance = true;
                }
                Step::Unmark => {
                    r.marked.clear();
                    advance = true;
                }
                Step::Wheel(dy) => {
                    r.pending.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: Vec2::new(0.0, *dy),
                        modifiers: NONE,
                    });
                    r.idx += 1;
                    r.t = 0;
                    break;
                }
                Step::Shot(name) => {
                    // The first pictures may still carry the pointer and caption.
                    if t < 2 {
                        r.shot_img = None;
                    }
                    if let (true, Some(img)) = (t >= 2, r.shot_img.take()) {
                        save_png(&r.dir.join(format!("{name}.png")), &img);
                        r.shot_wait = false;
                        advance = true;
                    } else if t > 200 {
                        eprintln!("record: no picture for {name}");
                        r.shot_wait = false;
                        advance = true;
                    } else {
                        if t == 0 {
                            r.shot_wait = true;
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
                        r.t += 1;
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
            if !r.shot_wait {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            }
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
    if !r.caption.is_empty() && !r.shot_wait {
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
    // Outlined widgets.
    for (key, nth) in &r.marked {
        if let Some(rect) = find(key, *nth) {
            // A row wider than its panel: only the part that fits the panel.
            let rect = Rect::from_min_max(rect.min, Pos2::new(rect.right().min(rect.left() + 560.0), rect.bottom()))
                .expand2(Vec2::new(1.0, 0.0));
            p.rect_filled(rect, 3.0, Color32::from_rgba_unmultiplied(255, 170, 40, 36));
            p.rect_stroke(rect, 3.0, Stroke::new(2.5, Color32::from_rgb(255, 150, 20)));
        }
    }
    // Clean pictures have no click ring or pointer.
    if r.shot_wait {
        return;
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
const LOCAL: &str = "rec_local";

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


fn conn_id(app: &NavicraftApp, name: &str) -> Option<String> {
    app.connections.iter().find(|c| c.name == name).map(|c| c.id.clone())
}

fn connected_name(app: &NavicraftApp, name: &str) -> bool {
    conn_id(app, name).is_some_and(|id| app.active.contains_key(&id))
}

fn db_loaded_name(app: &NavicraftApp, name: &str, db: &str) -> bool {
    conn_id(app, name).is_some_and(|id| db_loaded(app, &id, db))
}

fn test_finished(app: &NavicraftApp) -> bool {
    app.connection_dialog.as_ref().is_some_and(|d| d.test_finished())
}

fn dialog_closed(app: &NavicraftApp) -> bool {
    app.connection_dialog.is_none()
}

fn close_ac(a: &mut NavicraftApp, _ctx: &egui::Context) {
    if let Some(WorkspaceTab::SqlQuery { ac, .. }) = a.tabs.get_mut(a.active_tab_idx) {
        ac.close();
    }
}

fn tab_is_data_done(app: &NavicraftApp) -> bool {
    matches!(app.tabs.get(app.active_tab_idx), Some(WorkspaceTab::TableData { loading: false, grid: Some(_), .. }))
}

fn tab_is_design_done(app: &NavicraftApp) -> bool {
    matches!(app.tabs.get(app.active_tab_idx), Some(WorkspaceTab::TableDesign { loading: false, edit: Some(_), .. }))
}

const SHOT_SQL: &str = "SELECT r.nombre AS rol, COUNT(*) AS usuarios, MAX(u.creado_en) AS ultima_alta\nFROM usuarios u\nJOIN roles r ON r.id = u.rol_id\nWHERE u.activo = 1\nGROUP BY r.nombre\nORDER BY usuarios DESC;";

fn story_steps(story: &str) -> Vec<Step> {
    use Anchor::*;
    use Step::*;
    let left = egui::PointerButton::Primary;
    let right = egui::PointerButton::Secondary;
    match story {
        "dual" => vec![
            Do(|a, ctx| {
                a.start_connect(ctx, LOCAL);
                a.start_connect(ctx, PROD);
            }),
            Settle(|a| connected(a, LOCAL) && connected(a, PROD)),
            Do(|a, ctx| {
                a.expanded_conns.insert(PROD.into());
                open_db(a, ctx, LOCAL, "portal");
            }),
            Settle(|a| db_loaded(a, LOCAL, "portal")),
            Wait(4),
            StartRec,
            Caption(n_("Panel doble (F3): dos servidores lado a lado")),
            Wait(6),
            Move("tool:Panel doble", 0, Center, 13),
            Wait(3),
            Click(left, NONE),
            Wait(8),
            Caption(n_("Cada base se abre en el panel que elijas")),
            Move("tree:portal", 1, Left(60.0), 14),
            Wait(3),
            Click(right, NONE),
            Wait(5),
            Move("menu:Abrir en panel derecho", 0, Left(50.0), 10),
            Wait(3),
            Click(left, NONE),
            WaitFor(|a| db_loaded(a, PROD, "portal"), 60),
            Wait(10),
            Caption(n_("Estructura de «usuarios» en localhost y en Producción")),
            Move("obj:usuarios", 0, Left(40.0), 14),
            Wait(3),
            Click(right, NONE),
            Wait(5),
            Move("menu:Diseñar Tabla", 0, Left(50.0), 10),
            Wait(3),
            Click(left, NONE),
            Wait(11),
            Move("obj:usuarios", 0, Left(40.0), 14),
            Wait(3),
            Click(right, NONE),
            Wait(5),
            Move("menu:Diseñar Tabla", 0, Left(50.0), 10),
            Wait(3),
            Click(left, NONE),
            Wait(14),
            Caption(n_("Un campo de más: «telefono» solo existe en localhost")),
            Move("col:telefono", 0, Left(60.0), 14),
            Mark("col:telefono", 0),
            Wait(22),
            Shot("dual-compare"),
            Unmark,
            Caption(n_("Tipos distintos: email varchar(120) frente a varchar(255)")),
            Move("col:email", 0, Left(60.0), 11),
            Mark("col:email", 0),
            Wait(6),
            Move("col:email", 1, Left(60.0), 18),
            Mark("col:email", 1),
            Wait(18),
            Unmark,
            Caption(n_("activo: boolean frente a smallint")),
            Move("col:activo", 1, Left(60.0), 10),
            Mark("col:activo", 1),
            Wait(5),
            Move("col:activo", 0, Left(60.0), 18),
            Mark("col:activo", 0),
            Wait(18),
            Unmark,
            Caption(n_("Consultas en ambos paneles: F6 cambia de panel")),
            Press(Key::F6, NONE),
            Wait(6),
            Move("tool:Nueva Consulta", 0, Center, 14),
            Wait(3),
            Click(left, NONE),
            Wait(6),
            Move("sql:editor", 0, Left(160.0), 10),
            Click(left, NONE),
            Wait(3),
            Press(Key::A, CTRL),
            Wait(3),
            Type("SELECT r.nombre AS rol, COUNT(*) AS usuarios"),
            Newline,
            Type("FROM usuarios u JOIN roles r ON r.id = u.rol_id"),
            Newline,
            Type("GROUP BY r.nombre ORDER BY 2 DESC;"),
            Do(|a, _| {
                if let Some(WorkspaceTab::SqlQuery { ac, .. }) = a.tabs.get_mut(a.active_tab_idx) {
                    ac.close();
                }
            }),
            Wait(4),
            Press(Key::R, CTRL),
            WaitFor(tab_is_query_done, 60),
            Wait(12),
            Press(Key::F6, NONE),
            Wait(6),
            Move("tool:Nueva Consulta", 0, Center, 14),
            Wait(3),
            Click(left, NONE),
            Wait(6),
            Move("sql:editor", 1, Left(160.0), 11),
            Click(left, NONE),
            Wait(3),
            Press(Key::A, CTRL),
            Wait(3),
            Type("SELECT r.nombre AS rol, COUNT(*) AS usuarios"),
            Newline,
            Type("FROM usuarios u JOIN roles r ON r.id = u.rol_id"),
            Newline,
            Type("GROUP BY r.nombre ORDER BY 2 DESC;"),
            Do(|a, _| {
                if let Some(WorkspaceTab::SqlQuery { ac, .. }) = a.tabs.get_mut(a.active_tab_idx) {
                    ac.close();
                }
            }),
            Wait(4),
            Press(Key::R, CTRL),
            WaitFor(tab_is_query_done, 60),
            Caption(n_("Misma consulta, dos servidores: comparas los resultados al instante")),
            Wait(36),
            Shot("dual-queries"),
        ],
        "sqlserver" => vec![
            Wait(4),
            StartRec,
            Caption(n_("Conexión nueva en modo Automático: navicraft detecta el servidor")),
            Wait(5),
            Move("tool:Conexión", 0, Center, 14),
            Wait(3),
            Click(left, NONE),
            Wait(6),
            Move("field:name", 0, Left(80.0), 12),
            Click(left, NONE),
            Type("almacen-sqlserver"),
            Move("field:host", 0, Left(80.0), 8),
            Click(left, NONE),
            Press(Key::A, CTRL),
            Wait(3),
            Type("127.0.0.1"),
            Move("field:port", 0, Left(30.0), 8),
            Click(left, NONE),
            Type("14330"),
            Move("field:user", 0, Left(40.0), 8),
            Click(left, NONE),
            Type("sa"),
            Move("field:pass", 0, Left(40.0), 8),
            Click(left, NONE),
            Type("Navi_Test_2026!"),
            Wait(4),
            Move("dlg:test", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            WaitFor(test_finished, 150),
            Caption(n_("Detectado antes de iniciar sesión: Microsoft SQL Server")),
            Wait(18),
            Shot("autodetect"),
            Move("dlg:accept", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            WaitFor(dialog_closed, 40),
            Wait(5),
            Caption(n_("Bases, tablas, vistas y procedimientos de SQL Server")),
            Move("tree:almacen-sqlserver", 0, Left(70.0), 16),
            Wait(3),
            DoubleClick(NONE),
            WaitFor(|a| connected_name(a, "almacen-sqlserver"), 120),
            Wait(6),
            Move("tree:almacen", 0, Left(70.0), 14),
            Wait(3),
            DoubleClick(NONE),
            WaitFor(|a| db_loaded_name(a, "almacen-sqlserver", "almacen"), 120),
            Wait(14),
            Caption(n_("Diseño de tabla con sus índices y el DDL de T-SQL")),
            Move("obj:movimientos", 0, Left(40.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(5),
            Move("menu:Diseñar Tabla", 0, Left(50.0), 12),
            Wait(3),
            Click(left, NONE),
            Wait(13),
            Move("subtab:Índices", 0, Center, 12),
            Click(left, NONE),
            Wait(13),
            Move("subtab:DDL actual", 0, Center, 12),
            Click(left, NONE),
            Wait(20),
            Shot("sqlserver-ddl"),
            Caption(n_("Mantenimiento: estadísticas, CHECKTABLE y reconstrucción de índices")),
            Move("tab:Objetos", 0, Center, 14),
            Click(left, NONE),
            Wait(5),
            Move("obj:movimientos", 0, Left(40.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(5),
            Move("menu:Mantener", 0, Left(40.0), 12),
            Wait(3),
            Click(left, NONE),
            Wait(5),
            Move("menu:Mantener", 0, Left(230.0), 8),
            Wait(4),
            Move("menu:Actualizar estadísticas", 0, Left(20.0), 8),
            Wait(6),
            Move("menu:Reconstruir índices", 0, Left(20.0), 8),
            Wait(6),
            Click(left, NONE),
            WaitFor(tab_is_query_done, 200),
            Wait(18),
            Caption(n_("Consultas T-SQL con autocompletado y resultados en rejilla")),
            Move("sql:editor", 0, Left(200.0), 12),
            Click(left, NONE),
            Press(Key::A, CTRL),
            Wait(2),
            Type("SELECT TOP 8 p.sku, p.nombre, p.stock, v.id AS bajo_stock"),
            Newline,
            Type("FROM productos p JOIN v_stock_bajo v ON v.id = p.id"),
            Newline,
            Type("ORDER BY p.stock;"),
            Do(close_ac),
            Wait(6),
            Press(Key::R, CTRL),
            WaitFor(tab_is_query_done, 100),
            Wait(40),
        ],
        "ssh" => vec![
            Wait(6),
            StartRec,
            Caption(n_("Túnel SSH con el cliente integrado: sin programas externos")),
            Wait(8),
            Move("tool:Conexión", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            Wait(8),
            Move("field:name", 0, Left(80.0), 10),
            Click(left, NONE),
            Type("Producción (bastión)"),
            Move("field:host", 0, Left(80.0), 8),
            Click(left, NONE),
            Press(Key::A, CTRL),
            Wait(2),
            Type("navicraft-demo-prod"),
            Move("field:port", 0, Left(30.0), 8),
            Click(left, NONE),
            Type("5432"),
            Move("field:user", 0, Left(40.0), 8),
            Click(left, NONE),
            Type("dba"),
            Move("field:pass", 0, Left(40.0), 8),
            Click(left, NONE),
            Type("demo1234"),
            Wait(4),
            Move("dtab:SSH", 0, Center, 12),
            Wait(2),
            Click(left, NONE),
            Wait(6),
            Move("ssh:enable", 0, Left(10.0), 10),
            Click(left, NONE),
            Wait(6),
            Move("ssh:client", 0, Left(60.0), 10),
            Click(left, NONE),
            Wait(6),
            Move("item:Integrado", 0, Left(40.0), 8),
            Wait(3),
            Click(left, NONE),
            Wait(6),
            Move("ssh:user", 0, Left(40.0), 8),
            Click(left, NONE),
            Type("dba"),
            Move("ssh:port", 0, Left(30.0), 8),
            Click(left, NONE),
            Press(Key::A, CTRL),
            Wait(2),
            Type("2222"),
            Move("ssh:host", 0, Left(60.0), 8),
            Click(left, NONE),
            Type("127.0.0.1"),
            Move("ssh:auth", 0, Left(60.0), 8),
            Click(left, NONE),
            Wait(5),
            Move("item:Contraseña", 0, Left(40.0), 8),
            Wait(3),
            Click(left, NONE),
            Wait(5),
            Move("ssh:pass", 0, Left(60.0), 8),
            Click(left, NONE),
            Type("demo1234"),
            Wait(6),
            Caption(n_("known_hosts se lee y se actualiza sin ssh-keyscan")),
            Move("ssh:trust", 0, Center, 12),
            Wait(8),
            Click(left, NONE),
            Wait(14),
            Move("dlg:test", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            WaitFor(test_finished, 200),
            Caption(n_("El túnel se abre y detecta el servidor")),
            Wait(30),
            Shot("ssh-tunnel"),
            Move("dlg:accept", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            WaitFor(dialog_closed, 40),
            Wait(6),
            Move("tree:Producción (bastión)", 0, Left(70.0), 14),
            Wait(3),
            DoubleClick(NONE),
            WaitFor(|a| connected_name(a, "Producción (bastión)"), 200),
            Wait(8),
            Move("tree:portal", 0, Left(70.0), 12),
            Wait(3),
            DoubleClick(NONE),
            WaitFor(|a| db_loaded_name(a, "Producción (bastión)", "portal"), 120),
            Caption(n_("La base de Producción, alcanzada a través del bastión")),
            Wait(30),
        ],

        "dump" => vec![
            Do(|a, ctx| {
                let _ = std::fs::create_dir_all("/tmp/backups");
                let _ = std::fs::remove_file("/tmp/backups/portal_2026-12-20.sql");
                a.start_connect(ctx, LOCAL);
                a.start_connect(ctx, PROD);
            }),
            Settle(|a| connected(a, LOCAL) && connected(a, PROD)),
            Do(|a, ctx| {
                a.expanded_conns.insert(LOCAL.into());
                open_db(a, ctx, PROD, "portal");
            }),
            Settle(|a| db_loaded(a, PROD, "portal")),
            Wait(6),
            StartRec,
            Caption(n_("Volcado SQL propio de PostgreSQL: esquemas, identidades y claves foráneas")),
            Wait(10),
            Move("tree:portal", 1, Left(60.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(8),
            Move("menu:Archivo de volcado SQL...", 0, Left(50.0), 12),
            Wait(3),
            Click(left, NONE),
            Wait(10),
            Move("prompt:value", 0, Left(80.0), 12),
            Click(left, NONE),
            Press(Key::A, CTRL),
            Wait(2),
            Type("/tmp/backups/portal_2026-12-20.sql"),
            Wait(8),
            Shot("dump-dialog"),
            Move("prompt:ok", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            WaitFor(|_| std::fs::metadata("/tmp/backups/portal_2026-12-20.sql").is_ok_and(|m| m.len() > 1000), 100),
            Wait(24),
            Do(|a, _| a.dump_run = None),
            Caption(n_("Se restaura en otra base, sin errores")),
            Move("tree:portal", 0, Left(60.0), 18),
            Wait(3),
            Click(right, NONE),
            Wait(8),
            Move("menu:Nueva Base de datos", 0, Left(50.0), 12),
            Wait(3),
            Click(left, NONE),
            Wait(10),
            Move("prompt:value", 0, Left(80.0), 12),
            Click(left, NONE),
            Type("portal_copia"),
            Wait(8),
            Move("prompt:ok", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            Wait(24),
            Move("tree:portal_copia", 0, Left(60.0), 16),
            Wait(3),
            Click(right, NONE),
            Wait(8),
            Move("menu:Ejecutar Archivo SQL...", 0, Left(50.0), 12),
            Wait(3),
            Click(left, NONE),
            Wait(10),
            Move("prompt:value", 0, Left(80.0), 12),
            Click(left, NONE),
            Type("/tmp/backups/portal_2026-12-20.sql"),
            Wait(8),
            Move("prompt:ok", 0, Center, 12),
            Wait(3),
            Click(left, NONE),
            Wait(50),
            Move("tree:portal_copia", 0, Left(60.0), 16),
            Wait(3),
            DoubleClick(NONE),
            Wait(20),
            Caption(n_("Los 140 usuarios de Producción, en la copia")),
            Move("obj:usuarios", 0, Left(40.0), 14),
            Wait(3),
            DoubleClick(NONE),
            WaitFor(tab_is_data_done, 100),
            Wait(40),
        ],
        "shots" => vec![
            Do(|a, ctx| {
                a.start_connect(ctx, LOCAL);
                a.start_connect(ctx, PROD);
            }),
            Settle(|a| connected(a, LOCAL) && connected(a, PROD)),
            Do(|a, ctx| {
                a.expanded_conns.insert(LOCAL.into());
                open_db(a, ctx, PROD, "portal");
            }),
            Settle(|a| db_loaded(a, PROD, "portal")),
            Wait(10),
            Shot("overview-light"),
            Move("obj:usuarios", 0, Left(40.0), 4),
            Click(right, NONE),
            Wait(6),
            Move("menu:Mantener", 0, Left(40.0), 4),
            Click(left, NONE),
            Wait(8),
            Shot("context-menu"),
            Press(Key::Escape, NONE),
            Wait(3),
            Press(Key::Escape, NONE),
            Wait(4),
            Do(|a, ctx| a.open_table_data_tab(ctx, PROD, "portal", "usuarios")),
            Settle(tab_is_data_done),
            Wait(8),
            Shot("data"),
            Do(|a, ctx| a.open_table_design_tab(ctx, PROD, "portal", "usuarios")),
            Settle(tab_is_design_done),
            Wait(8),
            Shot("design"),
            Do(|a, ctx| {
                a.open_new_query_tab(Some(SHOT_SQL.to_string()));
                let id = a.tabs[a.active_tab_idx].key_id();
                a.run_query_tab(ctx, id);
            }),
            Settle(tab_is_query_done),
            Wait(8),
            Shot("query"),
            Do(|a, _| a.settings.dark = true),
            Wait(12),
            Move("tab:Objetos", 0, Center, 4),
            Click(left, NONE),
            Wait(10),
            Shot("overview-dark"),
        ],
        "probe" => vec![
            Do(|a, ctx| {
                a.start_connect(ctx, LOCAL);
                a.start_connect(ctx, PROD);
            }),
            Settle(|a| connected(a, LOCAL) && connected(a, PROD)),
            Do(|a, ctx| {
                a.expanded_conns.insert(PROD.into());
                open_db(a, ctx, LOCAL, "portal");
            }),
            Settle(|a| db_loaded(a, LOCAL, "portal")),
            Wait(6),
            StartRec,
            Wait(5),
            Move("tool:Panel doble", 0, Center, 10),
            Click(left, NONE),
            Wait(10),
            Move("tree:nada", 0, Center, 10),
        ],
        _ => {
            eprintln!("record: unknown story {story} (dual, readonly, autocomplete, dba, transfer)");
            vec![]
        }
    }
}
