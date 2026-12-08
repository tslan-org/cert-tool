# tslan-cert guide

This guide takes you from installing tslan-cert to a certified device: what you need, how to run the tests, how to read the results, and how to submit a device for tsLAN certification.

tslan-cert is early work. Each section says what works today and marks what is still to come as **planned**. Planned parts follow the [plan](plan.md), and their details may change before they ship.

| | Today | Planned |
|---|---|---|
| Tests | AVB Core: CORE-01, CORE-03, CORE-04, CORE-05 and CORE-06, the gPTP link rules | Every profile's requirements, profile by profile ([Milestones](plan.md#milestones)) |
| Where tests run | Against a built-in simulated device | On a network port cabled to your device |
| Results | Lines on the terminal and `results.json` | Also `report.html`, `junit.xml`, captures, and a bundle for certification |
| Certification | Not open yet | Submitted, checked and listed on GitHub |

## 1. What you need

### To try it

A computer with Rust 1.95 or later. Nothing else: the simulated device runs inside the tool.

### To test a device (planned)

| What you test | What the tester needs |
|---|---|
| An endpoint, any wired profile | A Linux computer with one Intel I210, I225 or I226 Ethernet port, cabled straight to the device |
| A bridge | Three such ports, one for each neighbor the tester plays, and one for propagation tests |
| AVB Wireless, an access point or a station | An Intel AX210 Wi-Fi card |
| Robotics Tier 2 bridges | Ports that schedule transmissions (TAS) and preempt frames; `tslan-cert doctor` says whether yours do |

The ports must time-stamp frames in hardware. On ports without a hardware clock, and on macOS and Windows, the tester will still run the protocol tests and report the timing tests as INCONCLUSIVE.

You do not need a switch, network taps, a second computer or reference devices. The tester plays every other device the tests need: the gPTP neighbor, the grandmaster, the bridge, the talker or listener, the controller, and a misbehaving version of each.

### From the device

