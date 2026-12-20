## Novedades de la versión 0.4.5 · What's new in 0.4.5

### SQL Server — nuevo motor
- navicraft ya se conecta a **Microsoft SQL Server** (protocolo TDS, en Rust puro, sin controladores ni programas externos).
- Bases de datos, esquemas, tablas, vistas, procedimientos, funciones y triggers; edición en la cuadrícula de datos, consultas, estructura de la tabla con su DDL, crear / renombrar / copiar tablas y bases de datos, y mantenimiento (estadísticas, CHECKTABLE, reconstrucción de índices).
- **Volcado SQL propio**: lotes `GO`, `IDENTITY_INSERT`, literales binarios y de fecha ISO, y claves foráneas y triggers después de los datos.
- Importa conexiones `.ncx` de tipo SQLSERVER / MSSQL.
- Limitación: la transferencia de datos entre servidores aún no admite SQL Server; el programa lo avisa y sugiere exportar / importar o usar un volcado.
- Nota técnica: `CREATE VIEW / PROCEDURE / FUNCTION / TRIGGER` se ejecutan como lotes simples, porque `sp_executesql` los rechaza.

### Detección automática del tipo de servidor
- El tipo de servidor «**Automático (detectar)**» es ahora el valor por defecto de las conexiones nuevas: navicraft pregunta al servidor qué es **antes de iniciar sesión** (sin usar la contraseña) y reconoce MySQL, MariaDB, PostgreSQL y SQL Server.
- Con el puerto vacío prueba los estándar (3306, 5432, 1433) y guarda el que responde.
- El resultado se recuerda, se muestra con su icono y se vuelve a detectar si cambian el servidor, el puerto o el túnel. Funciona a través de túneles SSH y proxies; un host `servidor\INSTANCIA` se toma como SQL Server.
- MySQL y MariaDB aparecen por separado en la lista de tipos y en *Archivo → Nueva conexión*.
- **Corrección:** un nombre de host con varias direcciones (`localhost` → `::1`, `127.0.0.1`) fallaba si el servidor escuchaba solo en una de ellas, porque el controlador de MySQL probaba solo la primera. Ahora se usa la dirección que responde.

### SSH: cliente propio y proxies HTTP / SOCKS5
- **Cliente SSH integrado**: igual en Linux, macOS y Windows, sin programas externos. Usa el agente SSH, la clave elegida o las de `~/.ssh`; la passphrase nunca se escribe en disco. `known_hosts` se lee y actualiza sin `ssh-keygen` ni `ssh-keyscan`.
- **Cliente por conexión**: el OpenSSH del sistema (por defecto si está instalado, con todas las opciones de `~/.ssh/config`) o el integrado. Si no hay OpenSSH, su opción aparece deshabilitada y las conexiones que lo usaban pasan al integrado con un aviso.
- **Proxy HTTP (CONNECT) y SOCKS5** por conexión (pestaña *HTTP*). Con el túnel SSH activo, el proxy lleva hasta el servidor SSH.

### PostgreSQL: volcado SQL propio
- Antes usaba el volcado genérico; ahora genera `CREATE SCHEMA`, columnas de identidad reales (`ALWAYS` / `BY DEFAULT`, con `OVERRIDING SYSTEM VALUE`), secuencias de columnas `serial` avanzadas con `setval`, `money` como `numeric` y claves foráneas después de los datos. El volcado se recarga sin errores, incluso dos veces.

### Interfaz
- **Panel doble (F3):** cada panel tiene sus propias pestañas y lo que se abre va al panel activo (clic en un panel o F6 para cambiar; F3 cierra el otro). Los atajos del editor actúan solo en el panel activo.
- **Tab / Shift+Tab** sangran o quitan sangría a las líneas seleccionadas en los editores de SQL, objetos y triggers, en lugar de reemplazar la selección.
- **Botón sol / luna** en la barra para cambiar entre tema claro y oscuro, y **deslizador de escala** (100 % a 175 %, de 5 en 5 %, también con la rueda del ratón) en la barra de estado; ambos se guardan. El avatar de perfil desaparece.
- Sin conexión abierta, los botones de la barra y sus atajos (Ctrl+Q, F3, F6) quedan deshabilitados; F3 sigue pudiendo cerrar el panel doble.
- Al cerrar una conexión o eliminar una base de datos se cierran sus pestañas en ambos paneles.

---

- **SQL Server (new engine):** pure-Rust TDS driver. Databases, schemas, tables, views, procedures, functions and triggers; grid editing, queries, table structure with DDL, create / rename / copy, and maintenance (statistics, CHECKTABLE, index rebuild). Dedicated SQL dump (`GO` batches, `IDENTITY_INSERT`, foreign keys and triggers after the data). `.ncx` import of SQLSERVER / MSSQL connections. Data transfer between servers does not support SQL Server yet.
- **Automatic server detection:** the default for new connections. The server is identified by its protocol before logging in (no password used) as MySQL, MariaDB, PostgreSQL or SQL Server; with an empty port 3306, 5432 and 1433 are tried. Remembered, re-detected when host, port or tunnel change, and it works through SSH tunnels and proxies. MySQL and MariaDB are listed apart.
- **Fix:** a host name with several addresses (`localhost` → `::1`, `127.0.0.1`) failed when the server listened on only one of them; the address that answers is now used.
- **Built-in SSH client and proxies:** same on every system, no external program, passphrase never written to disk. Choose per connection between the system OpenSSH and the built-in client. HTTP (CONNECT) and SOCKS5 proxy per connection.
- **PostgreSQL SQL dump:** dedicated, with `CREATE SCHEMA`, real identity columns, sequences advanced with `setval` and foreign keys after the data; it reloads cleanly, twice.
- **Interface:** tabs per panel in the double panel (F3), Tab / Shift+Tab indent in the editors, sun / moon theme toggle and scale slider (100 % to 175 %, in steps of 5 %, also with the mouse wheel; both saved), toolbar and shortcuts disabled without a connection, and a closed connection or dropped database closes its tabs in both panels.

---

### Paquetes · Packages

- **Ubuntu 22.04+** (glibc 2.35+): `…-x86_64-ubuntu22.04.AppImage`
- **Ubuntu 22.04+ ARM64** (Raspberry Pi 4/5, servidores ARM): `…-aarch64-ubuntu22.04.AppImage`
- **Arch Linux**: `…-x86_64-archlinux.AppImage` · AUR: `yay -S navicraft-bin`
- **Windows 10/11 (64-bit)**, portable: `…-windows-x64-portable.zip`
- **macOS** (Apple Silicon): `….dmg` · **macOS** (Intel): `…-intel.dmg` (not signed by Apple: the first time, right click → Open)

Linux: `chmod +x navicraft-*.AppImage && ./navicraft-*.AppImage`
