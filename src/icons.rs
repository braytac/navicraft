use crate::models::{ObjectKind, ServerKind};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2};

pub fn draw_connection_toolbar_icon(painter: &Painter, center: Pos2) {
    let gray = Color32::from_rgb(108, 120, 134);
    let dark = Color32::from_rgb(76, 86, 98);
    // Diagonal plug body
    let p1 = Pos2::new(center.x - 8.0, center.y + 8.0);
    let p2 = Pos2::new(center.x - 2.0, center.y + 2.0);
    painter.line_segment([p1, p2], Stroke::new(2.2, dark));

    let plug_rect = Rect::from_center_size(
        Pos2::new(center.x + 1.0, center.y - 1.0),
        Vec2::new(11.0, 9.0),
    );
    painter.rect_filled(plug_rect, 2.5, gray);
    painter.line_segment(
        [
            Pos2::new(center.x + 5.0, center.y - 4.0),
            Pos2::new(center.x + 9.0, center.y - 8.0),
        ],
        Stroke::new(2.0, dark),
    );
    painter.line_segment(
        [
            Pos2::new(center.x + 1.0, center.y - 8.0),
            Pos2::new(center.x + 5.0, center.y - 12.0),
        ],
        Stroke::new(2.0, dark),
    );

    // Green plus badge
    let badge = Pos2::new(center.x + 8.0, center.y + 7.0);
    painter.circle_filled(badge, 5.2, Color32::from_rgb(78, 168, 50));
    painter.line_segment(
        [Pos2::new(badge.x - 2.6, badge.y), Pos2::new(badge.x + 2.6, badge.y)],
        Stroke::new(1.5, Color32::WHITE),
    );
    painter.line_segment(
        [Pos2::new(badge.x, badge.y - 2.6), Pos2::new(badge.x, badge.y + 2.6)],
        Stroke::new(1.5, Color32::WHITE),
    );
}

pub fn draw_new_query_toolbar_icon(painter: &Painter, center: Pos2) {
    // Back orange card
    let r1 = Rect::from_min_size(Pos2::new(center.x - 10.0, center.y - 10.0), Vec2::new(13.0, 12.0));
    painter.rect_filled(r1, 1.5, Color32::from_rgb(245, 245, 245));
    painter.rect_stroke(r1, 1.5, Stroke::new(1.0, Color32::from_rgb(180, 180, 180)));
    painter.rect_filled(
        Rect::from_min_size(r1.min, Vec2::new(13.0, 3.5)),
        1.0,
        Color32::from_rgb(232, 122, 68),
    );

    // Front blue card
    let r2 = Rect::from_min_size(Pos2::new(center.x - 4.0, center.y - 4.0), Vec2::new(14.0, 13.0));
    painter.rect_filled(r2, 1.5, Color32::WHITE);
    painter.rect_stroke(r2, 1.5, Stroke::new(1.0, Color32::from_rgb(150, 175, 200)));
    painter.rect_filled(
        Rect::from_min_size(r2.min, Vec2::new(14.0, 4.0)),
        1.0,
        Color32::from_rgb(66, 152, 224),
    );

    // Green plus badge
    let badge = Pos2::new(center.x + 8.0, center.y + 7.0);
    painter.circle_filled(badge, 5.2, Color32::from_rgb(78, 168, 50));
    painter.line_segment(
        [Pos2::new(badge.x - 2.6, badge.y), Pos2::new(badge.x + 2.6, badge.y)],
        Stroke::new(1.5, Color32::WHITE),
    );
    painter.line_segment(
        [Pos2::new(badge.x, badge.y - 2.6), Pos2::new(badge.x, badge.y + 2.6)],
        Stroke::new(1.5, Color32::WHITE),
    );
}

