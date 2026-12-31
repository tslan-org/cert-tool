#!/usr/bin/env bash
# Copy the parts of the profiles the catalog reads from a checkout of
# tslan-org/profiles, and record which commit they came from.
#
#   scripts/sync-profiles.sh [PROFILES_DIR]
#
# PROFILES_DIR defaults to ../profiles. Only reads that checkout.
#
# Each profile is cut down to what the catalog reads: its title, its
# Version line and its Conformance section. The rest of the profile stays
# in tslan-org/profiles, where the section references point.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
source_dir=$(cd "${1:-$repo/../profiles}" && pwd)
target=$repo/crates/tslan-cert-catalog/profiles
profiles=(avb_core.md audio_basic.md audio_extended.md video_basic.md video_extended.md avb_lite.md avb_wireless.md voice_assistant.md av_calling.md robotics.md robotics_tscf.md)

# Prints the title, the Version line and the Conformance section of the
# profile in $1, the section ending at the next level-2 heading.
extract() {
    awk -v file="$(basename "$1")" '
        NR == 1 {
            printf "<!-- From %s in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->\n\n", file
        }
        !title && /^# / { print; print ""; title = 1; next }
        !version && /^Version:/ { print; print ""; version = 1; next }
        /^## / { in_section = ($0 ~ /^## [0-9]+\. Conformance[[:space:]]*$/) }
        in_section { print }
    ' "$1"
}

for profile in "${profiles[@]}"; do
    extract "$source_dir/$profile" >"$target/$profile"
    for part in '^# ' '^Version:' '^## [0-9]+\. Conformance'; do
        if ! grep -Eq "$part" "$target/$profile"; then
            echo "$profile: nothing matches $part" >&2
            exit 1
        fi
    done
done

commit=$(git -C "$source_dir" rev-parse --short=12 HEAD)
if [[ -n $(git -C "$source_dir" status --porcelain -- "${profiles[@]}") ]]; then
    commit+=" with uncommitted changes"
fi
printf 'tslan-org/profiles %s\n' "$commit" >"$target/SOURCE"
echo "copied ${profiles[*]} from $source_dir ($commit)"
