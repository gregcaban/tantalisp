#!/bin/zsh
# bin/game_run.sh <sample.tlsp> <seconds> [tail-lines]
# Runs a raylib sample as is (a visible window that takes keyboard focus), kills it
# after <seconds> and prints its output without the raylib log.
cd "$(dirname "$0")/.."
export DYLD_FALLBACK_LIBRARY_PATH=/usr/local/lib
out=$(mktemp)
./target/debug/tantalisp --file "$1" > $out 2>&1 &
pid=$!
( sleep $2; kill $pid 2>/dev/null ) &
wait $pid 2>/dev/null
echo "exit=$?"
grep -v '^INFO\|^    >\|^WARNING: GLFW' $out | tail -${3:-12}