pub fn draw_object_toolbar_icon(painter: &Painter, kind: ObjectKind, center: Pos2) {
    match kind {
        ObjectKind::Table => {
            let r = Rect::from_center_size(center, Vec2::new(22.0, 20.0));
            painter.rect_filled(r, 2.0, Color32::from_rgb(235, 245, 255));
            painter.rect_stroke(r, 2.0, Stroke::new(1.1, Color32::from_rgb(70, 148, 214)));
            painter.rect_filled(
                Rect::from_min_size(r.min, Vec2::new(22.0, 6.0)),
                1.5,
                Color32::from_rgb(56, 145, 224),
            );
            for y in [center.y + 1.0, center.y + 5.5] {
                painter.line_segment(
                    [Pos2::new(r.left() + 1.0, y), Pos2::new(r.right() - 1.0, y)],
                    Stroke::new(0.9, Color32::from_rgb(160, 198, 232)),
                );
            }
            for x in [center.x - 3.5, center.x + 3.5] {
                painter.line_segment(
                    [Pos2::new(x, r.top() + 6.0), Pos2::new(x, r.bottom() - 1.0)],
                    Stroke::new(0.9, Color32::from_rgb(160, 198, 232)),
                );
            }
        }
        ObjectKind::View => {
            let r = Rect::from_center_size(center, Vec2::new(22.0, 20.0));
            painter.rect_filled(r, 2.0, Color32::from_rgb(236, 246, 255));
            painter.rect_stroke(r, 2.0, Stroke::new(1.1, Color32::from_rgb(86, 165, 230)));
            painter.rect_filled(
                Rect::from_min_size(r.min, Vec2::new(22.0, 5.5)),
                1.5,
                Color32::from_rgb(106, 178, 238),
            );
            // Eyeglasses motif
            let c1 = Pos2::new(center.x - 5.0, center.y + 3.0);
            let c2 = Pos2::new(center.x + 5.0, center.y + 3.0);
            painter.circle_filled(c1, 4.0, Color32::from_rgb(66, 150, 224));
            painter.circle_filled(c2, 4.0, Color32::from_rgb(66, 150, 224));
            painter.line_segment(
                [Pos2::new(c1.x + 3.5, c1.y), Pos2::new(c2.x - 3.5, c2.y)],
                Stroke::new(1.5, Color32::from_rgb(50, 118, 184)),
            );
        }
        ObjectKind::Function => {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                "f(x)",
                FontId::proportional(15.5),
                Color32::from_rgb(44, 134, 214),
            );
        }
        ObjectKind::Event => {
            painter.circle_filled(center, 10.5, Color32::from_rgb(88, 176, 56));
            painter.circle_filled(center, 7.8, Color32::WHITE);
            painter.line_segment(
                [center, Pos2::new(center.x, center.y - 5.0)],
                Stroke::new(1.8, Color32::from_rgb(64, 72, 82)),
            );
            painter.line_segment(
                [center, Pos2::new(center.x + 4.0, center.y + 2.0)],
                Stroke::new(1.8, Color32::from_rgb(64, 72, 82)),
            );
        }
        ObjectKind::Trigger => draw_bolt(painter, center, 1.7),
        ObjectKind::User => {
            let head = Pos2::new(center.x, center.y - 4.5);
            painter.circle_filled(head, 4.8, Color32::from_rgb(220, 148, 62));
            let body = Rect::from_center_size(
                Pos2::new(center.x, center.y + 5.8),
                Vec2::new(15.0, 9.5),
            );
            painter.rect_filled(body, 4.5, Color32::from_rgb(198, 112, 48));
        }
        ObjectKind::Query => {
            let r1 = Rect::from_min_size(Pos2::new(center.x - 10.0, center.y - 9.0), Vec2::new(13.0, 12.0));
            painter.rect_filled(r1, 1.5, Color32::WHITE);
            painter.rect_stroke(r1, 1.5, Stroke::new(1.0, Color32::from_rgb(188, 188, 188)));
            painter.rect_filled(
                Rect::from_min_size(r1.min, Vec2::new(13.0, 3.5)),
                1.0,
                Color32::from_rgb(232, 120, 68),
            );
            let r2 = Rect::from_min_size(Pos2::new(center.x - 3.0, center.y - 3.0), Vec2::new(13.0, 12.0));
            painter.rect_filled(r2, 1.5, Color32::WHITE);
            painter.rect_stroke(r2, 1.5, Stroke::new(1.0, Color32::from_rgb(148, 174, 198)));
            painter.rect_filled(
                Rect::from_min_size(r2.min, Vec2::new(13.0, 3.5)),
                1.0,
                Color32::from_rgb(68, 152, 224),
            );
        }
        ObjectKind::Backup => {
            let r = Rect::from_center_size(center, Vec2::new(18.0, 20.0));
            painter.rect_filled(r, 4.0, Color32::from_rgb(92, 102, 112));
            painter.circle_stroke(
                Pos2::new(center.x, center.y + 1.0),
                4.5,
                Stroke::new(2.0, Color32::WHITE),
            );
        }
        ObjectKind::Automation => {
            let body = Rect::from_center_size(Pos2::new(center.x, center.y + 1.5), Vec2::new(16.0, 12.0));
            painter.rect_filled(body, 3.5, Color32::from_rgb(44, 168, 176));
            painter.circle_filled(Pos2::new(center.x - 3.5, center.y + 1.0), 1.8, Color32::WHITE);
            painter.circle_filled(Pos2::new(center.x + 3.5, center.y + 1.0), 1.8, Color32::WHITE);
            painter.line_segment(
                [Pos2::new(center.x, center.y - 4.5), Pos2::new(center.x, center.y - 9.0)],
                Stroke::new(1.8, Color32::from_rgb(44, 168, 176)),
            );
            painter.circle_filled(Pos2::new(center.x, center.y - 9.5), 2.0, Color32::from_rgb(44, 168, 176));
        }
        ObjectKind::Model => {
            let orange = Color32::from_rgb(232, 134, 24);
            let n1 = Rect::from_center_size(Pos2::new(center.x - 6.0, center.y - 5.5), Vec2::new(8.0, 6.0));
            let n2 = Rect::from_center_size(Pos2::new(center.x + 6.0, center.y - 5.5), Vec2::new(8.0, 6.0));
            let n3 = Rect::from_center_size(Pos2::new(center.x + 6.0, center.y + 6.0), Vec2::new(8.0, 6.0));
            painter.line_segment([n1.center(), n2.center()], Stroke::new(1.5, orange));
            painter.line_segment([n2.center(), n3.center()], Stroke::new(1.5, orange));
            painter.rect_filled(n1, 1.5, orange);
            painter.rect_filled(n2, 1.5, orange);
            painter.rect_filled(n3, 1.5, orange);
        }
        ObjectKind::Charts => {
            let purple = Color32::from_rgb(164, 58, 186);
            let magenta = Color32::from_rgb(206, 68, 164);
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(center.x - 9.5, center.y - 4.0), Vec2::new(4.2, 12.0)),
                1.5,
                purple,
            );
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(center.x - 3.5, center.y - 9.0), Vec2::new(4.2, 17.0)),
                1.5,
                magenta,
            );
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(center.x + 2.5, center.y - 1.0), Vec2::new(4.2, 10.0)),
                1.5,
                purple,
            );
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(center.x + 8.5, center.y - 6.0), Vec2::new(4.2, 14.0)),
                1.5,
                magenta,
            );
        }
    }
}

