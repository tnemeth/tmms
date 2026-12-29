# Shared by the other scripts, which source this file.

set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
BASE_IMAGE=${BASE_IMAGE:-debian:testing}
BUILD_IMAGE=tmms-build
JOBS=${JOBS:-4}
# Beyond this, the system stops a process of the container and not another one.
BUILD_MEMORY=${BUILD_MEMORY:-4g}
# "none" cuts the build off from the network
BUILD_NETWORK=${BUILD_NETWORK:-bridge}
# As in debian/changelog: 4.0-1 is the first package of tmms 4.0
VERSION=$(sed -n '1s/^[^(]*(\([^)]*\)).*/\1/p' "$ROOT/debian/changelog")

# Runs a command in the build image as the calling user, so files keep their owner.
in_build() {
    if ! docker image inspect "$BUILD_IMAGE" >/dev/null 2>&1; then
        echo "Missing image: run scripts/image.sh first." >&2
        return 1
    fi
    # The crates downloaded once are kept there
    mkdir -p "$ROOT/.cache/cargo"
    docker run --rm \
        --network "$BUILD_NETWORK" \
        --user "$(id -u):$(id -g)" \
        --memory "$BUILD_MEMORY" --memory-swap "$BUILD_MEMORY" \
        --env "DEB_BUILD_OPTIONS=parallel=$JOBS" \
        --env "CARGO_BUILD_JOBS=$JOBS" \
        --env CARGO_HOME=/src/.cache/cargo \
        --env HOME=/tmp \
        --env LANG=C.UTF-8 \
        --env TMMS_GIT_BRANCH --env TMMS_GIT_COMMIT --env TMMS_GIT_STATE \
        --volume "$ROOT:/src" \
        "$BUILD_IMAGE" "$@"
}
