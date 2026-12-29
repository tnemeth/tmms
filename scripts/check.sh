#!/bin/bash
# Installs, starts and removes the package in a fresh container.
# lintian has already checked the content of its files, in package.sh.
source "$(dirname "$0")/common.sh"

docker run --rm \
    --memory "$BUILD_MEMORY" --memory-swap "$BUILD_MEMORY" \
    --volume "$ROOT/dist:/dist:ro" \
    "$BASE_IMAGE" bash -ec '
    export DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8 TERM=xterm-256color
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends /dist/tmms_*.deb >/tmp/apt.log 2>&1 || { tail -30 /tmp/apt.log; exit 1; }
    command -v mpv >/dev/null || { echo "FAILED: mpv is not installed"; exit 1; }
    echo "OK: installed, with mpv"

    for path in man/man1/tmms.1.gz doc/tmms/copyright doc/tmms/examples/config.toml; do
        [ -s "/usr/share/$path" ] || { echo "FAILED: missing file: /usr/share/$path"; exit 1; }
    done
    echo "OK: manual page, license and example of configuration"

    tmms --version
    ! tmms --version | grep -q unknown || { echo "FAILED: the version does not tell the commit"; exit 1; }
    tmms --check-config
    [ ! -e "$HOME/.config/tmms" ] || { echo "FAILED: the package wrote to the home folder"; exit 1; }
    echo "OK: works without a configuration"

    # In a terminal made by script, press q after two seconds
    status=0
    { sleep 2; printf q; sleep 2; } | timeout 20 script -qec "stty rows 30 cols 100; tmms" /tmp/screen >/dev/null || status=$?
    [ "$status" -eq 0 ] || { echo "FAILED: tmms stopped with status $status"; tail -c 2000 /tmp/screen; exit 1; }
    [ -s /tmp/screen ] || { echo "FAILED: tmms displayed nothing"; exit 1; }
    echo "OK: starts, and stops with q"

    dpkg -L tmms | while read -r path; do [ -d "$path" ] || echo "$path"; done >/tmp/files
    apt-get purge -y -qq tmms >/tmp/apt.log 2>&1 || { tail -30 /tmp/apt.log; exit 1; }
    while read -r path; do
        [ ! -e "$path" ] || { echo "FAILED: left behind: $path"; exit 1; }
    done </tmp/files
    echo "OK: removed without leaving files"'
