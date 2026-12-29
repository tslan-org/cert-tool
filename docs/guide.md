# tslan-cert guide

This guide takes you from installing tslan-cert to a certified device: what you need, how to run the tests, how to read the results, and how to submit a device for tsLAN certification.

tslan-cert is early work. Each section says what works today and marks what is still to come as **planned**. Planned parts follow the [plan](plan.md), and their details may change before they ship.

| | Today | Planned |
|---|---|---|
| Tests | Every requirement of the eleven profiles has a test, a capture check or a stated reason it cannot be seen from the network | Checking the tests against real devices, profile by profile ([Milestones](plan.md#milestones)) |
| Where tests run | Against a built-in simulated device, or on one network port cabled to your device; bridges on several ports through an example program; AVB Wireless air checks from a capture | Several ports in `tslan-cert run` itself |
| Results | Lines on the terminal, and a bundle: `report.html`, `results.json`, `junit.xml`, the PICS, a capture of each test, for AVB Wireless the capture checks and the capture they read, and a manifest, which `tslan-cert verify` checks | |
| Certification | Not open yet | Submitted, checked and listed on GitHub |

## 1. What you need

### To try it

A computer with Rust 1.95 or later; with rustup, the first `cargo` command here downloads the version this repository pins. Nothing else: the simulated device runs inside the tool.

### To test a device

| What you test | What the tester computer needs |
|---|---|
| An endpoint, any wired profile | A Linux computer with one Intel I210, I225 or I226 Ethernet port, cabled straight to the device |
| A bridge | Three such ports, one for each neighbor tslan-cert plays, and one for propagation tests |
| AVB Wireless, an access point or a station | An Intel AX210 Wi-Fi card |
| Robotics Tier 2 bridges | The same ports as any bridge. The TAS window, its guard band (ROBO-06) and Frame Preemption (ROBO-31) are not tested today |
| An audio listener, optionally | A sound card input on the tester computer, cabled to the device's audio outputs, and `arecord` from alsa-utils; without it, you listen to the outputs yourself |

Today tslan-cert runs on one port, on Linux, as root: it opens raw sockets, turns on the port's hardware time stamps, and takes the link down and up with `ip`. More ports, for bridges, and Wi-Fi are planned. [Connect the device](#4-connect-the-device) walks you through hooking it up.

The ports must time-stamp frames in hardware. Today a port without a hardware clock, such as a virtual link, runs every test on software time stamps and says so: good for trying tslan-cert, not for certifying. There, the tests that judge time to microseconds end INCONCLUSIVE and say why: CORE-05.1, the Working Clock checks CORE-26.1, CORE-26.2, CORE-30.1 and CORE-32.1, which find the link delay over 800 ns, CORE-16.1, BV-14.1 and BV-51.1, which cannot see how a stream is shaped, and BV-40.1 and BV-52.1, which check presentation times against arrival. The interval, timeout, role and protocol tests still run. Planned: macOS and Windows, on the same terms.

You do not need a switch, network taps, a second computer or reference devices. tslan-cert plays every other device the tests need: the gPTP neighbor, the grandmaster, the bridge, the talker or listener, the controller, and a misbehaving version of each.

### From the device

- Firmware you can name by version. A certification run records it.
- A way to restart it. tslan-cert prefers the ATDECC REBOOT command, then a smart plug or PoE port you name, and asks you to power-cycle it only if neither is available.
- Ideally, GET_AVB_INFO, so tslan-cert can read the device's own state, such as `asCapable`. Without it, the tests that need that state end INCONCLUSIVE, or ask you a question (see [Tests that need the device's state](#tests-that-need-the-devices-state)).

## 2. Install

### Today, from source

```sh
git clone https://github.com/tslan-org/cert-tool
cd cert-tool
cargo build --release -p tslan-cert
```

Building needs the ALSA headers, which a crate it uses for audio streams asks for: `libasound2-dev` on Debian and Ubuntu, `alsa-lib-devel` on Fedora, `alsa-lib` on Arch. The program does not use ALSA when it runs.

The program is `target/release/tslan-cert`. To put it on your path instead:

```sh
cargo install --path crates/tslan-cert
```

The examples in this guide assume `tslan-cert` is on your path.

### From the first release

Nothing is released yet. From the first release, each release on [GitHub Releases](https://github.com/tslan-org/cert-tool/releases) has packages and tarballs for x86-64 and 64-bit Arm Linux. The x86-64 files are:

| File | For |
|---|---|
| `tslan-cert_VERSION-1_amd64.deb` | Debian and Ubuntu |
| `tslan-cert-VERSION-1.x86_64.rpm` | Fedora |
| `tslan-cert-VERSION-x86_64-unknown-linux-gnu.tar.gz` | Any Linux with glibc 2.34 or later: the program, the README, this guide, `try-on-veth.sh` and the sample PICS |
| `PKGBUILD` | Arch Linux: it builds the package from the release's source |
| `SHA256SUMS` | The checksum of every file |

The Arm files have `arm64` or `aarch64` where these have `amd64` or `x86_64`; `PKGBUILD` and `SHA256SUMS` serve both. Install the package for your system:

```sh
sudo apt install ./tslan-cert_0.1.0-1_amd64.deb    # Debian, Ubuntu
sudo dnf install ./tslan-cert-0.1.0-1.x86_64.rpm   # Fedora
makepkg -si                                        # Arch Linux, in a folder with the PKGBUILD
```

The packages put `tslan-cert` in `/usr/bin`, the README and this guide in `/usr/share/doc/tslan-cert`, and `try-on-veth.sh` and the sample PICS (`pics/`) in `/usr/share/tslan-cert`. They bring in `ip`, from iproute2, and suggest linuxptp, the device `try-on-veth.sh` runs at the far end by default. Give the script the installed program: `/usr/share/tslan-cert/try-on-veth.sh /usr/bin/tslan-cert`.

Check what you download before you install it. Its checksum must match its line in `SHA256SUMS`:

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

And its build provenance attestation must show that the release workflow built it from the tagged source of tslan-org/cert-tool:

```sh
gh attestation verify tslan-cert_0.1.0-1_amd64.deb --repo tslan-org/cert-tool
```

The attestation covers the program inside the packages and tarballs too, so `gh attestation verify` checks an installed `tslan-cert` as well (see [Certify a device](#8-certify-a-device)). A program built from the `PKGBUILD` is built on your computer, so it has no attestation.

### Planned

- A bootable image that turns any x86-64 computer with I226 ports into a tester computer, with tslan-cert's web page at `http://tslan-cert.local`, and a reference computer listed by part number for labs and vendors who want one ready to boot.

## 3. Try it without a device

Every test can run against the built-in simulated device. It is a good way to learn the tool, and it is how the tests themselves are checked.

List the tests:

```sh
tslan-cert list
```

```text
TEST       REQ      TITLE                                      SEES                               TIME
CORE-01.1  CORE-01  Pdelay_Req intervals                       the wire                            32s
CORE-02.1  CORE-02  Domain 0 intervals and timeouts            the wire                            38s
CORE-03.1  CORE-03  asCapable after 2 to 5 exchanges           the wire and the DUT's state        10s
CORE-04.1  CORE-04  Pdelay_Resp within 15 ms                   the wire                            11s
CORE-05.1  CORE-05  asCapable with a negative link delay       the wire and the DUT's state        50s
CORE-06.1  CORE-06  Pdelay_Req stops with several responders   the wire                            22s
CORE-07.1  CORE-07  MRP periodic, LeaveAll and join timers     the wire                            45s
...
TSCF-21.1  TSCF-21  Classes A, B and C within 75%              the wire                            21s
```

The tests go profile by profile, AVB Core first. The output calls the device being tested the DUT, the device under test: the device cabled to the test port, or the simulated one. `SEES` says how a test sees its result: from the frames the device sends alone, or also from the device's own state. `TIME` is about how long the test takes on a cable; in simulation every test takes a fraction of a second.

Run them all:

```sh
tslan-cert run --sim
```

```text
simulated DUT, no fault
154 tests, 10 that apply to the DUT, about 246 s on a cable

CORE-01.1  PASS          Pdelay_Req intervals                       29 intervals at 1 s, 1000.0 to 1000.0 ms
CORE-02.1  PASS          Domain 0 intervals and timeouts            11 Announce intervals from 1000.000 ms to 1000.000 ms; ...
CORE-03.1  PASS          asCapable after 2 to 5 exchanges           asCapable TRUE after 2 exchanges
CORE-04.1  PASS          Pdelay_Resp within 15 ms                   answered 10 Pdelay_Req, the slowest in 0.201 ms
CORE-05.1  PASS          asCapable with a negative link delay       asCapable stayed TRUE with the link delay made -40 ns and -70 ns
CORE-06.1  PASS          Pdelay_Req stops with several responders   stopped after Pdelay_Req 3, and sent none in the 18.0 s that followed
CORE-07.1  PASS          MRP periodic, LeaveAll and join timers     periodic transmissions every 1022 ms, LeaveAll every 11.8 to 11.8 s, ...
CORE-08.1  PASS          EndMark before padding                     2 MRPDUs with padding each had an EndMark of 0x0000 before it
CORE-09.1  NOT APPLICABLE Declarations split into MRPDUs             the PICS lists no stream output
...

154 tests: 10 PASS, 144 NOT APPLICABLE
results in tslan-cert-results/results.json
report in tslan-cert-results/report.html, with junit.xml, pics.toml, manifest.json and 10 captures
```

With no PICS, tslan-cert takes the DUT for the plainest device, an AVB Core endpoint with no streams, so most tests do not apply: each NOT APPLICABLE line says why. Give the simulated device a sample PICS to try another kind of device. The samples are in `scripts/pics` in the source, and in `/usr/share/tslan-cert/pics` once a package is installed:

```sh
tslan-cert run --sim --pics scripts/pics/audio-basic.toml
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
               0.201 s  reads the DUT's state from ATDECC entity 02005efffe100001 from 02:00:5e:10:00:01, AVB_INTERFACE 0
               2.201 s  link up
               2.206 s  after exchange 1: asCapable TRUE

1 test: 1 FAIL
```

Under a test that failed or could not decide, the tool prints the requirement it checks, with its section in the profile, and the evidence, timed from the start of the test. Each fault breaks one requirement: the tests of that requirement fail, and every other test passes. `tslan-cert faults` lists 219 of them.

To see how each requirement of a profile is covered, by a test or by a stated reason:

```sh
tslan-cert coverage --profile avb_core
```

The tool carries all eleven profiles: AVB Core, Basic Audio, Extended Audio, Basic Video, Extended Video, AVB Lite, AVB Wireless, Voice Assistant, AV Calling, Robotics and Robotics TSCF Streams. `tslan-cert coverage` with no profile lists them all.

## 4. Connect the device

This walkthrough takes you from a tester computer and a device to a first test on the cable. Today tslan-cert tests one device on one port.

```text
          your network (SSH, updates)
                     │
          ┌──────────┴───────────┐
          │   tester computer    │
          │   eno1       enp5s0  │  enp5s0: Intel I210, I225 or I226
          └──────────────┬───────┘
                         │  one Ethernet cable, nothing in between
          ┌──────────────┴───────┐
          │  device under test   │
          └──────────────────────┘
```

The names `eno1` and `enp5s0` are examples: use your computer's own.

### Step 1: Choose the test port

The test port is for the tests alone. tslan-cert takes its link down and up during a run, so never test on the port you reach the computer through.

List the ports, then look at the time stamps of the one you chose:

```sh
ip -br link
ethtool -T enp5s0
```

A port that can test has `hardware-transmit` and `hardware-receive` among its capabilities, and a hardware clock: `PTP Hardware Clock: 0`, or on newer ethtool `Hardware timestamp provider index: 0`. A port that shows `none` there can only try tslan-cert, on software time stamps.

### Step 2: Free the port

Stop any gPTP or MRP software on the test port, such as ptp4l, phc2sys, gptpd or mrpd. It would answer the device alongside tslan-cert, and a device that gets two answers to its Pdelay_Req is meant to stop sending them (CORE-06). phc2sys would also steer the clock tslan-cert times frames by. To see what is running:

```sh
pgrep -a 'ptp4l|phc2sys|gptpd|mrpd'
```

Stop each with `systemctl stop` on the service that started it, or end it if you started it by hand.

Turn off Energy Efficient Ethernet on the port, which can add a varying delay to gPTP frames:

```sh
sudo ethtool --set-eee enp5s0 eee off
```

These changes last until the computer restarts. `tslan-cert doctor`, in step 4, checks both: it finds gPTP and MRP software that is running, and Energy Efficient Ethernet left on.

### Step 3: Prepare the device

- Note its firmware version. A certification run records it.
- Leave gPTP and ATDECC on, as they come from the factory. tslan-cert finds the device through ATDECC and reads its state with GET_AVB_INFO (see [Tests that need the device's state](#tests-that-need-the-devices-state)). The device needs no IP address.
- A device powered over Ethernet gets no power from the test port. Put a PoE injector between them, which passes frames through untouched, or use the device's own power supply.

### Step 4: Cable them

Cable the test port straight to the device's AVB port, with one Ethernet cable, Cat 5e or better. Put nothing else in between: no switch and no tap. A switch answers or drops the device's gPTP frames instead of passing them on, and a passive tap can stop a gigabit link from forming.

Turn the device on, let it start, then check the link:

```sh
ethtool enp5s0 | grep -E 'Speed|Duplex|Link detected'
```

```text
	Speed: 1000Mb/s
	Duplex: Full
	Link detected: yes
```

Full duplex, at 1000 or 100 Mb/s, is what you want.

`tslan-cert doctor` checks the rest of the setup at once: the link, the port's PTP hardware clock, the privileges tslan-cert runs with, the `ip` program, and other programs that run gPTP:

```sh
sudo tslan-cert doctor --port enp5s0
```

```text
ok    enp5s0 interface  Ethernet, MAC address 00:00:5e:00:53:10
ok    enp5s0 link       up, 1000 Mb/s, full duplex
ok    enp5s0 clock      PTP hardware clock /dev/ptp0: hardware time stamps
ok    privileges        it can open raw sockets and turn on time stamping
ok    ip                /usr/sbin/ip, for taking links down and up
FIX   other programs    ptp4l (pid 1234) runs on enp5s0: stop it for the run

1 thing to fix before testing
```

Each `FIX` line says what to do. It reads the system and changes nothing.

### Step 5: Check that tslan-cert sees the device

Run one short test that needs only the wire:

```sh
sudo tslan-cert run --port enp5s0 CORE-04.1
```

```text
the DUT cabled to enp5s0
hardware time stamps, PTP clock 0
ATDECC entity 00005efffe005301 from 00:00:5e:00:53:01, AVB_INTERFACE 0
1 test, about 11 s on a cable

CORE-04.1  PASS          Pdelay_Resp within 15 ms                   answered 10 Pdelay_Req, the slowest in 0.412 ms

1 test: 1 PASS
results in tslan-cert-results/results.json
```

The lines at the top say the run is ready:

- `hardware time stamps, PTP clock 0`: the port's hardware clock times the run. `software time stamps` means the port has none: fine for trying tslan-cert, not for certifying.
- `ATDECC entity ...`: tslan-cert found the device and can read its state. If it says `no ATDECC entity answered ENTITY_DISCOVER within 3 s` instead, the run goes on, and the tests that need the device's state end INCONCLUSIVE (see [Questions](#10-questions)).

If the run stops with `the link on enp5s0 is down: is the DUT cabled to it and on?`, go back to step 4.

### Step 6: Run every test

```sh
sudo tslan-cert run --port enp5s0
```

Today's five tests take about two minutes. During some of them tslan-cert takes the link down and up itself, so the device sees its cable come and go. If you stop a run with Ctrl+C, tslan-cert brings the link back up before it ends, and says so. Only if tslan-cert is killed outright, such as with `kill -9`, can the link stay down; bring it back with:

```sh
sudo ip link set dev enp5s0 up
```

[Read the results](#7-read-the-results) says what each verdict means, and [Run the tests](#6-run-the-tests) has the other ways to run.

### Step 7: Put the computer back

When you are done, start again what you stopped in step 2, and turn Energy Efficient Ethernet back on if you use it:

```sh
sudo ethtool --set-eee enp5s0 eee on
```

## 5. Describe the device: the PICS

The PICS (protocol implementation conformance statement) says what the device is and does: its profiles and their versions, its roles, its SR classes, its stream formats and channel counts, optional features such as the Working Clock or AVB Lite, and how to restart it. It decides which tests apply: a test that does not apply to the device ends NOT APPLICABLE, with the reason.

It is a TOML file, `pics.toml`, and a run takes it with `--pics`. Without one, tslan-cert takes the device to be an AVB Core talker and listener of Classes A and B, which it cannot restart.

### Let tslan-cert propose it

You do not write it from scratch. With the device cabled as in [Connect the device](#4-connect-the-device), let tslan-cert watch it for ten seconds:

```sh
sudo tslan-cert discover --port enp5s0
```

```text
watching the DUT cabled to enp5s0 for 10 s
  seen     ATDECC entity 00005efffe005301 from 00:00:5e:00:53:01, entity model 00005e0000530001
  seen     talker: 2 stream sources (ADP)
  seen     named "studio-mic", firmware "2.4.1" (ENTITY descriptor)
  seen     SR classes {A, B} (its MSRP Domain declarations)
  seen     gPTP in domain(s) {0}: 10 PdelayReq, 10 PdelayResp, 10 PdelayRespFollowUp
  assumed  claims the AVB Core Profile: every tsLAN device does; add the other profiles it claims
  assumed  restart = "none": say "atdecc-reboot" if it restarts on ATDECC REBOOT, ...

wrote the proposed PICS to pics.toml: check it, then run with --pics pics.toml
```

It answers the device's gPTP as a neighbor would, asks for its ATDECC entity and reads its ENTITY descriptor, and notes the SR classes, streams and VLANs it declares. What it saw goes into `pics.toml`; what it could not see is left as a run without a PICS would take it. Each item says which, in a comment at the top of the file. It does not replace a `pics.toml` that is already there unless you add `--force`.

Read the file, correct what is wrong, and add what discovery cannot see, such as the profiles the device claims beyond AVB Core, and how to restart it. `tslan-cert discover --sim` shows the same for the simulated device.

### What it holds

```toml
roles = ["talker", "listener"]    # also bridge, controller, and the roles of the profiles
sr_classes = ["a", "b"]
restart = "atdecc-reboot"         # or "operator", to be asked to power-cycle it, or "none"
avb_lite = false                  # it implements the AVB Lite Profile
working_clock = false             # it runs the Working Clock, gPTP domain 1

[device]
name = "studio-mic"
firmware = "2.4.1"
entity_id = "00005efffe005301"

[[profiles]]
key = "avb_core"
version = "1.0-draft"

[audio]
sample_rates = [48000, 96000]
channel_counts = [2, 8]
talker_channels = 1               # the channels of audio its talker has to send, 1 for a mono microphone
listener_channels = 2             # the channels its listener plays, from its audio output 1 up, 2 for stereo
```

Each profile's own items are a table of their own. An item tslan-cert does not know is refused, so a misspelled one cannot pass unnoticed. `--avb-lite` on the command line is the same as `avb_lite = true`. The roles are `talker`, `listener`, `bridge` and `controller`, and those the profiles add: `access-point`, `station`, `voice-endpoint`, `assistant`, `call-endpoint`, `call-entity`, `motion-controller`, `safety-supervisor`, `actuator` and `sensor-talker`.

`scripts/pics/` holds sample PICS for the simulated device, one for each kind of device the tests know. Each says in its first comment how to try it on a virtual link, such as:

```sh
DUT=sim PICS=scripts/pics/video-talker.toml scripts/try-on-veth.sh -- BV-07.1 BV-49.1
```

#### Streams (AVB Core)

One entry for each STREAM_OUTPUT and STREAM_INPUT, in descriptor order:

```toml
[streams]
statically_provisioned = false    # true: it need not run MRP, and the stream reservation tests do not apply
advertise = "always"              # or "when-probed", for a talker that advertises once probed
probes = true                     # its listener probes a talker it does not see advertised

[[streams.outputs]]
class = "a"                       # a, b or c; a when left out
format = "0x0205022002006000"     # optional: AAF in 32-bit integers at [audio]'s first rate and channel count

[[streams.inputs]]
class = "a"
```

Four AVB Core tests restart the device: CORE-17.1 checks that its stream IDs stay the same, CORE-22.1 that its listener keeps its bindings, CORE-47.1 that it keeps the names it was given, and CORE-51.1 that it forgets the controllers registered with it. With `restart = "atdecc-reboot"` they send REBOOT. With `restart = "operator"` they ask you to power the device off and on, and wait up to 2 minutes for it to come back; `run` warns before the first test that they need you. With `restart = "none"` they are NOT APPLICABLE, and the report says why, except CORE-51.1: it still checks that the device takes 16 controllers, and leaves out the restart.
An AVB Lite device has another, LITE-14.1, which restarts it the same way to check that its SET_LITE_CONFIG setting outlives the restart.

A voice endpoint is restarted the same way by VA-11.1, which checks that its gates open, and VA-26.1, which checks that it keeps its control settings.

An audio device is restarted the same way by BA-19.1, which changes a stream format and a dynamic mapping, checks that both and the sampling rates are kept, and puts them back.

#### The Working Clock (AVB Core)

A device that runs the Working Clock says so with `working_clock = true`, and gives its gPTP settings:

```toml
[gptp]
priority1 = 248                           # 255: it is never grandmaster
working_clock_grandmaster = false         # true: it can be the Working Clock grandmaster
working_clock_log_sync_interval = -7      # or -6
working_clock_sync_receipt_timeout = 3
max_clock_holdover_ns = 50000000
```

#### Video (Basic Video)

```toml
[video]
mjpeg_sizes = ["720p", "1080p"]   # the picture sizes it sends or takes MJPEG in
raw_sizes = ["240p"]              # the picture sizes it sends or takes raw video in
h264 = true                       # it offers or accepts H.264
h264_sizes = ["720p", "1080p"]    # the picture sizes it sends or takes H.264 in
mjpeg_restart_markers = false     # it offers or accepts MJPEG with restart markers
frame_rate = 30                   # the frames per second its talker sends
source_max_size = "1080p"         # the largest picture its talker's source gives; leave it out when there is no limit
source_max_frame_rate = 0         # the most frames per second its talker's source gives; 0 for no limit
whole_pictures = false            # its listener shows a raw picture once it has all of it, not line by line
link_rate_mbps = 0                # the rate of the link to the device in Mb/s; 0 reads it from the tester's port
association_id = "0x02005e0000000001"   # the association ID it shares with the other entities of one device; leave out if it has none

[[video.paired_audio]]            # one entry for each video stream whose audio it sends or takes with it
direction = "output"              # output for STREAM_OUTPUTs, input for STREAM_INPUTs
video_stream = 1                  # the index of the video stream
audio_streams = [0]               # the indexes of the audio streams that accompany it
```

The indexes count the streams of `[[streams.outputs]]` or `[[streams.inputs]]` from 0, and a PICS that names one it does not list is refused. An audio stream that no entry names is one that accompanies no video. BV-58.1 and BV-66.1 run only with `paired_audio`, and BV-63.1 only with `association_id`.

The picture sizes are `240p`, `720p`, `1080p` and `2160p`, and `4320p` for a device of the Extended Video Profile.

The profile asks more of a device on a faster link, so tests such as BV-13.1, BV-46.1, BV-54.1, BV-55.1 and EV-29.1 depend on the link rate. If `link_rate_mbps` differs from the rate of the tester's port, or the port gives none and the PICS has none, they end INCONCLUSIVE. To certify a device at more than one rate, run the video tests once on a link at each rate.

#### Extended Video

```toml
[video_extended]
hdr = ["hlg", "pq"]               # the transfer functions beside standard dynamic range that it sends or accepts in raw video
h264_main_high = true             # it offers or accepts H.264 in the Main or High profile
```

Leave `hdr` out for a device with neither. EV-23.1, EV-25.1 and EV-25.2 run only with it, and EV-18.1 sends 1 and 2 in `evt` to a device without it. `link_rate_mbps` in the `[video]` table decides which raw formats a listener has to accept, and `source_max_size` and `source_max_frame_rate` what EV-26.1 expects a talker to offer.

EV-27.1, EV-29.1, EV-31.1, EV-37.1 and EV-38.1 run only with `h264_main_high`. The sizes and the frame rate of these streams go in the `[video]` table with the others. A talker that sends Main or High while its PICS leaves `h264_main_high` out gives INCONCLUSIVE in BV-07.1, BV-13.1, BV-14.1 and BV-30.1.

A device that claims Extended Video claims Basic Video too, since EV-01 is all of it, and Extended Audio when `paired_audio` in the `[video]` table pairs sound with its pictures (EV-02). `run` warns when a claim is missing, and `verify` refuses the bundle.

#### Voice (Voice Assistant)

A voice endpoint has the role `voice-endpoint`, an assistant `assistant`:

```toml
[voice]
capture_output = 0                # the STREAM_OUTPUT of its first voice unit's capture stream
playout_delay_control = 6         # its playout delay CONTROL, if it has one
event_trigger = "say the wake word"   # how you make it detect a voice event
mute_control = 7                  # the CONTROL that mutes its microphones, if it has one
local_sound = "start a 1 s timer" # how you make it play a sound of its own
```

VA-24.1 and VA-25.1 cause voice events by setting `mute_control` and back, with no one at the device. Without it, they ask you to make the device detect an event, as `event_trigger` says. VA-21.1 asks you to make the device play a sound of its own, as `local_sound` says, when it sets LOCAL_PLAYBACK.

#### Calls (AV Calling)

A call endpoint has the roles `call-endpoint` and `call-entity`:

```toml
[calling]
protocol_version = 3
pictures = true                   # it sends or shows pictures in calls
auto_answer = true                # it answers some callers without a person, and sets AUTO_ANSWER
answers_tester = false            # whether it answers tslan-cert's calls alone; if not, you answer them (default: auto_answer)
class_a = true                    # it can send and receive its call streams in Class A (needs protocol_version 3)
preview = true                    # it supports call preview
previews_tester = true            # it previews tslan-cert's calls that permit it, and rings for them
places_calls = true               # it places calls; you place, end and decline them when asked
permits_preview = true            # as a caller, it can permit a preview of its calls
one_microphone = true             # its call sound comes from one microphone, the same on both channels
separate_controller = true        # its call application has a controller entity ID of its own
```

For CALL-04.1, a device that sends H.264 pictures in calls also sets `h264 = true` under `[video]`.

#### AVB Lite

`avb_lite = true`, a claim of the `avb_lite` profile, and:

```toml
[lite]
grandmaster_capable = false       # its priority1 is below 255
tags_ptp = true                   # it can send PTP priority-tagged, VLAN 0 priority 7
```

LITE-04.2 needs at least one `[[streams.inputs]]`.

#### AVB Wireless

An access point has the role `access-point`, a station `station`:

```toml
[wireless]
mode = "mode-b"                   # mode-a-ftm, mode-a-tm or mode-b
ap_entity = true                  # the access point runs an ATDECC entity for its wireless port
class_a = true                    # it delivers at least 12000 frames a second, so it can carry Class A
interface = 1                     # the wireless AVB_INTERFACE, if known
mac = "30:ed:a0:11:22:33"         # the BSSID, or the station's own address, for capture analysis
long_leaveall = false             # it uses a leavealltimer of 30 s to 60 s on its wireless port
ftm_link_delay = true             # a Mode B station measures its link delay with FTM
bssid_carrier = false             # the access point takes stream frames to its BSSID as carrier frames
set_config = false                # a station implements SET_WIRELESS_CONFIG (an access point must)
```

When stations' ADP crosses the access point, several entities answer on the wired port: give the DUT's own as `entity_id` in `[device]`. A station listener needs a `[[streams.inputs]]` for WL-48.1.

#### Bridges

A bridge has the role `bridge`:

```toml
[bridge]
class_c_priority = 6              # class C's priority
class_c_interval_us = 500         # class C's interval
link_speed_mbps = 1000            # the speed of the test ports; TSCF-18.1 and TSCF-21.1 size streams by it
safety_frame_size = 128           # the largest priority 7 frame it lets in
safety_rate_hz = 100              # the priority 7 rate it lets in
safety_burst_frames = 2           # the priority 7 burst it lets in
working_clock_ports = [0, 1]      # the ports that relay the Working Clock; the first takes time
external_ports = [3]              # the ports that face an external service, tether or docking port (ROBO-20.1)
msrp = true                       # false: a Robotics bridge whose streams are all provisioned runs no MSRP
```

`crates/tslan-faulty-dut/pics/` holds sample bridge PICS.

#### Robotics and Robotics TSCF Streams

A robot's device has the role `actuator`, `motion-controller`, `safety-supervisor` or `sensor-talker`, and gives its settings and its provisioned streams:

```toml
working_clock = true
restart = "atdecc-reboot"         # a supervisor: ROBO-11.1 restarts it

[robotics]
tier = 1                          # its conformance tier, 1 or 2; a run stops without it
cycle_period_us = 4000            # the control cycle; 0 means 1 ms
group_id = 2                      # the actuator's safety group, 0 to 15
slot_index = 1                    # its slot in the JointCommandArray
slot_count = 3
heartbeat_period_us = 5000        # the SafetyHeartbeat period; 0 means 10 ms

[robotics.command_stream]         # JointCommandArray
stream_id = "02005e1000010001"
destination = "03:00:5e:52:00:01"
descriptor_index = 0
described = true                  # a STREAM_OUTPUT describes it, so it must be TSCF

[robotics.state_stream]           # JointStateArray
stream_id = "02005e1000010002"
destination = "03:00:5e:52:00:02"
descriptor_index = 0

[robotics.heartbeat_stream]       # SafetyHeartbeat
stream_id = "02005e1000010003"
destination = "03:00:5e:52:00:03"
descriptor_index = 1
```

A sensor talker lists its static sensor streams in `[[robotics.sensor_streams]]` and its event streams in `[[robotics.event_streams]]`, each with a stream ID, destination and the index of the STREAM_OUTPUT that describes it. A motion controller lists its setpoint streams the same way in `[[robotics.setpoint_streams]]`. A tool that is attached at run time or hot-swapped, and so takes its stream addresses with MAAP, has `hot_swappable = true` under `[robotics]`. A zonal endpoint that reports a joint a separate device drives, such as a drive on a local bus, has `separate_drive = true` there. For the TSCF reservation tests, list the outputs MSRP reserves in `[[streams.outputs]]`, with `class = "c"` for a stream that feeds a control loop, and put `"c"` in `sr_classes`.

## 6. Run the tests

| Command | What it does | Status |
|---|---|---|
| `tslan-cert run --sim` | Every test, against the simulated device | Today |
| `tslan-cert run --sim CORE-04.1` | One test; `CORE-04` runs every test of that requirement | Today |
| `sudo tslan-cert run --port enp5s0` | Every test, on the device cabled to `enp5s0` | Today |
| `sudo tslan-cert run --port enp5s0 CORE-04.1` | One test on the device | Today |
| `tslan-cert run` | Finds the device on the ports that have a link, proposes the PICS, and runs every test that applies, with a live checklist | Planned |
| `tslan-cert run --sim --quick` | Only the tests that take under 15 s on a cable, for a first look | Today |
| `tslan-cert run CORE-04.1` | One test on the device, with its frames shown as they pass, while you fix one thing | Planned |
| `tslan-cert run --pics pics.toml --non-interactive` | For a CI pipeline: no questions, the restart method taken from the PICS | Planned |
| `sudo tslan-cert run --certify --port enp5s0 --pics pics.toml` | The full run for certification (see [Certify a device](#8-certify-a-device)) | Today |

A full run on a device takes the tests' times added up: under an hour for an endpoint's wired profiles is the target.

During a run, tslan-cert asks you something only when it cannot do it itself. It takes its own port down and up instead of asking you to pull a cable, and restarts the device over the network where it can. When a test does need you, `run` names it in a warning before the first test starts, and at the moment it needs you it prints a line that starts with `operator:`. Some lines ask you to act, such as "restart the DUT: power it off, then on", and the test goes on at once; others ask a question, to answer with `y` or `n`. A test that finds no one to ask ends INCONCLUSIVE.

Today `--port` runs the tests on the device as it is. It takes the port down and up itself, and reads the device's state through ATDECC (see [Tests that need the device's state](#tests-that-need-the-devices-state)); at the start it prints the device's ATDECC entity, or why it found none.

To try a run on a port without a device, `scripts/try-on-veth.sh` runs the tests on a virtual link, in network namespaces it makes and then removes. It needs no root: run as another user, it makes its own user namespace with `unshare`, and the virtual link lives only there. Give it `PICS=FILE` to run with a PICS. The device at the other end is ptp4l, from linuxptp, which has no ATDECC; or, with `DUT=sim`, tslan-cert's own simulated device, which `tslan-cert sim-dut --port INTERFACE` plays on any port, with `--fault` to break a requirement. Both ends run on software time stamps there, too coarse for CORE-05.1, which then ends INCONCLUSIVE.

### What the tests do, profile by profile

**Stream reservation (AVB Core).** tslan-cert takes the place of the device's bridge port: it runs MSRP and MVRP, declares the SR class Domains, advertises its own streams to the device's listener and declares Listener Ready for its talker's streams. It also answers gPTP, so the device stays asCapable. It uses the device's ATDECC as a controller would: CONNECT_TX to its talker, CONNECT_RX to bind its listener to a stream tslan-cert sends, GET_STREAM_FORMAT to send in its input's format, and GET_COUNTERS to see what its listener drops. These tests take about 4 minutes on a cable, and the restart tests CORE-17.1 and CORE-22.1 up to 3 minutes more.

Some AVB Core tests play the gPTP grandmaster as well. CORE-14.1, CORE-36.1 and CORE-37.1 make the device's talker stream, then change the grandmaster or let it go silent, and watch the timing uncertain bit (tu) and the stream's frames: tu must be set within 100 ms of a change and held for 250 ms, and the stream must go on through the loss without a gap. CORE-40.1 and CORE-41.1 bind the device's listener to a stream tslan-cert first declares Talker Failed, then under a new stream ID. CORE-34.1 answers from two clocks until the device stops asking for peer delay, as CORE-06.1 does, then checks that it asks again after a link cycle, and within 300 s on a link that stays up, so it takes about 5 minutes. CORE-35.1 answers late, up to 0.6 of an interval, and the device must stay asCapable. CORE-43.1 and CORE-43.2 read GET_WORKING_CLOCK_STATUS, with and without the Working Clock. Together these add about 8 minutes, more than 5 of them CORE-34.1's. CORE-38 (the bandwidth a talker reserves) and CORE-39 (a listener's recovered media clock) are not tested.

CORE-45.1 to CORE-55.1 test the device as an ATDECC entity: its descriptors, the values in them, its names, locking, notifications to registered controllers, the commands AVB Core requires, and the profiles it lists. They play up to 64 controllers, each with an entity ID of its own. CORE-47.1, CORE-48.1 and CORE-51.1 to CORE-53.1 rename the device, and CORE-47.1 one of its streams too, and set the old names again at the end, so a test stopped halfway can leave a changed name behind. CORE-54.1 also checks that the device refuses a change of configuration while it streams. CORE-53.1 leaves a registered controller silent and waits for the device to drop it, which takes up to 65 s. These eleven tests take about 5 minutes, more than 2 of them for the restarts of CORE-47.1 and CORE-51.1. CORE-55.1 reads the profiles the device lists in its answer to GET_PROFILES and compares them with your PICS: each profile you claim must be there, with its version and the device's roles. If the device lists a profile that the PICS does not claim, the test ends INCONCLUSIVE; claim that profile too, so that its tests run. CORE-44.1 checks how long the device keeps a reservation that is no longer declared (about 25 s); AVB Core recommends that time, so a miss is a WARN.

**Audio and video.** The tests send CONNECT_TX to each output, which also probes it, then join its stream as an MSRP listener, so the device's talker must stream once it sees Listener Ready. During BA-07.1, feed signal into the talker's inputs: if every channel is silent, the test ends INCONCLUSIVE. BA-07.2 streams tones at -20 dBFS to the listener's first stream input and checks that channel 1 plays from audio output 1, channel 2 from output 2 and so on, for the channels `listener_channels` gives. By default it puts a 1 kHz tone in one channel at a time and asks you on the terminal whether it plays from that output and no other. Answer `y` or `n` within 60 s, or the test ends INCONCLUSIVE; it also ends INCONCLUSIVE when tslan-cert's input is not a terminal. With `--audio-in DEVICE`, a sound card input on the tester computer records the outputs instead, its channel 1 cabled to output 1 and so on, for as many channels as `--audio-in-channels` gives (2 by default, up to 8). Each channel then gets a tone of its own, from 500 Hz for channel 1 to 2900 Hz for channel 8, and tslan-cert records 1.5 s with `arecord`. Each output must play its own channel's tone above -60 dBFS and at least 20 dB above any other. Name the input as `arecord -L` lists it; a `plughw:` device converts to the 48 kHz 32-bit samples tslan-cert records. `run` warns before the first test when BA-07.2 needs you. The tones are audible, so keep the volume moderate. BA-08.1 checks that an audio talker's Class B streams are not paced at Class A's rate. BV-28.1 checks that a video talker offers H.264 as well as MJPEG, BV-29.1 checks that each H.264 stream's sequence parameter set gives square pixels, or no aspect ratio at all (it is NOT APPLICABLE to a talker of MJPEG alone), and BV-30.1 checks that a 720p stream reserves under 1500 octets in each class interval. BV-53.1 checks that a talker with Class A sends its raw video in it. BA-08, BV-28, BV-30 and BV-53 are recommendations, so their tests WARN rather than FAIL. A video listener's requirements BV-18, BV-19, BV-22, BV-23, BV-25, BV-26 and BV-57 are DECLARED: you confirm them from the pictures. So are BV-64, that a listener shows a picture as it plays its sound, BV-65, that a controller shows a pair as one source, and BV-67, which point of the exposure is the capture time. BV-15 and BV-59 cannot be seen from the wire.

The entity model tests read the device's AUDIO_UNITs, VIDEO_UNITs, stream ports, clusters and maps. BA-13.1 and BA-15.1 to BA-19.1, and BV-36.1 and BV-37.1, change stream formats, sampling rates, picture sizes and dynamic mappings, and put each back; if the device does not take one back, the evidence says so. Have no other controller change the device's formats or mappings meanwhile, and let no one else stream to or from it: a stream in use refuses a new format, so these tests would fail. BA-13.1 and BA-16.1 bind the device's first stream input to a silent stream of tslan-cert's. BA-16.1 can ask for a format that lacks a mapped channel only where a stream with dynamic mappings lists 8 and 2 channels, and says so where none does. BV-36.1 is NOT APPLICABLE to a talker that offers one format, one picture size and one frame rate. BV-66.1 joins each video stream together with its audio, so the link needs room for all of them at once. These tests take about 2 minutes, and BA-19.1 up to 1 minute more, or 2 where you restart the device. BA-10, BV-42 and BV-63 are recommendations, so their tests WARN rather than FAIL.

**Raw video.** The talker tests take a few frames of each stream output that sends raw video. If none does, they set the first output that lists raw video to its smallest format with SET_STREAM_FORMAT, and set it back afterwards. A listener with more formats than one stream input holds, 46, may divide them among several; BV-27.1 fails an input that lists more, and the other tests look for a format among all of them. BV-54.2 sets a stream input to each raw format it sends, up to 720p at 30 frames per second on a 1 Gb/s link and 1080p on a 2.5 Gb/s one, and sets the input back at the end. BV-40.1, BV-52.1 and the tests that send video to a listener make the tester the grandmaster for about 10 s. A device that keeps another grandmaster gives INCONCLUSIVE. BV-39.1 and BV-54.2 read the listener's FRAMES_RX counter, and end INCONCLUSIVE without it. BV-60.1 makes the talker fall back to a smaller reservation, so restart its stream if you want the larger one again.

**Raw video (Extended Video).** Connect the device at the fastest rate its port has, since the profile's formats follow the link rate: EV-08.1 does not apply below 1 Gb/s, nor EV-17.1, EV-17.2 and EV-26.1 below 2.5 Gb/s, and EV-05.1 and EV-05.2 end INCONCLUSIVE below 1 Gb/s. The tests set each raw output to the lightest format of each sampling it lists, take 4 frames, and set the first format back at the end, so nothing else may stream from or to the device meanwhile. EV-04.1 judges the order and the packing of samples by their statistics: give the device a moving picture with detail and color, as a flat one ends INCONCLUSIVE. It cannot see Cb exchanged with Cr, or R, G and B with each other. EV-05.1 asks for raw formats that take over 75 % of the link, which the device has to refuse or leave unsent, and EV-05.2 advertises one without sending it. EV-07.1 needs a tester port in Class A alone, so connect the device directly. EV-17.2 and EV-18.1 send 3 frames at a time and need the device's FRAMES_RX counter. EV-23.1 and EV-25.1 change the transfer function with SET_CONTROL and set it back; a talker whose CONTROLs are all read-only gets INCONCLUSIVE in EV-25.1. EV-26.1 checks a recommendation, so a talker that offers less than its source gives gets WARN. For a device that claims Extended Video, BV-43.1 and BV-50.1 leave the color space of a raw cluster and the header fields of its samples to EV-32.1 and EV-12.1.

**H.264 in the Main and High profiles (Extended Video).** EV-27.1, EV-29.1, EV-31.1, EV-37.1 and EV-38.1 join each stream output whose current format is H.264, take 1 s of it, or 2.2 s in EV-29.1, and read the profile and level from its sequence parameter set. Set each output you want tested to H.264 before the run. EV-27.1 checks that the level takes the picture size and the frame rate. EV-29.1 checks the pace, the size of each picture and the bit rate, with every NAL unit counted, that the reservation carries the bit rate the stream states, and that it stays within the limit of the link: 1 AVTPDU in a Class B interval at 100 Mb/s, 4 at 1 Gb/s and 8 from 2.5 Gb/s, or 1 on any link at 720p or smaller at up to 30 frames per second; on software time stamps a burst ends INCONCLUSIVE. EV-38.1 compares `MaxIntervalFrames` with the bit rate that the sequence parameter set states in its HRD parameters. A stream that states none ends INCONCLUSIVE there, unless it reserves more than its level allows. EV-31.1 compares the device's H.264 CONTROL with what the talker sends, and checks that a listener's is read-only, with one option for each profile and the greatest value as its current one. EV-36.1, EV-37.1 and EV-38.1 check recommendations, so a talker that offers neither profile, sends B pictures or reserves more than it needs gets WARN. For a device that claims Extended Video, BV-07.1, BV-13.1, BV-14.1 and BV-30.1 pass over the Main and High streams, whose limits are those of EV-27 and EV-29. Whether a listener decodes and shows these streams (EV-30) is not tested.

**Pictures you confirm.** BV-21.1 and BV-56.1 send H.264 clips of a moving test pattern to the listener, and ask you on the terminal whether its display shows them. Answer `y` or `n` within 60 s. As with BA-07.2, no answer or no terminal gives INCONCLUSIVE. BV-21.1 asks about three clips: 720p at 30 frames per second, and 1080p at 30 and at 15. BV-56.1 asks about one, 1080p at 60 on a 1 Gb/s link or 2160p at 30 from 2.5 Gb/s.

**Voice Assistant.** The voice stream tests, VA-07.1, VA-08.1, VA-11.1, VA-19.1 and VA-23.1, have the device stream its capture output to tslan-cert, set its capture format with SET_STREAM_FORMAT, and put it back after. During VA-07.1, speak near the device: in silence the voice activity byte is zero, and the test ends INCONCLUSIVE. VA-19.1 needs the opposite, a room quiet enough that channel 1 stays below -60 dBFS for 800 ms, where the byte must be zero. VA-11.1 closes the gates, restarts the device as `restart` says, checks that they are open after, and leaves them as it found them. VA-26.1 sets one of the device's controls, restarts it, checks the setting is kept, and puts it back. VA-21.1 needs you whenever the device sets INDICATOR or LOCAL_PLAYBACK: it asks whether the device shows the indicator state it set, and has you start the device's own sound; with `--audio-in` cabled to the device's speaker output, it then measures the ducking and the stop itself, and otherwise asks you whether the sound got quieter and then stopped. VA-24.1 and VA-25.1 judge each event's time on the PTP time the device follows: its own when it is the grandmaster, otherwise tslan-cert's, which leads domain 0 for those tests. To test an assistant, tslan-cert plays a voice endpoint and watches how the assistant registers and polls; VA-27.1 sends it a wake word, learns its reaction from the commands that follow, and checks that a repeat of the same event brings no second reaction.

**AV Calling.** tslan-cert calls a call endpoint as "tslan-cert". A device set to answer those calls without a person (`answers_tester`, which defaults to `auto_answer`) runs the callee tests alone. Otherwise up to twenty tests need you at the device, and `run` warns which before the first test starts. When a call rings, tslan-cert prints `operator: answer the call from tslan-cert that rings on the DUT, now`: answer it on the device within 30 s, or the test ends INCONCLUSIVE. Answer only when asked, since some tests let a call ring on purpose; CALL-55.1, for a device a person answers, checks that it rings 5 s without answering before it asks. The call stream tests learn the call outputs from one call and listen to them in the next, so they ask twice. CALL-06.1 calls from an entity whose descriptors give the latency of its sound and pictures, and checks that the device reads them before it plays the streams; whether sound and pictures then stay in step shows only at the device's speaker and display, and is not checked. CALL-59.1 makes its two calls in Class A, on a device with `class_a`. CALL-19.1, which checks AUTO_ANSWERED, runs only on a device that answers alone. For CALL-31.1 and CALL-51.1, set the device to preview calls that permit it and ring for them (`previews_tester`); tslan-cert cancels each previewed call itself. Each test ends the calls it makes and withdraws what it declares.

A device that places calls (`places_calls`) also runs the caller tests. tslan-cert advertises a call entity of its own named "tslan-cert", which the device should probe and list, and asks you to place a call to it, with pictures or sound alone and permitting a preview or not, and later to end or decline a call: place it within 30 s, and end or decline it within 10 s. Those tests answer the call as they need, ring it, preview it, refuse it or leave it unanswered, and read the device's output formats with GET_STREAM_FORMAT. CALL-14.2 waits out the 20 s and 30 s timers of a call, so it takes about a minute. CALL-06.2 checks the same reading of latency as CALL-06.1, in a call the device places. CALL-46.2 and CALL-54.1 need a device that may choose Class A (`class_a`), and CALL-54.1 one that permits a preview (`permits_preview`). CALL-37.1 runs only on a device whose call application has a controller of its own (`separate_controller`), and CALL-32.1 only on one with a single microphone (`one_microphone`).

**AVB Lite.** Each test makes the device fall back by itself: it cycles the link and sends the beacon with the device's first frame, then every 3 s. The device needs no setup, but it must be cabled straight to the test port, with no AVB bridge between. LITE-03.1 and the correction step of LITE-01.1 need hardware time stamps. LITE-04.1 plays several listeners from their own addresses, which a port sends whole through a raw socket, at the tester's time as they go rather than stamped. A device that never falls back fails LITE-05.1, and the other Lite tests end INCONCLUSIVE and point to it. LITE-06 (autonegotiation) and LITE-08 (presentation time at the media output) are not tested.

The AVB Lite tests from LITE-09 on work the same way. LITE-10.1, LITE-11.1 and LITE-12.1 play a silent link, a gPTP neighbor and a beaconing endpoint in turn, and take 28 to 58 s each. LITE-13.1 registers tslan-cert's controller for unsolicited notifications and plays the grandmaster the device follows. LITE-15.1, like LITE-04.1, plays listeners from addresses of their own; it allows escalation with SET_LITE_CONFIG for the test and sets it back after. LITE-16.1 and LITE-18.1 count the frames the device takes with the frames_rx counter of its STREAM_INPUT 0. LITE-17.1 and LITE-18.1 ask you to set the device's media VLAN, to 0 and then to 2, and end INCONCLUSIVE with no one to ask; `run` warns before the first test that they need you.

**AVB Wireless, from the wired port.** Cable the test port to the access point's wired port, or to a wired port of the station. These tests read GET_WIRELESS_STATUS of each AVB_INTERFACE, change CLASS_A_ALLOWED and put it back, try reserved bits and a lock held by a second controller, and read asCapable and the link delay of the wireless port. WL-54.1 sets CLASS_A_ALLOWED and restarts the access point as `restart` says, then checks that the flag is clear. WL-48.1 binds a station listener's first input to a stream of tslan-cert's and answers its CONNECT_TX as the talker, in Class A, then in Class B. Restart the access point before a run: CLASS_A_ALLOWED must be clear at the start.

**AVB Wireless, from a capture.** The rest is checked from what crosses the air, with `tslan-cert analyze-wireless`:

1. On a second Linux computer a few metres from the access point, put a radio that supports monitor mode, such as an Intel AX210, on the network's channel at its full width, and capture with radiotap headers:

   ```sh
   iw phy phy0 interface add mon0 type monitor
   ip link set mon0 up
   iw dev mon0 set freq 5180 80 5210
   dumpcap -i mon0 -w air.pcapng
   ```

   Use an open network for the test: over WPA2 or WPA3 the data frames are encrypted, and only the time checks and WL-16 can run.
2. For WL-17, WL-19, WL-28, WL-44 to WL-46, WL-49 and WL-54, capture the access point's wired port at the same time, through a tap or a mirror port.
3. Capture for at least 3 minutes. Meanwhile keep every station associated and streaming both ways for at least 20 s, have a controller connect and disconnect a stream, for Mode A let the stations range, and make sure a listener declares Ready. Some checks need more, and end INCONCLUSIVE without it: have a station ask for another gPTP message interval (WL-35), re-associate the station under test at least 3 times (WL-36), declare Ready on more stations than the frame budget allows and poll GET_WIRELESS_STATUS on the wired port (WL-44, WL-49), make a second station of the BSS a listener of a station talker (WL-47), and change CLASS_A_ALLOWED while a Class A stream is declared (WL-54).
4. Run the checks:

   ```sh
   tslan-cert analyze-wireless air.pcapng --pics pics.toml --wired wired.pcapng --out air.json
   ```

   To certify, add them to the bundle of the run instead, once the run is over. They take the bundle's PICS, go into its `results.json`, report and `junit.xml`, and the captures go into its `wireless/` folder:

   ```sh
   tslan-cert analyze-wireless air.pcapng --wired wired.pcapng --bundle tslan-cert-results/bundle
   ```

   `verify` computes them again from the bundle's capture and checks that they come out the same. Analyzing again replaces them; running the tests again removes them, so analyze after the last run. The captures count toward the 50 MB a bundle may take, so 3 to 5 minutes is enough.

Evidence names frames by their number in the file, as Wireshark numbers them. A check that cannot see enough ends INCONCLUSIVE and says what it needed. Monitor radios can miss MU-MIMO and OFDMA frames, so a missing frame counts against the device only when many are missing.

**Bridges.** A device with the `bridge` role gets the AVB Core tests on port 0, and the bridge tests on two or three ports, tester port `i` cabled to bridge port `i`. `tslan-cert run` takes one port today, so a run on several real ports goes through an example program for now:

```sh
cargo run -p tslan-cert-suites --example bridge_ports -- run --ports p0,p1,p2,p3 --pics pics.toml
```

A test that needs more ports than the run has ends INCONCLUSIVE and names them. Each bridge test starts by taking every test port down and up for a second, so its result does not depend on what ran before. `scripts/try-bridge-on-veth.sh` runs them against the simulated bridge, or against avb-bridged with `DUT=avb-bridged`, on four virtual links; there gPTP does not run, and `link_speed_mbps` must be 10000.

**Robotics.** With an actuator, tslan-cert is the robot's motion controller, safety supervisor and Working Clock grandmaster: it sends JointCommandArray and SafetyHeartbeat frames and reads the actuator's JointStateArray. The actuator must take tslan-cert's clock as its Working Clock; if it never reaches Active, the tests end INCONCLUSIVE and say so. With a motion controller, tslan-cert is the Working Clock neighbor when the device is the grandmaster, and the grandmaster otherwise, and judges `t_exec` on the Working Clock. With a safety supervisor, it captures the heartbeats, and restarts the device with REBOOT to see the epoch advance (ROBO-11.1). ROBO-21.1 checks that a motion controller runs the Working Clock: CMLDS Pdelay from log -5, and Sync at log -7 or -6. ROBO-22.1 to ROBO-25.1 check the framing and encoding of heartbeats, commands and states: a stream with `described = true` must be TSCF, and reserved bits must be clear. ROBO-29.1 checks that `JOINT_UNREACHABLE` stays clear in Active, SafeTorqueOff and Damping. With `separate_drive = true` it then asks you to disconnect the joint's drive and connect it again, each to answer with `y` once done. The joint is Armed, without torque, when it asks. The device must set the flag and report SafeTorqueOff within 2 s of your answer, a limit of this test, as the profile gives none. It must keep both until the drive is back and tslan-cert has sent CLEAR_FAULT_REQUEST. ROBO-30, that a controller or supervisor ignores the measured fields of an unreachable joint, does not show on the network, so it is NOT TESTABLE. ROBO-28.1 takes a hot-swappable tool's link down and up and defends the first address it probes: the tool must probe before it announces, move to another address, and stream only into the one it announced. CORE-42.1 holds back the tester's Working Clock Sync until the device holds over, then steps the clock by 1 ms: a TSCF or Robotics talker should set `tu` in both cases, and WARN says it does not. The bridge test ROBO-20.1 offers a better domain 1 grandmaster on the first of `external_ports`; the bridge must keep the robot's own.

**Robotics TSCF Streams.** In the reservation tests tslan-cert is the device's bridge port. TSCF-04.1 and TSCF-10.1 go through three steps: a port without Class C (the stream must be in Class A), a port with Class C (Class C), and a failed Class C reservation (Class A again). TSCF-05.1 and TSCF-11.1 declare Class C on priority 5 and VLAN 3, and the stream must follow. TSCF-09.1 needs the Working Clock. TSCF-33.1 checks that a control stream's Class C TSpec covers its frames. TSCF-23.1 to TSCF-26.1 capture the sensor streams: each must send every sample period at its clusters' rate, keep each cluster's value count, and keep its AVTPDUs within 676 octets, a recommendation that gives WARN. TSCF-27.1 to TSCF-35.1 do the same for a motion controller's setpoint and control streams, and read their descriptions in the entity model. The bridge tests of this profile need MSRP, so they are NOT APPLICABLE to a bridge with `msrp = false`, as is ROBO-05.1.

## 7. Read the results

### Verdicts

| Verdict | Meaning | What to do |
|---|---|---|
| PASS | Seen, and met | Nothing |
| FAIL | Seen, and not met: a mandatory requirement, or an option the PICS claims | Fix the device; the evidence shows the frames and times |
| WARN | Seen, and not met: a recommended requirement | Consider fixing it; it does not block certification |
| INCONCLUSIVE | Could not be seen with what this run has | Read the summary: it says what was missing, such as a state the device does not report |
| NOT APPLICABLE | The PICS rules the test out | Check that the PICS is right |
| DECLARED | Taken from the PICS, because only the vendor can say | Make sure the statement is true |

A test passes only when tslan-cert has seen its pass conditions and none of its fail conditions. When it could not see enough, the verdict is INCONCLUSIVE, never PASS.

### Fixing a failure

A FAIL names the requirement, such as `CORE-03`, its section in the profile, and the evidence. Read the requirement in the profile, fix the device, and run that one test again:

```sh
tslan-cert run CORE-03.1
```

Today that takes `--port` on the device, or `--sim` against the simulated device. The test's capture, `captures/CORE-03.1.pcapng` in the results folder, holds every frame it sent and received; Wireshark opens it.

Planned: each failure will also show the usual cause, where one is known.

### Tests that need the device's state

Some requirements are about the device's own state, such as when it sets `asCapable`. tslan-cert reads that state through standard management: it finds the device's ATDECC entity with ENTITY_DISCOVER, then asks it GET_AVB_INFO for the AVB_INTERFACE cabled to the test port, which reports `asCapable` and the link delay. A device that does not answer gets INCONCLUSIVE for those tests, with the reason: no entity answered, more than one did, or the entity did not answer GET_AVB_INFO or refused it.

GET_AVB_INFO reports the link delay as an unsigned number, so tslan-cert reads it as a signed one: a negative delay written in two's complement reads back negative.

Four Working Clock tests, CORE-26.2, CORE-29.2, CORE-31.2 and CORE-32.1, need the device's gPTP domain 1 state: whether it is locked to the Working Clock, holding over or has lost it, and the time it recovered. No standard descriptor reports these, so tslan-cert asks with GET_WORKING_CLOCK_STATUS, the Working Clock status query of AVB Core §2.5 (protocol ID `8C-1F-64-36-C0-0A`). A device that does not answer it gets INCONCLUSIVE for those tests. The profile recommends the query to every device with an ATDECC entity that runs the Working Clock (CORE-33), and CORE-33.1 checks the answer: a device that gives none gets WARN, and one whose answer breaks §2.5 gets FAIL.

Planned: tsLAN will define a small set of messages, a test agent, that a maker can add to a device to report what the wire and the standard descriptors do not. It is optional. Without it, tslan-cert asks the operator a yes or no question for those few tests, such as "Did the tone play from the left speaker?", and the device can still be certified.

### Files

Every run writes its results into a folder, `tslan-cert-results/` or the one given with `--out`:

| File | What it holds |
|---|---|
| `report.html` | One page to read or print, with no other files. Each result shows its verdict as a word and a color; under each one that is not PASS, the requirement, what the test saw, and its capture. Coverage of each profile follows, then the DUT and the PICS |
| `results.json` | Every result, the requirements covered without a test, the DUT and how the run was timed |
| `junit.xml` | For a CI system: FAIL is a failure, INCONCLUSIVE an error, NOT APPLICABLE skipped with its reason, WARN a pass with a note |
| `pics.toml` | The PICS the run used |
| `captures/` | One pcapng file for each test: every frame tslan-cert sent and received, each marked sent or received. Stream frames past the first 100 of a test keep only their headers |
| `wireless/` | For AVB Wireless, once `analyze-wireless --bundle` has run: the capture of the air its checks read, `air.pcapng` or `air.pcap`, and of the access point's wired port if given. The checks' results are in `results.json` |
| `manifest.json` | The tool, the DUT, the profiles claimed, and the SHA-256 of every other file |

Together they are a bundle, which `tslan-cert verify` checks (see [Certify a device](#8-certify-a-device)). Keep other files out of the folder: `verify` refuses a file the manifest does not list, and `run` warns when it finds one.

`results.json` looks like this:

```json
{
  "format": 1,
  "tool": "tslan-cert",
  "tool_version": "0.1.0",
  "created": "2026-12-09T09:02:34Z",
  "certify": false,
  "dut": "simulated DUT, fault early-ascapable: sets asCapable after its first exchange",
  "time_stamps": "simulated",
  "profiles_source": "tslan-org/profiles ce07c345c0da",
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
        { "seconds": 2.200602, "note": "link up" },
        { "seconds": 2.206204, "note": "after exchange 1: asCapable TRUE" }
      ],
      "capture": "captures/CORE-03.1.pcapng"
    }
  ]
}
```

`profiles_source` says which version of the profiles the run checked against. Evidence times are seconds from the start of each test.

The command exits with status 0 when no test failed, 1 when at least one did, and 2 when it could not run.

## 8. Certify a device

tsLAN certification is self-run, and it happens on GitHub. You run the tests yourself with a released version of tslan-cert and submit the result as a pull request to the certifications repository, [tslan-org/cert](https://github.com/tslan-org/cert). A workflow checks it, a tsLAN maintainer reviews it, and merging it lists your device. Because the profiles and the tool are both open, anyone can check your result and repeat the run.

The tool can make a certification run and check its bundle today. The certifications repository opens for submissions when the tool covers the profiles, with its first release.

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
   sudo tslan-cert run --certify --port enp5s0 --pics pics.toml --out tslan-cert-results/bundle
   ```

   It needs a port with hardware time stamps, and a PICS that claims at least one profile, at the version this tool carries (`tslan-cert coverage` lists them). It runs every test that applies, so it takes no test names, `--quick`, `--sim`, `--fault` or `--avb-lite` (say AVB Lite in the PICS). It reads the device's entity ID, name and firmware version over ATDECC for the manifest, and warns when the firmware differs from the PICS. Without `--certify`, a run is a trial: its bundle is the same, but `verify` does not pass it.

   The run passes when no test ends FAIL, and no test ends INCONCLUSIVE except of a recommended requirement. WARN does not block certification.
3. **Check the bundle.** The run writes a bundle, a folder in `tslan-cert-results/bundle`: the report, `results.json`, the PICS, the captures, and `manifest.json` with the tool's version, the firmware version read from the device and a hash of each file. For AVB Wireless, first add the capture checks to it with `tslan-cert analyze-wireless --bundle` (see [AVB Wireless, from a capture](#what-the-tests-do-profile-by-profile)). Check it the way the certifications repository will:

   ```sh
   tslan-cert verify tslan-cert-results/bundle
   ```

   `verify` runs seven checks and prints a line for each, then the verdict of each requirement:

   - `manifest`: `manifest.json` reads.
   - `hashes`: every file the manifest lists matches its hash, and no other file is there.
   - `release`: the tool was a release, and the run was a `--certify` run on hardware time stamps.
   - `coverage`: every test and capture check that applies to the PICS has a result, and every requirement of each claimed profile has a test, a capture check or a stated reason why not.
   - `verdicts`: no FAIL, and no INCONCLUSIVE except for a recommended requirement.
   - `evidence`: each test's capture is there and fits the test's time, and where tslan-cert knows how, the values a result rests on (intervals, turnaround times) come out the same when computed again from the capture. The AVB Wireless capture checks are computed again from the capture of the air, and must come out the same.
   - `size`: the bundle is under 50 MB.

   It exits with status 0 when every check passes, 1 when one fails, and 2 when the folder is not a bundle. `--json` prints the result as JSON, `--markdown` as a Markdown summary, and `--allow-unreleased` skips `release`, for trying a build of your own. Fix what it reports, and run again.
4. **Write `submission.toml`.** It goes beside the bundle's files in the listing, and says who submits it and what it claims. The profiles and roles must be the ones the bundle's PICS claims, and the vendor, device and firmware name the listing's folders:

   ```toml
   vendor = "Example Audio"
   device = "Studio Mic"
   firmware = "2.4.1"
   contact = "certification@example.com"
   profiles = [ { key = "avb_core", version = "1.0-draft" } ]
   roles = ["talker"]
   lab = ""   # the lab that ran the tests, if one did
   ```

5. **Open a pull request** that adds the bundle and `submission.toml` under `listings/<vendor>/<device>/<firmware>/`. The folder names are the vendor, the device and the firmware version from `submission.toml`, in lowercase, with each run of characters other than letters and digits made one hyphen: "Example Audio", "Studio Mic" and "2.4.1" give `listings/example-audio/studio-mic/2-4-1/`.

   ```sh
   gh repo fork tslan-org/cert --clone
   cd cert
   git switch -c studio-mic-2-4-1
   mkdir -p listings/example-audio/studio-mic/2-4-1
   cp -r ../tslan-cert-results/bundle/. listings/example-audio/studio-mic/2-4-1/
   cp ../submission.toml listings/example-audio/studio-mic/2-4-1/
   git add listings/example-audio/studio-mic/2-4-1
   git commit -S -m "Add studio-mic 2.4.1"
   git push -u origin studio-mic-2-4-1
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
- **Withdrawing a listing yourself.** Open a pull request that sets `state = "withdrawn"` and a reason in the `status.toml` beside the bundle. A maintainer adds `status.toml` when the listing is merged.

### Using a lab

A third-party lab may run the tests for you and open the pull request on your behalf; the listing then names the lab as well. Using a lab is optional.

### Checking a listing

Anyone can check any listing: clone the certifications repository and run `tslan-cert verify` on the listing's folder, which checks the bundle and passes over `submission.toml` and `status.toml`, or run the tests on a unit of the device you own.

## 9. Command reference

| Command | Options | Status |
|---|---|---|
| `tslan-cert list` | | Today |
| `tslan-cert coverage` | `--profile KEY`, such as `avb_core` | Today |
| `tslan-cert faults` | | Today |
| `tslan-cert run [TESTS]...` | `--port INTERFACE`: run on the device cabled to that port | Today |
| | `--sim`: run against the simulated device | Today |
| | `--fault NAME`: the fault the simulated device has (with `--sim`) | Today |
| | `--pics FILE`: what the device is and does (see [the PICS](#5-describe-the-device-the-pics)) | Today |
| | `--avb-lite`: the device implements the AVB Lite Profile | Today |
| | `--out DIR`: where results go (default `tslan-cert-results`) | Today |
| | `--quick`: only the tests that take under 15 s on a cable | Today |
| | `--certify`: a certification run, on a port with hardware time stamps, with `--pics` | Today |
| | `--audio-in DEVICE`: records the device's audio outputs through this ALSA capture device, such as `plughw:1,0`, instead of asking you where tones play; with `--sim`, a simulated input | Today |
| | `--audio-in-channels N`: the channels `--audio-in` records, its channel 1 on the device's output 1 (default 2, up to 8) | Today |
| | `--non-interactive` | Planned |
| `tslan-cert sim-dut` | `--port INTERFACE`: plays the simulated device on that port, a device for trying tslan-cert; `--pics FILE`; `--fault NAME` | Today |
| `tslan-cert doctor` | `--port INTERFACE`, once for each port: checks the ports are ready for a run | Today |
| `tslan-cert discover` | `--port INTERFACE` or `--sim`: watches the device and proposes its PICS; `--seconds N` (default 10); `--out FILE` (default `pics.toml`); `--force` | Today |
| `tslan-cert verify BUNDLE` | `--json`, `--markdown`: the result as JSON or Markdown; `--allow-unreleased`: skips the release check | Today |
| `tslan-cert analyze-wireless CAPTURE` | `--pics FILE`: an AVB Wireless device's PICS; `--wired FILE`: a capture of the access point's wired port, taken at the same time; `--out FILE`: the results as JSON; `--bundle FOLDER`: adds the results and the captures to a run's bundle, taking its PICS (instead of `--pics`) | Today |

`TESTS` are test IDs, such as `CORE-04.1`, or requirement IDs, such as `CORE-04`; with none, every test runs. Until `run` takes several ports, a bridge's tests run with `cargo run -p tslan-cert-suites --example bridge_ports -- run --ports P0,P1,P2,P3 --pics FILE [TESTS]...` (see [Bridges](#what-the-tests-do-profile-by-profile)). `tslan-cert --help` and `tslan-cert run --help` list the options of the version you have.

## 10. Questions

**A test is INCONCLUSIVE because asCapable cannot be read.** The summary says why. "No ATDECC entity answered": the device has no ATDECC, or it is not cabled to the test port. "Several ATDECC entities answered": something between the test port and the device, such as a switch, passes on other devices' ATDECC; cable the device straight to the test port. "Did not answer" or "answered GET_AVB_INFO with NOT_IMPLEMENTED": the device does not support GET_AVB_INFO. Add it, or wait for the test agent and operator questions (planned).

**The timing tests are INCONCLUSIVE.** The test port has no hardware clock, or the tool runs on macOS or Windows. Use a Linux computer with an I210, I225 or I226 port.

**Which profile versions does my tool check?** `tslan-cert coverage` prints each profile's name and version, and `profiles_source` in `results.json` names the commit of the profiles it carries.

**A requirement has no test yet.** `tslan-cert coverage` shows it as "not yet". Tests come profile by profile, in the order of the [milestones](plan.md#milestones).
