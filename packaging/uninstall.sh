#!/bin/sh
set -eu
[ "$(id -u)" = 0 ] || exec sudo sh "$0"
rm -f /opt/connecticus/connecticus /opt/connecticus/easytier-core /opt/connecticus/easytier-cli
rmdir /opt/connecticus 2>/dev/null || true
rm -f /usr/share/applications/connecticus.desktop /usr/local/bin/connecticus
rm -f /usr/share/icons/hicolor/scalable/apps/connecticus.svg /usr/share/icons/hicolor/256x256/apps/connecticus.png /usr/share/mime/packages/connecticus.xml
rm -rf /usr/share/licenses/connecticus
update-mime-database /usr/share/mime 2>/dev/null || true
echo "Connecticus удалён."
