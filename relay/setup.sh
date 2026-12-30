#!/usr/bin/env bash
# VoidConnect relay for Linux. Installs everything, and starts it now and with every boot:
#   sudo bash "VoidConnect Relay Linux Setup.sh"
# build.ps1 fills in the first lines and appends the source code. Contains the key of the relay, so keep it private.
# update.sh runs it again with a newer source. Then everything that was set up stays.
set -euo pipefail
key='@KEY@'
name='@RELAY@'
update_key='@UPDATE@'
build='@BUILD@'
source=${VOIDCONNECT_SOURCE:-}
main=/usr/local/bin/voidconnect-relay
data=/var/lib/voidconnect-relay
lib=/usr/local/lib/voidconnect-relay
stop() { echo; echo "Stopped: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

[ "$(id -u)" = 0 ] || stop "please start it with sudo."
if [ -n "$source" ]; then build=$VOIDCONNECT_BUILD
else [[ $key =~ ^[A-Z2-9]{4}(-[A-Z2-9]{4}){3}$ ]] || stop "there is no key in this file. Use the one build.ps1 made."; fi
command -v systemctl >/dev/null || stop "this needs a Linux with systemd."
work=$(mktemp -d "${TMPDIR:-/var/tmp}/voidconnect.XXXXXX")
trap 'rm -rf "$work"' EXIT

step "Tools"
if ! command -v cc >/dev/null || ! command -v curl >/dev/null; then
  if command -v apt-get >/dev/null; then apt-get update -q; DEBIAN_FRONTEND=noninteractive apt-get install -y -q gcc libc6-dev curl ca-certificates
  elif command -v dnf >/dev/null; then dnf install -y gcc curl ca-certificates
  elif command -v pacman >/dev/null; then pacman -Sy --needed --noconfirm gcc curl ca-certificates
  elif command -v zypper >/dev/null; then zypper -n install gcc curl ca-certificates
  else stop "install gcc and curl, then start this again."; fi
fi
# Rust is only needed for building, so it lives in the temporary folder and disappears with it.
export RUSTUP_HOME=$work/rustup CARGO_HOME=$work/cargo CARGO_TARGET_DIR=$work/target RUSTUP_INIT_SKIP_PATH_CHECK=yes VOIDCONNECT_BUILD=$build
curl --proto '=https' --tlsv1.2 -fsSL https://static.rust-lang.org/rustup/rustup-init.sh -o "$work/rustup.sh"
sh "$work/rustup.sh" -y -q --profile minimal --default-toolchain stable --no-modify-path

step "Building the relay"
mkdir "$work/source"
if [ -n "$source" ]; then tar -xzf "$source" -C "$work/source"; else sed '1,/^__SOURCE__$/d' "$0" | base64 -d | tar -xz -C "$work/source"; fi
(cd "$work/source" && "$work/cargo/bin/cargo" build --release --locked -p vc-relay)

step "Installing"
id voidconnect-relay >/dev/null 2>&1 || useradd --system --no-create-home --home-dir "$data" --shell "$(command -v nologin || echo /bin/false)" voidconnect-relay
[ ! -f "$main" ] || cp -f "$main" "$main.old"
systemctl stop voidconnect-relay 2>/dev/null || true
install -m 755 "$work/target/release/voidconnect-relay" "$main"
install -d -m 700 -o voidconnect-relay -g voidconnect-relay "$data"
install -d -m 755 "$lib"
install -m 755 "$work/source/relay/update.sh" "$lib/update.sh"
if [ -z "$source" ]; then
  (umask 077; printf '%s\n' "$key" > "$data/key")
  chown voidconnect-relay:voidconnect-relay "$data/key"
  printf '%s\n' "$update_key" > "$lib/update.key"
  rm -f "$lib/skip"
fi
cat > /etc/systemd/system/voidconnect-relay.service <<UNIT
[Unit]
Description=VoidConnect relay
Wants=network-online.target
After=network-online.target

[Service]
User=voidconnect-relay
ExecStart=$main $data
# It prints the key, which doesn't belong in the system log.
StandardOutput=null
Restart=always
RestartSec=3
# For the ports of web sites, which every network lets through.
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
LimitNOFILE=16384
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
ReadWritePaths=$data

[Install]
WantedBy=multi-user.target
UNIT
cat > /etc/systemd/system/voidconnect-relay-update.service <<UNIT
[Unit]
Description=Update of the VoidConnect relay

[Service]
Type=oneshot
ExecStart=$lib/update.sh
Nice=10
UNIT
cat > /etc/systemd/system/voidconnect-relay-update.timer <<UNIT
[Unit]
Description=Looks for updates of the VoidConnect relay

[Timer]
OnBootSec=15min
OnUnitInactiveSec=6h
RandomizedDelaySec=30min

[Install]
WantedBy=timers.target
UNIT
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  for p in 47801/udp 47810:48009/udp 443/udp 443/tcp 80/tcp 47801/tcp; do ufw allow $p; done
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --permanent --add-port={47801/udp,47810-48009/udp,443/udp,443/tcp,80/tcp,47801/tcp}; firewall-cmd --reload
fi

# A web server that already has the ports 80 and 443 passes our name on. Its other sites aren't touched.
site=/etc/nginx/conf.d/voidconnect.conf
if [ -z "$source" ] && [ ! -f "$site" ] && command -v nginx >/dev/null && [ -d /etc/nginx/conf.d ] && nginx -t >/dev/null 2>&1; then
  step "Web server"
  if nginx -T 2>/dev/null | grep -E '^\s*server_name\s' | grep -qF "$name"; then
    echo "nginx already has a site for $name. For strict networks, pass /voidconnect on to 127.0.0.1:47801 there. The README says how."
  else
    pass='location = /voidconnect { proxy_pass http://127.0.0.1:47801; proxy_http_version 1.1; proxy_set_header Upgrade $http_upgrade; proxy_set_header Connection "upgrade"; proxy_buffering off; proxy_read_timeout 1h; proxy_send_timeout 1h; }'
    printf 'server {\n  listen 80;\n  server_name %s;\n  %s\n  location / { return 404; }\n}\n' "$name" "$pass" > "$site"
    # VoidConnect checks the relay by its key, so this certificate only has to exist.
    if command -v openssl >/dev/null && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 7300 -subj "/CN=$name" -keyout "$lib/web.key" -out "$lib/web.crt" 2>/dev/null; then
      chmod 600 "$lib/web.key"
      printf 'server {\n  listen 443 ssl;\n  server_name %s;\n  ssl_certificate %s;\n  ssl_certificate_key %s;\n  %s\n  location / { return 404; }\n}\n' "$name" "$lib/web.crt" "$lib/web.key" "$pass" >> "$site"
    fi
    if nginx -t 2>/dev/null; then systemctl reload nginx || nginx -s reload || true; echo "nginx passes $name on to the relay."
    else rm -f "$site"; echo "nginx didn't accept the entry for the relay, so it was taken back. The README says how to add it."; fi
  fi
fi

systemctl daemon-reload
systemctl enable voidconnect-relay
systemctl restart voidconnect-relay
sleep 3
if ! systemctl is-active --quiet voidconnect-relay; then
  systemctl status --no-pager voidconnect-relay || true
  if [ -n "$source" ] && [ -f "$main.old" ]; then
    mv -f "$main.old" "$main"; echo "$build" > "$lib/skip"; systemctl restart voidconnect-relay
    stop "build $build doesn't stay running, so the one before is back."
  fi
  stop "the relay doesn't stay running. The reason is above."
fi
rm -f "$main.old"
systemctl enable --now voidconnect-relay-update.timer

step "The relay runs, starts with this server and keeps itself up to date"
echo "In the router or cloud firewall in front of it, forward to this server:"
echo "  UDP 47801 and UDP 47810 to 48009"
echo "  TCP 443, TCP 80 and UDP 443, for networks that block the others"
exit 0
