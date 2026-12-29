#!/bin/sh
# Times connecting and transferring against a throwaway sshd on 127.0.0.1,
# through a proxy that simulates network delay.
# Usage: scripts/bench.sh [round-trip ms, default 50] [extra cargo test flags]
set -eu
cd "$(dirname "$0")/.."

RTT="${1:-50}"
[ $# -gt 0 ] && shift
SSHD_PORT=22432
PROXY_PORT=22433
TMP="$(mktemp -d)"
SSHD_PID=""
PROXY_PID=""
cleanup() {
  [ -n "$PROXY_PID" ] && kill "$PROXY_PID" 2>/dev/null || true
  [ -n "$SSHD_PID" ] && kill "$SSHD_PID" 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT INT TERM

ssh-keygen -q -t ed25519 -N '' -f "$TMP/host_key"
ssh-keygen -q -t ed25519 -N '' -f "$TMP/client_key"
cp "$TMP/client_key.pub" "$TMP/authorized_keys"
mkdir "$TMP/files"
cat > "$TMP/sshd_config" <<CONFIG
Port $SSHD_PORT
ListenAddress 127.0.0.1
HostKey $TMP/host_key
AuthorizedKeysFile $TMP/authorized_keys
PidFile $TMP/sshd.pid
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
Subsystem sftp internal-sftp
CONFIG

"$(command -v sshd || echo /usr/sbin/sshd)" -D -f "$TMP/sshd_config" -E "$TMP/sshd.log" &
SSHD_PID=$!
python3 scripts/delay-proxy.py "$PROXY_PORT" "$SSHD_PORT" "$(awk "BEGIN{print $RTT/2}")" &
PROXY_PID=$!
sleep 1

OT_TEST_PORT="$PROXY_PORT" \
OT_TEST_USER="$(id -un)" \
OT_TEST_KEY="$TMP/client_key" \
OT_TEST_DIR="$(cd "$TMP/files" && pwd -P)" \
  cargo test "$@" -p openterminal-core --test bench -- --ignored --nocapture
