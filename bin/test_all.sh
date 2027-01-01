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
# The integration binaries under tests/ run after the lib suite, one binary at a
# time, each single-threaded.
#
#   bin/test_all.sh --lib      # lib suite only
#   bin/test_all.sh --lib 8    # lib suite only, 8 ways

set -uo pipefail
cd "$(dirname "$0")/.."

LIB_ONLY=0
if [ "${1:-}" = "--lib" ]; then
    LIB_ONLY=1
    shift
fi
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

if [ "$LIB_ONLY" = "0" ]; then
    echo ""
    echo "Running the integration binaries (single-threaded)..."
    echo ""
    cargo test --test '*' -- --test-threads=1
    INTEGRATION_CODE=$?
    if [ $EXIT_CODE -eq 0 ]; then
        EXIT_CODE=$INTEGRATION_CODE
    fi
fi

echo ""
if [ $EXIT_CODE -eq 0 ]; then
    if [ "$LIB_ONLY" = "1" ]; then
        echo "✓ Lib suite passed (integration binaries not run)."
    else
        echo "✓ All tests passed!"
    fi
else
    echo "✗ Some tests failed (exit code: $EXIT_CODE)"
fi

exit $EXIT_CODE
