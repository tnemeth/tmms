#!/bin/bash
# Compiles tmms for this machine with the Rust of a Docker image. make runs it
# when the Rust of the machine is too old.
source "$(dirname "$0")/common.sh"

# Not the image of the package: a program made on Debian testing needs a glibc
# that older systems do not have. The Debian release sets the oldest one that works.
RUST_IMAGE=${RUST_IMAGE:-rust:1-bookworm}

# Created here, or docker would create them as root
mkdir -p "$ROOT/.cache/cargo" "$ROOT/target"

# --init: Ctrl-C stops the build
docker run --rm --init \
    --user "$(id -u):$(id -g)" \
    --memory "$BUILD_MEMORY" --memory-swap "$BUILD_MEMORY" \
    --env "CARGO_BUILD_JOBS=$JOBS" \
    --env CARGO_HOME=/src/.cache/cargo \
    --env HOME=/tmp \
    --volume "$ROOT:/src" --workdir /src \
    "$RUST_IMAGE" cargo build --release --locked
