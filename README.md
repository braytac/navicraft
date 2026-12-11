# navicraft

Gestor de bases de datos SQL de escritorio para Linux, similar a Navicat. Está escrito en Rust y es nativo, sin Electron ni navegador embebido. Soporta MySQL y MariaDB, incluido el acceso a través de túnel SSH.

Es una aplicación creada con [Craft Anything](https://github.com/) a partir de un prompt.

## Captura

![Explorador de tablas de navicraft](shots/navicraft.png)

## Características

- Conexión a servidores MySQL / MariaDB, con soporte de túnel SSH.
- Explorador de bases de datos y tablas.
- Visualización y edición de datos en rejilla.
- Editor de diseño de tablas.
- Interfaz ligera con `egui` / `eframe`.

## Requisitos

- Linux (x86_64).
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
  db.rs          acceso a bases de datos
  ssh.rs         túneles SSH
  models.rs      modelos de datos
  icons.rs       iconos de la interfaz
  ui/            ventanas, rejilla de datos, editor de diseño, tema
packaging/       archivos para el empaquetado (AppImage, .desktop, icono)
```

## Licencia

Doble licencia, a elección del usuario: [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE).
