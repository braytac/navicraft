//! `--demo <escena>`: drives the app to a typical screen (used to take the README pictures
//! together with `--screenshot`). It connects to the first saved connection and opens the
//! database given by `--demo-db` (default `tienda`).

use super::*;

pub(super) struct Demo {
    pub scene: String,
    pub db: String,
    step: u32,
    wait: u32,
    frames: u32,
    pub done: bool,
    /// Where to right-click in the "context" scene (set by the objects grid).
    pub target_pos: Option<Pos2>,
    /// Input events handed to egui before the next frame (see `raw_input_hook`).
    pub pending: Vec<egui::Event>,
}

impl Demo {
    pub fn from_args() -> Option<Self> {
        let args: Vec<String> = std::env::args().collect();
        let scene = args.iter().position(|a| a == "--demo").and_then(|i| args.get(i + 1).cloned())?;
        let db = args
            .iter()
            .position(|a| a == "--demo-db")
            .and_then(|i| args.get(i + 1).cloned())
            .unwrap_or_else(|| "tienda".into());
        Some(Self { scene, db, step: 0, wait: 0, frames: 0, done: false, target_pos: None, pending: Vec::new() })
    }
}

const DEMO_TABLE_DATA: &str = "clientes";
const DEMO_TABLE_DESIGN: &str = "productos";
pub(super) const DEMO_CONTEXT_ROW: &str = "pedidos";
const DEMO_USER: &str = "app_web@%";
const DEMO_ROLE: &str = "rol_ventas";
const DEMO_SQL: &str = "SELECT c.nombre, c.ciudad, COUNT(p.id) AS pedidos, SUM(p.total) AS total\n\
FROM clientes c\nJOIN pedidos p ON p.cliente_id = c.id\nWHERE p.estado <> 'cancelado'\n\
GROUP BY c.id\nORDER BY total DESC;";

impl NavicraftApp {
    pub(super) fn run_demo(&mut self, ctx: &egui::Context) {
        let Some(d) = self.demo.as_mut() else { return };
        if d.done {
            return;
        }
        d.frames += 1;
        if d.frames > 2400 {
            d.done = true;
            return;
        }
        ctx.request_repaint();
        // `--demo-conn <name>`: the connection to use (default: the first one).
        let args: Vec<String> = std::env::args().collect();
        let wanted = args.iter().position(|a| a == "--demo-conn").and_then(|i| args.get(i + 1).cloned());
        let pick = self.connections.iter().find(|c| wanted.as_deref().is_some_and(|w| c.name == w)).or(self.connections.first());
        let Some(cid) = pick.map(|c| c.id.clone()) else {
            d.done = true;
            return;
        };
        let (step, scene, db) = (d.step, d.scene.clone(), d.db.clone());
        match step {
            0 => {
                // `--demo-ro`: the connection opens in "Solo lectura" mode.
                if std::env::args().any(|a| a == "--demo-ro") {
                    self.read_only.insert(cid.clone());
                }
                self.start_connect(ctx, &cid);
                self.demo.as_mut().unwrap().step = 1;
            }
            1 => {
                if !self.active.contains_key(&cid) {
                    return;
                }
                self.expanded_conns.insert(cid.clone());
                self.expanded_dbs.insert((cid.clone(), db.clone()));
                self.expanded_cats.insert((cid.clone(), db.clone(), ObjectKind::Table));
                self.select_database(ctx, &cid, &db, false);
                self.demo.as_mut().unwrap().step = 2;
            }
            2 => {
                let loaded = self.active.get(&cid).is_some_and(|s| s.objects_by_db.contains_key(&db));
                if !loaded {
                    return;
                }
                self.demo_start_scene(ctx, &cid, &db, &scene);
                self.demo.as_mut().unwrap().step = 3;
            }
            3 => {
                if self.demo_scene_ready(ctx, &cid, &scene) {
                    let d = self.demo.as_mut().unwrap();
                    d.step = 4;
                    d.wait = 0;
                }
            }
            _ => {
                // Let the last state settle for a few frames.
                let d = self.demo.as_mut().unwrap();
                d.wait += 1;
                if d.wait > 20 {
                    d.done = true;
                }
            }
        }
    }

