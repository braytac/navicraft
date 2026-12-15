# AUR packages

- `navicraft-bin/`: installs the prebuilt binary of the Arch Linux AppImage of the release (fast, no compiler needed).
- `navicraft/`: builds from the release source with Cargo.

Local install: `cd navicraft-bin && makepkg -si` (or `cd navicraft && makepkg -si`).

## Updating for a new release

1. Change `pkgver` (and reset `pkgrel=1`) in both `PKGBUILD` files.
2. Update the checksums: `updpkgsums` (from `pacman-contrib`), or `makepkg -g`.
3. Regenerate the metadata: `makepkg --printsrcinfo > .SRCINFO`.

## Publishing to the AUR

Needs an account on https://aur.archlinux.org with your SSH public key. For each package:

```bash
git clone ssh://aur@aur.archlinux.org/navicraft-bin.git
cp packaging/aur/navicraft-bin/{PKGBUILD,.SRCINFO} navicraft-bin/
cd navicraft-bin && git add PKGBUILD .SRCINFO && git commit -m "navicraft-bin <version>" && git push
```