pub fn draw_tree_connection_icon(painter: &Painter, center: Pos2, connected: bool) {
    let color = if connected {
        Color32::from_rgb(196, 140, 72)
    } else {
        Color32::from_rgb(78, 84, 92)
    };
    let r = Rect::from_center_size(center, Vec2::new(15.0, 15.0));
    painter.rect_filled(r, 2.0, color);
    let w = Stroke::new(1.6, Color32::WHITE);
    // Stylised "S" wave glyph (generic connection mark)
    let pts = [
        Pos2::new(r.left() + 3.0, r.bottom() - 3.0),
        Pos2::new(r.left() + 6.0, r.center().y + 1.0),
        Pos2::new(r.center().x + 1.0, r.center().y - 1.0),
        Pos2::new(r.right() - 3.0, r.top() + 3.0),
    ];
    painter.add(egui::Shape::line(pts.to_vec(), w));
    painter.line_segment(
        [Pos2::new(r.center().x + 1.0, r.center().y - 1.0), Pos2::new(r.right() - 3.0, r.bottom() - 3.0)],
        w,
    );
    if connected {
        painter.circle_filled(
            Pos2::new(r.right(), r.bottom()),
            2.8,
            Color32::from_rgb(70, 190, 90),
        );
    }
}

pub fn draw_tree_database_icon(painter: &Painter, center: Pos2, active: bool) {
    let body = if active {
        Color32::from_rgb(72, 148, 218)
    } else {
        Color32::from_rgb(138, 146, 154)
    };
    let top = if active {
        Color32::from_rgb(122, 184, 240)
    } else {
        Color32::from_rgb(176, 184, 192)
    };
    let r = Rect::from_center_size(center, Vec2::new(11.0, 12.0));
    painter.rect_filled(r, 2.5, body);
    painter.rect_filled(
        Rect::from_min_size(r.min, Vec2::new(11.0, 3.5)),
        2.0,
        top,
    );
    painter.line_segment(
        [Pos2::new(r.left() + 1.0, center.y + 0.5), Pos2::new(r.right() - 1.0, center.y + 0.5)],
        Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 255, 255, 130)),
    );
}

