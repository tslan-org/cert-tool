#!/bin/sh
# Installs a tslan-cert package in a fresh container, as someone would,
# checks what it puts where and that tslan-cert runs its tests against
# the simulated device, then that removing it leaves nothing behind.
# run.sh starts it:
#
#   packaging/tests/test-package.sh /packages/tslan-cert_0.1.0-1_amd64.deb
set -eu

package=${1:?usage: test-package.sh PACKAGE}

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

files="/usr/bin/tslan-cert
/usr/share/doc/tslan-cert/README.md
/usr/share/doc/tslan-cert/guide.md
/usr/share/doc/tslan-cert/LICENSE
/usr/share/doc/tslan-cert/NOTICE
/usr/share/tslan-cert/try-on-veth.sh
/usr/share/tslan-cert/pics/stream-endpoint.toml"

# Ubuntu's and Arch's images leave /usr/share/doc out of every install,
# where a full system doesn't, so the test undoes that first.
case $package in
*.deb)
    sed -i '/^path-exclude/d' /etc/dpkg/dpkg.cfg.d/* 2>/dev/null || true
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "$package"
    ;;
*.rpm) dnf install -y -q --setopt=install_weak_deps=False "$package" ;;
*.pkg.tar.*)
    sed -i '/^NoExtract/d' /etc/pacman.conf
    pacman -Syu --noconfirm -q && pacman -U --noconfirm "$package"
    files="$files
/usr/share/licenses/tslan-cert/LICENSE
/usr/share/licenses/tslan-cert/NOTICE"
    ;;
*) fail "no package manager for $package" ;;
esac

for file in $files; do
    [ -e "$file" ] || fail "$file is missing"
done
[ -x /usr/share/tslan-cert/try-on-veth.sh ] || fail "try-on-veth.sh is not executable"
command -v ip >/dev/null || fail "ip, from the iproute2 dependency, is missing"
if ldd /usr/bin/tslan-cert | grep 'not found'; then
    fail "tslan-cert misses a shared library"
fi
version=$(tslan-cert --version) || fail "tslan-cert --version failed"
echo "$version"
case $version in
"tslan-cert "[0-9]*) ;;
*) fail "tslan-cert --version said: $version" ;;
esac
results=$(mktemp -d)
tslan-cert run --sim --out "$results" || fail "tslan-cert run --sim failed"
[ -s "$results/results.json" ] || fail "tslan-cert run --sim wrote no results.json"
tslan-cert run --sim --pics /usr/share/tslan-cert/pics/stream-endpoint.toml --out "$results" CORE-07 \
    || fail "tslan-cert run --sim with a sample PICS failed"
rm -rf "$results"

case $package in
*.deb) DEBIAN_FRONTEND=noninteractive apt-get purge -y -qq tslan-cert ;;
*.rpm) dnf remove -y -q tslan-cert ;;
*.pkg.tar.*) pacman -Rns --noconfirm tslan-cert ;;
esac
for file in $files /usr/share/tslan-cert /usr/share/doc/tslan-cert; do
    [ -e "$file" ] && fail "$file is left after removal"
done
echo "PASS: $(basename "$package")"
