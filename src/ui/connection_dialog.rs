use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::db;
use crate::icons;
use crate::models::{ConnectionConfig, DbEngine, ProxyKind, ServerKind, SshAuthMethod, SshClient, SslMode};
use crate::ssh::{self, KnownHostStatus, SshHostEntry};
use crate::ui::theme;
use egui::{Align, Color32, ComboBox, Frame, Layout, Margin, RichText, Rounding, Stroke, Vec2};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogTab {
    General,
    Avanzado,
    BasesDeDatos,
    Ssl,
    Ssh,
    Http,
}

impl ConnectionDialog {
    /// The connection test has answered (used by the recorder).
    pub(crate) fn test_finished(&self) -> bool {
        self.test_status.is_some()
    }
}

/// Remembers where a widget was drawn (only while recording the animated pictures).
fn rec(resp: egui::Response, key: &'static str) -> egui::Response {
    crate::ui::app::recorder::mark(|| key.to_string(), resp.rect);
    resp
}

impl DialogTab {
    const ALL: [Self; 6] = [
        Self::General,
        Self::Avanzado,
        Self::BasesDeDatos,
        Self::Ssl,
        Self::Ssh,
        Self::Http,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => tr("General"),
            Self::Avanzado => tr("Avanzado"),
            Self::BasesDeDatos => tr("Bases de Datos"),
            Self::Ssl => "SSL",
            Self::Ssh => "SSH",
            Self::Http => "HTTP",
        }
    }
}

pub enum DialogOutcome {
    None,
    Cancel,
    Save(ConnectionConfig),
}

pub struct ConnectionDialog {
    pub is_edit: bool,
    pub draft: ConnectionConfig,
    pub port_text: String,
    pub ssh_port_text: String,
    pub timeout_text: String,
    keepalive_text: String,
    read_timeout_text: String,
    write_timeout_text: String,
    sessions_text: String,
    pub active_tab: DialogTab,
    ssh_config_hosts: Vec<SshHostEntry>,
    ssh_keys: Vec<PathBuf>,
    known_host_checked_for: String,
    known_host_status: KnownHostStatus,
    show_key_picker: bool,
    /// Alert: the connection used the system's ssh client and there is none
    /// (it was switched to the built-in client).
    show_ssh_missing: bool,
    /// The system has an `ssh` client (looked up when the dialog opens).
    system_ssh: bool,
    /// "Automático": the address (host, port, SSH) the remembered server was
    /// detected at; changing it forgets the server so it is detected again.
    detected_at: Option<String>,
    key_picker_dir: PathBuf,
    test_rx: Option<Receiver<Result<db::TestOk, db::TestFailure>>>,
    test_in_progress: bool,
    test_status: Option<Result<String, String>>,
    /// Outcome of the last connection test, drawn on the diagrams.
    test_outcome: Option<TestOutcome>,
    /// File chosen in the system dialog: (0 = SSH key, 1 = SSL CA, path).
    file_rx: Option<Receiver<(u8, Option<PathBuf>)>>,
}

impl ConnectionDialog {
    pub fn new(mut initial: ConnectionConfig, is_edit: bool) -> Self {
        let system_ssh = ssh::system_ssh_path().is_some();
        // Without ssh on this system only the built-in client can work: a
        // connection set to OpenSSH moves to it (and says so if it uses the tunnel).
        let mut show_ssh_missing = false;
        if !system_ssh && initial.ssh.client == SshClient::OpenSsh {
            initial.ssh.client = SshClient::Builtin;
            show_ssh_missing = initial.ssh.enabled;
        }
        let ssh_config_hosts = ssh::parse_ssh_config();
        let ssh_keys = ssh::list_ssh_private_keys();
        // Port 0 ("Automático" without a port): the field stays empty.
        let port_text = if initial.port == 0 { String::new() } else { initial.port.to_string() };
        let ssh_port_text = initial.ssh.port.to_string();
        let timeout_text = initial.timeout_secs.to_string();
        let keepalive_text = initial.keepalive_secs.to_string();
        let read_timeout_text = initial.read_timeout_secs.to_string();
        let write_timeout_text = initial.write_timeout_secs.to_string();
        let sessions_text = initial.max_sessions.to_string();
        let key_picker_dir = ssh::ssh_dir();
        let mut dlg = Self {
            is_edit,
            draft: initial,
            port_text,
            ssh_port_text,
            timeout_text,
            keepalive_text,
            read_timeout_text,
            write_timeout_text,
            sessions_text,
            active_tab: DialogTab::General,
            ssh_config_hosts,
            ssh_keys,
            known_host_checked_for: String::new(),
            known_host_status: KnownHostStatus::NotTrusted,
            show_key_picker: false,
            show_ssh_missing,
            system_ssh,
            detected_at: None,
            key_picker_dir,
            test_rx: None,
            test_in_progress: false,
            test_status: None,
            test_outcome: None,
            file_rx: None,
        };
        if dlg.draft.engine != DbEngine::Auto && dlg.draft.is_postgres() {
            dlg.draft.engine = DbEngine::Postgres;
        }
        if dlg.draft.engine == DbEngine::Auto && dlg.draft.server_kind != ServerKind::Unknown {
            dlg.detected_at = Some(dlg.target_key());
        }
        dlg.refresh_known_host();
        dlg
    }

    fn refresh_known_host(&mut self) {
        // The port typed in the field counts, even before it is synced to the draft.
        if let Ok(p) = self.ssh_port_text.trim().parse::<u16>() {
            self.draft.ssh.port = p;
        }
        let key = format!("{}:{}", self.draft.ssh.host.trim(), self.draft.ssh.port);
        if self.draft.ssh.host.trim().is_empty() {
            self.known_host_checked_for.clear();
            self.known_host_status = KnownHostStatus::NotTrusted;
            return;
        }
        if self.known_host_checked_for != key {
            self.known_host_checked_for = key;
            self.known_host_status =
                ssh::check_known_host(&self.draft.ssh.host, self.draft.ssh.port);
        }
    }