pub fn draw_mini_table_icon(painter: &Painter, center: Pos2) {
    let r = Rect::from_center_size(center, Vec2::new(12.0, 11.0));
    painter.rect_filled(r, 1.5, Color32::from_rgb(230, 244, 255));
    painter.rect_stroke(r, 1.5, Stroke::new(1.0, Color32::from_rgb(66, 148, 218)));
    painter.rect_filled(
        Rect::from_min_size(r.min, Vec2::new(12.0, 3.5)),
        1.0,
        Color32::from_rgb(62, 148, 222),
    );
}

/// `tint` replaces the grey outline (green / red after a connection test).
pub fn draw_diagram_client_icon_tinted(painter: &Painter, center: Pos2, tint: Option<Color32>) {
    let stroke = Stroke::new(1.8, tint.unwrap_or(Color32::from_rgb(156, 156, 156)));
    if let Some(c) = tint {
        painter.circle_filled(center, 13.0, c.gamma_multiply(0.14));
    }
    painter.circle_stroke(center, 13.0, stroke);
    painter.circle_stroke(Pos2::new(center.x - 3.5, center.y - 4.0), 3.0, stroke);
    painter.circle_stroke(Pos2::new(center.x + 4.5, center.y - 3.0), 2.5, stroke);
}

pub fn draw_diagram_db_icon_tinted(painter: &Painter, center: Pos2, tint: Option<Color32>) {
    let stroke = Stroke::new(1.6, tint.unwrap_or(Color32::from_rgb(156, 156, 156)));
    let r = Rect::from_center_size(center, Vec2::new(22.0, 26.0));
    if let Some(c) = tint {
        painter.rect_filled(r, 4.0, c.gamma_multiply(0.14));
    }
    painter.rect_stroke(r, 4.0, stroke);
    painter.line_segment(
        [Pos2::new(r.left(), center.y - 5.0), Pos2::new(r.right(), center.y - 5.0)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(r.left(), center.y + 3.0), Pos2::new(r.right(), center.y + 3.0)],
        stroke,
    );
}

pub fn draw_diagram_ssh_server_icon_tinted(painter: &Painter, center: Pos2, tint: Option<Color32>) {
    let stroke = Stroke::new(1.6, tint.unwrap_or(Color32::from_rgb(100, 100, 100)));
    let r = Rect::from_center_size(center, Vec2::new(18.0, 28.0));
    if let Some(c) = tint {
        painter.rect_filled(r, 1.5, c.gamma_multiply(0.14));
    }
    painter.rect_stroke(r, 1.5, stroke);
    painter.line_segment(
        [Pos2::new(r.left() + 3.0, r.top() + 5.0), Pos2::new(r.right() - 3.0, r.top() + 5.0)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(r.left() + 3.0, r.top() + 10.0), Pos2::new(r.right() - 3.0, r.top() + 10.0)],
        stroke,
    );
    painter.circle_stroke(Pos2::new(center.x, r.bottom() - 7.0), 2.3, stroke);
}

pub fn draw_lock_icon(painter: &Painter, center: Pos2) {
    let stroke = Stroke::new(1.2, Color32::from_rgb(120, 120, 120));
    let body = Rect::from_center_size(Pos2::new(center.x, center.y + 2.0), Vec2::new(9.0, 7.0));
    painter.rect_stroke(body, 1.0, stroke);
    painter.circle_stroke(Pos2::new(center.x, center.y - 3.0), 2.5, stroke);
}

// ---------------------------------------------------------------------------
// Server emblems (own drawings: a leaping dolphin for MySQL, a seal for MariaDB,
// an elephant for PostgreSQL, a disk drum for SQL Server)
// rasterised once into small white masks and painted on a coloured tile.
// ---------------------------------------------------------------------------

