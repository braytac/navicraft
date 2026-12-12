# navicraft

Gestor de bases de datos SQL de escritorio para Linux, similar a Navicat. Está escrito en Rust y es nativo, sin Electron ni navegador embebido. Soporta MySQL, MariaDB y PostgreSQL, incluido el acceso a través de túnel SSH.

Es una aplicación creada con [Craft Anything](https://github.com/) a partir de un prompt. Todo el desarrollo está hecho con el modelo Claude Opus 5.5.

## Captura

![Explorador de tablas de navicraft](shots/navicraft.png)

## Características

- Conexión a servidores MySQL, MariaDB y PostgreSQL, con soporte de túnel SSH (usa `~/.ssh/config`, claves privadas y `known_hosts`).
- El tipo de servidor (MariaDB, MySQL o PostgreSQL) se detecta solo en la primera conexión o al probar la conexión, y se guarda con su icono.
- Explorador de bases de datos con tablas, vistas, funciones/procedimientos, eventos y consultas guardadas.
- Visualización y edición de datos en rejilla, con orden ASC/DESC al hacer clic en el encabezado de una columna.
- Editor de diseño de tablas (genera el SQL de MySQL o de PostgreSQL).
- Asistentes de importación y exportación en txt, csv y xlsx.
- Copiar y pegar tablas entre bases de datos (solo estructura o estructura y datos) y diálogo «Transferencia de datos» entre conexiones distintas, con opciones avanzadas y perfiles.
- Selector de archivos del sistema para las rutas (scripts SQL, volcados, importación, claves SSH y certificados).
- Interfaz ligera con `egui` / `eframe`.

## Requisitos

- Linux (x86_64).
- GTK 3 (para el selector de archivos).
- Rust y Cargo (edición 2021 o superior) para compilar desde el código.

## Compilar y ejecutar

```bash
cargo build --release
./target/release/navicraft
```

## Generar AppImage

```bash
./build-appimage.sh
```

El script compila la versión release, descarga `appimagetool` en `tools/` si no existe y genera `navicraft-x86_64.AppImage`.

## Estructura

```
src/
  main.rs        punto de entrada
  db.rs          acceso a bases de datos (MySQL/MariaDB y despacho a PostgreSQL)
  pg.rs          soporte de PostgreSQL
  transfer.rs    copia de tablas entre bases/servidores, importación y exportación
  fileio.rs      lectura y escritura de txt, csv y xlsx
  ssh.rs         túneles SSH
  models.rs      modelos de datos
  icons.rs       iconos de la interfaz
  ui/            ventanas, rejilla de datos, editor de diseño, asistentes, tema
packaging/       archivos para el empaquetado (AppImage, .desktop, icono)
```

## Licencia

Doble licencia, a elección del usuario: [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE).
