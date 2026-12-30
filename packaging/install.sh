#!/bin/sh
# Installs into /opt/connecticus. Asks for root once; the app itself runs as a normal user.
set -eu
cd "$(dirname "$0")"
[ "$(id -u)" = 0 ] || exec sudo sh ./install.sh
command -v setcap >/dev/null || { echo "Нужна команда setcap (пакет libcap или libcap2-bin)" >&2; exit 1; }
I=/usr/share/icons/hicolor
install -d /opt/connecticus /usr/local/bin /usr/share/applications $I/scalable/apps $I/256x256/apps /usr/share/mime/packages /usr/share/licenses/connecticus
install -m755 connecticus easytier-core easytier-cli /opt/connecticus/
setcap cap_net_admin,cap_net_raw+ep /opt/connecticus/easytier-core
install -m644 connecticus.desktop /usr/share/applications/
install -m644 connecticus.svg $I/scalable/apps/
install -m644 connecticus.png $I/256x256/apps/
install -m644 connecticus-mime.xml /usr/share/mime/packages/connecticus.xml
install -m644 licenses/* /usr/share/licenses/connecticus/
update-mime-database /usr/share/mime 2>/dev/null || true
update-desktop-database -q /usr/share/applications 2>/dev/null || true
gtk-update-icon-cache -qtf $I 2>/dev/null || true
ln -sf /opt/connecticus/connecticus /usr/local/bin/connecticus
echo "Готово. Запустите Connecticus из меню приложений."