fn in_ellipse(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32, ang: f32) -> bool {
    let (s, c) = (-ang).sin_cos();
    let (dx, dy) = (x - cx, y - cy);
    let u = dx * c - dy * s;
    let v = dx * s + dy * c;
    (u / rx).powi(2) + (v / ry).powi(2) <= 1.0
}

fn in_tri(x: f32, y: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let sgn = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let d1 = sgn((x, y), a, b);
    let d2 = sgn((x, y), b, c);
    let d3 = sgn((x, y), c, a);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

fn dolphin_samples() -> Vec<(f32, f32, f32)> {
    let (p0, p1, p2) = ((0.14_f32, 0.74_f32), (0.42_f32, 0.02_f32), (0.88_f32, 0.66_f32));
    (0..=40)
        .map(|i| {
            let t = i as f32 / 40.0;
            let u = 1.0 - t;
            let x = u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0;
            let y = u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1;
            let r = 0.035 + 0.075 * (std::f32::consts::PI * t.powf(0.85)).sin().max(0.0).powf(0.8);
            (x, y, r)
        })
        .collect()
}

fn dolphin_cover(x: f32, y: f32, samples: &[(f32, f32, f32)]) -> bool {
    if samples
        .iter()
        .any(|(cx, cy, r)| (x - cx).powi(2) + (y - cy).powi(2) <= r * r)
    {
        return true;
    }
    in_tri(x, y, (0.36, 0.30), (0.52, 0.27), (0.30, 0.12))
        || in_tri(x, y, (0.64, 0.42), (0.75, 0.44), (0.60, 0.60))
        || in_tri(x, y, (0.16, 0.72), (0.00, 0.68), (0.08, 0.84))
        || in_tri(x, y, (0.16, 0.72), (0.10, 0.96), (0.24, 0.84))
}

fn seal_cover(x: f32, y: f32) -> bool {
    let body = in_ellipse(x, y, 0.46, 0.66, 0.34, 0.17, -0.25);
    let neck = in_ellipse(x, y, 0.66, 0.44, 0.11, 0.20, 0.35);
    let head = in_ellipse(x, y, 0.72, 0.24, 0.13, 0.10, 0.0);
    let snout = in_ellipse(x, y, 0.86, 0.27, 0.08, 0.05, 0.25);
    let tail = in_tri(x, y, (0.18, 0.70), (0.02, 0.60), (0.05, 0.86));
    let flipper = in_tri(x, y, (0.52, 0.70), (0.70, 0.88), (0.42, 0.82));
    let eye = in_ellipse(x, y, 0.74, 0.21, 0.03, 0.03, 0.0);
    (body || neck || head || snout || tail || flipper) && !eye
}

fn elephant_cover(x: f32, y: f32) -> bool {
    let head = in_ellipse(x, y, 0.50, 0.38, 0.27, 0.24, 0.0);
    let ear_l = in_ellipse(x, y, 0.22, 0.36, 0.15, 0.20, 0.2);
    let ear_r = in_ellipse(x, y, 0.78, 0.36, 0.15, 0.20, -0.2);
    let trunk = in_ellipse(x, y, 0.52, 0.68, 0.075, 0.22, 0.12);
    let curl = in_ellipse(x, y, 0.62, 0.88, 0.09, 0.05, -0.3);
    let tusk = in_tri(x, y, (0.40, 0.56), (0.30, 0.74), (0.43, 0.62));
    let eye_l = in_ellipse(x, y, 0.40, 0.33, 0.035, 0.035, 0.0);
    let eye_r = in_ellipse(x, y, 0.62, 0.33, 0.035, 0.035, 0.0);
    (head || ear_l || ear_r || trunk || curl || tusk) && !eye_l && !eye_r
}

/// SQL Server: a stack of three disks (a generic database drum).
fn drum_cover(x: f32, y: f32) -> bool {
    let (cx, rx, ry) = (0.5, 0.33, 0.11);
    let (top, bottom) = (0.20, 0.80);
    let body = (cx - rx..=cx + rx).contains(&x) && (top..=bottom).contains(&y);
    let shape = body || in_ellipse(x, y, cx, top, rx, ry, 0.0) || in_ellipse(x, y, cx, bottom, rx, ry, 0.0);
    // Seams between the disks: lower halves of ellipse outlines.
    let seam = |cy: f32| {
        let d = ((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2);
        y > cy && (0.62..=1.0).contains(&d)
    };
    // Lid: a ring that shows the top face.
    let lid = {
        let d = ((x - cx) / rx).powi(2) + ((y - top) / ry).powi(2);
        (0.45..=0.72).contains(&d)
    };
    shape && !seam(0.40) && !seam(0.60) && !lid
}

fn rasterize(size: usize, cover: impl Fn(f32, f32) -> bool) -> egui::ColorImage {
    let ss = 4;
    let mut pixels = Vec::with_capacity(size * size);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..ss {
                for sx in 0..ss {
                    let x = (px as f32 + (sx as f32 + 0.5) / ss as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / ss as f32) / size as f32;
                    if cover(x, y) {
                        hits += 1;
                    }
                }
            }
            let a = (hits * 255 / (ss * ss)) as u8;
            pixels.push(Color32::from_rgba_unmultiplied(255, 255, 255, a));
        }
    }
    egui::ColorImage {
        size: [size, size],
        pixels,
    }
}

