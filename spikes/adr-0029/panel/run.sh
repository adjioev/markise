#!/bin/bash
# Runs one scenario of the spike, one process per scenario, so a window is on screen for seconds.
#   ./run.sh <scenario> [wgpu|glow] [subview|child]
# Waits for the 1-minute load to drop below 8 and runs under the machine's heavy-job lock
# (HEAVY, default ~/sandbox/foliwake/review/heavy.sh), with a hard timeout. Whatever happens, the
# process is killed at the end; WebKit ends the page's processes with it.
set -u
scenario=$1
renderer=${2:-wgpu}
variant=${3:-subview}
here=$(cd "$(dirname "$0")" && pwd)
bin=$here/target/release/spike-adr-0029-panel
out=$here/results/$scenario-$renderer-$variant.json
heavy=${HEAVY:-$HOME/sandbox/foliwake/review/heavy.sh}
mkdir -p "$here/results"

load1() { sysctl -n vm.loadavg | awk '{print $2}'; }
for _ in $(seq 1 60); do
  awk -v l="$(load1)" 'BEGIN { exit !(l < 8) }' && break
  sleep 10
done
echo "load before: $(load1)"

pid=
cleanup() { [ -n "$pid" ] && kill -9 "$pid" 2>/dev/null; pkill -9 -f "$bin" 2>/dev/null; true; }
trap cleanup EXIT INT TERM

limit=120
[ "$scenario" = forbidden ] && limit=330
"$heavy" nice timeout "$limit" "$bin" --scenario "$scenario" --renderer "$renderer" --variant "$variant" --out "$out" &
pid=$!
wait "$pid"
status=$?
pid=
echo "exit $status, result in $out"
exit $status
