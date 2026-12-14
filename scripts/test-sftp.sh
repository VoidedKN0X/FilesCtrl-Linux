#!/bin/sh
# Tests the SFTP file system against a throwaway sshd on this computer: bound to 127.0.0.1 on a
# free high port, with its own host key and a test key generated for it, serving only SFTP
# (internal-sftp) and starting in an empty test folder. The tests only work inside that folder.
# Everything (sshd, keys, folder) is removed afterwards.
#   sh scripts/test-sftp.sh
set -eu
cd "$(dirname "$0")/.."
SSHD=$(command -v sshd || echo /usr/sbin/sshd)
W=$(mktemp -d "${TMPDIR:-/tmp}/filesctrl-sftp.XXXXXX")
cleanup() {
    [ -f "$W/pid" ] && kill "$(cat "$W/pid")" 2>/dev/null || true
    rm -rf "$W"
}
trap cleanup EXIT INT TERM
mkdir -p "$W/files"
ssh-keygen -q -t ed25519 -N '' -f "$W/host_key"
ssh-keygen -q -t ed25519 -N '' -f "$W/user_key"
cp "$W/user_key.pub" "$W/authorized_keys"
chmod 600 "$W/authorized_keys"
PORT=$(python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
cat > "$W/sshd_config" <<CONF
ListenAddress 127.0.0.1
Port $PORT
HostKey $W/host_key
PidFile $W/pid
AuthorizedKeysFile $W/authorized_keys
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
UsePAM no
StrictModes no
AllowTcpForwarding local
PermitTTY no
X11Forwarding no
Subsystem sftp internal-sftp
Match LocalPort $PORT
    ForceCommand internal-sftp -d $W/files
CONF
"$SSHD" -f "$W/sshd_config" -E "$W/log"
sleep 1
export FILESCTRL_TEST_SFTP="$PORT|$W/user_key|$W/files"
# Keeps any app data the code under test touches out of the real folders.
export FILESCTRL_DATA="$W/data"
PATH="$HOME/.cargo/bin:$PATH" nice -n 10 cargo test -j 8 fs::sftp -- --nocapture "$@"