#[derive(Clone)]
pub struct ServerLogos {
    dolphin: egui::TextureHandle,
    seal: egui::TextureHandle,
    elephant: egui::TextureHandle,
    drum: egui::TextureHandle,
}

impl ServerLogos {
    pub fn new(ctx: &egui::Context) -> Self {
        let samples = dolphin_samples();
        let dolphin = rasterize(48, |x, y| dolphin_cover(x, y, &samples));
        let seal = rasterize(48, seal_cover);
        let elephant = rasterize(48, elephant_cover);
        let drum = rasterize(48, drum_cover);
        Self {
            elephant: ctx.load_texture("logo_elephant", elephant, egui::TextureOptions::LINEAR),
            dolphin: ctx.load_texture("logo_dolphin", dolphin, egui::TextureOptions::LINEAR),
            seal: ctx.load_texture("logo_seal", seal, egui::TextureOptions::LINEAR),
            drum: ctx.load_texture("logo_drum", drum, egui::TextureOptions::LINEAR),
        }
    }
}

/// Connection icon of the tree: emblem of the detected server family.
pub fn draw_server_icon(
    painter: &Painter,
    center: Pos2,
    connected: bool,
    kind: ServerKind,
    logos: Option<&ServerLogos>,
) {
    let (Some(logos), true) = (logos, kind != ServerKind::Unknown) else {
        draw_tree_connection_icon(painter, center, connected);
        return;
    };
    let tile = Rect::from_center_size(center, Vec2::new(16.0, 16.0));
    let bg = match (connected, kind) {
        (false, _) => Color32::from_rgb(92, 98, 106),
        (true, ServerKind::MariaDb) => Color32::from_rgb(194, 128, 84),
        (true, ServerKind::Postgres) => Color32::from_rgb(51, 103, 145),
        (true, ServerKind::SqlServer) => Color32::from_rgb(170, 40, 48),
        (true, _) => Color32::from_rgb(0, 117, 143),
    };
    painter.rect_filled(tile, 3.0, bg);
    let tex = match kind {
        ServerKind::MariaDb => &logos.seal,
        ServerKind::Postgres => &logos.elephant,
        ServerKind::SqlServer => &logos.drum,
        _ => &logos.dolphin,
    };
    painter.image(
        tex.id(),
        tile.shrink(1.0),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Small (≈14 px) icons for the tree categories and their items.
pub fn draw_category_icon(painter: &Painter, kind: ObjectKind, center: Pos2) {
    match kind {
        ObjectKind::Table => draw_mini_table_icon(painter, center),
        ObjectKind::View => {
            draw_mini_table_icon(painter, Pos2::new(center.x, center.y - 1.5));
            let st = Stroke::new(1.3, Color32::from_rgb(40, 90, 170));
            painter.circle_filled(Pos2::new(center.x - 3.0, center.y + 4.0), 2.6, Color32::WHITE);
            painter.circle_filled(Pos2::new(center.x + 3.0, center.y + 4.0), 2.6, Color32::WHITE);
            painter.circle_stroke(Pos2::new(center.x - 3.0, center.y + 4.0), 2.4, st);
            painter.circle_stroke(Pos2::new(center.x + 3.0, center.y + 4.0), 2.4, st);
        }
        ObjectKind::Function => {
            painter.text(
                Pos2::new(center.x - 1.0, center.y),
                Align2::CENTER_CENTER,
                "fx",
                FontId::proportional(12.5),
                Color32::from_rgb(40, 110, 210),
            );
        }
        ObjectKind::Event => {
            painter.circle_filled(center, 6.0, Color32::WHITE);
            painter.circle_stroke(center, 6.0, Stroke::new(1.6, Color32::from_rgb(70, 160, 60)));
            let st = Stroke::new(1.2, Color32::from_rgb(60, 60, 60));
            painter.line_segment([center, Pos2::new(center.x, center.y - 4.0)], st);
            painter.line_segment([center, Pos2::new(center.x + 3.0, center.y + 1.5)], st);
        }
        ObjectKind::Trigger => draw_bolt(painter, center, 1.0),
        ObjectKind::Query => {
            let back = Rect::from_center_size(Pos2::new(center.x + 2.0, center.y - 2.0), Vec2::new(10.0, 9.0));
            painter.rect_filled(back, 1.5, Color32::from_rgb(240, 110, 80));
            let front = Rect::from_center_size(Pos2::new(center.x - 1.5, center.y + 1.5), Vec2::new(11.0, 10.0));
            painter.rect_filled(front, 1.5, Color32::from_rgb(230, 244, 255));
            painter.rect_stroke(front, 1.5, Stroke::new(1.0, Color32::from_rgb(66, 148, 218)));
            painter.rect_filled(
                Rect::from_min_size(front.min, Vec2::new(11.0, 3.0)),
                1.0,
                Color32::from_rgb(62, 148, 222),
            );
        }
        ObjectKind::Backup => {
            painter.rect_filled(Rect::from_center_size(center, Vec2::new(12.0, 14.0)), 2.5, Color32::from_rgb(92, 102, 112));
            painter.circle_stroke(Pos2::new(center.x, center.y + 0.5), 3.2, Stroke::new(1.5, Color32::WHITE));
        }
        _ => draw_mini_table_icon(painter, center),
    }
}

/// Trigger icon: an amber lightning bolt, `scale` 1.0 for tree rows.
fn draw_bolt(painter: &Painter, center: Pos2, scale: f32) {
    let p = |x: f32, y: f32| Pos2::new(center.x + x * scale, center.y + y * scale);
    let fill = Color32::from_rgb(240, 172, 32);
    let edge = Stroke::new(0.9, Color32::from_rgb(176, 112, 10));
    // Two convex halves of the zig-zag bolt.
    let upper = vec![p(1.5, -6.5), p(-4.0, 1.0), p(0.0, 1.0), p(1.0, -1.0)];
    let lower = vec![p(0.0, 1.0), p(-1.5, 6.5), p(4.0, -1.0), p(1.0, -1.0)];
    painter.add(egui::Shape::convex_polygon(upper, fill, Stroke::NONE));
    painter.add(egui::Shape::convex_polygon(lower, fill, Stroke::NONE));
    painter.add(egui::Shape::closed_line(
        vec![p(1.5, -6.5), p(-4.0, 1.0), p(0.0, 1.0), p(-1.5, 6.5), p(4.0, -1.0), p(1.0, -1.0)],
        edge,
    ));
}

/// Procedure item icon: like a function, in purple, with a "P".
pub fn draw_procedure_icon(painter: &Painter, center: Pos2) {
    painter.text(
        center,
        Align2::CENTER_CENTER,
        "P",
        FontId::proportional(12.5),
        Color32::from_rgb(140, 70, 190),
    );
}

/// Small person icon (users list, editor tabs).
pub fn draw_user_icon(painter: &Painter, center: Pos2) {
    painter.circle_filled(Pos2::new(center.x, center.y - 3.2), 3.4, Color32::from_rgb(240, 180, 110));
    painter.circle_filled(Pos2::new(center.x, center.y - 4.6), 3.4, Color32::from_rgb(150, 90, 50));
    painter.circle_filled(Pos2::new(center.x, center.y - 2.8), 2.9, Color32::from_rgb(246, 196, 140));
    let body = Rect::from_center_size(Pos2::new(center.x, center.y + 4.2), Vec2::new(11.0, 6.0));
    painter.rect_filled(body, 3.0, Color32::from_rgb(232, 168, 40));
}

/// Two people: role icon.
pub fn draw_role_icon(painter: &Painter, center: Pos2) {
    let back = Pos2::new(center.x + 3.5, center.y - 1.0);
    painter.circle_filled(Pos2::new(back.x, back.y - 3.0), 2.8, Color32::from_rgb(110, 70, 40));
    painter.circle_filled(Pos2::new(back.x, back.y - 2.2), 2.4, Color32::from_rgb(246, 196, 140));
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(back.x, back.y + 4.0), Vec2::new(9.0, 5.0)),
        2.5,
        Color32::from_rgb(52, 140, 220),
    );
    let front = Pos2::new(center.x - 3.0, center.y + 0.5);
    painter.circle_filled(Pos2::new(front.x, front.y - 3.2), 2.9, Color32::from_rgb(150, 90, 50));
    painter.circle_filled(Pos2::new(front.x, front.y - 2.3), 2.5, Color32::from_rgb(246, 196, 140));
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(front.x, front.y + 4.0), Vec2::new(9.5, 5.0)),
        2.5,
        Color32::from_rgb(232, 168, 40),
    );
}

