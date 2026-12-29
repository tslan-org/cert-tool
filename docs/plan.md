# tslan-cert: plan

A test tool that checks whether an endpoint or a bridge meets the tsLAN
profiles it claims, for a developer at their desk, for a vendor's CI,
and for tsLAN certification. It can be set up and run by one person
with one computer and a few cables in under fifteen minutes.

Draft, 2026-12-07. How to use the tool and certify a device: [guide](guide.md).

## Ideas taken from other test tools

Everything this plan says about other test tools, test programs and
standards was gathered from publicly available information: published
test plans and specifications, data sheets, web pages and open-source
code, each listed under [Sources](#sources).

Open source has protocol stacks (OpenAvnu, linuxptp, la_avdecc) but,
as far as we could find, no conformance harness for 802.1AS or MSRP
[1]. These ideas from existing test tools and standards are worth
taking:

- **Stable test IDs and one template.** UNH-IOL never renumbers a
  test, and writes each one with its purpose, prerequisites,
  references, setup, procedure, observable results and possible
  problems [2].
- **Pass only on evidence.** A UNH-IOL test passes only when its pass
  conditions are seen and no fail condition is, and the plans prefer a
  false fail to a false pass [2].
- **A PICS that already exists.** IEEE lets anyone reproduce and
  publish the 802.1AS-2020 PICS proforma (Annex A), so its items can
  describe a DUT's gPTP without inventing new ones [9].
- **An upper tester for what the wire cannot show.** OPEN Alliance TC8
  and AUTOSAR require a small service on the DUT that the tester calls
  to bring interfaces up and down and to report state [3][4].
- **Tests as source code, and a simulated reference device.** Vector
  ships every TC8 test as source, with a simulated ideal ECU to run
  them against [5].
- **Simulation without hardware.** clknetsim runs linuxptp's tests in
  simulated time, thousands of times faster than real time, with the
  same result every run [6].
- **A browser page and an API.** Keysight's Novus runs test playlists
  from a browser and from CI through a REST API [7].
- **Passive flags that name the clause.** la_avdecc grades each
  entity as compatible, compatible with warnings, or misbehaving, and
  logs each downgrade with the clause, a message and the time [8].

## Design choices

Seven choices keep it simple to set up and run:

1. **The tester is every other device.** It emulates the gPTP neighbor,
   the grandmaster, the bridge, the non-AVB switch, the talker, the
   listener, the ATDECC controller, the access point or station, the
   assistant, the caller, the motion controller and the safety
   supervisor, and a misbehaving version of each, so the bench is one
   computer cabled to the DUT.
2. **Faults are made in software.** A late `Pdelay_Resp`, a negative
   link delay, a second responder, a malformed MRPDU, a time step, a
   lost heartbeat: each is a few lines in the emulated peer, not a
   special box or a rewired bench.
3. **Links are cut by the tester.** It takes its own port down and up,
   changes its speed and turns EEE on, so no test asks anyone to pull a
   cable.
4. **Restarts are done over the network.** The DUT is restarted with
   the ATDECC REBOOT command, or a smart plug or PoE port it is
   configured with; only when none is available does the tester ask the
   operator to power-cycle it.
5. **It finds out what the DUT is.** Discovery fills in the PICS from
   ADP, the entity model, the tsLAN status queries and what the DUT
   sends; the operator confirms or corrects it.
6. **One tool for every stage.** The same binary runs a single test while
   a developer iterates, the whole suite in a vendor's CI, and the
   certification run, which differs only in using a released tool
   version and writing a bundle for submission.
7. **Free and open.** MIT, like the profiles: anyone can download it
   and start testing.

## Hardware

| What is tested | Tester needs | Rough cost |
|---|---|---|
| An endpoint, any wired profile | A Linux computer with one Intel I210, I225 or I226 port, cabled straight to the DUT | A PCIe I226 card, about $30, or a mini-PC with one built in |
| A bridge | Three such ports: one for each emulated endpoint or neighbor bridge, and one spare for propagation tests | A dual or quad I226 card, or an N100 mini-PC with four I226 ports, about $150 to $200 |
| AVB Wireless, an AP or a station | An Intel AX210 Wi-Fi card, for FTM, monitor mode and radiotap TSF | About $20 |
| Robotics Tier 2 bridges | Ports that schedule transmissions (TAS), and that preempt frames for bridges that support it (recommended, ROBO-31) | I226 for TAS; preemption needs a NIC and kernel that support it, checked by `doctor` |
| Which channel each of the DUT's audio outputs plays (optional) | A sound card input on the tester computer, cabled to the outputs, recorded with `arecord`; without one, the operator listens | Any USB audio interface, about $30 |
| Presentation time at the DUT's analog output (optional, for development) | A media probe: an ESP32-P4 board with the ES8389 hat, synchronized by gPTP, that timestamps the DUT's analog output in gPTP time | About $60 |

Most tests need nothing but the one port. The ports must stamp frames
in hardware (`ethtool -T`), as `avb-bridge-setup detect` already checks.
On macOS and Windows, and on Linux ports without a PTP clock, the
tester runs the protocol tests (ATDECC, the vendor-unique protocols,
the entity model, MSRP content) and marks the timing tests
inconclusive, so a developer with a laptop and a USB Ethernet adapter
can still check most of an entity.

A firmware-style image, built as scrambox's is (mkosi, read-only, A/B
updates), boots any x86-64 box with I226 ports into the tester, with its
web page at `http://tslan-cert.local`. A reference box, an N100 mini-PC
with four I226 ports and an AX210, can be listed with its part numbers
so a lab or a vendor can buy one and boot it.

