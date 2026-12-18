## navicraft 0.4.4

### Corregido en Windows / Fixed on Windows

- **Ventana oscura y «fantasma» (máquinas virtuales).** En Windows con controlador OpenGL Mesa (VirtualBox, VMware, escritorio remoto) toda la ventana se dibujaba a media luminosidad y parecía bloqueada. Mesa informa que soporta texturas sRGB pero las lee mal; ahora se ocultan esas extensiones por defecto en Windows. Linux y macOS no cambian.
- **Túnel SSH con clave privada y passphrase: «Tiempo de espera agotado».** El cliente OpenSSH de Windows 10 (8.1) trataba la entrada vacía como una terminal y esperaba la passphrase en una consola oculta, y además esperaba el `ConnectTimeout` completo antes de conectar. Ambas cosas se evitan en Windows.
- **Aviso de passphrase.** Antes de abrir el túnel se comprueba la clave privada: si está cifrada y no se escribió la passphrase, o el archivo no existe, se avisa al instante en vez de esperar. Si el tiempo se agota, el mensaje incluye lo que dijo ssh.

- **Dim, "ghosted" window (virtual machines).** On Windows with a Mesa OpenGL driver (VirtualBox, VMware, remote desktop) the whole window was drawn at half brightness and looked locked. Mesa reports sRGB texture support but samples those textures wrongly; the sRGB extensions are now hidden by default on Windows. Linux and macOS are unchanged.
- **SSH tunnel with a private key and passphrase: "Timed out".** The OpenSSH client of Windows 10 (8.1) treated the empty input as a terminal and waited for the passphrase on a hidden console, and it also waited the whole `ConnectTimeout` before connecting. Both are worked around on Windows.
- **Passphrase warning.** The private key is checked before the tunnel starts: an encrypted key with no passphrase, or a missing file, is reported at once instead of waiting. On a timeout the message now includes what ssh said.

### Nuevo / New: opciones de línea de comandos / command-line options

Todas opcionales; sin ellas nada cambia. / All optional; without them nothing changes.

`--help`, `--version`, `--srgb auto|hide|keep`, `--mesa-extensions LISTA`, `--dithering on|off`, `--vsync on|off`, `--hw-accel required|preferred|off`.
`navicraft --help` explica cada una y cuándo puede ayudar. / `navicraft --help` explains each one and when it can help.

### Paquetes / Packages

- **Ubuntu 22.04 o posterior** (glibc 2.35+): `navicraft-0.4.4-x86_64-ubuntu22.04.AppImage`
- **Arch Linux** (glibc reciente): `navicraft-0.4.4-x86_64-archlinux.AppImage`
- **Windows 10/11 (64 bits)**, portable: `navicraft-0.4.4-windows-x64-portable.zip`
- **macOS** (Apple Silicon): `navicraft-0.4.4.dmg` (sin firma de Apple: la primera vez, clic derecho → Abrir)

En Linux: `chmod +x navicraft-*.AppImage && ./navicraft-*.AppImage`