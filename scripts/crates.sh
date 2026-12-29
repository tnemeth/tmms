#!/bin/bash
# Lists the crates built into the binary, with their license, authors and copyright
# lines, to keep debian/copyright up to date. Run by package.sh, next to vendor/.
set -euo pipefail

cargo tree --locked --edges normal --prefix none --no-dedupe --format "{p}|{l}" |
    sed -E 's/ \((proc-macro|\/[^)]*)\)//g' | sort -u |
    while IFS='|' read -r package license; do
        name=${package%% *}
        version=${package##* v}
        dir=vendor/$name-$version
        [ -d "$dir" ] || dir=vendor/$name
        [ -d "$dir" ] || continue
        echo "== $name $version: $license"
        sed -n '/^authors = /{:a;/\]$/!{N;ba};p}' "$dir/Cargo.toml"
        find "$dir" -maxdepth 1 -type f \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) |
            sort | while read -r file; do
                echo "-- ${file##*/}"
                grep -iE '^[^a-z]*copyright +(\(c\)|©|[0-9])' "$file" || true
            done
    done
