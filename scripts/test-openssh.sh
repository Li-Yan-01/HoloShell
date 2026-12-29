#!/bin/sh
# Starts throwaway OpenSSH servers on 127.0.0.1 and runs the end-to-end tests.
# Nothing outside a temporary directory is read or changed.
set -eu
cd "$(dirname "$0")/.."

PORT="${OT_TEST_PORT:-22422}"
TMP="$(mktemp -d)"
PIDS=""
cleanup() {
  for pid in $PIDS; do kill "$pid" 2>/dev/null || true; done
  rm -rf "$TMP"
}
trap cleanup EXIT INT TERM

for name in host_key client_key wrong_key; do
  ssh-keygen -q -t ed25519 -N '' -f "$TMP/$name"
done
cp "$TMP/client_key.pub" "$TMP/authorized_keys"
mkdir "$TMP/files"

# An SFTP server that says which process it is, so that a test can end it.
SFTP_SERVER="$(ls /usr/libexec/sftp-server /usr/lib/openssh/sftp-server /usr/libexec/openssh/sftp-server 2>/dev/null | head -n 1)"
cat > "$TMP/sftp.sh" <<WRAPPER
#!/bin/sh
echo \$\$ >> "$TMP/sftp.pids"
exec "$SFTP_SERVER"
WRAPPER
chmod +x "$TMP/sftp.sh"

# start <port> <options of the SFTP server> [a command to run first] [SFTP server]
start() {
  cat > "$TMP/sshd_config_$1" <<CONFIG
Port $1
ListenAddress 127.0.0.1
HostKey $TMP/host_key
AuthorizedKeysFile $TMP/authorized_keys
PidFile $TMP/sshd_$1.pid
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
Subsystem sftp ${4:-internal-sftp} $2
CONFIG
  (
    eval "${3:-}"
    exec "$(command -v sshd || echo /usr/sbin/sshd)" -D -f "$TMP/sshd_config_$1" -E "$TMP/sshd.log"
  ) &
  PIDS="$PIDS $!"
}

start "$PORT" ""
# A server on which no file can grow past a few megabytes, as on a full disk.
start "$((PORT + 1))" "" "trap '' XFSZ; ulimit -f 2048"
# Servers without the atomic rename, and without any rename.
start "$((PORT + 2))" "-P posix-rename"
start "$((PORT + 3))" "-P posix-rename,rename"
start "$((PORT + 4))" "" "" "$TMP/sftp.sh"
sleep 1
for pid in $PIDS; do
  kill -0 "$pid" 2>/dev/null || { cat "$TMP/sshd.log"; exit 1; }
done

OT_TEST_PORT="$PORT" \
OT_TEST_PORT_FULL="$((PORT + 1))" \
OT_TEST_PORT_PLAIN="$((PORT + 2))" \
OT_TEST_PORT_NO_RENAME="$((PORT + 3))" \
OT_TEST_PORT_WRAPPED="$((PORT + 4))" \
OT_TEST_SFTP_PIDS="$TMP/sftp.pids" \
OT_TEST_USER="$(id -un)" \
OT_TEST_KEY="$TMP/client_key" \
OT_TEST_WRONG_KEY="$TMP/wrong_key" \
OT_TEST_DIR="$(cd "$TMP/files" && pwd -P)" \
  cargo test -p openterminal-core --test openssh -- --ignored --nocapture || {
    echo "--- sshd log ---"; tail -n 30 "$TMP/sshd.log"; exit 1;
  }