/// "Panel doble": a window split in two lists, the left one active (blue).
pub fn draw_dual_pane_toolbar_icon(painter: &Painter, center: Pos2) {
    let frame = Rect::from_center_size(center, Vec2::new(24.0, 19.0));
    let border = Color32::from_rgb(96, 110, 126);
    let blue = Color32::from_rgb(64, 132, 214);
    painter.rect_filled(frame, 2.0, Color32::from_rgb(250, 251, 253));
    // Title bar
    let bar = Rect::from_min_size(frame.min, Vec2::new(frame.width(), 4.0));
    painter.rect_filled(bar, 2.0, border);
    let left = Rect::from_min_max(Pos2::new(frame.left() + 2.0, bar.bottom() + 2.0), Pos2::new(center.x - 1.5, frame.bottom() - 2.0));
    let right = Rect::from_min_max(Pos2::new(center.x + 1.5, bar.bottom() + 2.0), Pos2::new(frame.right() - 2.0, frame.bottom() - 2.0));
    painter.rect_stroke(left, 1.0, Stroke::new(1.2_f32, blue));
    painter.rect_stroke(right, 1.0, Stroke::new(1.0_f32, Color32::from_rgb(150, 160, 172)));
    for (r, c) in [(left, blue), (right, Color32::from_rgb(150, 160, 172))] {
        for i in 0..3 {
            let y = r.top() + 3.0 + i as f32 * 3.0;
            painter.line_segment([Pos2::new(r.left() + 2.0, y), Pos2::new(r.right() - 2.0, y)], Stroke::new(1.0_f32, c));
        }
    }
    painter.rect_stroke(frame, 2.0, Stroke::new(1.0_f32, border));
}

/// Light / dark theme button: a moon on the light theme (click for dark) and
/// a sun on the dark one (click for light).
/// `bg` is the colour behind the button (the crescent is cut out with it).
pub fn draw_theme_toggle_icon(painter: &Painter, center: Pos2, dark: bool, hovered: bool, bg: Color32) {
    let hover_bg = if dark { Color32::from_rgb(60, 66, 76) } else { Color32::from_rgb(226, 232, 240) };
    if hovered {
        painter.circle_filled(center, 15.0, hover_bg);
    }
    if dark {
        let sun = Color32::from_rgb(244, 190, 60);
        painter.circle_filled(center, 5.5, sun);
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::FRAC_PI_4;
            let d = Vec2::new(a.cos(), a.sin());
            painter.line_segment([center + d * 8.0, center + d * 11.0], Stroke::new(1.8, sun));
        }
    } else {
        // Crescent: a full disc with the background disc taken out of it.
        let moon = Color32::from_rgb(92, 104, 128);
        let bg = if hovered { hover_bg } else { bg };
        painter.circle_filled(center, 9.0, moon);
        painter.circle_filled(Pos2::new(center.x + 4.5, center.y - 3.5), 7.5, bg);
    }
}
