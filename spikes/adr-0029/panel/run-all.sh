#!/bin/bash
# Every scenario on both renderers and both variants, one process each (see run.sh).
# The forbidden page does not depend on the renderer: it runs once per variant.
set -u
here=$(cd "$(dirname "$0")" && pwd)
for renderer in wgpu glow; do
  for variant in subview child; do
    for s in bridge focus rect overlay ax typing idle crash; do
      "$here/run.sh" "$s" "$renderer" "$variant" > "$here/results/$s-$renderer-$variant.log" 2>&1
      echo "$s $renderer $variant: exit $?"
    done
    [ "$renderer" = wgpu ] && { "$here/run.sh" forbidden wgpu "$variant" > "$here/results/forbidden-wgpu-$variant.log" 2>&1; echo "forbidden $variant: exit $?"; }
  done
done