## How a run goes

```
tslan-cert doctor
tslan-cert run
```

`doctor` checks the computer: ports with hardware time stamps, raw
socket permission (through `avb-netraw`, as triib does), link speed and
duplex, EEE off, other gPTP or MRP daemons on the test ports (which it
offers to stop for the run), Wi-Fi capabilities, and the clock of each
port against the others over a loop cable if one is present. It says
what to fix, in one line each.

`run` with no arguments:

1. Picks the test ports that have a link, and asks if there is more
   than one choice.
2. Discovers the DUT: ADP and its entity model, AVB Lite's
   GET_LITE_STATUS, AVB Wireless's GET_WIRELESS_STATUS, the
   Voice Assistant's GET_VOICE_CAPABILITIES, AV Calling's CALL_PROBE,
   and what it sends unasked: gPTP, MSRP and MVRP declarations, AVTP
   streams. A DUT with no ATDECC entity, such as a bridge or a
   statically provisioned robotics endpoint, is found by its gPTP and
   MRP traffic.
3. Proposes a PICS: the profiles and versions, the roles, the SR
   classes, formats and channel counts, the Working Clock and robotics
   tier, how to restart the DUT. For example: "esp-mic: talker of AAF 48 kHz, 2 and 8
   channels, Classes A and B; answers GET_LITE_STATUS. Profiles: AVB
   Core 0.1, Basic Audio 1.1, AVB Lite 1.0. Restart: ATDECC REBOOT."
   The operator accepts it or edits it; it is saved as `pics.toml` for
   the next run.
4. Runs the tests that apply, showing a live checklist, and asks the
   operator only for what it cannot do itself.
5. Writes `report.html`, `results.json`, `junit.xml` and the captures,
   and prints the failures with the profile section each breaks.

Other forms:

- `tslan-cert run --quick`: one short test per requirement area, about
  five minutes, for a first look.
- `tslan-cert run CORE-04.1`: one test, with its frames
  shown as they pass, for a developer fixing one thing.
- `tslan-cert run --pics pics.toml --non-interactive`: CI, with the
  restart method in the PICS.
- `tslan-cert run --certify`: the full suite on a released tool, writing
  the bundle for submission.
- `tslan-cert verify BUNDLE`: the checks the certifications repository
  runs on a submission, for the vendor to run first.
- `tslan-cert list`: every test, the requirement it covers and what it
  needs.

## Architecture

A Rust workspace in a new repository, `tslan-org/cert-tool`, MIT,
built on the crates that already exist:

| Crate | Use in the tester |
|---|---|
| `gptp`, `raw-ether` | gPTP messages, the link and relay state machines for the well-behaved peer, hardware time stamps, PTP clocks, captures |
| `atdecc` | ADP, AECP, ACMP and the entity model; controller and entity state machines; GET_AVB_INFO, GET_COUNTERS, GET_AS_PATH and REBOOT for observing and restarting the DUT; the tsLAN vendor-unique messages |
| `avb-mrp` | MRP, MSRP and MVRP for the peer, and with the `bridge` feature, an emulated bridge |
| `avb-net`, `avb-stream` | AVTP frames, AAF and AM824 talkers and listeners on gPTP time, CRF |
| `avb-lite` | CVU SRP and the AVB Lite fallback |
| `avb-bridge-setup` | Its `detect`: ports with hardware time stamps, Wi-Fi FTM and TSF support, shared with the image |

Their sans-I/O cores suit a tester: it feeds them frames and time, and
can hold, alter, drop or duplicate what they send before it reaches the
wire.

The workspace's crates:

- `tslan-cert-engine`: emulated peers, fault injection, timers, capture,
  the observation layer and the test runner.
