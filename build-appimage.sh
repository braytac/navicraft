#!/usr/bin/env bash
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")" && pwd)"
APPIMAGE_DIR="${APP_DIR}/target/AppDir"
# Architecture of the AppImage: that of the machine (x86_64, aarch64), or ARCH=... to force it.
ARCH="${ARCH:-$(uname -m)}"
case "${ARCH}" in
    x86_64|aarch64) ;;
    arm64) ARCH=aarch64 ;;
    *) echo "Arquitectura no soportada: ${ARCH}" >&2; exit 1 ;;
esac
OUTPUT="${APPIMAGE_OUTPUT:-${APP_DIR}/navicraft-${ARCH}.AppImage}"
TOOL="${APPIMAGETOOL:-${APP_DIR}/tools/appimagetool-${ARCH}.AppImage}"
TOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${ARCH}.AppImage"

# 1) Optimised build of the program
echo ">> Compilando navicraft (release)..."
(cd "${APP_DIR}" && cargo build --release)

# 2) appimagetool (downloaded once into app/tools/ when missing or empty)
if [ ! -x "${TOOL}" ] || [ ! -s "${TOOL}" ]; then
    echo ">> Descargando appimagetool..."
    mkdir -p "$(dirname "${TOOL}")"
    curl -fL --retry 3 -o "${TOOL}.part" "${TOOL_URL}"
    mv "${TOOL}.part" "${TOOL}"
    chmod +x "${TOOL}"
fi

rm -rf "${APPIMAGE_DIR}"
mkdir -p "${APPIMAGE_DIR}/usr/bin" \
         "${APPIMAGE_DIR}/usr/share/applications" \
         "${APPIMAGE_DIR}/usr/share/icons/hicolor/256x256/apps" \
         "${APPIMAGE_DIR}/usr/share/icons/hicolor/scalable/apps"

cp "${APP_DIR}/target/release/navicraft" "${APPIMAGE_DIR}/usr/bin/navicraft"
chmod 755 "${APPIMAGE_DIR}/usr/bin/navicraft"

cp "${APP_DIR}/packaging/AppRun" "${APPIMAGE_DIR}/AppRun"
chmod 755 "${APPIMAGE_DIR}/AppRun"

cp "${APP_DIR}/packaging/navicraft.desktop" "${APPIMAGE_DIR}/navicraft.desktop"
cp "${APP_DIR}/packaging/navicraft.desktop" "${APPIMAGE_DIR}/usr/share/applications/navicraft.desktop"

cp "${APP_DIR}/packaging/navicraft.png" "${APPIMAGE_DIR}/navicraft.png"
cp "${APP_DIR}/packaging/navicraft.png" "${APPIMAGE_DIR}/.DirIcon"
cp "${APP_DIR}/packaging/navicraft.png" "${APPIMAGE_DIR}/usr/share/icons/hicolor/256x256/apps/navicraft.png"
cp "${APP_DIR}/packaging/navicraft.svg" "${APPIMAGE_DIR}/navicraft.svg"
cp "${APP_DIR}/packaging/navicraft.svg" "${APPIMAGE_DIR}/usr/share/icons/hicolor/scalable/apps/navicraft.svg"

desktop-file-validate "${APPIMAGE_DIR}/navicraft.desktop"

if [ ! -x "${TOOL}" ]; then
    echo "appimagetool no encontrado en ${TOOL}" >&2
    exit 1
fi

ARCH="${ARCH}" APPIMAGE_EXTRACT_AND_RUN=1 "${TOOL}" "${APPIMAGE_DIR}" "${OUTPUT}"
chmod +x "${OUTPUT}"
ls -lh "${OUTPUT}"