    fn apply_ssh_host_entry(&mut self, entry: &SshHostEntry) {
        self.draft.ssh.host = entry.alias.clone();
        self.draft.ssh.port = entry.port;
        self.ssh_port_text = entry.port.to_string();
        if !entry.user.is_empty() {
            self.draft.ssh.username = entry.user.clone();
        }
        if !entry.identity_file.is_empty() {
            self.draft.ssh.private_key_path = entry.identity_file.clone();
            self.draft.ssh.auth_method = SshAuthMethod::PublicKey;
        }
        self.draft.ssh.use_compression = entry.compression;
        self.known_host_checked_for.clear();
        self.refresh_known_host();
    }

    /// Address the server is reached at (for "Automático").
    fn target_key(&self) -> String {
        format!(
            "{}|{}|{}|{}:{}",
            self.draft.host.trim(),
            self.port_text.trim(),
            self.draft.ssh.enabled,
            self.draft.ssh.host.trim(),
            self.ssh_port_text.trim()
        )
    }

    /// Engine the form is about: the chosen one, or in "Automático" the one
    /// detected (Auto while still unknown).
    fn form_engine(&self) -> DbEngine {
        if self.draft.engine != DbEngine::Auto {
            return self.draft.engine;
        }
        match self.draft.server_kind {
            ServerKind::Postgres => DbEngine::Postgres,
            ServerKind::SqlServer => DbEngine::SqlServer,
            ServerKind::MySql | ServerKind::MariaDb => DbEngine::MySql,
            ServerKind::Unknown => DbEngine::Auto,
        }
    }

    fn sync_numeric_fields(&mut self) {
        if let Ok(p) = self.port_text.trim().parse::<u16>() {
            self.draft.port = p;
        } else if self.draft.engine == DbEngine::Auto && self.port_text.trim().is_empty() {
            self.draft.port = 0;
        }
        // "Automático" pointed somewhere else: the server is detected again.
        if self.draft.engine == DbEngine::Auto && self.detected_at.as_deref() != Some(self.target_key().as_str()) {
            self.draft.server_kind = ServerKind::Unknown;
            self.detected_at = None;
        }
        if let Ok(p) = self.ssh_port_text.trim().parse::<u16>() {
            self.draft.ssh.port = p;
        }
        if let Ok(t) = self.timeout_text.trim().parse::<u32>() {
            self.draft.timeout_secs = t.max(2);
        }
        if let Ok(t) = self.keepalive_text.trim().parse::<u32>() {
            self.draft.keepalive_secs = t.max(5);
        }
        if let Ok(t) = self.read_timeout_text.trim().parse::<u32>() {
            self.draft.read_timeout_secs = t.max(1);
        }
        if let Ok(t) = self.write_timeout_text.trim().parse::<u32>() {
            self.draft.write_timeout_secs = t.max(1);
        }
        if let Ok(t) = self.sessions_text.trim().parse::<u32>() {
            self.draft.max_sessions = t.max(1);
        }
    }

