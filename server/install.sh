#!/bin/sh
# Sets up a Connecticus server on a Linux VPS with systemd, then writes server.connecticus:
# open that file in the app. Safe to run again, for example to update: the key is kept.
# Usage: sudo sh install.sh [public address or domain]
set -eu
ET=2.7.2
PORT=11010
DIR=/opt/connecticus-server
CONF=/etc/connecticus/server.env

fail() { echo "$1" >&2; exit 1; }
[ "$(id -u)" = 0 ] || fail "Запустите через sudo: sudo sh install.sh"
command -v systemctl >/dev/null || fail "Нужен Linux с systemd"
[ ! -e /etc/systemd/system/connecticus-relay.service ] ||
    fail "Здесь уже работает сервер Connecticus, поставленный вручную (connecticus-relay). Ничего не меняю."

case $(uname -m) in
x86_64) arch=x86_64 sum=5778924eea15fc83f5019cbc26f578bb7d20e9e597c9306244d3561304b1329f ;;
aarch64) arch=aarch64 sum=61e122eb92a778f8128629ebf4e606ba9f16adf1ca734e0b8a120cef0cd22234 ;;
*) fail "Процессор $(uname -m) не поддерживается" ;;
esac

address=${1:-$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p')}
case $address in
'' | 10.* | 192.168.* | 127.* | 169.254.* | 172.1[6-9].* | 172.2[0-9].* | 172.3[01].* | 100.6[4-9].* | 100.[7-9][0-9].* | 100.1[01][0-9].* | 100.12[0-7].*)
    fail "Не удалось узнать внешний адрес. Укажите его: sudo sh install.sh 203.0.113.1" ;;
esac

for tool in curl unzip; do
    command -v $tool >/dev/null && continue
    command -v apt-get >/dev/null || fail "Установите $tool и запустите снова"
    apt-get update -q && apt-get install -yq curl unzip
done

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
name=easytier-linux-$arch
echo "Скачиваю EasyTier $ET…"
curl -fsSL -o "$tmp/et.zip" "https://github.com/EasyTier/EasyTier/releases/download/v$ET/$name-v$ET.zip"
echo "$sum  $tmp/et.zip" | sha256sum -c --quiet
unzip -qj "$tmp/et.zip" "$name/easytier-core" -d "$tmp"
install -d "$DIR"
install -m755 "$tmp/easytier-core" "$DIR/easytier-core"

random() { od -An -N"$1" -tx1 /dev/urandom | tr -d ' \n'; }
if [ ! -s "$CONF" ]; then
    install -d -m700 /etc/connecticus
    (umask 077 && cat >"$CONF" <<EOF
ET_NETWORK_NAME=relay-$(random 8)
ET_NETWORK_SECRET=$(random 32)
ET_RELAY_NETWORK_WHITELIST=cnct-$(random 6)-*
EOF
    )
fi
key=$(sed -n 's/^ET_RELAY_NETWORK_WHITELIST=\(.*\)\*$/\1/p' "$CONF")
[ -n "$key" ] || fail "В $CONF нет ключа"

cat >/etc/systemd/system/connecticus-server.service <<EOF
[Unit]
Description=Connecticus server (EasyTier)
After=network-online.target
Wants=network-online.target

[Service]
EnvironmentFile=$CONF
ExecStart=$DIR/easytier-core --hostname relay --no-tun true \\
  --listeners tcp://0.0.0.0:$PORT udp://0.0.0.0:$PORT \\
  --rpc-portal 127.0.0.1:15888 --disable-upnp true \\
  --foreign-relay-bps-limit 6000000 --console-log-level warn
Restart=always
RestartSec=5

DynamicUser=yes
StateDirectory=connecticus-server
WorkingDirectory=/var/lib/connecticus-server
Environment=HOME=/var/lib/connecticus-server
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
# Other services on this host come first.
MemoryMax=300M
CPUQuota=60%
CPUWeight=20
Nice=10

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable -q connecticus-server
systemctl restart connecticus-server

if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
    ufw allow $PORT >/dev/null
elif command -v firewall-cmd >/dev/null && firewall-cmd -q --state; then
    firewall-cmd -q --permanent --add-port=$PORT/tcp --add-port=$PORT/udp
    firewall-cmd -q --reload
fi

sleep 3
systemctl is-active -q connecticus-server || fail "Сервер не запустился: journalctl -u connecticus-server"

(umask 077 && printf '# Откройте этот файл в Connecticus\nserver = %s:%s\nkey = %s\n' "$address" "$PORT" "$key" >server.connecticus)
[ -z "${SUDO_UID:-}" ] || chown "$SUDO_UID:${SUDO_GID:-$SUDO_UID}" server.connecticus
echo
echo "Сервер работает. Настройки для приложения сохранены в $(pwd)/server.connecticus:"
echo
cat server.connecticus
echo
echo "Если у хостера есть свой брандмауэр, откройте в нём порт $PORT для TCP и UDP."