- `tslan-cert-suites`: the tests, one module per profile.
- `tslan-cert-catalog`: the requirement IDs of each profile version,
  read from the profiles, and the tests that cover each, generated from
  the tests.
- `tslan-cert-report`: HTML, JSON, JUnit, the bundle and its checks.
- `tslan-cert`: the command line, and the web page the image serves.
- `tslan-faulty-dut`: a DUT built from the same crates with a switch for
  each requirement it can break, for testing the tests.

### Emulated peers and fault injection

Each test port runs one or more emulated devices. A well-behaved peer
uses the full state machines; a test that needs a fault scripts the
peer, building frames with the codecs and choosing exactly when and how
to send them. Faults available from the start:

| Area | Faults |
|---|---|
| gPTP | `Pdelay_Resp` late by a chosen time; t2 and t3 shifted to give a chosen link delay, negative included; two or three responders with different clock identities; a response from the DUT's own identity; gaps in Sync, Follow_Up and Announce; a grandmaster change with a time step; rate ramps and steps; `minorVersionPTP` 1; wrong domain |
| MRP | an invalid field in the middle of an MRPDU; more declarations than fit in one MRPDU; Leave and declare again a chosen time apart; LeaveAll storms; a Domain declaration with other priority or VLAN; an MRPDU with padding and no EndMark |
| ATDECC | repeated commands, unknown commands, a controller that registers and drops out, a talker that answers CONNECT_TX with a new stream ID |
| AVTP | frames of another format sent to a listener; sequence gaps; `tu` set; timestamps late or early |
| Link | port down and up, speed change, EEE on |
| Robotics | bad CRC-32C, an epoch going back, a cycle counter skipping, NaN values, `t_exec` outside the window, heartbeats stopping, a Working Clock grandmaster that steps |

### Observing the DUT

Each test states how it sees the result, in this order of preference:

1. **On the wire.** What the DUT sends, stamped in hardware: intervals,
   turnaround, declarations, stream timing, whether it keeps relaying.
2. **Through standard management.** GET_AVB_INFO (`asCapable`, the
   grandmaster, the link delay), GET_AS_PATH, GET_COUNTERS (media
   locked, sequence mismatches, late and early timestamps),
   GET_STREAM_INFO (connected, stream ID, MSRP failure code),
   GET_DYNAMIC_INFO, the tsLAN status queries, and the robotics
   `JointStateArray` status and fault flags.
3. **A test agent on the DUT**, if its maker adds one: a few
   vendor-unique AECP messages that tsLAN defines in its MA-S, as it
   does the status queries, that report what the wire and the standard
   descriptors do not (a robotics joint's safety state, whether a
   Working Clock endpoint is in holdover, a listener's media clock lock)
   and play a test tone on request. It plays the part of the upper
   tester in OPEN Alliance TC8, and is optional: a device without one
   can still certify, with the operator answering those tests.
4. **The media probe**, for presentation time at an analog output. It
   is a development aid; certification does not need it.
5. **The operator**, last, for a yes or no: "Did the tone play from
   the left speaker?"

A test whose only means is unavailable reports INCONCLUSIVE, never PASS.

### The tester's own accuracy

The tester's time stamps have to be at least ten times finer than the
tightest tolerance a test checks. I226 hardware stamps meet that for
every interval, turnaround and timeout limit, which are in
milliseconds; where a test needs a link delay of a chosen value, such
as −40 ns, the tester writes the time stamps it reports rather than
relying on measuring one. `doctor` measures the tester's own ports
against each other over a loop cable, and a run records the result, so
a report shows how accurate the tester was that day.

### Passive checks

Rules that hold at all times run during every test, as triib's frame
log marks frames that break the rules: message intervals, EndMark,
TSpec against the stream actually sent, stream pacing, the `tu` bit,
VLAN and priority marks, EEE and PAUSE frames from the DUT. A long
active test therefore checks the passive rules for free, and a quick
run still gathers minutes of interval statistics. As in la_avdecc,
each broken rule is logged with its requirement ID, the frame and the
time, so a passive failure has the same evidence as an active one.

### Requirement IDs

Each requirement in the profiles' conformance lists has a short,
stable ID, written beside it, for example `CORE-04` for "Sends
`Pdelay_Resp` within 15 ms" (prefixes CORE, BA, EA, BV, EV, LITE, WL,
VA, CALL, ROBO, TSCF). `scripts/check_requirement_ids.py` in the profiles repository
fails when a requirement has no ID or an ID is reused, and an ID is
never given to another requirement once published. The tester's catalog maps each
ID, for each profile version, to:

