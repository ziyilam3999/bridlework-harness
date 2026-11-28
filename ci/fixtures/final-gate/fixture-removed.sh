#!/bin/sh
# Recording gate program (test data only). Writes HARNESS_GATE_REMOVED_TESTS to "<repo folder>.removed", beside the
# repo so the tree stays clean, then passes. Fails when the name is unset.
[ -n "${HARNESS_GATE_REMOVED_TESTS+x}" ] || exit 1
printf '%s' "$HARNESS_GATE_REMOVED_TESTS" > "$(pwd -P).removed" || exit 1
exit 0
