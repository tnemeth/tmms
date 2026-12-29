#!/bin/bash
# Builds the image used to compile, test and package. Pulls the latest base image.
# To run again when the build dependencies of debian/control change.
source "$(dirname "$0")/common.sh"

docker build --pull --no-cache \
    --build-arg "BASE_IMAGE=$BASE_IMAGE" \
    --tag "$BUILD_IMAGE" \
    --file "$ROOT/docker/Dockerfile" \
    "$ROOT/debian"