    fn demo_start_scene(&mut self, ctx: &egui::Context, cid: &str, db: &str, scene: &str) {
        match scene {
            "data" => self.open_table_data_tab(ctx, cid, db, DEMO_TABLE_DATA),
            "design" => self.open_table_design_tab(ctx, cid, db, DEMO_TABLE_DESIGN),
            "query" => {
                self.open_new_query_tab(Some(DEMO_SQL.to_string()));
                let id = self.tabs[self.active_tab_idx].key_id();
                self.run_query_tab(ctx, id);
            }
            "query-write" => {
                self.open_new_query_tab(Some(format!("UPDATE {DEMO_TABLE_DATA} SET ciudad = 'x' WHERE id = 1;")));
                let id = self.tabs[self.active_tab_idx].key_id();
                self.run_query_tab(ctx, id);
            }
            "shortcuts" => self.show_shortcuts = true,
            "dual" => {
                self.toggle_dual_pane();
                self.select_database(ctx, cid, db, false);
                self.selected_object = Some(DEMO_TABLE_DESIGN.to_string());
            }
            "users" | "user-edit" | "role-edit" => {
                self.active_kind = ObjectKind::User;
                self.show_roles = scene == "role-edit";
                self.selected_object = None;
            }
            "transfer" => {
                let mut dlg = TransferDialog::new(cid, db, cid, &format!("{db}_respaldo"), Vec::new(), true);
                dlg.profiles = transfer_profile_names();
                self.transfer_dialog = Some(dlg);
                self.load_transfer_tables(ctx);
            }
            _ => {}
        }
    }

    fn demo_scene_ready(&mut self, ctx: &egui::Context, cid: &str, scene: &str) -> bool {
        let tab = self.tabs.get(self.active_tab_idx);
        match scene {
            "data" => matches!(tab, Some(WorkspaceTab::TableData { loading: false, grid: Some(_), .. })),
            "design" => matches!(tab, Some(WorkspaceTab::TableDesign { loading: false, edit: Some(_), .. })),
            "query" | "query-write" => matches!(tab, Some(WorkspaceTab::SqlQuery { running: false, result: Some(_), .. })),
            "transfer" => self.transfer_dialog.as_ref().is_some_and(|t| !t.loading && !t.tables.is_empty()),
            "context" => {
                let d = self.demo.as_mut().unwrap();
                d.wait += 1;
                let Some(pos) = d.target_pos else { return false };
                match d.wait {
                    0..=5 | 7 | 9 => false,
                    6 => {
                        d.pending.push(egui::Event::PointerMoved(pos));
                        false
                    }
                    8 => {
                        d.pending.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Secondary,
                            pressed: true,
                            modifiers: Modifiers::default(),
                        });
                        false
                    }
                    10 => {
                        d.pending.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Secondary,
                            pressed: false,
                            modifiers: Modifiers::default(),
                        });
                        false
                    }
                    11..=16 => false,
                    _ => true,
                }
            }
            "users" | "user-edit" | "role-edit" => {
                let loaded = self.accounts.contains_key(cid) && !self.accounts_loading.contains(cid);
                if !loaded {
                    return false;
                }
                let target = if scene == "role-edit" { DEMO_ROLE } else { DEMO_USER };
                if scene == "users" {
                    self.selected_object = Some(target.to_string());
                    return true;
                }
                let editor_ready = |t: Option<&WorkspaceTab>| {
                    matches!(t, Some(WorkspaceTab::Account { ed, .. }) if !ed.loading && ed.orig.is_some())
                };
                if !matches!(tab, Some(WorkspaceTab::Account { .. })) {
                    let acc = self.find_account(cid, target);
                    let start = if scene == "role-edit" { AcctTab::Members } else { AcctTab::ObjectPrivs };
                    self.open_account_editor(ctx, cid, acc, scene == "role-edit", start);
                    return false;
                }
                if editor_ready(self.tabs.get(self.active_tab_idx)) {
                    if let Some(WorkspaceTab::Account { ed, .. }) = self.tabs.get_mut(self.active_tab_idx) {
                        if ed.obj_sel.is_none() && !ed.edit.object_privs.is_empty() {
                            ed.obj_sel = Some(0);
                        }
                    }
                    return true;
                }
                false
            }
            _ => true,
        }
    }
}
