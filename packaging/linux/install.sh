#!/bin/sh
# Installa AstroDesk per l'utente corrente (niente sudo): ./install.sh
set -e
cd "$(dirname "$0")"
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
install -m 755 astrodesk ~/.local/bin/astrodesk
install -m 644 astrodesk.png ~/.local/share/icons/hicolor/256x256/apps/astrodesk.png
sed "s|^Exec=.*|Exec=$HOME/.local/bin/astrodesk|" astrodesk.desktop > ~/.local/share/applications/astrodesk.desktop
echo "AstroDesk installato: lo trovi nel menu delle applicazioni."
