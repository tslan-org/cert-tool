# Packaging

How tslan-cert is released, and how to build its packages yourself.

| File | What it is |
|---|---|
| `nfpm.yaml` | The Debian and RPM packages, made with [nfpm](https://nfpm.goreleaser.com) |
| `arch/PKGBUILD` | The Arch Linux package, built from a release's source |
| `tests/test-package.sh` | Installs a package, checks what it put where and that tslan-cert runs, then removes it |
| `tests/run.sh` | Runs `test-package.sh` in a fresh Docker container |
| `tests/build-arch.sh` | Builds the Arch package from this tree in a fresh Arch container |
| `../scripts/dist-install.sh` | Lays the files out as every package installs them |
| `../.github/workflows/release.yml` | Builds, tests and attests a release, and drafts it on GitHub |

Every package installs the same files: `/usr/bin/tslan-cert`; the LICENSE, NOTICE, README and guide in `/usr/share/doc/tslan-cert`; `scripts/try-on-veth.sh` as `/usr/share/tslan-cert/try-on-veth.sh`; and the sample PICS from `scripts/pics` in `/usr/share/tslan-cert/pics`. The Arch package also puts the LICENSE and NOTICE in `/usr/share/licenses/tslan-cert`, as Arch asks. tslan-cert runs as root when it tests a device, so no package adds a service or a user.

## Making a release

1. Set the new version in `Cargo.toml`, in `[workspace.package]` and in the `version` of each of the workspace's own crates in `[workspace.dependencies]`, and as `pkgver` in `arch/PKGBUILD`. Build once so `Cargo.lock` follows, and commit.
2. Tag that commit with the version and push the tag:

   ```sh
   git tag -a v0.1.0 -m "tslan-cert 0.1.0"
   git push origin v0.1.0
   ```

3. The release workflow does the rest. It checks that the tag is the workspace version and the PKGBUILD's, builds tslan-cert for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`, makes a `.deb`, an `.rpm` and a `.tar.gz` for each, and installs and runs each package in fresh Debian 13, Ubuntu 24.04, Ubuntu 26.04, Fedora 44 and Arch Linux containers. It then writes `SHA256SUMS`, attests the build provenance of every file and of the program inside them, and drafts the GitHub release with the files, the `PKGBUILD` with the checksum of the tag's source, and notes made from the pull requests since the last release.
4. Read the draft on the repository's Releases page, edit its notes if need be, and publish it. Until then nobody else sees it, and the certifications repository cannot check a bundle made with that version.

If any step fails, nothing is drafted. Fix the cause, move the tag to the fixed commit (`git tag -f`, then `git push -f origin v0.1.0`), and the workflow runs again. To start over after a draft was made, delete the draft first (`gh release delete v0.1.0`), so one draft is left for the version.

To build and test the same files without a release, run the workflow by hand: `gh workflow run release.yml`, or "Run workflow" on the Actions tab.

## Building the packages yourself

You need nfpm, Docker for the tests, and the ALSA headers to build (`libasound2-dev` on Debian and Ubuntu), which the packages themselves do not need. From the top of the repository:

```sh
cargo build --release --locked -p tslan-cert
scripts/dist-install.sh target/release stage /usr
VERSION=0.1.0 ARCH=amd64 nfpm package -f packaging/nfpm.yaml -p deb -t dist/
VERSION=0.1.0 ARCH=x86_64 nfpm package -f packaging/nfpm.yaml -p rpm -t dist/
packaging/tests/run.sh debian:13 dist/tslan-cert_0.1.0-1_amd64.deb
packaging/tests/run.sh fedora:44 dist/tslan-cert-0.1.0-1.x86_64.rpm
```

On a 64-bit Arm computer, use `ARCH=arm64` for the `.deb` and `ARCH=aarch64` for the `.rpm`.

The Arch package, from this tree rather than a release:

```sh
git archive --prefix=cert-tool-0.1.0/ -o cert-tool-0.1.0.tar.gz HEAD
docker run --rm -v "$PWD:/work" -w /work archlinux:latest \
    packaging/tests/build-arch.sh cert-tool-0.1.0.tar.gz dist-arch
packaging/tests/run.sh archlinux:latest dist-arch/tslan-cert-0.1.0-1-x86_64.pkg.tar.zst
```

On Arch Linux itself, `makepkg -si` in `packaging/arch` builds and installs the package from the release whose tag is the PKGBUILD's `pkgver`.
