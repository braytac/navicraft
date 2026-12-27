# navicraft

[English](README.md) · **Español**

Gestor de bases de datos SQL de escritorio, similar a Navicat. Está escrito en Rust y es nativo, sin Electron ni navegador embebido. Soporta MySQL, MariaDB, PostgreSQL y SQL Server, incluido el acceso a través de túnel SSH y de proxy HTTP / SOCKS5. Funciona en Linux (su plataforma principal), Windows y macOS.

La interfaz está en español e inglés: sigue el idioma del sistema y se puede forzar en *Herramientas → Opciones*.

Es una aplicación creada con [Craft Anything](https://github.com/) a partir de un prompt. Todo el desarrollo está hecho con el modelo Claude Opus 5.5.

## Destacado

- **Tipo de servidor automático.** Las conexiones nuevas empiezan en modo *Automático*: navicraft le pregunta al servidor qué es antes de iniciar sesión (sin usar la contraseña) y reconoce MySQL, MariaDB, PostgreSQL y SQL Server. Con el puerto vacío prueba los estándar (3306, 5432, 1433). El resultado se recuerda, se muestra con su icono en el árbol de conexiones y se vuelve a detectar si cambian el host, el puerto o el túnel. El tipo se puede seguir eligiendo a mano.
- **Tema claro/oscuro y DPI en tiempo real.** En *Herramientas → Opciones* se cambian el tema y la escala de DPI alto (del 100 % al 175 %, de 5 en 5 %), también con el deslizador de la barra de estado (con clics, arrastrando o con la rueda del ratón encima), y se aplican al instante, sin reiniciar la aplicación.
- **Túnel SSH, dos clientes.** Si el sistema tiene OpenSSH, navicraft lo usa por defecto, con tu configuración (`~/.ssh/config`, claves, agente y `known_hosts`), así que puedes forzar algoritmos y el resto de opciones de siempre. También trae un cliente integrado, para que el túnel funcione en equipos sin `ssh`.
- **Panel doble (F3).** Dos listas de objetos lado a lado, cada una con su base de datos, de la misma conexión o de otra, como el modo de panel doble de un gestor de archivos. Se copian tablas de un panel al otro con un clic derecho.
- **Scripts con `DELIMITER` y exportación de objetos a SQL.** El editor SQL ejecuta scripts largos con `DELIMITER //` / `$$` (procedimientos, funciones y triggers), como el cliente `mysql`. Las vistas, funciones, procedimientos, triggers y eventos se exportan, uno, varios o todos, a un único script `.sql`.
- **Consultas guardadas con nombres descriptivos.** Los nombres admiten espacios y varias palabras («Alumnos por carrera 2024»), y cada consulta guardada se exporta a un script `.sql`.
- **Triggers de toda la base en una lista.** La categoría *Triggers* muestra todos los triggers de la base de datos con su tabla, momento y evento, para saber de un vistazo qué hay implementado en cada base.
- **Autocompletado y colores en el editor SQL.** Mientras se escribe se sugieren instrucciones SQL, bases de datos, tablas, campos y alias de la consulta (`alias.` lista los campos de su tabla, `base.` sus tablas).
- **Copias de seguridad que se pueden restaurar por partes.** El botón *Copia de seguridad* guarda una base MySQL/MariaDB en un solo archivo comprimido y verificable. Después se restaura entera o solo los objetos elegidos, o se extrae como script SQL. También lee las copias `.nb3` de Navicat.
- **Conexiones de solo lectura.** Abre una conexión con *Abrir (Solo lectura)* o Shift+doble clic y navega producción sin miedo: rejillas, diseños y editor SQL siguen leyendo, copiando y exportando, mientras toda escritura (INSERT, UPDATE, DELETE, DDL) queda bloqueada, en la interfaz y en una sesión de solo lectura del servidor. *Cambiar a Lectura/Escritura* cambia el modo en caliente, sin perder las pestañas ni las consultas abiertas.
- **Transferencia inteligente de tablas grandes.** Las tablas de más de 10 000 filas o 20 MB se detectan solas: se crean solo con la clave primaria, las filas se cargan en páginas del tamaño justo y los índices secundarios se construyen al final en un único `ALTER TABLE`. Si la conexión se corta («Lost connection…», «gone away»), navicraft reconecta y sigue desde la última fila copiada.
- **Rejilla de datos manejable con el teclado.** Flechas, Tab, Re Pág/Av Pág, Ctrl+Inicio/Fin y F2 para editar, como en una hoja de cálculo. Selección de celdas, filas o columnas con Shift y Ctrl, incluso celdas sueltas no contiguas, y Ctrl+C copia solo lo seleccionado.

## En acción

Grabado desde la propia aplicación con servidores y bases de datos de ejemplo inventados (ver [`record/`](record)).

### Panel doble: comparar la estructura de dos tablas
Localhost y Producción lado a lado: la tabla `usuarios` muestra a simple vista una columna de más y un tipo de dato distinto, y las consultas se ejecutan en ambos paneles a la vez.

![Panel doble: comparar una tabla entre dos servidores](shots/anim/dual-es.gif)

### SQL Server y DDL
Conexión a SQL Server, recorrido de sus esquemas y tablas, y el DDL T-SQL generado.

![SQL Server: tablas y DDL](shots/anim/sqlserver-es.gif)

### Túnel SSH integrado
Acceso a una base de datos a través de un bastión. navicraft admite tanto el OpenSSH del sistema como su propio cliente SSH integrado: detecta si `ssh` está instalado y, de ser así, lo usa por defecto (es lo recomendado, porque respeta `~/.ssh/config`); siempre se puede cambiar una conexión al cliente integrado, que no necesita ningún programa externo. La animación usa el integrado: confiar en el host (*Confiar host*), probar la conexión y abrirla.

![Conexión mediante túnel SSH](shots/anim/ssh-es.gif)

### Volcado de PostgreSQL
El diálogo de volcado: elegir objetos, formato y opciones, y exportar una copia de seguridad.

![Diálogo de volcado de PostgreSQL](shots/anim/dump-es.gif)

## Capturas

Las capturas usan una base de datos de ejemplo («tienda») con datos inventados.

### Tema claro y tema oscuro

| Tema claro | Tema oscuro |
|---|---|
| ![Lista de tablas, tema claro](shots/compare-light.png) | ![Lista de tablas, tema oscuro](shots/compare-dark.png) |

El tema y la escala se cambian en *Herramientas → Opciones* y se aplican al instante.

### Contenido de una tabla

Rejilla de datos editable con filtro, orden, paginación y valores `NULL` resaltados.

![Contenido de la tabla clientes](shots/demo-data.png)

### Menú contextual de una tabla

Clic derecho sobre una tabla: abrir, diseñar, vaciar, duplicar, copiar y pegar entre bases, asistentes de importación y exportación, volcado SQL, mantenimiento, renombrar…

![Menú contextual sobre la tabla pedidos](shots/demo-context.png)

### Diseño de una tabla existente

Campos con tipo, nulos, clave primaria, autoincremento, valor por defecto y comentario; pestañas de índices, vista previa del SQL y DDL actual.

![Diseño de la tabla productos](shots/demo-design.png)

### Editor SQL

![Consulta SQL con resultados](shots/demo-query.png)

### Usuarios y roles

Lista de usuarios del servidor con sus acciones:

![Lista de usuarios](shots/demo-users.png)

Privilegios por objeto (base de datos o tabla) de un usuario:

![Editor de usuario, pestaña Objeto Permisos](shots/demo-user-edit.png)

Miembros de un rol:

![Editor de rol, pestaña Miembros](shots/demo-role-edit.png)

### Transferencia de datos

Copia de tablas entre bases de datos o servidores, o a un archivo SQL, con opciones avanzadas y perfiles guardados.

![Diálogo Transferencia de datos](shots/demo-transfer.png)

## Descargas

Cada versión publicada en [Releases](https://github.com/braytac/navicraft/releases) incluye:

| Sistema | Archivo |
|---|---|
| Ubuntu 22.04 o posterior (y distribuciones con glibc 2.35 o superior) | `navicraft-<versión>-x86_64-ubuntu22.04.AppImage` |
| Ubuntu 22.04 o posterior, ARM64 (Raspberry Pi 4/5, servidores ARM) | `navicraft-<versión>-aarch64-ubuntu22.04.AppImage` |
| Arch Linux (y distribuciones con glibc reciente) | `navicraft-<versión>-x86_64-archlinux.AppImage` |
| Windows 10/11 (64 bits), portable | `navicraft-<versión>-windows-x64-portable.zip` |
| macOS (Apple Silicon) | `navicraft-<versión>.dmg` |
| macOS (Intel) | `navicraft-<versión>-intel.dmg` |

En Linux: `chmod +x navicraft-*.AppImage && ./navicraft-*.AppImage`.

En Arch Linux se instala desde el AUR: `yay -S navicraft-bin` (precompilado) o `yay -S navicraft` (compilado desde el código). [`packaging/aur`](packaging/aur) tiene los `PKGBUILD` de un paquete precompilado (`navicraft-bin`) y de uno compilado desde el código (`navicraft`): `cd packaging/aur/navicraft-bin && makepkg -si`.

## Características

### Conexiones
- Servidores MySQL, MariaDB, PostgreSQL y SQL Server. *Tipo de servidor* ofrece *Automático (detectar)* (por defecto en las conexiones nuevas), MySQL, MariaDB, PostgreSQL y SQL Server.
- Modo *Automático*: el servidor se identifica por su protocolo antes de iniciar sesión, en la primera conexión o con *Prueba de conexión*; sin puerto se prueban 3306, 5432 y 1433 y se guarda el que responde. Funciona también a través de túneles SSH y proxies. Un host `servidor\INSTANCIA` se toma como SQL Server.
- SQL Server: autenticación de SQL Server, esquemas, vistas, procedimientos, funciones y triggers, y volcado SQL propio (lotes `GO`, `IDENTITY_INSERT`, claves foráneas después de los datos).
- Túnel SSH con contraseña, clave pública o ambas. Cliente: el OpenSSH del sistema (por defecto si está instalado, con `~/.ssh/config`, claves privadas y `known_hosts`) o el integrado. Si OpenSSH no está instalado, su opción aparece desactivada y se usa el integrado.
- Proxy HTTP (CONNECT) y SOCKS5 por conexión (pestaña *HTTP*).
- «Confiar host» añade la clave del servidor a `known_hosts` también en Windows y macOS (con `ssh-keyscan` o, si este falla, con el propio `ssh`).
- La prueba de conexión colorea el diagrama de la pestaña SSH (cliente, servidor SSH y base de datos): cables verdes donde hubo comunicación y una cruz roja en la etapa que falló.
- SSL, juego de caracteres, tiempo de espera y filtro de bases de datos por conexión.
- Pestaña *Avanzado*: intervalo de mantenimiento (keep-alive), tiempos de espera de conexión, lectura y escritura, compresión, conexión automática al iniciar, socket Unix y límite de sesiones (MySQL / MariaDB).
- **Modo Solo lectura** (*Abrir (Solo lectura)* en el menú contextual o Shift+doble clic): tinte naranja y candado en el árbol, barra de aviso y distintivo en la barra de estado. Las rejillas siguen permitiendo seleccionar, copiar, ordenar, filtrar y exportar; añadir, eliminar, guardar e importar quedan deshabilitados. El diseño de tablas se abre solo para inspección. El editor SQL ejecuta lecturas y rechaza escrituras indicando la sentencia rechazada; además las consultas corren en una sesión de solo lectura del servidor. *Cambiar a Lectura/Escritura* cambia el modo sin reconectar y conserva pestañas y consultas abiertas.
- **Importar y exportar conexiones** en archivos `.ncx` (XML `<Connections Ver="1.5">`). Al exportar se eligen las conexiones y, con la casilla «Exportar Contraseña», si se incluyen las contraseñas cifradas; sin ella el archivo no lleva ninguna contraseña ni frase de paso.

### Exploración y datos
- Árbol de conexiones y bases de datos con tablas, vistas, funciones/procedimientos, eventos, triggers y consultas guardadas, con búsqueda.
- **Triggers** (MySQL / MariaDB): la categoría del árbol lista todos los triggers de la base con su tabla, momento, evento, orden, definidor y fecha; doble clic o clic derecho para verlos y editarlos, o para abrir el diseño de su tabla.
- Lista de objetos con orden por columna (también desde *Ver → Clasificar*) y columnas visibles a elección (*Ver → Elegir Columnas*). Los títulos de las columnas quedan fijos arriba al hacer scroll, así se puede ordenar desde cualquier punto de una lista larga.
- **Panel doble** (F3, botón *Panel doble* o *Ver → Panel doble*): dos listas de objetos lado a lado, cada una con su conexión, base de datos, scroll, selección, filtro y orden. El panel activo lleva borde azul; un clic o F6 cambia de panel. El árbol abre las bases de datos en el panel activo, y su menú contextual tiene *Abrir en panel izquierdo* / *Abrir en panel derecho*. Clic derecho sobre las tablas seleccionadas → *Al otro panel* las envía (estructura y datos) a la base de datos del otro panel. Al cambiar el panel activo, el árbol se desplaza para dejar su conexión arriba y resalta su base de datos y su tabla.
- En la lista de tablas: Ctrl+F abre el filtro; escribir el nombre de una tabla salta hasta ella sin filtrar (Esc o un clic olvidan lo escrito); flechas, Inicio/Fin y Enter para moverse y abrir; eliminar varias tablas seleccionadas a la vez.
- Visualización y edición de datos en rejilla, con filtros y orden ASC/DESC. El botón *Filtrar y ordenar* muestra u oculta la barra WHERE / ORDER BY (queda resaltado si hay un filtro aplicado con la barra oculta); el asa entre ambos campos ensancha el WHERE para condiciones largas, y el ancho elegido se recuerda.
- Columnas `BIT` (MySQL / MariaDB): se ven como número (0 / 1 en `BIT(1)`) y se editan escribiendo `1` / `0` (o `true` / `false`, `b'101'`, `0x05`).
- *Vista formulario* (botón abajo a la derecha, junto a *Vista cuadrícula*): un registro por vez, un campo por línea y los textos largos en un área de texto con scroll; las flechas pasan al registro anterior o siguiente, también entre páginas.
- Teclado en la rejilla: flechas (Ctrl+flecha va al borde), Inicio/Fin, Ctrl+Inicio/Ctrl+Fin, Re Pág/Av Pág, Tab/Shift+Tab, F2 o Enter para editar y Esc para cancelar. Selección con Shift+flechas, Shift+clic y Ctrl+clic (celdas), clic en el número de fila (filas) y Ctrl/Shift+clic en el título (columnas); Ctrl+A selecciona todo. Ctrl+C o *Copiar* copian las celdas seleccionadas separadas por un espacio, una línea por fila.
- Anchos de columna ajustados al contenido y redimensionables con el ratón en todas las tablas.
- Editor de diseño de tablas (campos e índices), que genera el SQL de MySQL o de PostgreSQL. En MySQL / MariaDB también *Claves foráneas*, *Comprobaciones* (CHECK), *Triggers*, *Opciones* (motor, auto incremento, juego de caracteres, collation, formato de filas, estadísticas…) y *Comentario*. Si al guardar falla la nueva versión de un trigger, una clave foránea o un CHECK, se restaura la anterior.
- Editor SQL con ejecución de consultas, guardado de consultas y apertura de archivos `.sql` externos (*Archivo → Abrir archivo externo* y *Abrir Reciente*). Entiende `DELIMITER`, lee todos los resultados de un `CALL` e indica en qué sentencia de un script falló. La barra entre el editor y los resultados se arrastra para repartir la altura (doble clic: altura por defecto).
- Editor SQL con resaltado de sintaxis, Ctrl+R (o Ctrl+Enter) para ejecutar y autocompletado de instrucciones, bases de datos (DB), tablas (TBL), campos (COL) y alias (ALIAS), con flechas, Enter o clic.
- Resultados de las consultas en la misma rejilla que las tablas: títulos fijos, selección de celdas, filas y columnas con Ctrl y Shift, orden con un clic en el título (sin volver a consultar; al ejecutar de nuevo vuelve el `ORDER BY` de la consulta) y *Exportar* con el mismo asistente que las tablas (txt, csv, json, xml, html, sql y xlsx).
- Consultas guardadas: *Guardar*, *Guardar como*, *Renombrar* y *Exportar a SQL* (script `.sql` con `USE` opcional).
- En el diseño de tablas, la barra entre la lista de campos y sus propiedades se arrastra; cada campo de texto tiene sus combos de *Conjunto de caracteres* y *Collation*.
- Editores de vistas, funciones, procedimientos, eventos y triggers.
- *Exportar a SQL* (clic derecho en vistas, funciones, triggers o eventos, o en la base de datos): se eligen los objetos y se guarda un script con `CREATE OR REPLACE VIEW` (en orden de dependencias), `DROP … IF EXISTS` y `DELIMITER $$`, con opción de quitar el prefijo de la base y el `DEFINER`.

### Usuarios y roles (MySQL / MariaDB)
- Lista de usuarios y de roles del servidor (botón *Usuario* → *Usuario* / *Rol*).
- Crear, editar y eliminar usuarios y roles, en pestañas: *General* (nombre, host, plugin, contraseña), *Avanzado* (límites por hora y requisitos SSL), *Miembros* / *Miembros de* (asignación de roles), *Servidor Permisos* (privilegios globales), *Objeto Permisos* (por base de datos o tabla) y *Vista previa de SQL*. Al guardar solo se aplican los cambios.

### Importación, exportación y transferencia
- Asistente de importación de txt, csv y xlsx.
- Asistente de exportación a txt, csv, json, xml, html, sql y xlsx: una o varias tablas a la vez, elección de columnas, opciones según el formato (delimitadores, orden de fecha, símbolo decimal, binarios en Base64 o hexadecimal, codificación, fecha en el nombre del archivo…), perfiles guardados y un reporte final con progreso y *Cancelar*.
- Copiar y pegar tablas entre bases de datos (solo estructura o estructura y datos), una o varias a la vez (Ctrl/Shift+clic).
- Diálogo «Transferencia de datos» entre conexiones distintas, con opciones avanzadas y perfiles: claves foráneas, comprobaciones, triggers, motor, juego de caracteres (destildado, las tablas toman el del destino), bloqueo de tablas, transacción única, `INSERT IGNORE` / `REPLACE` / `DELAYED`, tamaño máximo de sentencia, BLOB en hexadecimal, definidor y vaciado de tablas de destino. Las tablas grandes se leen por clave primaria y los INSERT se parten para no superar el `max_allowed_packet` del destino; *Cancelar* detiene la copia tras el lote en curso. «Eliminar objetos de destino antes de crear» viene tildado.
- **Tablas grandes** (más de 10 000 filas o 20 MB, estimado con las estadísticas del servidor): se crean solo con la clave primaria, se cargan con comprobaciones relajadas y los índices secundarios (`UNIQUE`, `KEY`, `FULLTEXT`) se construyen al final en un único `ALTER TABLE`; en PostgreSQL se ejecuta después un `ANALYZE`. Las páginas se leen por clave primaria con un tamaño ajustado para traer unos 8 MB cada una, con tiempos de espera de red más largos. Si la conexión de origen o de destino se corta, la copia espera, reconecta (hasta 4 intentos) y sigue desde la última fila copiada, sin duplicados.
- Al terminar, el diálogo indica cuántos errores hubo, permite ver solo los errores (con el SQL que falló) y exportarlos a un archivo `.txt`, o guardar el registro completo.
- Volcado SQL de bases de datos o tablas, con reporte de progreso, y ejecución de archivos SQL. Los volcados de MySQL/MariaDB declaran su juego de caracteres, encierran los registros de cada tabla en `BEGIN` / `COMMIT` y se cargan con el cliente `mysql` aunque los textos tengan bytes NUL. Antes de un volcado de MySQL/MariaDB un diálogo ofrece extras opcionales: `SQL_MODE` fijo, `TIMESTAMP` en UTC, `UNIQUE_CHECKS` desactivado, lectura consistente, colaciones compatibles, sin `DROP TABLE` y varios registros por `INSERT`.
- Copias de seguridad de bases MySQL/MariaDB (botón «Copia de seguridad»): tablas con sus triggers, vistas, funciones, procedimientos, secuencias y eventos, en un solo archivo comprimido (un TAR de archivos gzip con sumas de verificación). Permite elegir los objetos, restaurar todos o algunos, extraerlos como SQL y guardar perfiles. Al restaurar se verifica primero el archivo entero y, salvo que se indique lo contrario, se copia antes la base como estaba. También se pueden restaurar y extraer las copias `.nb3` de Navicat. Se guardan en `~/.local/share/navicraft/backups`, o en la carpeta elegida en las opciones.

### Interfaz
- Menús *Archivo*, *Editar*, *Ver*, *Favoritos*, *Herramientas*, *Ventanas* y *Ayuda*, con atajos (Ctrl+Q nueva consulta, Ctrl+W cerrar pestaña, Ctrl+Shift+W cerrar todo, Ctrl+Shift+T cerrar la conexión activa, F5 actualizar…). *Ayuda → Atajos de teclado y ratón* (F1) los muestra todos. Al pasar el ratón por una pestaña se ve su conexión y su base de datos.
- *Herramientas → Opciones*: **idioma** (automático, español o inglés), **tema claro u oscuro** y **DPI alto** (método y factor de escala del 100 % al 175 %, de 5 en 5 %, también con la rueda del ratón sobre el deslizador). Los cambios se aplican al instante, sin reiniciar.
- Selector de archivos del sistema para las rutas (scripts SQL, volcados, importación, claves SSH y certificados).
- Interfaz ligera con `egui` / `eframe`, con bajo consumo de recursos.
- Los textos de ayuda (placeholders) de los campos se ven en un gris claro, distinto del de los datos cargados.
- Si el programa no logra abrirse, informa el motivo en la consola (y en Windows en un cuadro de diálogo) y lo deja en `startup.log`; ver `--debug` más abajo.

## Dónde se guarda la configuración

Conexiones, preferencias, consultas guardadas y perfiles de transferencia se guardan en la carpeta habitual de cada sistema:

| Sistema | Carpeta |
|---|---|
| Linux | `~/.config/navicraft` (o `$XDG_CONFIG_HOME/navicraft`) |
| macOS | `~/Library/Application Support/navicraft` |
| Windows | `%APPDATA%\navicraft` |

## Requisitos para compilar

- Rust y Cargo (edición 2021 o superior).
- Linux: GTK 3 y OpenSSL con sus cabeceras (por ejemplo `libgtk-3-dev libssl-dev pkg-config` en Ubuntu, o `gtk3 openssl` en Arch).
- Windows y macOS: no hace falta nada más.

## Compilar y ejecutar

```bash
cargo build --release
./target/release/navicraft
```

Opciones de línea de comandos:

- `--theme claro|oscuro` (o `light|dark`): tema solo para esa ejecución.
- `--lang es|en`: idioma de la interfaz solo para esa ejecución.
- `--screenshot archivo.png`: dibuja la ventana, guarda una captura y se cierra.
- `--debug`: muestra en la consola cada paso del arranque (ventana, contexto OpenGL y su controlador). Si navicraft no logra abrirse, siempre imprime un informe con el error y la causa probable, que también queda en `startup.log` (en la carpeta de configuración: `%APPDATA%\navicraft` en Windows, `~/.config/navicraft` en Linux); en Windows además lo muestra en un cuadro de diálogo.
- `--record <historia> --record-dir <carpeta>`: reproduce un recorrido guionizado por la aplicación (`dual`, `readonly`, `autocomplete`, `dba`, `transfer`) y guarda cada fotograma; [`record/record.sh`](record/record.sh) los convierte en las animaciones de «En acción», dentro de un Weston sin pantalla.
- `--help` / `--version`: lista todas las opciones con una breve descripción de cuándo pueden ayudar, o muestra la versión.
- Soluciones gráficas (todas opcionales; sin ellas nada cambia): `--srgb auto|hide|keep` (extensiones sRGB del controlador OpenGL Mesa; corrige la ventana oscura y «fantasma» en máquinas virtuales; `auto` las oculta solo en Windows), `--mesa-extensions LISTA` (`MESA_EXTENSION_OVERRIDE` directo), `--dithering on|off`, `--vsync on|off`, `--hw-accel required|preferred|off`. Vea `navicraft --help`.
- `--demo <escena>` (con `--screenshot`): se conecta a la primera conexión guardada y abre una pantalla de ejemplo (`objects`, `data`, `context`, `design`, `query`, `users`, `user-edit`, `role-edit`, `transfer`). Es lo que se usó para las capturas.

## Notas para Windows

- **Ventana oscura y «fantasma» (máquinas virtuales).** En invitados Windows cuyo controlador OpenGL es Mesa (VirtualBox, VMware, escritorio remoto) toda la ventana se dibujaba a media luminosidad, como si estuviera bloqueada. Mesa informa que soporta texturas sRGB pero las lee mal. Ahora navicraft oculta por defecto las extensiones sRGB en Windows. Si ocurriera en otra plataforma, inícielo con `--srgb hide`; si ocultarlas deja los colores mal en un equipo con controlador de video real, use `--srgb keep`. `navicraft --help` lista todas las opciones gráficas y cuándo puede ayudar cada una.
- **El túnel SSH con clave y passphrase agotaba el tiempo.** El cliente OpenSSH de Windows 10 (8.1) trata el dispositivo NUL como una terminal, así que esperaba la passphrase en una consola oculta, y además espera el `ConnectTimeout` completo antes de conectar. Ambas cosas se evitan en Windows. Además, navicraft revisa antes la clave privada: si está cifrada y no se escribió la passphrase, o el archivo no existe, lo dice al instante en vez de esperar.
- `navicraft --help` y `--version` escriben en la consola desde la que se inició (o en un cuadro de mensaje si se inició desde el Explorador).

## Traducciones

Los textos de la interfaz se escriben en español en el código, envueltos en `tr("…")`. Cada idioma adicional es un archivo en [`locales/`](locales) (`en.txt` para inglés) con pares de líneas: el texto en español y su traducción. Los archivos se incrustan en el binario (unas decenas de KB por idioma). Para agregar un idioma, copia `locales/en.txt`, traduce la segunda línea de cada par y registra el archivo en `src/i18n.rs`. `cargo test` avisa de los textos que faltan en una traducción y de las entradas que ya no se usan. Los mensajes que devuelven los servidores, SSH o el sistema no se traducen: se muestran tal cual llegan.

## Generar AppImage

```bash
./build-appimage.sh
```

El script compila la versión release, descarga `appimagetool` en `tools/` si no existe y genera `navicraft-x86_64.AppImage` (o el archivo indicado en la variable `APPIMAGE_OUTPUT`).

## Publicar una versión

Al subir una etiqueta `v*` (por ejemplo `v0.4.3`), el flujo `.github/workflows/release.yml` compila en GitHub Actions y publica la Release con los cuatro paquetes de la tabla de descargas. La descripción de la Release sale de [.github/release-notes.md](.github/release-notes.md): actualícela antes de etiquetar.

## Estructura

```
src/
  main.rs        punto de entrada
  i18n.rs        idioma de la interfaz (detección del sistema, tr())
  db.rs          acceso a bases de datos (MySQL/MariaDB y despacho a PostgreSQL y SQL Server)
  detect.rs      detección del tipo de servidor (modo «Automático»)
  backup.rs      copias de seguridad de MySQL / MariaDB: crear, extraer, restaurar
  pg.rs          soporte de PostgreSQL y volcado SQL
  mssql.rs       soporte de SQL Server y volcado SQL
  readonly.rs    detección de escrituras para conexiones de solo lectura
  users.rs       usuarios, roles y privilegios (MySQL/MariaDB)
  cnx.rs         importar y exportar conexiones (.ncx)
  settings.rs    preferencias (idioma, tema, escala, columnas, archivos recientes) y carpeta de configuración
  transfer.rs    copia de tablas entre bases/servidores, importación
  export.rs      exportación a txt, csv, json, xml, html, sql y xlsx
  fileio.rs      lectura de txt, csv y xlsx
  ssh.rs         túneles SSH con el OpenSSH del sistema
  tunnel.rs      cliente SSH integrado y proxies HTTP / SOCKS5
  models.rs      modelos de datos
  icons.rs       iconos de la interfaz
  ui/            ventanas, rejilla de datos, editores de diseño y de usuarios, asistentes, tema
locales/         traducciones de la interfaz (un archivo por idioma)
packaging/       archivos para el empaquetado (AppImage, .desktop, icono, PKGBUILD del AUR)
.github/         flujo de publicación de versiones
```

## Licencia

Doble licencia, a elección del usuario: [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE).
