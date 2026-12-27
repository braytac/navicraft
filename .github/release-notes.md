## Novedades de la versión 0.4.6 · What's new in 0.4.6

### Copias de seguridad (MySQL / MariaDB)
- El botón **Copia de seguridad** abre la lista de copias de la base de datos, en lugar de hacer un volcado SQL (en PostgreSQL y SQL Server sigue haciendo el volcado).
- Una copia guarda tablas con sus triggers, vistas, funciones, procedimientos, secuencias y eventos en un solo archivo `.ncbk`: un TAR de archivos gzip con sumas SHA-1, que se puede abrir con herramientas comunes. Se eligen los objetos y se pueden guardar perfiles.
- **Restaurar** todos los objetos o solo algunos. Antes de cambiar nada se verifica lo elegido, se pide confirmación y, salvo que se destilde, se guarda una copia de cómo estaba la base. Bloqueado en las conexiones de solo lectura.
- **Extraer SQL** de una copia, con opciones: crear o sobrescribir objetos, vaciar tablas, transacción, inserciones múltiples, quitar `DEFINER`…
- También se pueden restaurar y extraer las copias **`.nb3` de Navicat** (sin cifrar).
- Se guardan en la carpeta de datos del usuario (`~/.local/share/navicraft/backups` en Linux), o en la elegida en *Herramientas → Opciones*. Los archivos no están cifrados.

### Exportación
- **Siete formatos:** txt, csv, json, xml, html, sql y xlsx, también para los resultados de las consultas.
- Varias tablas a la vez, elección de columnas, opciones según el formato (delimitadores, fechas, símbolo decimal, binarios en Base64 o hexadecimal, codificación), perfiles guardados y un reporte final con progreso y *Cancelar*.
- **Corrección:** las columnas binarias se exportan completas.

### Volcado SQL
- **Corrección (MySQL / MariaDB):** un texto con un byte NUL producía un volcado que el cliente `mysql` rechazaba («ASCII '\0' appeared in the statement»). Ahora NUL y Ctrl+Z se escapan y el archivo se carga sin `--binary-mode`.
- El volcado de MySQL / MariaDB lleva encabezado, `SET NAMES` y los registros de cada tabla entre `BEGIN` y `COMMIT`; las columnas generadas no se incluyen en los `INSERT`.
- **Opciones antes de volcar (MySQL / MariaDB):** `SQL_MODE` fijo, `TIMESTAMP` en UTC, `UNIQUE_CHECKS` desactivado, lectura consistente, colaciones compatibles, no borrar tablas y varios registros por `INSERT`. Sin tildar nada, se genera el volcado normal.
- Ventana de reporte con contadores, registro, barra de progreso y *Cancelar*, en todos los motores.

### Otros cambios
- **Límite de registros** configurable en los datos de una tabla (engranaje de la barra inferior), o sin límite.
- Biblioteca SSH actualizada (russh 0.66), con correcciones de seguridad de sus dependencias.

---

- **Backups (MySQL / MariaDB):** the **Backup** button opens the list of backups of the database instead of making an SQL dump (PostgreSQL and SQL Server keep the dump). Tables with their triggers, views, functions, procedures, sequences and events go in one `.ncbk` file: a TAR of gzip files with SHA-1 checksums. Choose the objects, save profiles, **restore** all or some of them, or **extract** them as SQL. Before changing anything, a restore verifies what you chose, asks for confirmation and, unless unticked, backs up the database as it was. It is blocked on read-only connections. Navicat's unencrypted **`.nb3`** backups can be restored and extracted too. Kept in the user's data folder (`~/.local/share/navicraft/backups` on Linux), or in the one set in *Tools → Options*. The files are not encrypted.
- **Export:** seven formats (txt, csv, json, xml, html, sql and xlsx), for query results too; several tables at once, choice of columns, options for each format, encodings, saved profiles and a final report with progress and *Cancel*. Fix: binary columns are exported whole.
- **SQL dump fix (MySQL / MariaDB):** a text holding a NUL byte produced a dump the `mysql` client refused ("ASCII '\0' appeared in the statement"). NUL and Ctrl+Z are now escaped and the file loads without `--binary-mode`.
- **SQL dump:** MySQL / MariaDB dumps have a header, `SET NAMES` and the records of each table between `BEGIN` and `COMMIT`, and leave generated columns out of the `INSERT`s. A dialog offers optional extras before the dump: fixed `SQL_MODE`, `TIMESTAMP` in UTC, `UNIQUE_CHECKS` off, consistent read, compatible collations, keep existing tables and several records per `INSERT`. Every engine shows a report window with progress and *Cancel*.
- **Other:** configurable record limit in table data (gear in the bottom bar), or no limit; SSH library updated (russh 0.66) with security fixes in its dependencies.

---

### Paquetes · Packages

- **Ubuntu 22.04+** (glibc 2.35+): `…-x86_64-ubuntu22.04.AppImage`
- **Ubuntu 22.04+ ARM64** (Raspberry Pi 4/5, servidores ARM): `…-aarch64-ubuntu22.04.AppImage`
- **Arch Linux**: `…-x86_64-archlinux.AppImage` · AUR: `yay -S navicraft-bin`
- **Windows 10/11 (64-bit)**, portable: `…-windows-x64-portable.zip`
- **macOS** (Apple Silicon): `….dmg` · **macOS** (Intel): `…-intel.dmg` (not signed by Apple: the first time, right click → Open)

Linux: `chmod +x navicraft-*.AppImage && ./navicraft-*.AppImage`
