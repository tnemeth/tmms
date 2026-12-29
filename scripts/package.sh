#!/bin/bash
# Builds the Debian package and its source package into dist/, checks them with lintian.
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

# The tracked files as they are now, debian/ left out as in the archives of GitHub.
# git stash create only records them: it prints nothing when there is no change.
upstream=${VERSION%-*}
sources=$(git stash create)
mkdir -p "$ROOT/dist" "$ROOT/.cache/package"
git archive --worktree-attributes --format=tar.gz --prefix="tmms-$upstream/" \
    --output="$ROOT/.cache/package/tmms_$upstream.orig.tar.gz" "${sources:-HEAD}"

# Leaves the packages of the other versions
rm -f "$ROOT/dist/tmms_$upstream.orig.tar.gz" "$ROOT/dist/tmms_$VERSION"[._]*
# Without network, as in Debian: every crate must come from a package.
# dpkg-buildpackage writes to the parent directory, so work on a copy.
BUILD_NETWORK=none in_build bash -ec '
    mkdir /tmp/work
    cd /tmp/work
    cp "/src/.cache/package/tmms_$1.orig.tar.gz" .
    tar -xf "tmms_$1.orig.tar.gz"
    cp -r /src/debian "tmms-$1/"
    cd "tmms-$1"
    export DEB_BUILD_OPTIONS="$DEB_BUILD_OPTIONS $2"
    dpkg-buildpackage --no-sign
    lintian --fail-on error ../tmms_*.changes
    cp ../tmms_*.dsc ../tmms_*.tar.* ../tmms_*.deb /src/dist/
    # Fails if the build left something behind
    debian/rules clean
    dpkg-source --build .' package "$upstream" "$options"
ls -l "$ROOT/dist"
if [ "$options" = nocheck ]; then
    echo "The tests were not run: use --full to include them."
fi