- one or more tests;
- DECLARED, where only the vendor can say (for example, "stores its
  bindings" when the DUT has no means to restart it remotely and no
  operator is present);
- NOT TESTABLE, with the reason, where the tool cannot check it; or
- another profile, where the requirement is that profile's whole set,
  such as EV-01 (Basic Video). `verify` then needs the PICS to claim
  that profile too.

`tslan-cert coverage` prints the table, so the coverage of each profile
version is public.

A test's ID is its requirement's with a number, `CORE-04.1`, and is
never reused. Each test is written to one template: purpose, the PICS
items it needs, the requirement and its section, the tester resources
(ports, Wi-Fi, probe), the procedure, the pass and fail conditions,
and the usual causes of failure. The catalog is generated from the test
code, so the two cannot disagree.

### PICS

The PICS is a TOML file. Its gPTP items are those of the 802.1AS-2020
PICS proforma, which IEEE allows to be reproduced and published [9], and
its MRP items those of 802.1Q's. tsLAN adds its own: profiles and
versions, roles, SR classes, formats and channel counts, optional
features (Working Clock, AVB Lite escalation, Class A on a wireless AP,
Voice Assistant capabilities, robotics tier), the DUT's restart method,
and its addresses. Discovery writes most of it, and only what cannot be
discovered is asked. It decides which tests apply, and the report
includes it.

### Verdicts

| Verdict | Meaning |
|---|---|
| PASS | Observed and met |
| FAIL | Observed and not met: a "shall" or "must" |
| WARN | Observed and not met: a "should" or a recommendation |
| INCONCLUSIVE | Could not be observed with what this run has |
| NOT APPLICABLE | The PICS rules it out |
| DECLARED | Taken from the PICS |

The profiles give each requirement a status, and the catalog reads it:

- M, mandatory: a miss is a FAIL. Where the text names a condition, such
  as "If it offers H.264", the PICS decides whether it holds.
- R, recommended: a miss is a WARN.
- O, optional: tested only when the PICS claims the option, and then a
  miss is a FAIL.

A test passes only when its pass conditions have been seen and none of
its fail conditions has; anything else is a FAIL or, where the tester
could not see enough, INCONCLUSIVE. A certification run passes with no
FAIL, and no INCONCLUSIVE except in a recommended requirement.

Each FAIL shows the requirement's text and section, the evidence (the
frames, with times, and their place in the capture), and, where one is
known, the usual cause, from the faults already found on the bench:
padding read as an MRP attribute, a LeaveAll applied to every attribute
type, a talker that changes its TSpec under the same stream ID.

### Reports and bundles

`report.html` is one self-contained file, readable offline.

The bundle for certification is a folder: the report, `results.json`,
the PICS, the captures, and `manifest.json`, which gives the tool
version, the DUT's firmware version from its entity model, and a hash
of each file. For AVB Wireless, `analyze-wireless --bundle` adds the
capture checks' results and the capture of the air they read. It goes
into a pull request as it is (see Certification), so the captures keep
only the frames the tests used, cut to their headers where the payload
does not matter, and `verify` refuses a bundle over 50 MB, where GitHub
starts to warn.

`tslan-cert verify BUNDLE` checks a bundle without the DUT:

- the tool version is a release, and the bundle's files match their
  hashes;
- the evidence each result cites is in the captures at the times it
  gives, and the values a result rests on (intervals, turnaround
  times, link delays) come out the same when computed again from the
  captures; the AVB Wireless capture checks come out the same when
  computed again from the capture of the air;
- the results cover every test and capture check of the profiles and
  roles the PICS claims, and every requirement of a claimed profile
  has a test, a capture check or an UNTESTED entry;
- no test ended FAIL, and none of a "shall" requirement ended
  INCONCLUSIVE.

An open-source tool cannot prove that a vendor did not change it before
the run. The bundle makes a claimed result reproducible and its
captures checkable, and certification rests on that.

## Profile coverage

