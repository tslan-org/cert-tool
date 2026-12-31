<!-- From video_extended.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# Extended Video Profile

Version: 1.0-draft

## 8. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **Talker and listener** | | |
| EV-01 | Meets every requirement of the Basic Video Profile | M | §1 |
| EV-02 | Carries the sound that accompanies the picture in a separate stream, and meets the Extended Audio Profile for it | M | §1 |
| EV-04 | Orders and packs the samples of each line as RFC 4175 §4.3 specifies in every sampling of §1.1, a sample of 8 bits in one octet and samples of 10 bits without padding | M | §1.1 |
| EV-05 | Has a port of 1 Gb/s or faster, and sends and receives each raw video stream on a port where it fits within the bandwidth available to the SR classes | M | §3 |
| EV-07 | Supports SR Class A for raw video | M | §3 |
| | **Talker** | | |
| EV-08 | On each port whose link operates at 1 Gb/s or faster, offers raw video at 720p at 24, 25 or 30 Hz without the pull-down, in 4:2:2 at 8 bits per sample, in BT.709, in standard dynamic range | M | §2 |
| EV-10 | Sends sRGB in 4:4:4 only and BT.2020 at 10 bits only, and sends no pixel depth, pixel format or colour space that IEEE 1722-2016 defines other than those of §1.1 | M | §1.1 |
| EV-12 | Sets `evt`, `pixel_depth`, `pixel_format` and `colorspace` in each AVTPDU to the values of §4 for its format | M | §4 |
| EV-26 | On each port, offers the largest picture size and the highest frame rate of its source that the listener table of §2 has for the port's link rate | R | §2 |
| EV-32 | Sets the colour space of §5 in the RVF cluster of its raw video stream | M | §5 |
| EV-36 | Offers H.264 in the Main or High profile | R | §1.2 |
| | **Listener** | | |
| EV-17 | On each port that carries video streams, accepts raw video at every named picture size up to those of §2 for the port's link rate, at each of 24, 25, 30, 50, 60, 100 and 120 Hz up to the frame rate of the entry, at 8 bits per sample, in standard dynamic range, and at 2.5 Gb/s or faster in both samplings, in sRGB and in BT.709 | M | §2 |
| EV-18 | Treats an `evt` above 2 as 0, and ignores `evt` where it accepts neither HLG nor PQ | M | §4 |
| | **Device that offers or accepts JPEG XS** | | |
| EV-22 | Carries the ISO/IEC 21122-1 codestream in CVF with the payload of RFC 9134, at a constant bit rate, at the picture sizes and frame rates of §2 with the sampling and colour of §1.1 | M | §1.3 |
| | **Device that sends or accepts HLG or PQ** | | |
| EV-23 | As a talker, sends HLG or PQ only in BT.2020 at 10 bits per sample, and sets `evt` to 1 or 2 in every AVTPDU, changing it only at the start of a frame | M | §1.1, §4 |
| EV-24 | As a listener, applies the transfer function that `evt` states | M | §1.1 |
| EV-25 | Has a transfer function CONTROL of type `0x8C1F6436C1000003` for its raw video stream, whose options are the transfer functions it sends or accepts and whose current value is the one in use, and sends an unsolicited notification when that value changes | M | §5 |
| | **Device that offers or accepts H.264 in the Main or High profile** | | |
| EV-27 | Carries the Main or the High profile up to level 6.2, in 4:2:0 at 8 bits per sample, at picture sizes and frame rates that the level allows, and meets every other requirement of the Basic Video Profile for H.264 | M | §1.2 |
| EV-29 | As a talker, reserves the `MaxIntervalFrames` that its highest bit rate needs, sends no more AVTPDUs in each class interval than it reserved, limits each picture to the data its reservation can carry in one frame period, and keeps the bit rate, counted over every NAL unit, within the maximum of its profile and level and within the `MaxIntervalFrames` limits of the Basic Video Profile, both for the link rate of its port and for a stream at 720p or smaller at up to 30 frames per second | M | §1.2 |
| EV-30 | As a listener, decodes every stream of a profile and level that its H.264 control lists and of every lower level of that profile, and presents each picture at its presentation time | M | §1.2 |
| EV-31 | Has an H.264 CONTROL of type `0x8C1F6436C1000004` for its H.264 stream, whose options are the profiles and levels it sends or decodes, and whose current value on a listener is the option with the greatest numeric value | M | §5 |
| EV-37 | As a talker, sends no B pictures | R | §1.2 |
| EV-38 | As a talker, reserves no more `MaxIntervalFrames` than its highest bit rate needs | R | §1.2 |
