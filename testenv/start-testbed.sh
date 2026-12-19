#!/usr/bin/env bash
# Starts the local test bed: Ergo IRC server (main instance) and the test bots.
# Safe to run twice (stops old ones first).
#   ./start-testbed.sh         IRC on 127.0.0.1:6667 (plain) and 127.0.0.1:6697 (TLS)
#   ./start-testbed.sh lan     reachable from other machines (all interfaces, no auth: trusted
#                              network only); bots offer DCC on this host's LAN IP (LAN_IP=... to override)
#   ./start-testbed.sh stop
# Run ./setup.sh once before.
set -u
cd "$(dirname "$0")" || exit 1
HERE=$PWD

stop_all() {
  for p in $(ps -eo pid,args | awk -v h="$HERE" 'index($0, h"/.ergo/main") && /ergo run/ {print $1} index($0, "xdccbot.py") && /(Movie|Music|Queue|Passive|Bulk|Slow|Flaky|NoResume|Risky|Eicar)Bot/ {print $1}'); do
    kill "$p" 2>/dev/null
  done
  sleep 1
}
stop_all
[ "${1:-}" = "stop" ] && { echo stopped; exit 0; }
[ -x .ergo/main/ergo ] || { echo "run ./setup.sh first" >&2; exit 1; }

CONF=ircd.yaml; BOT_ENV=""
if [ "${1:-}" = "lan" ]; then
  LAN_IP="${LAN_IP:-$(hostname -I | awk '{print $1}')}"
  sed -e 's|^        "127.0.0.1:6667":.*|        ":6667":|' \
      -e '/^        "\[::1\]:6667":/d' \
      -e 's|^        "127.0.0.1:6697":|        ":6697":|' .ergo/main/ircd.yaml > .ergo/main/ircd.lan.yaml
  CONF=ircd.lan.yaml; BOT_ENV="XDCC_DCC_IP=$LAN_IP"
  echo "LAN mode: IRC on $LAN_IP:6667 (and all other interfaces)"
fi
mkdir -p .logs
(cd .ergo/main && setsid nohup ./ergo run --conf "$CONF" > ../../.logs/ergo.log 2>&1 < /dev/null &)
sleep 2
start() { local log=$1; shift; setsid nohup env $BOT_ENV "$@" > ".logs/bot-$log.log" 2>&1 < /dev/null & }
start movie   python3 xdccbot.py MovieBot '#movies'
start music   python3 xdccbot.py MusicBot '#music'
start queue   XDCC_QUEUE_DELAY=3 python3 xdccbot.py QueueBot '#queue'
start passive XDCC_PASSIVE=1 python3 xdccbot.py PassiveBot '#passive'
start bulk    python3 xdccbot.py BulkBot '#bulk'
start flaky     XDCC_DROP_AT=1500000 python3 xdccbot.py FlakyBot '#flaky'
start noresume  XDCC_DROP_AT=1500000 XDCC_NORESUME=1 python3 xdccbot.py NoResumeBot '#noresume'
start risky    python3 xdccbot.py RiskyBot '#risky'
start eicar    python3 xdccbot.py EicarBot '#eicar'
start slow    XDCC_RATE=200000 python3 xdccbot.py SlowBot '#slow'
sleep 2
echo "testbed up: $(ps -eo args | grep -c '[x]dccbot.py') bots"