| Profile | Roles | Tester | What is tested | What is hard |
|---|---|---|---|---|
| AVB Core 1.0 | talker, listener, bridge | 1 port for an endpoint, 3 for a bridge | Pdelay, Announce and Sync intervals and receipt timeouts; `asCapable` after 2 to 5 exchanges; `Pdelay_Resp` within 15 ms; link delay of −80 to 0 ns tolerated; several responders; `tu` on a grandmaster change; MRP timers, EndMark, MRPDUs split, malformed MRPDUs; Domain declarations for each class and adopting the neighbor's; MVRP before the stream; TSpec and shaping; the stream ID and the bindings across a restart; starting on Listener Ready with no ACMP; answering CONNECT_TX; Listener Ready from the advertisement alone; discarding other formats; the entity model's descriptors and values, names kept across a restart, locking, at least 16 registered controllers, notifications and CONTROLLER_AVAILABLE, and the commands every endpoint answers; the Working Clock: fast start, fixed port roles, Sync at −7 and −6, plausibility, holdover and loss, domain 1 undisturbed by domain 0 | Restarts need a remote restart or an operator. A bridge's 50 ms grandmaster change needs two emulated grandmasters on two ports. Shaping is measured from hardware receive stamps |
| AVB Lite 1.0 | endpoint | 1 port, with the tester acting as a non-AVB switch; a real unmanaged switch optional | the fallback conditions, and no promotion back; the beacon; GET_LITE_STATUS and SET_LITE_CONFIG; the PTP profile, the Grandmaster Link TLV and the link-speed correction; CVU SRP messages, timing, admission and refusal; VLAN and priority marks; pacing; EEE and PAUSE off | Presentation-time accuracy needs the media probe or the DUT's counters |
| AVB Wireless 1.0 | AP, station | an AX210, as station to test an AP, as AP to test a station | Mode A and Mode B time; individually addressed Announce and Signaling; unicast translation; the BSSID carrier; ACMP copies; admission by frame budget; Class A only when allowed; UP and PCP; GET_WIRELESS_STATUS | FTM support varies by chip and firmware; airtime and regulatory domain vary by bench |
| Basic Audio 1.0, Extended Audio 1.0 | talker, listener | 1 port | AAF, 24-bit and 32-bit samples in 32 bits, at 48, 96 and 192 kHz; Class B always, Class A where required; 2 and 8 channels in each class, and every smaller size; samples per frame; one AVTPDU per Ethernet frame; channels from the lowest; no Class B stream at Class A's rate; AUDIO_UNITs, one-channel MBLA clusters and stated latency; mappings changed, refused and kept across a restart; formats refused while a stream runs | How well a listener plays audio, past the channel each output plays (BA-07.2): GET_COUNTERS, or the media probe |
| Basic Video 1.0 | talker, listener | 1 port | MJPEG offered and accepted; RFC 2435 fragmentation, the M bit, `tv` in the last AVTPDU; H.264 packet types, `ptv` and `h264_timestamp`; the reservation limit for the link rate, a smaller one at 720p, and the fallback to it; pacing across the frame period, and each frame sent by its deadline; the formats, picture sizes and frame rates listed for the link rate; the frame rate in VIDEO_CLUSTER; raw video's packets, header fields, reservation and presentation times, sent and accepted; H.264 offered beside MJPEG, with square pixels; VIDEO_UNITs, clusters, maps and stated latency; formats, sizes and rates set; audio paired with video by unit index and sent together | Whether a listener shows the picture: its counters, or the operator |
| Extended Video 1.0 | talker, listener | 1 port of 1 Gb/s or faster | raw video in 4:4:4 and at 10 bits: its packing, header fields and colour space, in Class A; the formats listed and taken for the link rate; streams over 75% of the link refused; `evt`, HLG and PQ, and the transfer function CONTROL; H.264 in the Main and High profiles: the level, the reservation and bit rate, B pictures, and its CONTROL. EV-01 and EV-02 are covered by the tests of Basic Video and Extended Audio | Raw video above 1080p at 30 frames a second in 4:4:4 does not fit the tester's port, so larger formats are checked in the descriptors. Whether a listener applies HLG or PQ, and decodes each level, shows only on its display. JPEG XS has no stream format yet |
| Voice Assistant 1.0 | voice endpoint, assistant | 1 port | the voice unit; capture channel kinds; the protocol's commands within 240 ms and its status codes; unsolicited responses and events; gates that keep bindings and close within 5 ms; CONTROL descriptors, named, and settings kept across a restart; the voice activity byte's placement, its bits, and zero in silence; reserved fields; the state SET_VOICE_STATE returns; events numbered and stamped on PTP time, within 10 ms; an assistant dropping a repeated event; with the operator, the endpoint's own sound ducked and stopped, and its indicator | Whether voice activity is detected correctly needs speech at the microphone: the probe or a speaker, later |
| AV Calling 1.0 | call endpoint, call entity | 1 port | the whole call protocol, with the tester as the other side: probing, ringing, retries, timers, ring limits, no sound or pictures before an answer, unbinding at the end, formats and classes, a call in Class A, reading the other side's `path_latency` before playing; VENDOR_UNIQUE_SUPPORTED | "Starts the call application" needs it closed, an operator step. Lip sync shows only at the DUT's speaker and display |
| Robotics 1.0 | bridge, controller, safety supervisor, actuator | 1 to 3 ports; Tier 2 needs TAS, and preemption for ROBO-31 | Domain 1 relay and endpoint rules; PCP and queue mapping; CBS idle slopes and the 75% budget; PSFP policing; CRC-32C, epochs and counters; the safety state machine, driven by faults and read from `JointStateArray`; heartbeat rate and contents; the ATDECC entity | Actuators are tested with their motors disconnected or in a fixture; the tester never sends torque to a moving robot |
| Robotics TSCF 1.0 | sensor talker, motion controller, actuator listener, bridge, ATDECC controller | 1 to 3 ports | `ACF_SENSOR` and `ACF_GPC` formats; timestamps; Class C use and the fallback to A; adopting the Class C Domain; packing; SENSOR_CLUSTER descriptors; a bridge's Class C support, priority regeneration and 75% limit | "Applies values at their presentation time" needs feedback from the actuator |

