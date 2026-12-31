<!-- From video_basic.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# Basic Video Profile

Version: 1.0-draft

## 6. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **Talker and listener** | | |
| BV-01 | Supports SR Class B | M | §3 |
| BV-31 | Has a VIDEO_UNIT with a stream port for each video stream and a VIDEO_CLUSTER for each format the stream can carry, mapped by a VIDEO_MAP, or by GET_VIDEO_MAP where the stream carries more than one format | M | §5 |
| BV-32 | Sets in each VIDEO_CLUSTER the common layout of the format-specific fields, an aspect ratio of 1:1, and the picture sizes and frame rates it offers or accepts | M | §5 |
| BV-33 | Responds to GET_VIDEO_FORMAT and GET_SAMPLING_RATE for each VIDEO_CLUSTER | M | §5 |
| BV-41 | As a talker, states in the `path_latency` of each VIDEO_CLUSTER the constant offset of §4 less the stream's maximum transit time for MJPEG and H.264, and the constant delay from capture to the MAC layer for raw video, and never states 0 | M | §5 |
| BV-42 | As a listener, states the delay from the presentation time of a frame or line to its display in the `path_latency` of each VIDEO_CLUSTER | R | §5 |
| BV-43 | Lists each raw video format it offers or accepts with the raw video stream format, and has for raw video a VIDEO_CLUSTER with a `format` of RVF, a `current_color_space` of YUV422_PACKED, and the size and sampling rate of the current stream format | M | §5 |
| BV-58 | Carries audio that accompanies its video in separate streams, and meets the Basic Audio Profile for it | M | §5 |
| BV-59 | As a talker, measures the capture times of accompanying audio and of video against the same clock, so that a sample and a frame captured at the same instant have the same capture time as recovered from their presentation times and `path_latency` | M | §5 |
| BV-62 | Gives the audio that accompanies the video of a VIDEO_UNIT an AUDIO_UNIT of the same index, in the same direction, and gives audio that accompanies no video an AUDIO_UNIT of another index | M | §5 |
| BV-63 | Where its accompanying audio or video is in a separate entity, sets ASSOCIATION_ID_SUPPORTED, ASSOCIATION_ID_VALID and the same `association_id` as that entity | R | §5 |
| | **Talker** | | |
| BV-02 | Sends progressive video, and offers each picture size it is required to offer at 30 frames per second or below | M | §1 |
| BV-03 | Offers MJPEG: CVF with `format_subtype` MJPEG, carrying baseline JPEG as RFC 2435 specifies, in type 0 or type 1, with full-range YCbCr samples | M | §1.2 |
| BV-04 | Includes the quantization tables in the first AVTPDU of every MJPEG frame, with a Q value from 128 to 255 and a non-zero Length | M | §1.2 |
| BV-06 | Offers MJPEG at 720p, including where it also offers a larger size | M | §2 |
| BV-07 | If it offers H.264, sends the Constrained Baseline profile in 4:2:0 with 8 bits per sample, at level 5.1 or lower and no higher than the picture needs, and offers it at 720p or 1080p | M | §1.3, §2 |
| BV-08 | If it offers H.264, sends its sequence and picture parameter sets before every IDR picture, and an IDR picture at least once a second | M | §1.3 |
| BV-09 | If it offers H.264, sends BT.709 limited-range colour or describes its colour in the stream's VUI | M | §1.3 |
| BV-10 | Keeps each AVTPDU to at most 1500 octets, with data from only one video frame | M | §4 |
| BV-11 | For MJPEG, fragments each frame in order as RFC 2435 specifies, sets the M bit in the frame's last AVTPDU, and sets `tv` and the presentation time in that AVTPDU only | M | §4 |
| BV-12 | For H.264, uses the non-interleaved mode with only single NAL unit packets, STAP-A and FU-A; sets the M bit in the access unit's last AVTPDU; sets `tv` and one presentation time in each AVTPDU that ends a NAL unit; and sets `ptv` and `h264_timestamp` in every AVTPDU | M | §4 |
| BV-13 | For MJPEG and H.264, reserves a `MaxFrameSize` of at most 1500 octets and, per Class B interval, a `MaxIntervalFrames` of at most 1 on a port at 100 Mb/s, 4 at 1 Gb/s and 8 at 2.5 Gb/s or faster, and of 1 at any link rate for a stream at 720p or smaller at up to 30 frames per second | M | §4 |
| BV-14 | For MJPEG and H.264, sends no more AVTPDUs in each Class B interval than its reservation allows, and limits each frame to the data its reservation can carry in one frame period | M | §4 |
| BV-15 | For MJPEG and H.264, sets each frame's presentation time to its capture time plus a constant offset, fixed before the stream's first frame, of at least the longest encoding time it allows, one frame period and the stream's maximum transit time | M | §4 |
| BV-16 | Lists each format it offers among the formats of its STREAM_OUTPUT descriptor | M | §5 |
| BV-17 | Reports its frame rate as the current sampling rate of its VIDEO_CLUSTER descriptor | M | §5 |
| BV-28 | Offers H.264 in addition to MJPEG | R | §1 |
| BV-29 | Sends video with square pixels | M | §2 |
| BV-30 | At 720p in MJPEG or H.264, reserves less than one AVTPDU of 1500 octets per Class B interval | R | §4 |
| BV-35 | Sends no more frames in a second than the current sampling rate of its VIDEO_CLUSTER | M | §5 |
| BV-36 | Where it offers a choice, accepts SET_STREAM_FORMAT for the format, the MJPEG picture size and the raw video picture size and frame rate, SET_VIDEO_FORMAT for the H.264 picture size, and SET_SAMPLING_RATE for the MJPEG and H.264 frame rate | M | §5 |
| BV-37 | States the format, picture size and frame rate in use in its descriptors, whatever means selected them, with the MJPEG and raw video picture size the same in the stream format and the cluster | M | §5 |
| BV-40 | For MJPEG and H.264, transfers every AVTPDU of a frame to the MAC layer no later than the frame's presentation time minus the stream's maximum transit time, and sends no AVTPDU of a frame that it cannot send complete by then | M | §4 |
| BV-44 | Offers raw video in RVF with the active picture only, in at least 4:2:2 at 8 bits per sample in BT.709, with the samples in the order Cb, Y0, Cr, Y1 | M | §1.1 |
| BV-45 | Offers raw video at 240p at 24, 25 or 30 frames per second without the pull-down, including where it also offers a larger size | M | §2 |
| BV-46 | On a port at 1 Gb/s, offers 1080p in a compressed format, and on a port at 2.5 Gb/s or faster offers it at up to 60 frames per second, or offers the largest named picture size and the highest frame rate its source provides | M | §2 |
| BV-47 | Where it offers a larger picture size in a format, also offers each smaller named size down to 720p in MJPEG and H.264 and to 240p in raw video | M | §2 |
| BV-48 | Sends no pixel depth, pixel format or colour space that IEEE 1722-2016 defines and neither this profile nor the Extended Video Profile specifies; any that either profile specifies is allowed | M | §1.1 |
| BV-49 | For raw video, divides each line into the AVTPDUs of §4.1, all of the same size, with a `num_lines` of 0, and pads the last AVTPDU of a line that does not fill it | M | §4.1 |
| BV-50 | For raw video, sets the header fields of §4.1 | M | §4.1 |
| BV-51 | For raw video, reserves the `MaxFrameSize` and `MaxIntervalFrames` of its format and class, and sends no more AVTPDUs in each class interval than it reserved | M | §4.1 |
| BV-52 | For raw video, sets `tv` and the presentation time in the first AVTPDU of each line only, as the time of that AVTPDU's transfer to the MAC layer plus the stream's maximum transit time, and keeps the delay from capture to that transfer constant | M | §4.1 |
| BV-53 | If it supports Class A, sends raw video in Class A wherever the path to the listener supports it | R | §3 |
| BV-60 | For MJPEG and H.264, declares a stream again with a `MaxIntervalFrames` of 1 where its declaration with more has a listener whose reservation fails for lack of bandwidth and no listener that receives it | M | §4 |
| BV-66 | Can send the audio streams and the video streams of a pair at the same time | M | §5 |
| BV-67 | Where the source of video that has paired audio is an image sensor, takes as the capture time of a frame the middle of the exposure of the picture's middle line | R | §5 |
| | **Listener** | | |
| BV-18 | Accepts MJPEG in type 0 and in type 1 | M | §1.2 |
| BV-19 | Accepts MJPEG with a Q value from 128 to 255 and the tables in the stream, and with a Q value from 1 to 99 | M | §1.2 |
| BV-20 | Accepts MJPEG at 720p, including where it also accepts a larger size | M | §2 |
| BV-21 | If it accepts H.264, decodes the Constrained Baseline profile up to level 4.0 at 720p and at 1080p, at every frame rate up to 30 frames per second, taking the picture size from the sequence parameter set | M | §1.3, §2, §5 |
| BV-22 | If it accepts H.264, accepts single NAL unit packets, STAP-A and FU-A | M | §4 |
| BV-23 | If it accepts H.264, follows the colour description in the stream's VUI where there is one | M | §1.3 |
| BV-24 | Accepts any MJPEG or H.264 stream within the reservation limit of §4 for the link rate of its port | M | §4 |
| BV-25 | Presents each MJPEG or H.264 frame at its presentation time, and drops any frame that arrives incomplete | M | §4 |
| BV-26 | Handles each frame at the picture size it was sent in | M | §2 |
| BV-27 | Lists each format it accepts among the formats of a STREAM_INPUT descriptor, with both MJPEG types at each picture size it accepts, and each raw video picture size and frame rate it accepts | M | §5 |
| BV-38 | In MJPEG and H.264, accepts every frame rate up to the one that §2 requires for the link rate of its port, and every frame rate below one it lists | M | §2, §5 |
| BV-39 | Ignores a stream in a format, picture size or frame rate that it does not list, and continues to operate | M | §1 |
| BV-54 | Accepts raw video in the format of §1.1 at 24, 25 and 30 frames per second without the pull-down, at every named picture size up to the one that §2 requires for the link rate of its port: 240p at 100 Mb/s, 720p at 1 Gb/s, and 1080p at 2.5 Gb/s or faster | M | §2 |
| BV-55 | Accepts, in MJPEG and in every other compressed format it lists, every named picture size and frame rate that the format carries up to those that §2 requires for the link rate of its port: 720p at 30 frames per second at 100 Mb/s, 1080p at 60 at 1 Gb/s, and 2160p at 30 and 1080p at 60 at 2.5 Gb/s or faster | M | §2 |
| BV-56 | If it accepts H.264, decodes the Constrained Baseline profile up to level 4.2 on a port at 1 Gb/s, and up to level 5.1 on a port at 2.5 Gb/s or faster | M | §1.3 |
| BV-57 | Presents each line of raw video at its presentation time, or each whole picture at the presentation time of its last line, keeps its line and frame timing through a lost AVTPDU, takes the position of each AVTPDU from `line_number` and `i_seq_num`, and ignores padding | M | §4.1 |
| BV-61 | If it presents whole pictures of raw video, includes the time from the presentation time of a picture's first line to that of its last in the `path_latency` of its VIDEO_CLUSTER | M | §4.1 |
| BV-64 | Presents a video stream and the audio paired with it the same time after their capture, using the `path_latency` of the talker's clusters for the audio channels and the video format it presents | R | §5 |
| | **Controller** | | |
| BV-65 | Binds the paired audio streams when it binds a video stream, and shows each pair as one source or one destination | R | §5 |