- Firmware you can name by version. A certification run records it.
- A way to restart it. The tester prefers the ATDECC REBOOT command, then a smart plug or PoE port you name, and asks you to power-cycle it only if neither is available.
- Ideally, GET_AVB_INFO, so the tester can read the device's own state, such as `asCapable`. Without it, the tests that need that state end INCONCLUSIVE, or ask you a question (see [Tests that need the device's state](#tests-that-need-the-devices-state)).

## 2. Install

### Today, from source

```sh
git clone https://github.com/tslan-org/cert-tool
cd cert-tool
cargo build --release -p tslan-cert
```

The program is `target/release/tslan-cert`. To put it on your path instead:

```sh
cargo install --path crates/tslan-cert
```

The examples in this guide assume `tslan-cert` is on your path.

### Planned

- Packages for Debian and Ubuntu (`.deb`), Fedora (`.rpm`) and Arch Linux (`PKGBUILD`).
- A bootable image that turns any x86-64 computer with I226 ports into a tester, with its web page at `http://tslan-cert.local`, and a reference computer listed by part number for labs and vendors who want one ready to boot.

## 3. Try it without a device

Every test can run against the built-in simulated device. It is a good way to learn the tool, and it is how the tests themselves are checked.

List the tests:

```sh
tslan-cert list
```

```text
TEST       REQ      TITLE                                      SEES                               TIME
CORE-01.1  CORE-01  Pdelay_Req intervals                       the wire                            32s
CORE-03.1  CORE-03  asCapable after 2 to 5 exchanges           the wire and the DUT's state        10s
CORE-04.1  CORE-04  Pdelay_Resp within 15 ms                   the wire                            11s
CORE-05.1  CORE-05  asCapable with a negative link delay       the wire and the DUT's state        50s
CORE-06.1  CORE-06  Pdelay_Req stops with several responders   the wire                            22s
```

`SEES` says how a test sees its result: from the frames the device sends alone, or also from the device's own state. `TIME` is about how long the test takes on a cable; in simulation every test takes a fraction of a second.

Run them all:

```sh
tslan-cert run --sim
```

```text
simulated DUT, no fault
5 tests, about 125 s on a cable

CORE-01.1  PASS          Pdelay_Req intervals                       29 intervals at 1 s, 1000.0 to 1000.0 ms
CORE-03.1  PASS          asCapable after 2 to 5 exchanges           asCapable TRUE after 2 exchanges
CORE-04.1  PASS          Pdelay_Resp within 15 ms                   answered 10 Pdelay_Req, the slowest in 0.201 ms
CORE-05.1  PASS          asCapable with a negative link delay       asCapable stayed TRUE with the link delay made -40 ns and -70 ns
CORE-06.1  PASS          Pdelay_Req stops with several responders   stopped after Pdelay_Req 3, and sent none in the 18.0 s that followed

5 tests: 5 PASS
results in tslan-cert-results/results.json
```

Now give the simulated device a fault, and see what a failure looks like:

```sh
tslan-cert faults
tslan-cert run --sim --fault early-ascapable CORE-03
```

```text
simulated DUT, fault early-ascapable: sets asCapable after its first exchange
1 test, about 10 s on a cable

CORE-03.1  FAIL          asCapable after 2 to 5 exchanges           asCapable TRUE after 1 exchange, fewer than 2
           CORE-03 (§2.2): Sets `asCapable` to TRUE after 2 to 5 successful Pdelay exchanges
               2.000 s  link up
               2.005 s  after exchange 1: asCapable TRUE

1 test: 1 FAIL
```

Under a test that did not pass, the tool prints the requirement it checks, with its section in the profile, and the evidence, timed from the start of the test. Each fault breaks one requirement: the tests of that requirement fail, and every other test passes.

To see which requirements of a profile have tests so far:

```sh
tslan-cert coverage --profile avb_core
```

The tool carries AVB Core, Basic Audio, Extended Audio and Basic Video so far; `tslan-cert coverage` with no profile lists them all.

## 4. Connect the device (planned)

1. Cable each tester port straight to a port of the device. Put nothing in between: no switch, no tap.
2. Stop any other gPTP or MRP software on the tester's ports. `doctor` offers to stop it for the run.
3. Check the tester:

   ```sh
   tslan-cert doctor
   ```

   It checks the ports' hardware time stamps, raw socket permission, link speed and duplex, that Energy Efficient Ethernet is off, other gPTP or MRP daemons on the test ports, Wi-Fi capabilities, and, if a loop cable joins two ports, how closely the ports' clocks agree. It prints one line for each thing to fix.

## 5. Describe the device: the PICS (planned)

The PICS (protocol implementation conformance statement) says what the device is and does: its profiles and their versions, its roles, its SR classes, stream formats and channel counts, optional features such as the Working Clock or AVB Lite, how to restart it, and its addresses. It decides which tests apply.

You do not write it from scratch. On its first run, the tool discovers the device and proposes a PICS, for example:

```text
studio-mic: talker of AAF 48 kHz, 2 and 8 channels, Classes A and B; answers GET_LITE_STATUS.
Profiles: AVB Core 0.9, Basic Audio 1.1, AVB Lite 1.0. Restart: ATDECC REBOOT.
Accept, or edit?
```

You accept it or correct it, and it is saved as `pics.toml` for the next run. Its gPTP items are those of the IEEE 802.1AS-2020 PICS proforma, so a device's gPTP is described in the standard's own terms.

Today, the one PICS item the tool takes is `--avb-lite`, for a device that implements the AVB Lite Profile.

## 6. Run the tests

| Command | What it does | Status |
|---|---|---|
| `tslan-cert run --sim` | Every test, against the simulated device | Today |
| `tslan-cert run --sim CORE-04.1` | One test; `CORE-04` runs every test of that requirement | Today |
| `tslan-cert run` | Finds the device on the ports that have a link, proposes the PICS, and runs every test that applies, with a live checklist | Planned |
| `tslan-cert run --quick` | One short test for each requirement area, about five minutes, for a first look | Planned |
| `tslan-cert run CORE-04.1` | One test on the device, with its frames shown as they pass, while you fix one thing | Planned |
| `tslan-cert run --pics pics.toml --non-interactive` | For a CI pipeline: no questions, the restart method taken from the PICS | Planned |
| `tslan-cert run --certify` | The full run for certification (see [Certify a device](#8-certify-a-device)) | Planned |

A full run on a device takes the tests' times added up: under an hour for an endpoint's wired profiles is the target.

During a run, the tester asks you something only when it cannot do it itself. It takes its own port down and up instead of asking you to pull a cable, and restarts the device over the network where it can.

## 7. Read the results

### Verdicts

| Verdict | Meaning | What to do |
|---|---|---|
| PASS | Seen, and met | Nothing |
| FAIL | Seen, and not met: a "shall" or "must" | Fix the device; the evidence shows the frames and times |
| WARN | Seen, and not met: a "should" or a recommendation | Consider fixing it; it does not block certification |
| INCONCLUSIVE | Could not be seen with what this run has | Read the summary: it says what was missing, such as a state the device does not report |
| NOT APPLICABLE | The PICS rules the test out | Check that the PICS is right |
| DECLARED | Taken from the PICS, because only the vendor can say | Make sure the statement is true |

A test passes only when the tester has seen its pass conditions and none of its fail conditions. When it could not see enough, the verdict is INCONCLUSIVE, never PASS.

### Fixing a failure

A FAIL names the requirement, such as `CORE-03`, its section in the profile, and the evidence. Read the requirement in the profile, fix the device, and run that one test again:

```sh
tslan-cert run CORE-03.1
```

Today that takes `--sim`, against the simulated device; on a device it is planned.

Planned: each failure will also show the usual cause, where one is known, and the place of each frame in the run's capture.

### Tests that need the device's state

Some requirements are about the device's own state, such as when it sets `asCapable`. The tester reads that state through standard management, GET_AVB_INFO for `asCapable` and the link delay. A device that does not report it gets INCONCLUSIVE for those tests.

Planned: tsLAN will define a small set of messages, a test agent, that a maker can add to a device to report what the wire and the standard descriptors do not. It is optional. Without it, the tester asks the operator a yes or no question for those few tests, such as "Did the tone play from the left speaker?", and the device can still be certified.

### Files

Every run writes `results.json` to `tslan-cert-results/`, or to the folder given with `--out`:

```json
{
  "tool": "tslan-cert",
  "tool_version": "0.1.0",
  "dut": "simulated DUT, fault early-ascapable: sets asCapable after its first exchange",
  "profiles_source": "tslan-org/profiles 4fff09e6466b",
  "results": [
    {
      "test": "CORE-03.1",
      "requirement": "CORE-03",
      "requirement_text": "Sets `asCapable` to TRUE after 2 to 5 successful Pdelay exchanges",
      "reference": "§2.2",
      "title": "asCapable after 2 to 5 exchanges",
      "verdict": "FAIL",
      "summary": "asCapable TRUE after 1 exchange, fewer than 2",
      "evidence": [
        { "seconds": 2.0, "note": "link up" },
        { "seconds": 2.0050105, "note": "after exchange 1: asCapable TRUE" }
      ]
    }
  ]
}
```

`profiles_source` says which version of the profiles the run checked against. Evidence times are seconds from the start of each test.

Planned: `report.html`, one file readable offline; `junit.xml` for CI; the run's captures; and, with `--certify`, the bundle you submit for certification ([Certify a device](#8-certify-a-device)).

The command exits with status 0 when no test failed, 1 when at least one did, and 2 when it could not run.

## 8. Certify a device

tsLAN certification is self-run, and it happens on GitHub. You run the tests yourself with a released version of tslan-cert and submit the result as a pull request to the certifications repository, [tslan-org/cert](https://github.com/tslan-org/cert). A workflow checks it, a tsLAN maintainer reviews it, and merging it lists your device. Because the profiles and the tool are both open, anyone can check your result and repeat the run.

All of this is planned: the tool cannot make a certification run yet, and the certifications repository opens for submissions when the tool is complete.

### Before you start

- **A GitHub account in your company's GitHub organization.** Submit from the organization, with its domain verified, so the listing shows who submitted it. Whether a verified domain is required is still to be set.
- **Commit signing.** Set it up so your commits show as Verified on GitHub.
- **A released version of tslan-cert,** not one built from changed source. Each release on [tslan-org/cert-tool](https://github.com/tslan-org/cert-tool/releases) has checksums and a build provenance attestation. To confirm that your binary was built from the release's source:

  ```sh
  gh attestation verify "$(command -v tslan-cert)" --repo tslan-org/cert-tool
  ```

### Steps

1. **Get ready.** Load the firmware you will ship, and make sure the PICS describes it.
2. **Run the full suite.**

   ```sh
   tslan-cert run --certify --pics pics.toml
   ```

   The run passes when no test ends FAIL, and no test of a "shall" requirement ends INCONCLUSIVE. WARN does not block certification.
3. **Check the bundle.** The run writes a bundle, a folder in `tslan-cert-results/bundle`: the report, `results.json`, the PICS, the captures, `manifest.json` with the tool's version, the firmware version read from the device and a hash of each file, and `submission.toml`. Check it the way the certifications repository will:

   ```sh
   tslan-cert verify tslan-cert-results/bundle
   ```

   `verify` checks that the tool is a release and every file matches its hash; that the evidence each result cites is in the captures, and the values a result rests on (intervals, turnaround times, link delays) come out the same when computed again from them; that the results cover every test of the profiles and roles the PICS claims; and that nothing blocks certification. It also refuses a bundle over 50 MB. Fix what it reports, and run again.
4. **Fill in `submission.toml`.** The run fills it from the PICS and the device; check it, and add a contact:

   ```toml
   vendor = "Example Audio"
   device = "studio-mic"
   firmware = "2.4.1"
   tool = "tslan-cert 1.0.0"
   contact = "certification@example.com"

   [[claims]]
   profile = "avb_core"
   version = "0.1"
   roles = ["talker"]
   ```

5. **Open a pull request** that adds the bundle under `listings/<vendor>/<device>/<firmware>/`:

   ```sh
   gh repo fork tslan-org/cert --clone
   cd cert
   git switch -c studio-mic-2.4.1
   mkdir -p listings/example-audio/studio-mic/2.4.1
   cp -r ../tslan-cert-results/bundle/. listings/example-audio/studio-mic/2.4.1/
   git add listings/example-audio/studio-mic/2.4.1
   git commit -S -m "Add studio-mic 2.4.1"
   git push -u origin studio-mic-2.4.1
   gh pr create --fill
   ```

   The pull request's template lists what to check before you submit.
6. **The workflow checks it.** A check named "verify bundle" runs `tslan-cert verify` with the release your bundle names, and shows the result for each requirement in its summary. A comment and a label follow:

   | Label | Means |
   |---|---|
   | `submitted` | The pull request is open and the checks have not finished |
   | `checks failed` | `verify` found a problem: read the comment, fix it and push a new bundle to the same pull request |
   | `checks passed` | Waiting for a maintainer |
   | `changes requested` | A maintainer has a question or wants a change |

7. **A maintainer reviews it** for what a workflow cannot check: that you speak for the vendor, that the firmware version is one that ships, that operator answers are plausible and that WARNs are explained. Answer in the pull request, or push a new bundle.
8. **Merged means listed.** When a maintainer merges the pull request, your device appears on the listing site, built from the repository on GitHub Pages: a page with its profiles and their versions, its report and its bundle. The site also publishes `listings.json`, for anyone who wants the data.

### After listing

- **A new firmware version.** A listing covers one firmware version. List a new one with a new pull request and its own bundle; the older listing is then marked superseded. Whether a new version needs a full run, or only the tests its changes touch, is still to be set.
- **A failure report.** Anyone who has your device can open an issue in the certifications repository with the "Report a failure" form and their own bundle, and the issue mentions you. When a maintainer reproduces the failure, or you agree with it, the listing is withdrawn until a fixed firmware is listed. A withdrawn listing stays on the site, marked, with the reason.
- **Plugfests.** Re-tests at plugfests are added to the listing as re-test records.
- **Withdrawing a listing yourself.** Open a pull request that sets `status = "withdrawn"` and a reason in the `status.toml` beside the bundle.

### Using a lab

A third-party lab may run the tests for you and open the pull request on your behalf; the listing then names the lab as well. Using a lab is optional.

### Checking a listing

Anyone can check any listing: clone the certifications repository and run `tslan-cert verify` on the listing's folder, or run the tests on a unit of the device you own.

## 9. Command reference

| Command | Options | Status |
|---|---|---|
| `tslan-cert list` | | Today |
| `tslan-cert coverage` | `--profile KEY`, such as `avb_core` | Today |
| `tslan-cert faults` | | Today |
| `tslan-cert run [TESTS]...` | `--sim`: run against the simulated device | Today |
| | `--fault NAME`: the fault the simulated device has (with `--sim`) | Today |
| | `--avb-lite`: the device implements the AVB Lite Profile | Today |
| | `--out DIR`: where results go (default `tslan-cert-results`) | Today |
| | `--quick`, `--pics FILE`, `--non-interactive`, `--certify` | Planned |
| `tslan-cert doctor` | | Planned |
| `tslan-cert verify BUNDLE` | | Planned |

`TESTS` are test IDs, such as `CORE-04.1`, or requirement IDs, such as `CORE-04`; with none, every test runs. `tslan-cert --help` and `tslan-cert run --help` list the options of the version you have.

## 10. Questions

**A test is INCONCLUSIVE because asCapable cannot be read.** The device does not report its state through GET_AVB_INFO. Add it, or wait for the test agent and operator questions (planned).

**The timing tests are INCONCLUSIVE.** The tester's port has no hardware clock, or the tool runs on macOS or Windows. Use a Linux computer with an I210, I225 or I226 port.

**Which profile versions does my tool check?** `tslan-cert coverage` prints each profile's name and version, and `profiles_source` in `results.json` names the commit of the profiles it carries.

**A requirement has no test yet.** `tslan-cert coverage` shows it as "not yet". Tests come profile by profile, in the order of the [milestones](plan.md#milestones).