    /// Opens the system file dialog on a helper thread.
    fn browse(&mut self, ctx: &egui::Context, which: u8, start: PathBuf, title: &str) {
        if self.file_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.file_rx = Some(rx);
        let ctx_clone = ctx.clone();
        let title = title.to_string();
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new().set_title(title.as_str());
            if start.is_dir() {
                d = d.set_directory(&start);
            } else if let Some(parent) = start.parent().filter(|p| p.is_dir()) {
                d = d.set_directory(parent);
            }
            if which == 1 {
                d = d
                    .add_filter(tr("Certificados (*.pem, *.crt)"), &["pem", "crt", "cer"])
                    .add_filter(tr("Todos"), &["*"]);
            }
            let _ = tx.send((which, d.pick_file()));
            ctx_clone.request_repaint();
        });
    }

    pub fn show(&mut self, ctx: &egui::Context) -> DialogOutcome {
        if let Some(rx) = &self.file_rx {
            if let Ok((which, picked)) = rx.try_recv() {
                if let Some(p) = picked {
                    let text = p.display().to_string();
                    if which == 0 {
                        self.draft.ssh.private_key_path = text;
                    } else {
                        self.draft.ssl_ca_path = text;
                    }
                }
                self.file_rx = None;
            }
        }
        if let Some(rx) = &self.test_rx {
            if let Ok(res) = rx.try_recv() {
                self.test_outcome = Some(match &res {
                    Ok(_) => TestOutcome::Ok,
                    Err(f) if f.at_ssh => TestOutcome::SshFailed,
                    Err(_) => TestOutcome::DbFailed,
                });
                self.test_status = Some(match res.map_err(|f| f.msg) {
                    Ok(ok) => {
                        // Remember which server family answered (MySQL / MariaDB...).
                        let from_ver = ServerKind::from_version(&ok.msg);
                        let mut msg = ok.msg;
                        if let Some((kind, port)) = ok.detected {
                            self.draft.server_kind = if from_ver != ServerKind::Unknown { from_ver } else { kind };
                            if self.port_text.trim().is_empty() {
                                self.port_text = port.to_string();
                                self.draft.port = port;
                            }
                            self.detected_at = Some(self.target_key());
                            msg = tf!("Detectado: {} · {}", self.draft.server_kind.label(), msg);
                        } else {
                            self.draft.server_kind = from_ver;
                        }
                        if self.draft.engine != DbEngine::Auto {
                            if self.draft.server_kind == ServerKind::Postgres {
                                self.draft.engine = DbEngine::Postgres;
                            }
                            if self.draft.server_kind == ServerKind::SqlServer {
                                self.draft.engine = DbEngine::SqlServer;
                            }
                        }
                        Ok(msg)
                    }
                    Err(err) => {
                        if let Some(detail) = ssh::strip_auth_required_prefix(&err) {
                            self.active_tab = DialogTab::Ssh;
                            Err(tf!("Se requiere Passphrase o contraseña SSH en la pestaña SSH ({}).", detail))
                        } else {
                            Err(err)
                        }
                    }
                });
                self.test_in_progress = false;
                self.test_rx = None;
            } else {
                ctx.request_repaint();
            }
        }

        let mut outcome = DialogOutcome::None;
        let title = if self.is_edit {
            tr("Propiedades de Conexión")
        } else {
            tr("Nueva Conexión")
        };

        let mut open = true;
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(560.0, 480.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                Frame::window(&ctx.style())
                    .fill(theme::BG_WINDOW())
                    .inner_margin(Margin::same(10.0)),
            )
            .show(ctx, |ui| {
                // Top tab bar
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for tab in DialogTab::ALL {
                        let active = self.active_tab == tab;
                        let bg = if active {
                            theme::BG_DIALOG_INNER()
                        } else {
                            theme::rgb(233, 233, 233)
                        };
                        let stroke = if active {
                            Stroke::new(1.0, theme::BORDER_LIGHT())
                        } else {
                            Stroke::new(1.0, theme::rgb(216, 216, 216))
                        };
                        let btn = egui::Button::new(
                            RichText::new(tab.label())
                                .size(12.5)
                                .color(theme::TEXT_PRIMARY()),
                        )
                        .fill(bg)
                        .stroke(stroke)
                        .rounding(Rounding {
                            nw: 3.0,
                            ne: 3.0,
                            sw: 0.0,
                            se: 0.0,
                        })
                        .min_size(Vec2::new(0.0, 26.0));
                        let tab_resp = ui.add(btn);
                        crate::ui::app::recorder::mark(|| format!("dtab:{}", tab.label()), tab_resp.rect);
                        if tab_resp.clicked() {
                            self.active_tab = tab;
                            if tab == DialogTab::Ssh {
                                self.refresh_known_host();
                            }
                        }
                    }
                });

                // Inner content box
                Frame::none()
                    .fill(theme::BG_DIALOG_INNER())
                    .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
                    .inner_margin(Margin::symmetric(18.0, 14.0))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(520.0, 368.0));
                        match self.active_tab {
                            DialogTab::General => self.ui_general_tab(ui),
                            DialogTab::Avanzado => self.ui_advanced_tab(ui),
                            DialogTab::BasesDeDatos => self.ui_databases_tab(ui),
                            DialogTab::Ssl => self.ui_ssl_tab(ui, ctx),
                            DialogTab::Ssh => self.ui_ssh_tab(ui, ctx),
                            DialogTab::Http => self.ui_http_tab(ui),
                        }
                    });

                ui.add_space(6.0);

                if let Some(res) = &self.test_status {
                    let (bg, fg, text) = match res {
                        Ok(msg) => (
                            theme::rgb(232, 246, 236),
                            theme::rgb(24, 112, 48),
                            msg.as_str(),
                        ),
                        Err(err) => (
                            theme::rgb(252, 236, 236),
                            theme::rgb(168, 34, 34),
                            err.as_str(),
                        ),
                    };
                    Frame::none()
                        .fill(bg)
                        .stroke(Stroke::new(1.0, fg.linear_multiply(0.35)))
                        .rounding(Rounding::same(3.0))
                        .inner_margin(Margin::symmetric(8.0, 5.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(text).size(12.0).color(fg));
                        });
                    ui.add_space(4.0);
                }

                // Bottom action buttons
                ui.horizontal(|ui| {
                    let test_label = if self.test_in_progress {
                        tr("Probando conexión...")
                    } else {
                        tr("Prueba de conexión")
                    };
                    if rec(
                        ui.add_enabled(
                            !self.test_in_progress,
                            egui::Button::new(test_label).min_size(Vec2::new(138.0, 26.0)),
                        ),
                        "dlg:test",
                    )
                    .clicked()
                    {
                        self.sync_numeric_fields();
                        self.test_in_progress = true;
                        self.test_status = None;
                        self.test_outcome = None;
                        let cfg = self.draft.clone();
                        let (tx, rx) = mpsc::channel();
                        self.test_rx = Some(rx);
                        let ctx_clone = ctx.clone();
                        std::thread::spawn(move || {
                            let res = db::test_connection(&cfg);
                            let _ = tx.send(res);
                            ctx_clone.request_repaint();
                        });
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(tr("Cancelar")).min_size(Vec2::new(84.0, 26.0)))
                            .clicked()
                        {
                            outcome = DialogOutcome::Cancel;
                        }

                        let accept_btn = egui::Button::new(
                            RichText::new(tr("Aceptar")).color(Color32::WHITE),
                        )
                        .fill(theme::ACCENT_BLUE())
                        .stroke(Stroke::new(1.0, theme::rgb(28, 108, 180)))
                        .min_size(Vec2::new(84.0, 26.0));
                        if rec(ui.add(accept_btn), "dlg:accept").clicked() {
                            self.sync_numeric_fields();
                            if self.draft.name.trim().is_empty() {
                                self.draft.name = self.draft.host.trim().to_string();
                            }
                            outcome = DialogOutcome::Save(self.draft.clone());
                        }
                    });
                });
            });

        if !open {
            outcome = DialogOutcome::Cancel;
        }

        if self.show_key_picker {
            self.ui_key_picker_modal(ctx);
        }
        if self.show_ssh_missing {
            self.ui_ssh_missing_alert(ctx);
        }

        outcome
    }

    fn ui_general_tab(&mut self, ui: &mut egui::Ui) {
        // Diagram: [Cliente] ──── [Base de datos]
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        let cx = rect.center().x;
        let left_x = cx - 72.0;
        let right_x = cx + 72.0;
        let icon_y = rect.top() + 20.0;

        // Without the tunnel the test goes straight to the database.
        let outcome = self.test_outcome.filter(|_| !self.draft.ssh.enabled);
        let (client_c, link, db_c) = match outcome {
            None => (None, Link::Idle, None),
            Some(TestOutcome::Ok) => (Some(OK_GREEN), Link::Ok, Some(OK_GREEN)),
            Some(_) => (Some(OK_GREEN), Link::Broken, Some(FAIL_RED)),
        };
        icons::draw_diagram_client_icon_tinted(&painter, egui::Pos2::new(left_x, icon_y), client_c);
        icons::draw_diagram_db_icon_tinted(&painter, egui::Pos2::new(right_x, icon_y), db_c);
        draw_link(
            &painter,
            egui::Pos2::new(left_x + 24.0, icon_y),
            egui::Pos2::new(right_x - 24.0, icon_y),
            link,
        );
        painter.text(
            egui::Pos2::new(left_x, icon_y + 24.0),
            egui::Align2::CENTER_CENTER,
            tr("Cliente"),
            egui::FontId::proportional(12.5),
            theme::TEXT_PRIMARY(),
        );
        painter.text(
            egui::Pos2::new(right_x, icon_y + 24.0),
            egui::Align2::CENTER_CENTER,
            tr("Base de datos"),
            egui::FontId::proportional(12.5),
            theme::TEXT_PRIMARY(),
        );

        ui.add_space(8.0);

        egui::Grid::new("general_form_grid")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .show(ui, |ui| {
                ui.label(tr("Nombre de Conexión:"));
                rec(
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.name)
                            .desired_width(335.0)
                            .hint_text(theme::hint(tr("Ej. MariaDB Producción"))),
                    ),
                    "field:name",
                );
                ui.end_row();

                ui.label(tr("Tipo de servidor:"));
                // (engine, server family) of each choice; MySQL and MariaDB share the engine.
                let choices: [(&str, DbEngine, ServerKind); 5] = [
                    (tr("Automático (detectar)"), DbEngine::Auto, ServerKind::Unknown),
                    ("MySQL", DbEngine::MySql, ServerKind::MySql),
                    ("MariaDB", DbEngine::MySql, ServerKind::MariaDb),
                    ("PostgreSQL", DbEngine::Postgres, ServerKind::Postgres),
                    ("SQL Server", DbEngine::SqlServer, ServerKind::SqlServer),
                ];
                let current = match self.draft.engine {
                    DbEngine::Auto => 0,
                    DbEngine::MySql if self.draft.server_kind == ServerKind::MariaDb => 2,
                    DbEngine::MySql => 1,
                    DbEngine::Postgres => 3,
                    DbEngine::SqlServer => 4,
                };
                let shown = if current == 0 && self.draft.server_kind != ServerKind::Unknown {
                    tf!("Automático ({})", self.draft.server_kind.label())
                } else {
                    choices[current].0.to_string()
                };
                let mut picked = current;
                ui.horizontal(|ui| {
                    let combo = ComboBox::from_id_salt("engine_combo")
                        .selected_text(shown)
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for (i, (label, _, _)) in choices.iter().enumerate() {
                                let r = ui.selectable_value(&mut picked, i, *label);
                                crate::ui::app::recorder::mark(|| format!("item:{label}"), r.rect);
                            }
                        });
                    rec(combo.response, "field:engine");
                    if self.draft.engine == DbEngine::Auto {
                        ui.label(RichText::new(tr("se detecta al conectar")).small().color(theme::TEXT_MUTED()))
                            .on_hover_text(tr("navicraft pregunta al servidor qué es (sin usar la contraseña) la primera vez que se conecta o al pulsar «Prueba de conexión», y lo recuerda. Sin puerto prueba los estándar: 3306, 5432 y 1433."));
                    }
                });
                if picked != current {
                    let (_, engine, kind) = choices[picked];
                    self.draft.engine = engine;
                    self.draft.server_kind = kind;
                    self.detected_at = None;
                    // The usual port of the new choice, unless the user typed another one.
                    let usual = matches!(self.port_text.trim(), "" | "3306" | "5432" | "1433");
                    if usual {
                        self.port_text = match engine {
                            DbEngine::Postgres => "5432",
                            DbEngine::MySql => "3306",
                            DbEngine::SqlServer => "1433",
                            DbEngine::Auto => "",
                        }
                        .into();
                    }
                    let user = self.draft.username.trim();
                    if matches!(user, "" | "root" | "postgres" | "sa") {
                        self.draft.username = match engine {
                            DbEngine::Postgres => "postgres",
                            DbEngine::MySql => "root",
                            DbEngine::SqlServer => "sa",
                            DbEngine::Auto => "",
                        }
                        .into();
                    }
                }
                ui.end_row();

                ui.label(tr("Host:"));
                let ms = self.form_engine() == DbEngine::SqlServer;
                let host_hint = if ms { "servidor\\INSTANCIA" } else { "localhost" };
                rec(ui.add(egui::TextEdit::singleline(&mut self.draft.host).desired_width(335.0).hint_text(theme::hint(host_hint))), "field:host")
                    .on_hover_text(if ms {
                        tr("SQL Server: nombre o IP; una instancia con nombre se escribe servidor\\INSTANCIA (se busca con SQL Server Browser si el puerto es 1433). Usuario vacío = autenticación de Windows (solo en Windows).")
                    } else {
                        tr("Nombre o IP del servidor.")
                    });
                ui.end_row();

                ui.label(tr("Puerto:"));
                let auto = self.draft.engine == DbEngine::Auto;
                rec(
                    ui.add(
                        egui::TextEdit::singleline(&mut self.port_text)
                            .desired_width(72.0)
                            .hint_text(theme::hint(if auto { tr("estándar") } else { "" })),
                    ),
                    "field:port",
                )
                .on_hover_text(if auto {
                    tr("Vacío: se prueban los puertos estándar (3306, 5432 y 1433) y se guarda el que responda.")
                } else {
                    tr("Puerto del servidor.")
                });
                ui.end_row();

                ui.label(tr("Nombre de usuario:"));
                rec(ui.add(egui::TextEdit::singleline(&mut self.draft.username).desired_width(190.0)), "field:user");
                ui.end_row();

                ui.label(tr("Contraseña:"));
                rec(
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.password)
                            .password(true)
                            .desired_width(190.0),
                    ),
                    "field:pass",
                );
                ui.end_row();

                ui.label("");
                ui.checkbox(&mut self.draft.save_password, tr("Guardar contraseña"));
                ui.end_row();

                let fe = self.form_engine();
                if matches!(fe, DbEngine::Postgres | DbEngine::SqlServer | DbEngine::Auto) {
                    ui.label(tr("Base de datos inicial:"));
                    let hint = match fe {
                        DbEngine::SqlServer => "master".to_string(),
                        DbEngine::Postgres => "postgres".to_string(),
                        _ => tr("(solo PostgreSQL y SQL Server)").to_string(),
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.initial_db)
                            .desired_width(190.0)
                            .hint_text(theme::hint(&hint)),
                    );
                    ui.end_row();
                }
            });
    }

    fn ui_ssh_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Diagram: [Cliente] ──🔒── [Servidor SSH] ────── [Base de datos]
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        let cx = rect.center().x;
        let left_x = cx - 125.0;
        let mid_x = cx;
        let right_x = cx + 130.0;
        let icon_y = rect.top() + 20.0;

        // Colours from the last connection test: where the chain broke.
        let outcome = self.test_outcome.filter(|_| self.draft.ssh.enabled);
        let (client_c, ssh_c, db_c, link1, link2) = match outcome {
            None => (None, None, None, Link::Idle, Link::Idle),
            Some(TestOutcome::Ok) => (
                Some(OK_GREEN),
                Some(OK_GREEN),
                Some(OK_GREEN),
                Link::Ok,
                Link::Ok,
            ),
            // SSH server not reached: nothing beyond it was tried.
            Some(TestOutcome::SshFailed) => (
                Some(OK_GREEN),
                Some(FAIL_RED),
                Some(FAIL_RED),
                Link::Broken,
                Link::Idle,
            ),
            Some(TestOutcome::DbFailed) => (
                Some(OK_GREEN),
                Some(OK_GREEN),
                Some(FAIL_RED),
                Link::Ok,
                Link::Broken,
            ),
        };
        icons::draw_diagram_client_icon_tinted(&painter, egui::Pos2::new(left_x, icon_y), client_c);
        icons::draw_diagram_ssh_server_icon_tinted(&painter, egui::Pos2::new(mid_x, icon_y), ssh_c);
        icons::draw_diagram_db_icon_tinted(&painter, egui::Pos2::new(right_x, icon_y), db_c);

        draw_link(
            &painter,
            egui::Pos2::new(left_x + 24.0, icon_y),
            egui::Pos2::new(mid_x - 20.0, icon_y),
            link1,
        );
        if link1 != Link::Broken {
            icons::draw_lock_icon(&painter, egui::Pos2::new((left_x + mid_x) * 0.5, icon_y - 11.0));
        }
        draw_link(
            &painter,
            egui::Pos2::new(mid_x + 20.0, icon_y),
            egui::Pos2::new(right_x - 24.0, icon_y),
            link2,
        );

        painter.text(
            egui::Pos2::new(left_x, icon_y + 24.0),
            egui::Align2::CENTER_CENTER,
            tr("Cliente"),
            egui::FontId::proportional(12.0),
            theme::TEXT_PRIMARY(),
        );
        painter.text(
            egui::Pos2::new(mid_x, icon_y + 24.0),
            egui::Align2::CENTER_CENTER,
            tr("Servidor SSH"),
            egui::FontId::proportional(12.0),
            theme::TEXT_PRIMARY(),
        );
        painter.text(
            egui::Pos2::new(right_x, icon_y + 24.0),
            egui::Align2::CENTER_CENTER,
            tr("Base de datos"),
            egui::FontId::proportional(12.0),
            theme::TEXT_PRIMARY(),
        );

        rec(ui.checkbox(&mut self.draft.ssh.enabled, tr("Uso del túnel SSH")), "ssh:enable");
        ui.add_space(4.0);

        let enabled = self.draft.ssh.enabled;
        ui.add_enabled_ui(enabled, |ui| {
            egui::Grid::new("ssh_form_grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(tr("Cliente SSH:"));
                    ui.horizontal(|ui| {
                        let client_combo = ComboBox::from_id_salt("ssh_client_kind")
                            .selected_text(self.draft.ssh.client.label())
                            .width(190.0)
                            .show_ui(ui, |ui| {
                                for c in SshClient::ALL {
                                    // The system's ssh is listed but cannot be chosen when it is not installed.
                                    if c == SshClient::OpenSsh && !self.system_ssh {
                                        ui.add_enabled(
                                            false,
                                            egui::SelectableLabel::new(false, tr("OpenSSH del sistema (no instalado)")),
                                        )
                                        .on_disabled_hover_text(tr("No se encontró el cliente ssh en este equipo: instálalo para poder elegirlo."));
                                        continue;
                                    }
                                    let r = ui.selectable_value(&mut self.draft.ssh.client, c, c.label());
                                    crate::ui::app::recorder::mark(|| format!("item:{}", c.label()), r.rect);
                                }
                            });
                        rec(client_combo.response, "ssh:client");
                        let tip = match self.draft.ssh.client {
                            SshClient::Builtin => tr("Cliente SSH dentro de navicraft: igual en Linux, macOS y Windows, sin programas externos; la passphrase nunca se escribe en disco. Usa el agente SSH, la clave elegida o las de ~/.ssh, y puede pasar por el proxy de la pestaña HTTP."),
                            SshClient::OpenSsh => tr("Ejecuta «ssh -L» del sistema: aplica todas las opciones de ~/.ssh/config (ProxyJump, Match...). En Windows requiere el Cliente OpenSSH instalado."),
                        };
                        // Drawn "i" in a circle (the font has no ⓘ glyph).
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), egui::Sense::hover());
                        let col = if resp.hovered() { theme::TEXT_PRIMARY() } else { theme::TEXT_MUTED() };
                        ui.painter().circle_stroke(r.center(), 6.5, egui::Stroke::new(1.2, col));
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "i", egui::FontId::proportional(10.5), col);
                        resp.on_hover_text(tip);
                    });
                    ui.end_row();

                    ui.label(tr("Host:"));
                    ui.horizontal(|ui| {
                        let resp = rec(
                            ui.add(
                                egui::TextEdit::singleline(&mut self.draft.ssh.host)
                                    .desired_width(225.0)
                                    .hint_text(theme::hint(tr("IP o alias de ~/.ssh/config"))),
                            ),
                            "ssh:host",
                        );
                        if resp.changed() {
                            self.known_host_checked_for.clear();
                        }
                        if resp.lost_focus() {
                            if let Some(resolved) = ssh::resolve_ssh_host(&self.draft.ssh.host) {
                                if self.draft.ssh.username.is_empty() && !resolved.user.is_empty() {
                                    self.draft.ssh.username = resolved.user;
                                }
                                if self.draft.ssh.private_key_path.is_empty()
                                    && !resolved.identity_file.is_empty()
                                {
                                    self.draft.ssh.private_key_path = resolved.identity_file;
                                }
                            }
                            self.refresh_known_host();
                        }

                        if !self.ssh_config_hosts.is_empty() {
                            ComboBox::from_id_salt("ssh_config_host_picker")
                                .selected_text(tr("~/.ssh/config"))
                                .width(102.0)
                                .show_ui(ui, |ui| {
                                    let entries = self.ssh_config_hosts.clone();
                                    for entry in entries {
                                        if ui.selectable_label(false, &entry.alias).clicked() {
                                            self.apply_ssh_host_entry(&entry);
                                        }
                                    }
                                });
                        }
                    });
                    ui.end_row();

                    ui.label(tr("Puerto:"));
                    let port_resp = rec(ui.add(egui::TextEdit::singleline(&mut self.ssh_port_text).desired_width(68.0)), "ssh:port");
                    if port_resp.lost_focus() {
                        self.refresh_known_host();
                    }
                    ui.end_row();

                    ui.label(tr("Nombre de usuario:"));
                    rec(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.draft.ssh.username)
                                .desired_width(190.0)
                                .hint_text(theme::hint(tr("(opcional si está en ~/.ssh/config)"))),
                        ),
                        "ssh:user",
                    );
                    ui.end_row();

                    ui.label(tr("Método de autentificación:"));
                    let auth_combo = ComboBox::from_id_salt("ssh_auth_method")
                        .selected_text(self.draft.ssh.auth_method.label())
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for method in SshAuthMethod::ALL {
                                let r = ui.selectable_value(
                                    &mut self.draft.ssh.auth_method,
                                    method,
                                    method.label(),
                                );
                                crate::ui::app::recorder::mark(|| format!("item:{}", method.label()), r.rect);
                            }
                        });
                    rec(auth_combo.response, "ssh:auth");
                    ui.end_row();

                    let needs_key = matches!(
                        self.draft.ssh.auth_method,
                        SshAuthMethod::PublicKey | SshAuthMethod::PasswordAndPublicKey
                    );
                    ui.label(tr("Private Key:"));
                    ui.add_enabled_ui(needs_key, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.draft.ssh.private_key_path)
                                    .desired_width(215.0)
                                    .hint_text(theme::hint(tr("~/.ssh/id_ed25519"))),
                            );
                            if ui.button(tr("Examinar...")).on_hover_text(tr("Buscar la clave privada")).clicked() {
                                let start = ssh::ssh_dir();
                                self.browse(ctx, 0, start, tr("Elegir clave privada SSH"));
                            }
                            if ui.button("⏷").on_hover_text(tr("Claves encontradas en ~/.ssh")).clicked() {
                                self.ssh_keys = ssh::list_ssh_private_keys();
                                self.key_picker_dir = ssh::ssh_dir();
                                self.show_key_picker = true;
                            }
                        });
                    });
                    ui.end_row();

                    ui.label(tr("Passphrase:"));
                    rec(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.draft.ssh.passphrase)
                                .password(true)
                                .desired_width(332.0),
                        ),
                        "ssh:pass",
                    );
                    ui.end_row();

                    ui.label("");
                    ui.checkbox(&mut self.draft.ssh.save_passphrase, tr("Save Passphrase"));
                    ui.end_row();
                });

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.draft.ssh.use_compression, tr("Usar Compresión"));
                ui.checkbox(
                    &mut self.draft.ssh.use_linux_ssh_config,
                    tr("Usar ~/.ssh/config"),
                );
                ui.checkbox(
                    &mut self.draft.ssh.verify_known_hosts,
                    tr("Verificar known_hosts"),
                );
            });

            if !self.draft.ssh.host.trim().is_empty() && self.draft.ssh.verify_known_hosts {
                ui.horizontal(|ui| {
                    match &self.known_host_status {
                        KnownHostStatus::Trusted(info) => {
                            ui.label(
                                RichText::new(tf!("Host SSH: {}", info))
                                    .size(11.5)
                                    .color(theme::rgb(28, 128, 56)),
                            );
                        }
                        KnownHostStatus::NotTrusted | KnownHostStatus::MissingKnownHosts => {
                            ui.label(
                                RichText::new(tr("Host no encontrado en ~/.ssh/known_hosts"))
                                    .size(11.5)
                                    .color(theme::rgb(180, 100, 18)),
                            );
                            if rec(ui.small_button(tr("Confiar host")), "ssh:trust").clicked() {
                                if let Ok(p) = self.ssh_port_text.trim().parse::<u16>() {
                                    self.draft.ssh.port = p;
                                }
                                let res = ssh::trust_host_key(
                                    &self.draft.ssh.host,
                                    self.draft.ssh.port,
                                );
                                self.test_status = Some(res);
                                self.known_host_checked_for.clear();
                                self.refresh_known_host();
                            }
                        }
                        KnownHostStatus::Error(e) => {
                            ui.label(
                                RichText::new(e)
                                    .size(11.5)
                                    .color(theme::rgb(168, 34, 34)),
                            );
                        }
                    }
                });
            }
        });
    }

    fn ui_advanced_tab(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let pg = self.form_engine() == DbEngine::Postgres;
        // A check box and, beside it, the value it turns on.
        fn check_value(ui: &mut egui::Ui, on: &mut bool, label: &str, text: &mut String, width: f32) {
            ui.checkbox(on, label);
            ui.add_enabled(*on, egui::TextEdit::singleline(text).desired_width(width));
            ui.end_row();
        }
        egui::Grid::new("advanced_form_grid")
            .num_columns(2)
            .spacing([14.0, 9.0])
            .show(ui, |ui| {
                ui.label(tr("Conjunto de caracteres del lado del cliente:"));
                ui.add_enabled_ui(!pg, |ui| {
                    ComboBox::from_id_salt("charset_combo")
                        .selected_text(&self.draft.charset)
                        .width(160.0)
                        .show_ui(ui, |ui| {
                            for cs in ["utf8mb4", "utf8", "latin1", "ascii"] {
                                if ui.selectable_label(self.draft.charset == cs, cs).clicked() {
                                    self.draft.charset = cs.to_string();
                                }
                            }
                        });
                });
                ui.end_row();

                check_value(ui, &mut self.draft.keepalive_enabled, tr("Mantener el Intervalo (seg):"), &mut self.keepalive_text, 80.0);
                check_value(ui, &mut self.draft.connect_timeout_enabled, tr("Tiempo de espera de conexión (seg):"), &mut self.timeout_text, 80.0);
                check_value(ui, &mut self.draft.read_timeout_enabled, tr("Tiempo de espera de lectura (seg):"), &mut self.read_timeout_text, 80.0);
                check_value(ui, &mut self.draft.write_timeout_enabled, tr("Tiempo de espera de escritura (seg):"), &mut self.write_timeout_text, 80.0);

                ui.add_enabled_ui(!pg, |ui| {
                    ui.checkbox(&mut self.draft.use_compression, tr("Usar Compresión"))
                        .on_disabled_hover_text(tr("Solo para MySQL / MariaDB"));
                });
                ui.end_row();

                ui.checkbox(&mut self.draft.auto_connect, tr("Conexión automática"))
                    .on_hover_text(tr("Abre esta conexión al iniciar navicraft"));
                ui.end_row();

                let socket_ok = !pg && !self.draft.ssh.enabled;
                ui.add_enabled_ui(socket_ok, |ui| {
                    ui.checkbox(&mut self.draft.use_socket, tr("Usar canalizaciones con nombre, Socket:"))
                        .on_disabled_hover_text(tr("Solo para MySQL / MariaDB sin túnel SSH"));
                });
                ui.add_enabled(
                    socket_ok && self.draft.use_socket,
                    egui::TextEdit::singleline(&mut self.draft.socket_path)
                        .desired_width(220.0)
                        .hint_text(theme::hint("/run/mysqld/mysqld.sock")),
                );
                ui.end_row();

                ui.add_enabled_ui(!pg, |ui| {
                    ui.checkbox(&mut self.draft.limit_sessions, tr("Limitar las sesiones de conexión:"))
                        .on_disabled_hover_text(tr("Solo para MySQL / MariaDB"));
                });
                ui.add_enabled(
                    !pg && self.draft.limit_sessions,
                    egui::TextEdit::singleline(&mut self.sessions_text).desired_width(80.0),
                );
                ui.end_row();

                ui.label(tr("Hosts SSH confiados:"));
                ui.checkbox(
                    &mut self.draft.ssh.auto_accept_new_host,
                    tr("Aceptar automáticamente nuevos hosts (StrictHostKeyChecking=accept-new)"),
                );
                ui.end_row();
            });
        ui.add_space(6.0);
        ui.label(
            RichText::new(tr("Los cambios se aplican la próxima vez que se abra la conexión."))
                .size(11.5)
                .color(theme::TEXT_MUTED()),
        );
    }

    fn ui_databases_tab(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(tr("Filtrar bases de datos visibles (opcional, separadas por coma):"));
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.draft.filter_databases)
                .desired_width(ui.available_width())
                .hint_text(theme::hint(tr("Dejar vacío para mostrar todas las bases de datos del servidor"))),
        );
    }

    fn ui_ssl_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.add_space(8.0);
        if self.form_engine() == DbEngine::Postgres {
            ui.label(
                RichText::new(tr("Para PostgreSQL la conexión directa se realiza sin SSL; use la pestaña SSH para cifrarla con un túnel."))
                    .size(12.0)
                    .color(theme::TEXT_MUTED()),
            );
            ui.add_space(8.0);
        }
        egui::Grid::new("ssl_form_grid")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .show(ui, |ui| {
                ui.label(tr("Modo SSL/TLS:"));
                ComboBox::from_id_salt("ssl_mode_combo")
                    .selected_text(self.draft.ssl_mode.label())
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        for mode in SslMode::ALL {
                            ui.selectable_value(&mut self.draft.ssl_mode, mode, mode.label());
                        }
                    });
                ui.end_row();

                ui.label(tr("Certificado CA (.pem):"));
                ui.add_enabled_ui(self.draft.ssl_mode == SslMode::Required, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.draft.ssl_ca_path)
                                .desired_width(230.0)
                                .hint_text(theme::hint("/etc/ssl/certs/ca-certificates.crt")),
                        );
                        if ui.button(tr("Examinar...")).clicked() {
                            let start = std::path::Path::new(self.draft.ssl_ca_path.trim())
                                .parent()
                                .map(|p| p.to_path_buf())
                                .filter(|p| p.is_dir())
                                .unwrap_or_else(|| PathBuf::from("/etc/ssl/certs"));
                            self.browse(ctx, 1, start, tr("Elegir certificado CA"));
                        }
                    });
                });
                ui.end_row();
            });
    }

    /// HTTP / SOCKS5 proxy between navicraft and the server (or the SSH
    /// server, when the SSH tunnel is on: proxy → SSH → database).
    fn ui_http_tab(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr("Conecta a través de un proxy HTTP (método CONNECT) o SOCKS5. Con el túnel SSH activo, el proxy lleva hasta el servidor SSH."))
                .color(theme::TEXT_MUTED()),
        );
        ui.add_space(8.0);
        let p = &mut self.draft.proxy;
        egui::Grid::new("proxy_form_grid")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label(tr("Tipo de proxy:"));
                let before = p.kind;
                ComboBox::from_id_salt("proxy_kind")
                    .selected_text(p.kind.label())
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for k in ProxyKind::ALL {
                            ui.selectable_value(&mut p.kind, k, k.label());
                        }
                    });
                // Usual ports when the user has not typed one.
                if p.kind != before && matches!(p.port, 0 | 1080 | 3128 | 8080) {
                    p.port = if p.kind == ProxyKind::Socks5 { 1080 } else { 8080 };
                }
                ui.end_row();
                let on = p.kind != ProxyKind::None;
                ui.label(tr("Host:"));
                ui.add_enabled(on, egui::TextEdit::singleline(&mut p.host).desired_width(225.0).hint_text(theme::hint("proxy.empresa.local")));
                ui.end_row();
                ui.label(tr("Puerto:"));
                ui.add_enabled(on, egui::DragValue::new(&mut p.port).range(1..=65535).speed(0.0));
                ui.end_row();
                ui.label(tr("Nombre de usuario:"));
                ui.add_enabled(on, egui::TextEdit::singleline(&mut p.username).desired_width(190.0).hint_text(theme::hint(tr("(opcional)"))));
                ui.end_row();
                ui.label(tr("Contraseña:"));
                ui.add_enabled(on, egui::TextEdit::singleline(&mut p.password).password(true).desired_width(190.0));
                ui.end_row();
                ui.label("");
                ui.add_enabled(on, egui::Checkbox::new(&mut p.save_password, tr("Guardar contraseña")));
                ui.end_row();
            });
        if self.draft.proxy.enabled() && self.draft.ssh.enabled && self.draft.ssh.client == SshClient::OpenSsh {
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr("El proxy necesita el cliente SSH integrado: elígelo en la pestaña SSH (o desactiva el proxy)."))
                    .color(theme::rgb(180, 100, 18)),
            );
        }
    }

    /// "Cliente SSH no encontrado": the tunnel with the system's OpenSSH needs
    /// the ssh client installed; the built-in client is offered instead.
    fn ui_ssh_missing_alert(&mut self, ctx: &egui::Context) {
        // Dim the dialog behind and keep clicks off it while the alert is up.
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("ssh_missing_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (r, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(90));
            });
        let mut close = false;
        egui::Window::new(tr("Cliente SSH no encontrado"))
            .order(egui::Order::Tooltip)
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(440.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new("⚠").size(28.0).color(theme::rgb(214, 140, 20)));
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(tr("Esta conexión usa el cliente SSH del sistema (ssh), pero no se encontró en este equipo."))
                                .strong(),
                        );
                        ui.add_space(6.0);
                        ui.label(tr("Se cambió al cliente SSH «Integrado», que viene dentro de navicraft y no necesita programas externos. Se guarda así al pulsar Aceptar en la conexión."));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tf!("Para volver a usar el del sistema: {}", ssh::install_ssh_hint()))
                                .color(theme::TEXT_MUTED()),
                        );
                    });
                });
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_sized([90.0, 26.0], egui::Button::new(tr("Aceptar"))).clicked() {
                        close = true;
                    }
                });
            });
        if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_ssh_missing = false;
        }
    }

    fn ui_key_picker_modal(&mut self, ctx: &egui::Context) {
        let mut open = true;
        egui::Window::new(tr("Seleccionar clave privada SSH (~/.ssh)"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(Vec2::new(430.0, 320.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(tr("Claves privadas detectadas en ~/.ssh/:"))
                        .strong()
                        .size(12.5),
                );
                ui.add_space(4.0);
                if self.ssh_keys.is_empty() {
                    ui.label(
                        RichText::new(tr("No se detectaron claves privadas estándar en ~/.ssh/"))
                            .color(theme::TEXT_MUTED()),
                    );
                } else {
                    for key in self.ssh_keys.clone() {
                        let label = key
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("clave");
                        if ui
                            .selectable_label(
                                self.draft.ssh.private_key_path == key.display().to_string(),
                                format!("{label}  ({})", key.display()),
                            )
                            .clicked()
                        {
                            self.draft.ssh.private_key_path = key.display().to_string();
                            self.show_key_picker = false;
                        }
                    }
                }

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(tr("Carpeta:"));
                    ui.label(
                        RichText::new(self.key_picker_dir.display().to_string())
                            .size(11.5)
                            .color(theme::TEXT_MUTED()),
                    );
                    if let Some(parent) = self.key_picker_dir.parent().map(|p| p.to_path_buf()) {
                        if ui.small_button(tr("Subir")).clicked() {
                            self.key_picker_dir = parent;
                        }
                    }
                });

                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .show(ui, |ui| {
                        if let Ok(read_dir) = std::fs::read_dir(&self.key_picker_dir) {
                            let mut items: Vec<PathBuf> =
                                read_dir.flatten().map(|e| e.path()).collect();
                            items.sort();
                            for item in items {
                                let name = item
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("");
                                if item.is_dir() {
                                    if ui.selectable_label(false, format!("[DIR] {name}")).clicked()
                                    {
                                        self.key_picker_dir = item;
                                    }
                                } else if !name.ends_with(".pub")
                                    && ui.selectable_label(false, name).clicked()
                                {
                                    self.draft.ssh.private_key_path = item.display().to_string();
                                    self.show_key_picker = false;
                                }
                            }
                        }
                    });

                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr("Cerrar")).clicked() {
                        self.show_key_picker = false;
                    }
                });
            });
        if !open {
            self.show_key_picker = false;
        }
    }
}

