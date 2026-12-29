#!/bin/bash
# Installs, starts and removes the package in a fresh container.
# lintian has already checked the content of its files, in package.sh.
source "$(dirname "$0")/common.sh"

docker run --rm \
    --memory "$BUILD_MEMORY" --memory-swap "$BUILD_MEMORY" \
    --volume "$ROOT/dist:/dist:ro" \
    --volume "$ROOT/debian/tests:/tests:ro" \
    "$BASE_IMAGE" bash -ec '
    export DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends "/dist/tmms_$1"_*.deb >/tmp/apt.log 2>&1 || { tail -30 /tmp/apt.log; exit 1; }
    command -v mpv >/dev/null || { echo "FAILED: mpv is not installed"; exit 1; }
    echo "OK: installed, with mpv"

    for path in man/man1/tmms.1.gz doc/tmms/copyright doc/tmms/examples/config.toml; do
        [ -s "/usr/share/$path" ] || { echo "FAILED: missing file: /usr/share/$path"; exit 1; }
    done
    echo "OK: manual page, license and example of configuration"

    # The package of the source archive only tells "tmms 4.0"
    tmms --version | grep -q "(" || { echo "FAILED: the version does not tell the commit"; exit 1; }

    # The test that Debian runs too
    AUTOPKGTEST_TMP=$(mktemp -d) /tests/terminal

    dpkg -L tmms | while read -r path; do [ -d "$path" ] || echo "$path"; done >/tmp/files
    apt-get purge -y -qq tmms >/tmp/apt.log 2>&1 || { tail -30 /tmp/apt.log; exit 1; }
    while read -r path; do
        [ ! -e "$path" ] || { echo "FAILED: left behind: $path"; exit 1; }
    done </tmp/files
    echo "OK: removed without leaving files"' check "$VERSION"
