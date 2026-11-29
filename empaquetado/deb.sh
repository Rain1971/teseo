#!/usr/bin/env bash
# Construye el paquete .deb de Teseo en target/debian/.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(dpkg --print-architecture)
RAIZ=target/debian/teseo_${VERSION}_${ARCH}
DEB=target/debian/teseo_${VERSION}_${ARCH}.deb

cargo build --release

rm -rf "$RAIZ"
install -Dm755 target/release/teseo            "$RAIZ/usr/bin/teseo"
install -Dm644 empaquetado/teseo.desktop        "$RAIZ/usr/share/applications/teseo.desktop"
install -Dm644 empaquetado/es.teseo.Teseo.svg "$RAIZ/usr/share/icons/hicolor/scalable/apps/es.teseo.Teseo.svg"
install -Dm644 empaquetado/fuentes/MesloLGS-NF-Regular.ttf "$RAIZ/usr/share/fonts/truetype/teseo/MesloLGS-NF-Regular.ttf"
install -Dm644 empaquetado/fuentes/LEEME.md "$RAIZ/usr/share/doc/teseo/fuentes/LEEME.md"
install -Dm644 -t "$RAIZ/usr/share/doc/teseo/fuentes/" empaquetado/fuentes/LICENCIA-*
install -Dm644 LICENSE                          "$RAIZ/usr/share/doc/teseo/copyright"
install -Dm644 README.md                        "$RAIZ/usr/share/doc/teseo/README.md"

# Dependencias de bibliotecas calculadas a partir del binario.
mkdir -p "$RAIZ/DEBIAN" target/debian/shlibs/debian
printf 'Source: teseo\n\nPackage: teseo\nArchitecture: any\n' > target/debian/shlibs/debian/control
DEPENDS=$(cd target/debian/shlibs && dpkg-shlibdeps -O "../../../$RAIZ/usr/bin/teseo" 2>/dev/null \
          | sed -n 's/^shlibs:Depends=//p')

TAM=$(du -sk "$RAIZ/usr" | cut -f1)
cat > "$RAIZ/DEBIAN/control" <<EOF
Package: teseo
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: Rafael Salas <61752351+Rain1971@users.noreply.github.com>
Installed-Size: $TAM
Depends: $DEPENDS
Recommends: fonts-jetbrains-mono, gvfs-backends, gvfs-fuse, nmap, poppler-utils, 7zip | p7zip-full, papirus-icon-theme
Homepage: https://github.com/Rain1971/teseo
Description: navegador de archivos de cristal para Hyprland, GNOME y KDE
 Doble panel con copia y movimiento, vista rápida con la barra
 espaciadora, etiquetas de colores, servidores SFTP, montaje de
 unidades de red, escáner de red visual y explorador MQTT.
EOF

cat > "$RAIZ/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
command -v update-desktop-database >/dev/null && update-desktop-database -q /usr/share/applications || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
command -v fc-cache >/dev/null && fc-cache -f /usr/share/fonts/truetype/teseo || true
EOF
cp "$RAIZ/DEBIAN/postinst" "$RAIZ/DEBIAN/postrm"
chmod 755 "$RAIZ/DEBIAN/postinst" "$RAIZ/DEBIAN/postrm"

fakeroot dpkg-deb --build -Zxz "$RAIZ" "$DEB"
echo "$DEB"
