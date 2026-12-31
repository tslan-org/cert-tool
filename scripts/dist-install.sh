#!/bin/sh
# Installs tslan-cert's release build into a tree, as the packages lay it
# out:
#
#   scripts/dist-install.sh TARGET_DIR DESTDIR PREFIX
#
# TARGET_DIR holds the tslan-cert binary (target/release), DESTDIR is the
# root to install under, and PREFIX is where the files go (/usr).
set -eu
if [ $# -ne 3 ]; then
    echo "usage: $0 TARGET_DIR DESTDIR PREFIX" >&2
    exit 2
fi
target=$1
root=$2
prefix=$3
here=$(dirname "$0")/..
install -D -m 0755 "$target/tslan-cert" "$root$prefix/bin/tslan-cert"
install -D -m 0644 "$here/README.md" "$root$prefix/share/doc/tslan-cert/README.md"
install -D -m 0644 "$here/docs/guide.md" "$root$prefix/share/doc/tslan-cert/guide.md"
install -D -m 0644 "$here/LICENSE" "$root$prefix/share/doc/tslan-cert/LICENSE"
install -D -m 0644 "$here/NOTICE" "$root$prefix/share/doc/tslan-cert/NOTICE"
# Runs the tests on a virtual link; it takes the program to run, here
# $prefix/bin/tslan-cert, as its first argument.
install -D -m 0755 "$here/scripts/try-on-veth.sh" "$root$prefix/share/tslan-cert/try-on-veth.sh"
for pics in "$here"/scripts/pics/*.toml; do
    install -D -m 0644 "$pics" "$root$prefix/share/tslan-cert/pics/$(basename "$pics")"
done
