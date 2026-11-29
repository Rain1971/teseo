#!/usr/bin/env bash
# Compila e instala Teseo para el usuario actual y lo deja como
# navegador de archivos de Hyprland y del sistema (carpetas).
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release

BIN="$HOME/.local/bin"
mkdir -p "$BIN" "$HOME/.local/share/applications"
if [ -f "$BIN/teseo" ]; then
    cp -f "$BIN/teseo" "$BIN/teseo.anterior"
fi
# Copia y renombrado: funciona aunque Teseo esté abierto.
install -m755 target/release/teseo "$BIN/teseo.nuevo"
mv -f "$BIN/teseo.nuevo" "$BIN/teseo"

# Ruta completa: Hyprland y los lanzadores no siempre tienen ~/.local/bin en el PATH.
sed "s|^Exec=teseo|Exec=$BIN/teseo|" empaquetado/teseo.desktop > "$HOME/.local/share/applications/teseo.desktop"
install -Dm644 empaquetado/es.teseo.Teseo.svg "$HOME/.local/share/icons/hicolor/scalable/apps/es.teseo.Teseo.svg"
gtk-update-icon-cache -q -t "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
# Fuente de los iconos, si no está ya en el sistema.
if [ -z "$(fc-list 'MesloLGS NF' 2>/dev/null)" ]; then
    install -Dm644 empaquetado/fuentes/MesloLGS-NF-Regular.ttf "$HOME/.local/share/fonts/teseo/MesloLGS-NF-Regular.ttf"
    fc-cache -f "$HOME/.local/share/fonts/teseo" 2>/dev/null || true
fi
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
xdg-mime default teseo.desktop inode/directory

# Hyprland: SUPER+E abre Teseo.
CONF="$HOME/.config/hypr/hyprland.conf"
if [ -f "$CONF" ] && grep -qE '^\$fileManager\s*=' "$CONF" && ! grep -qE '^\$fileManager\s*=\s*\S*/teseo\b' "$CONF"; then
    [ -f "$CONF.antes-teseo" ] || cp "$CONF" "$CONF.antes-teseo"
    sed -i -E "s|^\\\$fileManager(\\s*)=.*|\\\$fileManager\\1= $BIN/teseo|" "$CONF"
    hyprctl reload >/dev/null 2>&1 || true
fi

echo "Teseo instalado en $BIN/teseo"