/// Result of the last "Prueba de conexión", shown on the tab diagrams.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TestOutcome {
    Ok,
    SshFailed,
    DbFailed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    /// Not tested (or not reached): the usual grey cable.
    Idle,
    Ok,
    /// Communication failed here: red cable crossed out.
    Broken,
}

const OK_GREEN: Color32 = Color32::from_rgb(34, 150, 70);
const FAIL_RED: Color32 = Color32::from_rgb(208, 48, 48);

/// Cable between two diagram icons: grey, green, or red with a cross in the middle.
fn draw_link(painter: &egui::Painter, a: egui::Pos2, b: egui::Pos2, link: Link) {
    match link {
        Link::Idle => {
            painter.line_segment([a, b], Stroke::new(1.4, theme::rgb(190, 190, 190)));
        }
        Link::Ok => {
            painter.line_segment([a, b], Stroke::new(2.2, OK_GREEN));
        }
        Link::Broken => {
            let stroke = Stroke::new(1.6, FAIL_RED);
            let m = egui::Pos2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
            // Dashed red cable, interrupted by the cross.
            let gap = 9.0;
            for (from, to) in [(a, egui::Pos2::new(m.x - gap, m.y)), (egui::Pos2::new(m.x + gap, m.y), b)] {
                painter.extend(egui::Shape::dashed_line(&[from, to], stroke, 4.0, 3.0));
            }
            let r = 6.0;
            let x = Stroke::new(2.6, FAIL_RED);
            painter.line_segment([egui::Pos2::new(m.x - r, m.y - r), egui::Pos2::new(m.x + r, m.y + r)], x);
            painter.line_segment([egui::Pos2::new(m.x - r, m.y + r), egui::Pos2::new(m.x + r, m.y - r)], x);
        }
    }
}
