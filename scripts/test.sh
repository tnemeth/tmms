#!/bin/bash
# Runs the tests on the current sources, with the Rust of Debian testing.
# The arguments go to cargo test: scripts/test.sh spectrum, for instance.
source "$(dirname "$0")/common.sh"

# Not target/, which belongs to the Rust of this machine
in_build env CARGO_TARGET_DIR=/src/.cache/target cargo test --locked "$@"
