#!/bin/bash
# Runs one scenario of the spike, one process per scenario, so a window is on screen for seconds.
#   ./run.sh <scenario> [wgpu|glow] [subview|child]
# Under the machine's heavy-job lock (HEAVY, default ~/sandbox/foliwake/review/heavy.sh); inside it,
# waits up to 5 minutes for the 1-minute load to drop below 8 and gives up (exit 75) if it does not.
# The app has a hard time limit of its own (driver.rs watchdog) and `timeout` on top; whatever
# happens, it is killed at the end, and WebKit ends the page's processes with it.
set -u
here=$(cd "$(dirname "$0")" && pwd)
bin=$here/target/release/spike-adr-0029-panel
heavy=${HEAVY:-$HOME/sandbox/foliwake/review/heavy.sh}

load1() { sysctl -n vm.loadavg | awk '{print $2}'; }

inner() {
  local scenario=$1 renderer=$2 variant=$3
  local out=$here/results/$scenario-$renderer-$variant.json
  for _ in $(seq 1 30); do
    awk -v l="$(load1)" 'BEGIN { exit !(l < 8) }' && break
    sleep 10
  done
  if ! awk -v l="$(load1)" 'BEGIN { exit !(l < 8) }'; then
    echo "load $(load1) stays above 8: not measuring"
    exit 75
  fi
  echo "load before: $(load1)"
  local limit=120
  [ "$scenario" = forbidden ] && limit=330
  nice timeout -s KILL "$limit" "$bin" --scenario "$scenario" --renderer "$renderer" --variant "$variant" --out "$out"
  local status=$?
  pkill -9 -f "$bin" 2>/dev/null
  echo "exit $status, load after: $(load1), result in $out"
  return $status
}

if [ "${1:-}" = --inner ]; then
  shift
  inner "$@"
  exit $?
fi

trap 'pkill -9 -f "$bin" 2>/dev/null; true' EXIT INT TERM
mkdir -p "$here/results"
out=$here/results/$1-${2:-wgpu}-${3:-subview}.json
# Chords need this app in front (posted keys and clicks reach their window without), and macOS refuses to bring it there while someone works in
# another app: scenarios with input are tried again, a minute apart.
case $1 in focus) needs_front=1 ;; *) needs_front=0 ;; esac
for attempt in 1 2 3 4; do
  rm -f "$out"
  "$heavy" "$0" --inner "$1" "${2:-wgpu}" "${3:-subview}"
  status=$?
  [ -f "$out" ] || { echo "attempt $attempt: no result (exit $status)"; sleep 60; continue; }
  [ $needs_front = 0 ] && exit 0
  grep -q '"active_at_end": true' "$out" && exit 0
  echo "attempt $attempt: the app lost the front; not valid"
  sleep 60
done
exit 1
