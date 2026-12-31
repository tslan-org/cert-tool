# tslan-cert

A conformance test tool for the [tsLAN profiles](https://github.com/tslan-org/profiles). It checks whether an endpoint or a bridge meets the profiles it claims, for a developer at their desk, for a vendor's CI, and for tsLAN certification.

Early work: see the [guide](docs/guide.md) to use it and to certify a device, and the [plan](docs/plan.md) for what comes next. Today it has the first AVB Core gPTP tests, run against a built-in simulated device or on a network port cabled to the device.

## Try it

```sh
cargo run -p tslan-cert -- list
cargo run -p tslan-cert -- run --sim
cargo run -p tslan-cert -- run --sim --fault late-response
cargo run -p tslan-cert -- coverage
```

`run --sim` runs every test against a simulated device on simulated time, in well under a second. `--fault` makes that device break one requirement (`tslan-cert faults` lists them), and the tests for that requirement must then fail and every other test pass. Results go to `tslan-cert-results/results.json`.

On Linux, `tslan-cert run --port INTERFACE` runs the tests on the device cabled to that port, as root, timed by the port's PTP hardware clock. `scripts/try-on-veth.sh` runs them on a virtual link, as any user, on software time stamps, against ptp4l or, with `DUT=sim`, the simulated device played on the far end. tslan-cert reads the device's own state, such as asCapable, through ATDECC with GET_AVB_INFO.

Before a run on a port, `tslan-cert doctor --port INTERFACE` checks that the port is ready, and `tslan-cert discover --port INTERFACE` watches the device and proposes its PICS, `pics.toml`: what it is and does, which decides the tests that apply. A run takes it with `--pics`.

## Layout

| Crate | What it holds |
|---|---|
| `tslan-cert-engine` | The harness a test runs against, the simulated network, and emulated neighbors that misbehave on request |
| `tslan-cert-catalog` | The requirement IDs of each profile, read from the profiles it embeds |
| `tslan-cert-suites` | The tests, one module per profile |
| `tslan-cert-report` | Results as JSON and text |
| `tslan-faulty-dut` | A simulated device that breaks one requirement at a time, for testing the tests |
| `tslan-cert` | The command line |

The catalog embeds each profile's title, version and Conformance section, copied from a checkout of tslan-org/profiles with `scripts/sync-profiles.sh`; `crates/tslan-cert-catalog/profiles/SOURCE` records the commit.

## Rust version

`rust-toolchain.toml` pins the Rust that CI and the release builds use. With [rustup](https://rustup.rs), every `cargo` command in this repository uses it too, and rustup downloads it the first time. A Rust installed another way, such as a distribution's package, ignores the file: it builds tslan-cert if it is at least the `rust-version` in `Cargo.toml`, but its formatting and lints can differ from CI's.

To raise the pin:

1. Set `channel` in `rust-toolchain.toml` to the full version, such as `1.101.0`. Nothing else names it.
2. Run CI's checks, and fix what the new version reports:

   ```sh
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

3. Commit the pin and the fixes together.

The "Latest stable Rust" workflow runs the same checks every Monday with the newest stable Rust. It blocks nothing; when it fails, its log shows what raising the pin would need. To try that Rust locally, run `rustup update stable`, then put `+stable` after `cargo`, as in `cargo +stable clippy`.

## License

Apache License 2.0, see [LICENSE](LICENSE). The profile text in `crates/tslan-cert-catalog/profiles` is licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), see [NOTICE](NOTICE).

Versions published before this change were also offered under the MIT License, and stay available under it.
