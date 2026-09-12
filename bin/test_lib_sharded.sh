#!/usr/bin/env bash
# Run the lib test suite as N concurrent PROCESSES, each single-threaded.
#
# Why this is safe. The `--test-threads=1` rule is about LLVM contexts sharing
# one process; it says nothing about separate processes. The 13 integration
# binaries already run concurrently for exactly that reason — the lib suite was
# left sequential only because `cargo test --lib` is a single binary. It does
# not have to be run once: the same binary invoked N times with disjoint
# `--exact` filters covers the suite with the identical per-process isolation
# we have today, while using more than one of the machine's cores.
#
# This is NOT the `--test-threads > 1` experiment. That one relaxes isolation
# and risks nondeterministic segfaults; this one does not relax anything.
#
# Balancing: the cost per test is wildly uneven (measured 2026-08-23: mean
# 3.6s, tail to 29s, the tail being every test that builds a full prelude).
# Round-robin over the alphabetical list spreads that tail across shards,
# because the expensive tests are interleaved with cheap ones rather than
# clustered. Relative order is preserved WITHIN a shard.
#
# Usage: bin/test_lib_sharded.sh [shards] [outdir]
set -uo pipefail
cd "$(dirname "$0")/.."

SHARDS="${1:-4}"
OUT="${2:-$(mktemp -d)}"
mkdir -p "$OUT"

echo "building lib test binary..."
BIN=$(cargo test --lib --no-run --message-format=json 2>/dev/null \
      | grep -o '"executable":"[^"]*"' | tail -1 | cut -d'"' -f4)
[ -x "$BIN" ] || { echo "could not locate the lib test binary" >&2; exit 1; }
echo "binary: $BIN"

"$BIN" --list 2>/dev/null | grep ': test$' | sed 's/: test$//' | sort > "$OUT/all-tests.txt"
TOTAL=$(wc -l < "$OUT/all-tests.txt" | tr -d ' ')
echo "discovered $TOTAL tests; splitting into $SHARDS shards"

# Round-robin partition.
awk -v n="$SHARDS" -v out="$OUT" '{ print > (out "/shard-" (NR % n) ".txt") }' "$OUT/all-tests.txt"

# Guard against the failure mode that makes a sharded run LOOK green while
# having run nothing: the shard files must account for every test.
SPLIT=$(cat "$OUT"/shard-*.txt | wc -l | tr -d ' ')
[ "$SPLIT" = "$TOTAL" ] || { echo "shard split lost tests: $SPLIT != $TOTAL" >&2; exit 1; }

START=$(date +%s)
for i in $(seq 0 $((SHARDS - 1))); do
  # `xargs -a` is a GNU extension; BSD/macOS xargs only reads stdin.
  ( xargs "$BIN" --test-threads=1 --exact < "$OUT/shard-$i.txt" \
      > "$OUT/shard-$i.log" 2>&1; echo $? > "$OUT/shard-$i.rc" ) &
done
wait
ELAPSED=$(( $(date +%s) - START ))

RAN=0; FAILED=0; RC=0
for i in $(seq 0 $((SHARDS - 1))); do
  # `grep -c` exits 1 on a zero count, so `|| echo 0` would APPEND a second
  # line and break the arithmetic below. `|| true` keeps the single "0".
  n=$(grep -c '^test .* \.\.\. ok$' "$OUT/shard-$i.log" 2>/dev/null || true)
  f=$(grep -c '^test .* \.\.\. FAILED$' "$OUT/shard-$i.log" 2>/dev/null || true)
  n=${n:-0}; f=${f:-0}
  r=$(cat "$OUT/shard-$i.rc" 2>/dev/null || echo 1)
  RAN=$((RAN + n)); FAILED=$((FAILED + f))
  [ "$r" = 0 ] || RC=1
  printf 'shard %d: %4d ok, %d failed (exit %s)\n' "$i" "$n" "$f" "$r"
done

if [ "$FAILED" != 0 ]; then
  echo "----"
  awk '/^---- .* stdout ----$/ {p=1} /^failures:$/ {p=0} p' "$OUT"/shard-*.log
  echo "failed:"
  grep -h '^test .* \.\.\. FAILED$' "$OUT"/shard-*.log | sed 's/^test \(.*\) \.\.\. FAILED$/  \1/' | sort
fi
echo "----"
echo "wall clock: ${ELAPSED}s   ran: $RAN   failed: $FAILED   (of $TOTAL discovered)"
echo "logs: $OUT"

# A green-looking run that executed far fewer tests than it discovered is the
# trap this whole script has to avoid. Ignored tests are legitimately not run,
# so this is a sanity floor, not an equality check.
if [ "$RAN" -lt $((TOTAL * 8 / 10)) ]; then
  echo "SUSPICIOUS: only $RAN of $TOTAL discovered tests reported ok." >&2
  echo "Check the shard logs before believing this result." >&2
  RC=1
fi
[ "$FAILED" = 0 ] || RC=1
exit $RC
