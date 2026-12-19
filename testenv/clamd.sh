#!/usr/bin/env bash
# Optional: a private ClamAV daemon for the virus scan tests, running as YOUR user (no root, no systemd).
#   ./clamd.sh start | stop | status        socket: testenv/.clamd/clamd.sock
# Needs the ClamAV packages (clamd binary + signature database in /var/lib/clamav, e.g. apt install
# clamav clamav-daemon, then `sudo freshclam` once). The system service does not have to run.
# The clamd binary is copied here because distributions confine /usr/sbin/clamd with AppArmor
# (it may only touch /var/log/clamav and /run/clamav), which blocks a per-user instance.
set -eu
cd "$(dirname "$0")"
D="$PWD/.clamd"
sock="$D/clamd.sock"
case "${1:-status}" in
  start)
    command -v clamd >/dev/null || { echo "clamd not installed" >&2; exit 1; }
    [ -d /var/lib/clamav ] || { echo "no signature database in /var/lib/clamav (run freshclam)" >&2; exit 1; }
    mkdir -p "$D"
    if [ -S "$sock" ] && printf 'zPING\0' | python3 -c "import socket,sys;s=socket.socket(socket.AF_UNIX);s.connect('$sock');s.sendall(sys.stdin.buffer.read());print(s.recv(10))" 2>/dev/null | grep -q PONG; then
      echo "clamd already running ($sock)"; exit 0
    fi
    rm -f "$sock"
    cp "$(command -v clamd)" "$D/clamd-local"
    sed -e "s|^LocalSocket .*|LocalSocket $sock|" -e "s|^PidFile .*|PidFile $D/clamd.pid|" \
        -e "s|^LogFile .*|LogFile $D/clamd.log|" clamd.conf > "$D/clamd.conf"
    "$D/clamd-local" -c "$D/clamd.conf"
    for _ in $(seq 1 90); do [ -S "$sock" ] && break; sleep 1; done
    [ -S "$sock" ] && echo "clamd up: $sock" || { echo "clamd did not start, see $D/clamd.log" >&2; exit 1; }
    ;;
  stop)
    [ -f "$D/clamd.pid" ] && kill "$(cat "$D/clamd.pid")" 2>/dev/null || true
    rm -f "$sock"; echo "clamd stopped" ;;
  status)
    [ -S "$sock" ] && echo "clamd socket present: $sock" || { echo "clamd not running"; exit 1; } ;;
  *) echo "usage: $0 start|stop|status" >&2; exit 2 ;;
esac
