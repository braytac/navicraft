# navicraft

**English** · [Español](README.es.md)

A native desktop SQL database manager, similar to Navicat. It is written in Rust and is fully native: no Electron, no embedded browser. It supports MySQL, MariaDB, PostgreSQL and SQL Server, including access through SSH tunnels and HTTP / SOCKS5 proxies. It runs on Linux (its main platform), Windows and macOS.

The interface is available in Spanish and English: it follows the system language and can be forced in *Tools → Options*.

The app was built with [Craft Anything](https://github.com/) from a single prompt. All development was done with the Claude Opus 5.5 model.

**Website:** https://braytac.github.io/navicraft/ · **Downloads:** [Releases](https://github.com/braytac/navicraft/releases)

## Highlights

- **Automatic server type.** New connections start in *Automatic* mode: navicraft asks the server what it is before logging in (without using the password) and recognises MySQL, MariaDB, PostgreSQL and SQL Server. With an empty port it tries the standard ones (3306, 5432, 1433). The result is remembered, shown with its icon in the connection tree, and detected again if the host, port or tunnel change. The type can still be chosen by hand.
- **Live theme and DPI.** Light/dark theme and high-DPI scale (100 % to 175 %, in steps of 5 %) are changed in *Tools → Options* or with the slider of the status bar (clicking, dragging or with the mouse wheel over it) and apply instantly, without restarting.
- **SSH tunnels, two clients.** When the system has OpenSSH, navicraft uses it by default, with your own configuration (`~/.ssh/config`, keys, agent and `known_hosts`), so you can force algorithms and use every option you already know. A built-in client is always available too, so the tunnel also works on machines without `ssh`.
- **Double panel (F3).** Two object lists side by side, each with its own database, from the same connection or another one, like a two-panel file manager. Copy tables from one panel to the other with a right click, without losing sight of what source and target already hold.
- **`DELIMITER` scripts and SQL export of objects.** The SQL editor runs long scripts with `DELIMITER //` / `$$` (procedures, functions and triggers), like the `mysql` client. Views, functions, procedures, triggers and events are exported, one, several or all, to a single `.sql` script.
- **Saved queries with descriptive names.** Names can have spaces and several words ("Students per degree 2024"), and each saved query can be exported to a `.sql` script.
- **Every trigger of a database in one list.** The *Triggers* category shows all triggers of the database with their table, timing and event, so you see at a glance what is implemented in each database.
- **SQL autocomplete and syntax colours.** Suggestions as you type: SQL keywords, databases, tables, columns and the query's own aliases (`alias.` lists the columns of its table, `db.` its tables).
- **Backups you can restore in parts.** The *Backup* button keeps a MySQL/MariaDB database in one compressed, verifiable file. Restore it whole or only the objects you choose, or extract it as an SQL script. Navicat's `.nb3` backups are read too.
- **Read-only connections.** Open a connection with *Open (Read-only)* or Shift+double click and browse production without fear: grids, designs and the SQL editor keep reading, copying and exporting, while every write (INSERT, UPDATE, DELETE, DDL) is blocked, both in the interface and in a read-only server session. *Switch to Read/Write* changes the mode on the fly, keeping every open tab and query.
- **Smart transfer of large tables.** Tables over 10,000 rows or 20 MB are detected automatically: they are created with only the primary key, the rows are loaded in pages sized to the data, and the secondary indexes are built at the end in a single `ALTER TABLE`. If the connection drops ("Lost connection…", "gone away"), navicraft reconnects and continues from the last copied row.
- **Keyboard-driven data grid.** Arrows, Tab, Page Up/Down, Ctrl+Home/End and F2 to edit, like a spreadsheet. Select cells, rows or columns with Shift and Ctrl, even scattered non-contiguous cells, and Ctrl+C copies just the selection.

## In action

Recorded from the app itself with invented sample servers and databases (see [`record/`](record)).

### Double panel: compare two table structures
Localhost and Production side by side: the `usuarios` table shows an extra column and a different data type at a glance, and queries run in both panels at once.

![Double panel: comparing a table between two servers](shots/anim/dual-en.gif)

### SQL Server and DDL
Connect to SQL Server, browse its schemas and tables, and see the generated T-SQL DDL.

![SQL Server: tables and DDL](shots/anim/sqlserver-en.gif)

### Built-in SSH tunnel
Reach a database through a bastion host. navicraft supports both the system's OpenSSH and its own built-in SSH client: it detects whether `ssh` is installed and, if so, uses it by default (recommended, as it honours `~/.ssh/config`); you can always switch a connection to the built-in client, which needs no external program. The animation uses the built-in one: trust the host key (*Trust host*), test the connection and open it.

![Connection through an SSH tunnel](shots/anim/ssh-en.gif)

### PostgreSQL dump
The dump dialog: choose the objects, format and options, and export a backup.

![PostgreSQL dump dialog](shots/anim/dump-en.gif)

## Screenshots

The screenshots use a sample database ("tienda", a shop) with invented data, and show the Spanish interface.

### Light and dark theme

| Light theme | Dark theme |
|---|---|
| ![Table list, light theme](shots/compare-light.png) | ![Table list, dark theme](shots/compare-dark.png) |

Theme and scale are changed in *Tools → Options* and apply instantly.

### Table data

Editable data grid with filter, sorting, pagination and highlighted `NULL` values.

![Data of the clientes table](shots/demo-data.png)

### Table context menu

Right click on a table: open, design, empty, duplicate, copy and paste between databases, import and export wizards, SQL dump, maintenance, rename…

![Context menu on the pedidos table](shots/demo-context.png)

### Designing an existing table

Fields with type, nullability, primary key, auto increment, default value and comment; tabs for indexes, SQL preview and current DDL.

![Design of the productos table](shots/demo-design.png)

### SQL editor

![SQL query with results](shots/demo-query.png)

### Users and roles

Server users with their actions:

![User list](shots/demo-users.png)

Per-object privileges (database or table) of a user:

![User editor, object privileges tab](shots/demo-user-edit.png)

Members of a role:

![Role editor, members tab](shots/demo-role-edit.png)

### Data transfer

Copy tables between databases or servers, or to a SQL file, with advanced options and saved profiles.

![Data transfer dialog](shots/demo-transfer.png)

## Downloads

Every version published on [Releases](https://github.com/braytac/navicraft/releases) includes:

| System | File |
|---|---|
| Ubuntu 22.04 or later (and distributions with glibc 2.35 or newer) | `navicraft-<version>-x86_64-ubuntu22.04.AppImage` |
| Ubuntu 22.04 or later, ARM64 (Raspberry Pi 4/5, ARM servers) | `navicraft-<version>-aarch64-ubuntu22.04.AppImage` |
| Arch Linux (and distributions with a recent glibc) | `navicraft-<version>-x86_64-archlinux.AppImage` |
| Windows 10/11 (64-bit), portable | `navicraft-<version>-windows-x64-portable.zip` |
| macOS (Apple Silicon) | `navicraft-<version>.dmg` |
| macOS (Intel) | `navicraft-<version>-intel.dmg` |

On Linux: `chmod +x navicraft-*.AppImage && ./navicraft-*.AppImage`.

On Arch Linux, install it from the AUR: `yay -S navicraft-bin` (prebuilt) or `yay -S navicraft` (built from source). The `PKGBUILD` files for a prebuilt (`navicraft-bin`) or source (`navicraft`) package are in [`packaging/aur`](packaging/aur): `cd packaging/aur/navicraft-bin && makepkg -si`.

## Features

### Connections
- MySQL, MariaDB, PostgreSQL and SQL Server servers. *Server type* offers *Automatic (detect)* (the default for new connections), MySQL, MariaDB, PostgreSQL and SQL Server.
- *Automatic* mode: the server is identified by its protocol before logging in, at the first connection or with *Test connection*; with no port, 3306, 5432 and 1433 are tried and the one that answers is saved. It also works through SSH tunnels and proxies. A `server\INSTANCE` host is taken as SQL Server.
- SQL Server: SQL Server authentication, schemas, views, procedures, functions and triggers, and a dedicated SQL dump (`GO` batches, `IDENTITY_INSERT`, foreign keys after the data).
- SSH tunnel with password, public key or both. Client: the system OpenSSH (default when installed, with `~/.ssh/config`, private keys and `known_hosts`) or the built-in one. If OpenSSH is not installed its option is shown disabled and the built-in client is used.
- HTTP (CONNECT) and SOCKS5 proxy per connection (*HTTP* tab).
- "Trust host" adds the server key to `known_hosts`, also on Windows and macOS (with `ssh-keyscan` or, if it fails, with `ssh` itself).
- The connection test colours the diagram of the SSH tab (client, SSH server and database): green wires where communication worked and a red cross on the stage that failed.
- SSL, character set, timeout and database filter per connection.
- *Advanced* tab: keep-alive interval, connection, read and write timeouts, compression, automatic connection at startup, Unix socket and session limit (MySQL / MariaDB).
- **Read-only mode** (*Open (Read-only)* in the context menu or Shift+double click): orange tint and lock in the tree, a notice bar and a status bar badge. Grids keep selecting, copying, sorting, filtering and exporting; adding, deleting, saving and importing are disabled. The table designer opens for inspection only. The SQL editor runs reads and refuses writes, telling which statement was refused; queries also run in a read-only server session. *Switch to Read/Write* changes the mode without reconnecting, keeping open tabs and queries.
- **Import and export connections** as `.ncx` files (XML `<Connections Ver="1.5">`). When exporting you choose the connections and, with the "Export password" box, whether encrypted passwords are included; without it the file holds no password or passphrase.

### Browsing and data
- Tree of connections and databases with tables, views, functions/procedures, events, triggers and saved queries, with search.
- **Triggers** (MySQL / MariaDB): the tree category lists every trigger of the database with its table, timing, event, order, definer and date; double click or right click to view and edit them, or to open the design of their table.
- Object list sorted by any column (also from *View → Sort*) with selectable visible columns (*View → Choose columns*). Column titles stay on top while scrolling.
- **Double panel** (F3, *Double panel* button or *View → Double panel*): two object lists side by side, each with its own connection, database, scroll, selection, filter and sort. The active panel has a blue border; a click or F6 switches panels. The tree opens databases in the active panel, and its context menu has *Open in left panel* / *Open in right panel*. Right click on the selected tables → *To the other panel* sends them (structure and data) to the other panel's database. When the active panel changes, the tree scrolls to put its connection at the top and highlights its database and table.
- In the table list: Ctrl+F opens the filter; typing a table name jumps to it without filtering (Esc or a click forget what was typed); arrows, Home/End and Enter to move and open; drop several selected tables at once.
- Data viewing and editing in a grid, with filters and ASC/DESC sorting. The *Filter and sort* button shows or hides the WHERE / ORDER BY bar (outlined when a filter is applied while the bar is hidden); the handle between both boxes widens WHERE for long conditions, and the chosen width is remembered.
- `BIT` columns (MySQL / MariaDB): shown as a number (0 / 1 for `BIT(1)`) and edited by typing `1` / `0` (or `true` / `false`, `b'101'`, `0x05`).
- *Form view* (button at the bottom right, next to *Grid view*): one record at a time, one field per line and long texts in a scrollable text area; the arrows move to the previous or next record, across pages too.
- Grid keyboard: arrows (Ctrl+arrow goes to the edge), Home/End, Ctrl+Home/Ctrl+End, Page Up/Down, Tab/Shift+Tab, F2 or Enter to edit and Esc to cancel. Selection with Shift+arrows, Shift+click and Ctrl+click (cells), click on the row number (rows) and Ctrl/Shift+click on the title (columns); Ctrl+A selects everything. Ctrl+C or *Copy* copy the selected cells separated by a space, one line per row.
- Column widths fitted to the content and resizable with the mouse in every table.
- Table designer (fields and indexes) that generates MySQL or PostgreSQL SQL. On MySQL / MariaDB also *Foreign keys*, *Checks* (CHECK), *Triggers*, *Options* (engine, auto increment, character set, collation, row format, statistics…) and *Comment*. If saving a new version of a trigger, foreign key or CHECK fails, the previous one is restored. The bar between the field list and its properties can be dragged; every text field has *Character set* and *Collation* combos.
- SQL editor with syntax colours, Ctrl+R (or Ctrl+Enter) to run, and autocomplete of keywords, databases (DB), tables (TBL), columns (COL) and aliases (ALIAS), chosen with arrows, Enter or a click. It understands `DELIMITER`, reads every result set of a `CALL` and tells which statement of a script failed. It also opens external `.sql` files (*File → Open external file* and *Open recent*). The bar between editor and results can be dragged (double click: default height).
- Query results in the same grid as tables: sticky titles, cell, row and column selection with Ctrl and Shift, sorting with a click on a title (without querying again; running the query again brings back its own `ORDER BY`) and *Export* with the same wizard as tables (txt, csv, json, xml, html, sql and xlsx).
- Saved queries: *Save*, *Save as*, *Rename* and *Export to SQL* (a `.sql` script with an optional `USE`).
- Editors for views, functions, procedures, events and triggers.
- *Export to SQL* (right click on views, functions, triggers or events, or on the database): choose the objects and save a script with `CREATE OR REPLACE VIEW` (in dependency order), `DROP … IF EXISTS` and `DELIMITER $$`, optionally without the database prefix and the `DEFINER`.

### Users and roles (MySQL / MariaDB)
- List of server users and roles (*User* button → *User* / *Role*).
- Create, edit and drop users and roles, in tabs: *General* (name, host, plugin, password), *Advanced* (hourly limits and SSL requirements), *Members* / *Member of* (role assignment), *Server privileges* (global), *Object privileges* (per database or table) and *SQL preview*. Only the changes are applied when saving.

### Import, export and transfer
- Import wizard for txt, csv and xlsx.
- Export wizard for txt, csv, json, xml, html, sql and xlsx: one or several tables at once, choice of columns, options for each format (delimiters, date order, decimal symbol, binary data as Base64 or hex, encoding, date suffix in the file name…), saved profiles and a final report with progress and *Cancel*.
- Copy and paste tables between databases (structure only, or structure and data), one or several at once (Ctrl/Shift+click).
- "Data transfer" dialog between different connections, with advanced options and profiles: foreign keys, checks, triggers, engine, character set (when unchecked, tables take the target's), table locks, single transaction, `INSERT IGNORE` / `REPLACE` / `DELAYED`, maximum statement size, BLOBs as hex, definer and emptying target tables. Large tables are read by primary key and INSERTs are split so they never exceed the target's `max_allowed_packet`; *Cancel* stops the copy after the current batch. "Drop target objects before creating" comes checked.
- **Large tables** (more than 10,000 rows or 20 MB, estimated from the server statistics): created with only the primary key, loaded with relaxed checks and secondary indexes (`UNIQUE`, `KEY`, `FULLTEXT`) built at the end in one `ALTER TABLE`; on PostgreSQL an `ANALYZE` follows. Pages are read by primary key and sized to bring about 8 MB each, with longer network timeouts. If the source or target connection drops, the copy waits, reconnects (up to 4 attempts) and continues from the last copied row, without duplicates.
- When done, the dialog shows how many errors there were, lets you see only the errors (with the SQL that failed) and export them to a `.txt` file, or save the whole log.
- SQL dump of databases or tables, with a progress report, and running SQL files. MySQL/MariaDB dumps declare their character set, wrap the records of each table in `BEGIN` / `COMMIT` and load with the `mysql` client even when the texts hold NUL bytes. Before a MySQL/MariaDB dump a dialog offers optional extras: fixed `SQL_MODE`, `TIMESTAMP` in UTC, `UNIQUE_CHECKS` off, consistent read, portable collations, no `DROP TABLE` and several records per `INSERT`.
- Backups of MySQL/MariaDB databases ("Backup" button): tables with their triggers, views, functions, procedures, sequences and events, in one compressed file (a TAR of gzip files with checksums). Choose the objects, restore all or some of them, extract them as SQL, save profiles. Restoring checks the whole file first and, unless told otherwise, backs up the database as it was. Navicat's `.nb3` backups can be restored and extracted too. They are kept in `~/.local/share/navicraft/backups`, or in the folder set in the options.

### Interface
- *File*, *Edit*, *View*, *Favorites*, *Tools*, *Window* and *Help* menus with shortcuts (Ctrl+Q new query, Ctrl+W close tab, Ctrl+Shift+W close all, Ctrl+Shift+T close the active connection, F5 refresh…). *Help → Keyboard and mouse shortcuts* (F1) lists all of them. Hovering a tab shows its connection and database.
- *Tools → Options*: **language** (automatic, Spanish or English), **light or dark theme** and **high DPI** (method and scale factor from 100 % to 175 %, in steps of 5 %, also with the mouse wheel over the slider). Changes apply instantly, without restarting.
- System file picker for paths (SQL scripts, dumps, imports, SSH keys and certificates).
- Lightweight `egui` / `eframe` interface with low resource usage.
- Placeholder hints in input boxes are a light grey, unlike the values typed in.
- When the program cannot open, it reports why on the console (and on Windows in a message box) and keeps it in `startup.log`; see `--debug` below.

## Where settings are stored

Connections, preferences, saved queries and transfer profiles are stored in each system's usual folder:

| System | Folder |
|---|---|
| Linux | `~/.config/navicraft` (or `$XDG_CONFIG_HOME/navicraft`) |
| macOS | `~/Library/Application Support/navicraft` |
| Windows | `%APPDATA%\navicraft` |

## Build requirements

- Rust and Cargo (2021 edition or later).
- Linux: GTK 3 and OpenSSL with their headers (for example `libgtk-3-dev libssl-dev pkg-config` on Ubuntu, or `gtk3 openssl` on Arch).
- Windows and macOS: nothing else.

## Build and run

```bash
cargo build --release
./target/release/navicraft
```

Command line options:

- `--theme light|dark` (or `claro|oscuro`): theme for that run only.
- `--lang es|en`: interface language for that run only.
- `--screenshot file.png`: draws the window, saves a screenshot and exits.
- `--debug`: prints every start-up step to the console (window, OpenGL context and its driver). When navicraft cannot open, it always prints a report with the error and its likely cause, also kept in `startup.log` (in the settings folder: `%APPDATA%\navicraft` on Windows, `~/.config/navicraft` on Linux); on Windows it is shown in a message box too.
- `--help` / `--version`: list every option with a short description of when it can help, or show the version.
- Graphics workarounds (all optional; without them nothing changes): `--srgb auto|hide|keep` (sRGB extensions of the Mesa OpenGL driver; fixes a dim, "ghosted" window on virtual machines; `auto` hides them on Windows only), `--mesa-extensions LIST` (raw `MESA_EXTENSION_OVERRIDE`), `--dithering on|off`, `--vsync on|off`, `--hw-accel required|preferred|off`. See `navicraft --help`.
- `--demo <scene>` (with `--screenshot`): connects to the first saved connection and opens a sample screen (`objects`, `data`, `context`, `design`, `query`, `users`, `user-edit`, `role-edit`, `transfer`). This is how the screenshots were made.
- `--record <story> --record-dir <folder>`: plays a scripted walk through the app (`dual`, `readonly`, `autocomplete`, `dba`, `transfer`) and saves every frame; [`record/record.sh`](record/record.sh) turns them into the animated pictures above, inside a headless Weston.

## Windows notes

- **Dim, "ghosted" window (virtual machines).** On Windows guests whose OpenGL driver is Mesa (VirtualBox, VMware, remote desktop) the whole window used to be drawn at about half brightness, as if it were locked. Mesa reports sRGB texture support but samples those textures wrongly. navicraft now hides the sRGB extensions on Windows by default. If it ever happens elsewhere, start it with `--srgb hide`; if hiding them makes colours wrong on a machine with a real graphics driver, use `--srgb keep`. `navicraft --help` lists all the graphics options and when each can help.
- **SSH tunnel with a key and passphrase timed out.** The OpenSSH client of Windows 10 (8.1) treats the NUL device as a terminal, so it waited for the passphrase on a hidden console, and it also waits the whole `ConnectTimeout` before connecting. Both are worked around on Windows. Besides, navicraft now checks the private key first: if it is encrypted and no passphrase was entered, or the file does not exist, it says so at once instead of waiting.
- `navicraft --help` and `--version` print to the console they were started from (or a message box when started from Explorer).

## Translations

Interface texts are written in Spanish in the code and wrapped in `tr("…")`. Each other language is one file in [`locales/`](locales) (`en.txt` for English) with pairs of lines: the Spanish text and its translation. Files are embedded in the binary (a few dozen KB per language). To add a language, copy `locales/en.txt`, translate the second line of each pair and register the file in `src/i18n.rs`. `cargo test` reports texts that are missing from a translation and entries no longer used.

Messages coming from database servers, SSH and the system are shown exactly as received, never translated.

## Building an AppImage

```bash
./build-appimage.sh
```

The script builds the release version, downloads `appimagetool` into `tools/` if missing and creates `navicraft-x86_64.AppImage` (or the file given in the `APPIMAGE_OUTPUT` variable).

## Publishing a version

Pushing a `v*` tag (for example `v0.4.3`) runs `.github/workflows/release.yml`, which builds on GitHub Actions and publishes the Release with the four packages of the downloads table. The Release description is taken from [.github/release-notes.md](.github/release-notes.md): update it before tagging.

## Layout

```
src/
  main.rs        entry point
  i18n.rs        interface language (system detection, tr())
  db.rs          database access (MySQL/MariaDB and dispatch to PostgreSQL and SQL Server)
  detect.rs      server type detection ("Automatic" mode)
  backup.rs      backups of MySQL / MariaDB: create, extract, restore
  pg.rs          PostgreSQL support and SQL dump
  mssql.rs       SQL Server support and SQL dump
  readonly.rs    write detection for read-only connections
  users.rs       users, roles and privileges (MySQL/MariaDB)
  cnx.rs         import and export of connections (.ncx)
  settings.rs    preferences (language, theme, scale, columns, recent files) and settings folder
  transfer.rs    table copy between databases/servers, import
  export.rs      export to txt, csv, json, xml, html, sql and xlsx
  fileio.rs      reading txt, csv and xlsx
  ssh.rs         SSH tunnels with the system OpenSSH
  tunnel.rs      built-in SSH client and HTTP / SOCKS5 proxies
  models.rs      data models
  icons.rs       interface icons
  ui/            windows, data grid, design and user editors, wizards, theme
locales/         interface translations (one file per language)
packaging/       packaging files (AppImage, .desktop, icon, AUR PKGBUILD)
.github/         release workflow
```

## License

Dual licensed, at your option: [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
