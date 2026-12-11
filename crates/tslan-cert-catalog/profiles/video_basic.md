<!-- From video_basic.md in tslan-org/profiles: its title, version and Conformance section. -->

# Basic Video Profile

Version: 1.0-draft

## 7. Conformance

| ID | Requirement | Reference |
|----|-------------|-----------|
| | **Talker and listener** | |
| BV-01 | Supports SR Class B | §3 |
| | **Talker** | |
| BV-02 | Sends progressive video at up to 30 frames per second, without content protection | §1 |
| BV-03 | Offers MJPEG: CVF with `format_subtype` MJPEG, carrying baseline JPEG as RFC 2435 specifies, in type 0 or type 1, with full-range YCbCr samples | §1.1 |
| BV-04 | Includes the quantization tables in the first AVTPDU of every MJPEG frame, with a Q value from 128 to 255 and a non-zero Length | §1.1 |
| BV-05 | Sends MJPEG types 64 and 65 only to a listener that lists them among its stream formats | §1.1 |
| BV-06 | Offers MJPEG at 720p, including where it also offers 1080p | §2 |
| BV-07 | If it offers H.264, sends the Constrained Baseline profile at level 4.0 or lower, in 4:2:0 with 8 bits per sample, at 720p or 1080p | §1.2, §2 |
| BV-08 | If it offers H.264, sends its sequence and picture parameter sets before every IDR picture, and an IDR picture at least once a second | §1.2 |
| BV-09 | If it offers H.264, sends BT.709 limited-range colour or describes its colour in the stream's VUI | §1.2 |
| BV-10 | Keeps each AVTPDU to at most 1500 octets, with data from only one video frame | §4 |
| BV-11 | For MJPEG, fragments each frame in order as RFC 2435 specifies, sets the M bit in the frame's last AVTPDU, and sets `tv` and the presentation time in that AVTPDU only | §4 |
| BV-12 | For H.264, uses the non-interleaved mode with only single NAL unit packets, STAP-A and FU-A; sets the M bit in the access unit's last AVTPDU; sets `tv` and one presentation time in each AVTPDU that ends a NAL unit; and sets `ptv` and `h264_timestamp` in every AVTPDU | §4 |
| BV-13 | Reserves at most one AVTPDU of up to 1500 octets per Class B interval | §4 |
| BV-14 | Sends no more AVTPDUs in each Class B interval than its reservation allows, and limits each frame to the data its reservation can carry in one frame period | §4 |
| BV-15 | Sets each frame's presentation time to the time the complete frame is available from its encoder, plus one frame period, plus the stream's maximum transit time | §4 |
| BV-16 | Lists each format it offers among the formats of its STREAM_OUTPUT descriptor | §5 |
| BV-17 | Reports its frame rate as the current sampling rate of its VIDEO_CLUSTER descriptor, and its content protection as NONE | §5 |
| BV-28 | Offers H.264 in addition to MJPEG (recommended) | §1 |
| BV-29 | Sends video with square pixels | §2 |
| BV-30 | At 720p, reserves less than one AVTPDU of 1500 octets per Class B interval (recommended) | §4 |
| | **Listener** | |
| BV-18 | Accepts MJPEG in type 0 and in type 1 | §1.1 |
| BV-19 | Accepts MJPEG with a Q value from 128 to 255 and the tables in the stream, and with a Q value from 1 to 99 | §1.1 |
| BV-20 | Accepts MJPEG at 720p, including where it also accepts 1080p | §2 |
| BV-21 | If it accepts H.264, decodes the Constrained Baseline profile up to level 4.0 at 720p and at 1080p, taking the picture size from the sequence parameter set | §1.2, §2, §5 |
| BV-22 | If it accepts H.264, accepts single NAL unit packets, STAP-A and FU-A | §4 |
| BV-23 | If it accepts H.264, follows the colour description in the stream's VUI where there is one | §1.2 |
| BV-24 | Accepts any stream within the reservation of §4 | §4 |
| BV-25 | Presents each frame at its presentation time, and drops any frame that arrives incomplete | §4 |
| BV-26 | Handles each frame at the picture size it was sent in | §2 |
| BV-27 | Lists each format it accepts among the formats of its STREAM_INPUT descriptor, with both MJPEG types at each picture size it accepts | §5 |
