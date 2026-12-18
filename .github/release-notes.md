## Novedades de la versión 0.4.4 · What's new in 0.4.4

### Windows: ventana oscura y «fantasma» en máquinas virtuales — corrección
- **Antes:** en Windows con controlador OpenGL de Mesa (invitados de VirtualBox o VMware, algunos escritorios remotos) toda la ventana se dibujaba a media luminosidad, con el texto «fantasma», como si el programa estuviera bloqueado. En realidad respondía: solo se veía mal.
- **Causa:** Mesa informa que soporta texturas sRGB, pero las lee mal, y los colores sólidos salían a la mitad de su valor.
- **Ahora:** en Windows se ocultan por defecto las extensiones sRGB del controlador (equivale a `MESA_EXTENSION_OVERRIDE`), y la ventana se ve normal. En Linux y macOS no cambia nada.

### Túnel SSH con clave privada y passphrase (Windows) — corrección
- **Antes:** con método «clave pública», clave privada con passphrase y la passphrase correcta, el túnel terminaba con *«Tiempo de espera agotado al abrir el túnel SSH.»*, mientras que en Linux, con la misma configuración, funcionaba.
- **Causas** (ambas del cliente OpenSSH 8.1 que trae Windows 10): trata el dispositivo `NUL` como una terminal, así que no usaba el ayudante de passphrase (`SSH_ASKPASS`) y la esperaba en una consola oculta; y espera el `ConnectTimeout` completo antes de conectar, aunque el servidor responda al instante.
- **Ahora:** en Windows ssh arranca con una entrada que no es terminal y sin `ConnectTimeout` (el límite de espera lo impone navicraft). El túnel abre en menos de un segundo.
- **Aviso inmediato:** antes de abrir el túnel se revisa la clave privada. Si está cifrada (formato PEM antiguo, PKCS#8 u OpenSSH) y no se escribió la passphrase, o si el archivo no existe, el mensaje lo dice al instante: *«La clave privada está protegida con passphrase y no se indicó ninguna. Escríbela en la pestaña SSH»*.
- Si aun así se agota el tiempo, el mensaje incluye lo que respondió ssh, para ver dónde se quedó.

### Nuevas opciones de línea de comandos
Todas son opcionales: sin ellas navicraft se comporta como siempre. Sirven para resolver problemas gráficos en otra máquina o plataforma sin esperar una nueva versión.
- **`--help`** / **`-h`**: lista todas las opciones con una breve descripción de qué hace cada una y en qué casos puede ayudar (en español o en inglés según el idioma). Escribe en la consola desde la que se lanzó o, si se inició desde el Explorador, en un cuadro de diálogo.
- **`--version`** / **`-V`**: muestra la versión.
- **`--srgb auto|hide|keep`**: qué hacer con las extensiones sRGB de Mesa. `auto` (por defecto) las oculta solo en Windows; `hide` las oculta en cualquier plataforma (ventana oscura o con texto fantasma); `keep` nunca las toca.
- **`--mesa-extensions LISTA`**: valor directo de `MESA_EXTENSION_OVERRIDE`, para controladores donde fallan otras extensiones.
- **`--dithering on|off`**: tramado de los colores finales (por defecto `on`); `off` si los degradados se ven con ruido.
- **`--vsync on|off`**: espera al refresco de la pantalla (por defecto `off`); `on` si se ven cortes en la imagen.
- **`--hw-accel required|preferred|off`**: uso de la tarjeta gráfica al crear el contexto OpenGL (por defecto `preferred`); `off` pide un renderizador por software si el controlador de video está dañado.
- Cada arranque anota en `startup.log` las opciones usadas, y un valor no válido se ignora con un aviso allí.

---

- **Windows, dim and "ghosted" window (virtual machines): fixed.** On Windows with a Mesa OpenGL driver (VirtualBox / VMware guests, some remote desktops) the whole window was drawn at half brightness, as if locked. Mesa reports sRGB texture support but samples those textures wrongly; the sRGB extensions are now hidden by default on Windows. Linux and macOS are unchanged.
- **SSH tunnel with a private key and passphrase on Windows: fixed.** It ended with *"Timed out opening the SSH tunnel"* even with the right passphrase. The OpenSSH 8.1 of Windows 10 treats `NUL` as a terminal (it skipped the passphrase helper and waited on a hidden console) and waits the whole `ConnectTimeout` before connecting; both are worked around, and the tunnel now opens in under a second.
- **Passphrase warning:** the private key is checked before the tunnel starts; an encrypted key with no passphrase, or a missing file, is reported at once. On a timeout the message now includes what ssh said.
- **New command-line options (all optional):** `--help`, `--version`, `--srgb auto|hide|keep`, `--mesa-extensions LIST`, `--dithering on|off`, `--vsync on|off`, `--hw-accel required|preferred|off`. `navicraft --help` explains what each does and when it can help.

---

### Paquetes · Packages

- **Ubuntu 22.04+** (glibc 2.35+): `…-x86_64-ubuntu22.04.AppImage`
- **Arch Linux**: `…-x86_64-archlinux.AppImage` · AUR: `yay -S navicraft-bin`
- **Windows 10/11 (64-bit)**, portable: `…-windows-x64-portable.zip`
- **macOS** (Apple Silicon): `….dmg` (not signed by Apple: the first time, right click → Open)

Linux: `chmod +x navicraft-*.AppImage && ./navicraft-*.AppImage`