The conformance tables have 389 rows: AVB Core 55, Basic Audio 19,
Extended Audio 4, Basic Video 65, Extended Video 23, AVB Lite 18, AVB
Wireless 56, Voice Assistant 26, AV Calling 57, Robotics 31 and Robotics
TSCF 35. `tslan-cert coverage` shows which have a test.

## Testing the tester

Every test has to be shown to pass a good DUT and fail a bad one.

- **Good DUTs:** gptpd, avb-endpointd, avb-bridged, the ESP32 firmware,
  and, for the requirements they meet, the MOTU 8D, the PreSonus and
  MOTU switches and the Mac mini.
- **Bad DUTs:** `tslan-faulty-dut` breaks one requirement at a time,
  and each fault must fail its own tests and no others. A fault that
  leaves out what its requirement only recommends must make its own
  tests WARN instead, and the good simulated DUT follows every
  recommendation.
- **In simulation first.** Because the protocol crates are sans-I/O,
  the tester and the faulty DUT can run in one process on a simulated
  network and a simulated clock, as clknetsim does for linuxptp: every
  test against every fault, in seconds, with the same result each time,
  on any CI machine. veth pairs in network namespaces then check the
  I/O layer, and the bench checks the timing tests with hardware time
  stamps.
- **Repeatability:** each test runs 20 times against a good DUT on the
  bench before release, and any test that ever gives another verdict is
  fixed before it ships.

## Certification

