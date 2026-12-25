#!/bin/sh
# Crea AstroDesk-linux-amd64.deb e AstroDesk-linux-x86_64.AppImage (su Ubuntu 24.04).
#   sh packaging/linux/build-packages.sh VERSIONE BINARIO CARTELLA_USCITA
# Variabili: APPIMAGETOOL e RUNTIME (percorsi dei file scaricati),
#            THIRD_PARTY (facoltativa, elenco delle licenze da mettere nel .deb)
set -eu

[ $# -eq 3 ] || { echo "uso: $0 VERSIONE BINARIO CARTELLA_USCITA" >&2; exit 2; }
version=$1
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
bin=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
mkdir -p "$3"
out=$(cd "$3" && pwd)
: "${APPIMAGETOOL:?manca APPIMAGETOOL}" "${RUNTIME:?manca RUNTIME}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# mktemp crea cartelle 700: nel pacchetto devono essere leggibili da tutti
umask 022

# File comuni ai due pacchetti
fill() {
  install -Dm755 "$bin" "$1/usr/bin/astrodesk"
  install -Dm644 "$here/astrodesk.desktop" "$1/usr/share/applications/astrodesk.desktop"
  install -Dm644 "$root/crates/app/assets/icon.png" "$1/usr/share/icons/hicolor/256x256/apps/astrodesk.png"
}

# --- .deb ---
deb=$work/deb
mkdir -m 755 "$deb"
fill "$deb"
install -Dm644 "$root/LICENSE" "$deb/usr/share/doc/astrodesk/copyright"
if [ -n "${THIRD_PARTY:-}" ]; then
  install -Dm644 "$THIRD_PARTY" "$deb/usr/share/doc/astrodesk/THIRD_PARTY_LICENSES.txt"
fi

# Librerie collegate all'eseguibile, con la versione minima: le calcola Debian
mkdir "$work/debian"
touch "$work/debian/control"
found=$(cd "$work" && dpkg-shlibdeps -O "$deb/usr/bin/astrodesk")
linked=$(printf '%s\n' "$found" | sed -n 's/^shlibs:Depends=//p')
[ -n "$linked" ] || { echo "dpkg-shlibdeps non ha trovato dipendenze" >&2; exit 1; }

# Librerie principali e quelle caricate solo all'avvio (dlopen), che dpkg-shlibdeps non vede.
# curl serve agli aggiornamenti.
extra="libpipewire-0.3-0t64 | libpipewire-0.3-0, libasound2t64 | libasound2, libxcb1, libxkbcommon0, \
libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2, libwayland-client0, \
libwayland-cursor0, libwayland-egl1, libegl1, libgl1, curl"

mkdir -m 755 "$deb/DEBIAN"
cat > "$deb/DEBIAN/control" <<EOF
Package: astrodesk
Version: $version
Architecture: amd64
Maintainer: astroplanet04 <astroplanet04@users.noreply.github.com>
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: $linked, $extra
Recommends: libvulkan1, mesa-vulkan-drivers, xdg-desktop-portal
Section: net
Priority: optional
Homepage: https://github.com/astroplanet04/AstroDesk
Description: Remote desktop with no server to run
 See and control another computer running Windows, macOS or Linux,
 on the local network or from anywhere with an ID (optional own relay).
EOF
dpkg-deb --root-owner-group --build "$deb" "$out/AstroDesk-linux-amd64.deb"

# --- AppImage ---
appdir=$work/AstroDesk.AppDir
mkdir -m 755 "$appdir"
fill "$appdir"
install -m 755 "$here/AppRun" "$appdir/AppRun"
install -m 644 "$here/astrodesk.desktop" "$appdir/astrodesk.desktop"
install -m 644 "$root/crates/app/assets/icon.png" "$appdir/astrodesk.png"
ln -s astrodesk.png "$appdir/.DirIcon"
# Sui runner non c'è FUSE 2: appimagetool si estrae e parte
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL" --no-appstream --runtime-file "$RUNTIME" \
  "$appdir" "$out/AstroDesk-linux-x86_64.AppImage"
chmod 755 "$out/AstroDesk-linux-x86_64.AppImage"
