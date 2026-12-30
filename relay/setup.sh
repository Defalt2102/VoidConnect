#!/usr/bin/env bash
# VoidConnect relay for Linux. Installs everything, and starts it now and with every boot:
#   sudo bash "VoidConnect Relay Linux Setup.sh"
# build.ps1 fills in the key and appends the source code. Contains the key of the relay, so keep it private.
set -euo pipefail
key='@KEY@'
main=/usr/local/bin/voidconnect-relay
data=/var/lib/voidconnect-relay
stop() { echo; echo "Stopped: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

[ "$(id -u)" = 0 ] || stop "please start it with sudo."
[[ $key =~ ^[A-Z2-9]{4}(-[A-Z2-9]{4}){3}$ ]] || stop "there is no key in this file. Use the one build.ps1 made."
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
export RUSTUP_HOME=$work/rustup CARGO_HOME=$work/cargo CARGO_TARGET_DIR=$work/target RUSTUP_INIT_SKIP_PATH_CHECK=yes
curl --proto '=https' --tlsv1.2 -fsSL https://static.rust-lang.org/rustup/rustup-init.sh -o "$work/rustup.sh"
sh "$work/rustup.sh" -y -q --profile minimal --default-toolchain stable --no-modify-path

step "Building the relay"
mkdir "$work/source"
sed '1,/^__SOURCE__$/d' "$0" | base64 -d | tar -xz -C "$work/source"
(cd "$work/source" && "$work/cargo/bin/cargo" build --release --locked -p vc-relay)

step "Installing"
id voidconnect-relay >/dev/null 2>&1 || useradd --system --no-create-home --home-dir "$data" --shell "$(command -v nologin || echo /bin/false)" voidconnect-relay
systemctl stop voidconnect-relay 2>/dev/null || true
install -m 755 "$work/target/release/voidconnect-relay" "$main"
install -d -m 700 -o voidconnect-relay -g voidconnect-relay "$data"
(umask 077; printf '%s\n' "$key" > "$data/key")
chown voidconnect-relay:voidconnect-relay "$data/key"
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
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
ReadWritePaths=$data

[Install]
WantedBy=multi-user.target
UNIT
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  ufw allow 47801/udp; ufw allow 47810:48009/udp
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --permanent --add-port=47801/udp --add-port=47810-48009/udp; firewall-cmd --reload
fi
systemctl daemon-reload
systemctl enable voidconnect-relay
systemctl restart voidconnect-relay
sleep 3
systemctl is-active --quiet voidconnect-relay || { systemctl status --no-pager voidconnect-relay || true; stop "the relay doesn't stay running. The reason is above."; }

step "The relay runs, and starts with this server"
echo "In the router or cloud firewall in front of it, forward UDP 47801 and UDP 47810 to 48009 to this server."
exit 0
