#!/bin/bash

# Test runner for Tantalisp.
#
# LLVM's Context/ExecutionEngine are not safe to use from several threads in
# ONE process, which is where the `--test-threads=1` rule comes from. It says
# nothing about several processes — so the default here is N single-threaded
# PROCESSES over disjoint slices of the suite. Isolation is byte-for-byte what
# it was; the machine just stops idling 7 of its 8 cores.
#
# Measured 2026-08-23: 962 passed in 758s at 4-way, against ~1350s sequential.
#
# Usage:
#   bin/test_all.sh            # sharded, 4 ways (default)
#   bin/test_all.sh 8          # sharded, 8 ways
#   bin/test_all.sh 1          # the old sequential path, for a clean bisect
#
# NOTE: this covers the LIB suite only, as it always has. The 13 integration
# binaries are run separately (`cargo test --tests`); they are already separate
# processes and so already run concurrently.

set -uo pipefail
cd "$(dirname "$0")/.."

SHARDS="${1:-4}"

echo "=== Tantalisp Test Suite ==="
echo ""

if [ "$SHARDS" = "1" ]; then
    echo "Running the lib suite sequentially (single-threaded)..."
    echo ""
    cargo test --lib -- --test-threads=1
    EXIT_CODE=$?
else
    echo "Running the lib suite as $SHARDS single-threaded processes."
    echo "(bin/test_all.sh 1 for the sequential path.)"
    echo ""
    bin/test_lib_sharded.sh "$SHARDS"
    EXIT_CODE=$?
fi

echo ""
if [ $EXIT_CODE -eq 0 ]; then
    echo "✓ All tests passed!"
else
    echo "✗ Some tests failed (exit code: $EXIT_CODE)"
fi

exit $EXIT_CODE