The profiles are open, and the tool is too, so certification rests on
evidence anyone can check. It is tracked, checked and published on
GitHub, in a public repository of listings,
[tslan-org/cert](https://github.com/tslan-org/cert). A listing,
everything it rests on and every change to it are in that repository's
history. The repository exists, with only a README, and opens for
submissions when the tool is complete.

1. **Run.** The vendor runs `tslan-cert run --certify` on a released
   version of the tool, then `tslan-cert verify` on the bundle.
2. **Submit.** The vendor opens a pull request that adds the bundle
   under `listings/<vendor>/<device>/<firmware>/`, with a
   `submission.toml`: the vendor, the device, the firmware version,
   the profiles and roles claimed, and a contact. The pull request
   template lists what to check first. The vendor submits from their
   company's GitHub organization, whose domain is verified, and signs
   the commits.
3. **Check.** A workflow runs on the pull request. It installs the
   release of tslan-cert the bundle names, checks that release's
   checksums and provenance, and runs `tslan-cert verify`, with the
   result for each requirement in the job summary. It runs on the
   `pull_request` event, which gives a pull request from a fork
   read-only permissions and no secrets, and never on
   `pull_request_target`; a second workflow, started when the first
   ends, posts the result as a comment and sets the labels.
4. **Review.** A tsLAN maintainer, named in CODEOWNERS, reviews what a
   workflow cannot: that the submitter speaks for the vendor, that the
   firmware version is one that ships, that operator answers are
   plausible and that WARNs are explained. Questions go in the pull
   request, and the vendor answers there or pushes a new bundle.
5. **List.** A maintainer merges the pull request, and that lists the
   device. A workflow builds the listing site on GitHub Pages from the
   repository: a page for each device with its profiles and their
   versions, its report and its bundle, and `listings.json` for anyone
   who wants the data, the tsLAN website included.
6. **Re-test.** Anyone who reproduces a FAIL on a listed device and
   firmware opens an issue from the "Report a failure" form, with their
   own bundle. When a maintainer reproduces it or the vendor agrees, a
   pull request marks the listing withdrawn, with the reason, until a
   fixed firmware is listed. A withdrawn listing stays on the site,
   marked. Plugfest re-tests are added to a listing the same way, as
   re-test records.

A submission's state is its pull request's labels: `submitted`,
`checks failed`, `changes requested`, `checks passed`, then merged. A
listing's state is the `status.toml` beside its bundle: listed,
withdrawn or superseded. A GitHub Project can show both across vendors.

tslan-cert itself is released from `tslan-org/cert-tool` by a workflow,
as GitHub Releases with checksums and build provenance attestations,
so the check workflow, and anyone else, can confirm that a binary was
built from the tagged source (`gh attestation verify`). The workflow
drafts each release, and a maintainer publishes it after reading it.

A lab may run the tool for a vendor and open the pull request on the
vendor's behalf; the listing then names the lab as well.

Still to be set: the listings repository's maintainers, whether a
verified domain is required or only preferred, what a new
firmware version of a listed device needs (a full run, or the tests
its changes touch), and where captures too large for the repository
go.

## Milestones

1. **Foundations and AVB Core time.** `doctor`, discovery, the PICS,
   the runner, captures, the HTML report, packages (.deb, .rpm,
   PKGBUILD, as triib's); requirement IDs in AVB Core; the gPTP tests
   for endpoints. Checked against the ESP boards, avb-endpointd, the
   MOTU 8D and the Mac.
2. **AVB Core reservation and connections, Basic and Extended Audio.**
   MRP, MSRP and MVRP tests, restarts, the connection rules, every
   stream size and rate. `tslan-faulty-dut` and the namespace CI.
3. **Bridges.** Three-port runs: relay, grandmaster changes, MSRP
   propagation, shaping, priority regeneration, VLANs. Checked against
   avb-bridged and the MOTU and PreSonus switches.
4. **AVB Lite.**
5. **Voice Assistant, AV Calling and Basic Video.**
6. **Robotics and Robotics TSCF.**
7. **AVB Wireless.**
8. **The image, the web page, the media probe and certification.**
   Bundles, `verify`, the certifications repository with its templates,
   workflows and listing site, and signed tool releases.

Each milestone ships as a release usable on its own: after the first, a
vendor can already check gPTP.

Where it stands on 2026-12-24: every requirement of the 11 profiles has
a test, a capture check, or an UNTESTED entry that says why the network
cannot show it (DECLARED or NOT TESTABLE). Each test is checked against
the simulated device, where each of its faults must fail it and pass
every other test, and on virtual links; the AVB Wireless air checks are
checked against synthetic captures. None has run against a real device
on hardware time stamps yet, which is what remains of each milestone,
with these gaps:

- Bridges run on several ports through an example program, not yet
  through `tslan-cert run`.
- No device implements GET_WORKING_CLOCK_STATUS, the status query of
  AVB Core §2.5, yet, so the four Working Clock tests that need it end
  INCONCLUSIVE on real devices, and CORE-33.1 ends WARN. The AVB Lite
  tests read GET_LITE_STATUS, which its profile defines too.
- The image, the web page and the media probe (milestone 8) are not
  started; the bundles, `verify`, the certifications repository and the
  release workflow are written but have not run on GitHub.

## Decisions

Taken 2026-12-07:

- The tool is `tslan-cert`, in its own repository, `tslan-org/cert-tool`.
- Certification is self-run: the vendor submits the bundle, tsLAN
  checks and lists it, and labs may offer the same run as a service.
- Certification is tracked, checked and published on GitHub, in
  `tslan-org/cert`: a bundle is submitted as a pull request, a workflow
  checks it, a maintainer approves it, and merging lists the device on
  a site built from the repository.
- Requirement IDs go into the profiles' conformance tables now, while
  the profiles are drafts.
- The tester is a separate tool first; triib may get a Conformance
  view on the same engine once the engine settles.
- The media probe is a development aid only, not part of
  certification.
- tsLAN defines the test agent's messages, and the agent is optional: a
  device without one certifies with operator answers.

Taken 2026-12-09:

- CORE-02's timeout windows widen by 100 ppm, the most a gPTP clock
  may be off nominal, since tslan-cert times them on its own clock.
- `verify` stays strict: a bundle needs a result for every test and
  capture check that applies, and every requirement of a claimed
  profile needs a test, a capture check or an UNTESTED entry.
- The AVB Wireless capture checks and the captures they read go into
  the bundle, and `verify` computes the checks again from them.
- The status query, GET_WORKING_CLOCK_STATUS, gets its sub-protocol
  from a profile: AVB Core §2.5 gives `0x00A`, with a protocol_version
  and NO_SUCH_DESCRIPTOR, and recommends it as CORE-33.
- Releases are drafted, and a maintainer publishes each after reading
  it.
- TSCF-05 and TSCF-11 keep checking that a talker follows a moved
  Class C Domain. Their priority 6 and VLAN 2 defaults only matter for
  statically provisioned streams, and get no test of their own.
- The AVB Core tests run on a Wi-Fi station's wired port when its PICS
  claims AVB Core.

Taken 2026-12-10:

- On a call endpoint that does not answer tslan-cert's calls alone, the
  ten AV Calling tests that need an answered call ask the operator to
  answer each call, and `run` names them in a warning before the first
  test. CALL-19.1, on AUTO_ANSWERED, stays for devices that answer
  alone.
- BA-07.2 checks that a listener plays the stream's channels from the
  lowest up, at its audio outputs. The operator says where a 1 kHz
  tone plays, one channel at a time, or an audio input on the tester
  computer records the outputs (`--audio-in`), with a tone of its own
  in each channel. `listener_channels` in the PICS says how many
  channels the listener plays.
- A fault that leaves out what a requirement only recommends makes its
  tests WARN, and the fault matrix expects that WARN, so a
  recommendation with no "shall" beside it can still have a fault.
  A fault that breaks a requirement and also leaves out a recommendation
  names both, and the recommendation's tests WARN.
- Tests may ask the operator to place, end or decline a call, restart
  the DUT, set its AVB Lite media VLAN, re-associate its Wi-Fi station,
  cause a voice event, make it play a sound of its own, or say what it
  plays or shows. Each works as answering a call does: `run` names the
  tests that need it before the first test, and the simulated DUT plays
  the operator. The tests that restart the DUT also run on a device that
  only the operator can restart. CORE-51.1 runs on one that cannot be
  restarted too, without its restart part.
- tslan-cert tests the caller side of AV Calling as well as the callee
  side, and a PICS item (`places_calls`) marks a call endpoint that
  only answers calls. For the caller tests, tslan-cert advertises a call
  entity of its own named tslan-cert, answers CALL_PROBE and CALL_RING
  by the test's policy, and sends CALL_RINGING, CALL_PREVIEW and
  CALL_ACCEPT from a controller of its own. CALL-14 and CALL-29 now have
  caller tests; CALL-30 stays untested, as its indication shows only to
  a person at the DUT.
- AVB Core tests that wait out the profile's timers, such as the 5
  minutes of CORE-34, stay in the default run, though they add about
  15 minutes to a run on a cable.
- WL-39 and WL-41 to WL-43 are NOT TESTABLE until the tester's radio
  can act as an access point.

## Risks

- **Draft profiles move.** Tests are tied to a profile version, and the
  catalog says which. A change in a profile changes the tests in the
  same release.
- **The tester's own bugs fail good devices.** The faulty DUT, the good
  DUTs and the repeatability runs are there for this, and every FAIL
  carries its evidence so a vendor can dispute it.
- **Wi-Fi tests depend on chips.** The AX210 is the only card the
  bench has used for FTM and TSF capture; other cards may be added once
  they are checked.
- **Robotics tests touch machines that move.** The suite refuses to run
  the actuator tests unless the PICS says the DUT is in a fixture or its
  motors are disconnected.

## Sources

All of these are publicly available.

1. OpenAvnu: https://github.com/Avnu/OpenAvnu; OpenSRP: https://github.com/PADL/OpenSRP; linuxptp: https://linuxptp.nwtime.org/
2. UNH-IOL, 1588 port latency test plan (the template its plans share): https://www.iol.unh.edu/sites/default/files/testsuites/1588/1588_Port-Latency_TestPlan_v1.0.0.pdf
3. OPEN Alliance, Automotive Ethernet ECU Test Specification, Layer 3-7, v3.0: https://opensig.org/wp-content/uploads/2024/09/OA_Automotive_Ethernet_ECU_TestSpecification_Layer_3-7_v3.0-_final.pdf
4. AUTOSAR, Testability Protocol and Service Primitives: https://www.autosar.org/fileadmin/standards/R1.2.0/TC/AUTOSAR_PRS_TestabilityProtocolAndServicePrimitives.pdf
5. Vector, automotive Ethernet conformance tests with CANoe: https://www.automotiveworld.com/news-releases/performing-automotive-ethernet-conformance-tests-is-easy-with-canoe/
6. clknetsim: https://github.com/mlichvar/clknetsim
7. Keysight, Novus Mini data sheet: https://www.keysight.com/content/dam/keysight/en/doc/ungate/data-sheets/Novus-Mini-Compact-Network-Tester.pdf
8. la_avdecc: https://github.com/L-Acoustics/avdecc
9. IEEE 802.1AS-2020, its PICS proforma in Annex A; IEEE 802 standards are free to download through the IEEE GET Program: https://standards.ieee.org/about/get/
