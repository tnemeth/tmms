#!/bin/bash
# Builds the Debian package into dist/ and checks it with lintian.
# With --full, also builds and runs the tests.
source "$(dirname "$0")/common.sh"

options=nocheck
case "${1:-}" in
"") ;;
--full) options= ;;
*)
    echo "Usage: $0 [--full]" >&2
    exit 2
    ;;
esac

# For tmms --version: the copy built in the container has no repository
cd "$ROOT"
TMMS_GIT_BRANCH=$(git symbolic-ref --quiet --short HEAD || echo detached)
TMMS_GIT_COMMIT=$(git rev-parse --short HEAD)
TMMS_GIT_STATE=clean
[ -z "$(git status --porcelain --untracked-files=no)" ] || TMMS_GIT_STATE=dirty
export TMMS_GIT_BRANCH TMMS_GIT_COMMIT TMMS_GIT_STATE

mkdir -p "$ROOT/dist"
rm -f "$ROOT"/dist/tmms_*.deb
# dpkg-buildpackage writes to the parent directory, so work on a copy
in_build bash -ec '
    mkdir -p /tmp/work/tmms
    tar -C /src -c Cargo.toml Cargo.lock LICENSE README.md README.fr.md build.rs debian files src | tar -C /tmp/work/tmms -x
    cd /tmp/work/tmms
    # The only step that needs the network: debian/rules builds from vendor/
    cargo vendor --locked vendor >/dev/null
    /src/scripts/crates.sh >/src/dist/crates.txt
    export DEB_BUILD_OPTIONS="$DEB_BUILD_OPTIONS $1"
    dpkg-buildpackage --build=binary --no-sign
    cp ../tmms_*.deb /src/dist/
    lintian --fail-on error ../tmms_*.changes' package "$options"
ls -l "$ROOT/dist"
if [ "$options" = nocheck ]; then
    echo "The tests were not run: use --full to include them."
fi
