#!/bin/bash
# Builds the image again, creates the package with all the tests, then checks it.
# Only shows the steps and the results. The whole output is in dist/full-check.log.
source "$(dirname "$0")/common.sh"

log=$ROOT/dist/full-check.log
mkdir -p "$ROOT/dist"
: >"$log"

step() { # The text to show, then the command
    echo "$1..."
    if ! "${@:2}" >>"$log" 2>&1; then
        echo "FAILED. End of $log:" >&2
        tail -n 25 "$log" >&2
        exit 1
    fi
}

step "Building the image" "$ROOT/scripts/image.sh"
step "Creating the package and running all the tests" "$ROOT/scripts/package.sh" --full
step "Checking the package" "$ROOT/scripts/check.sh"

grep -E "^test result|^[WEI]: |^OK: |^tmms [0-9]" "$log" || true
echo "OK. Whole output: $log"
