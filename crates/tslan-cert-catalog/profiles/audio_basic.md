<!-- From audio_basic.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# Basic Audio Profile

Version: 1.0-draft

## 6. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **Talker and listener** | | |
| BA-01 | Supports AAF at 48 kHz, and offers as a talker and accepts as a listener both 24-bit samples packed in 32-bit integers and 32-bit samples, in every stream size and SR class it supports | M | §1 |
| BA-02 | Supports SR Class B, with one frame every 250 µs that carries 12 samples per channel | M | §2 |
| BA-03 | Supports SR Class A, with one frame every 125 µs that carries 6 samples per channel, if it can handle 8000 frames per second on each of its streams | M | §2 |
| BA-04 | Supports the 2-channel stream and the 8-channel stream in each SR class it supports, however many channels it has | M | §3 |
| BA-05 | If it supports a larger stream size, supports every smaller stream size of the table | M | §3 |
| BA-06 | Keeps each frame of a stream within one Ethernet frame, with an AVTPDU of at most 1500 octets | M | §3 |
| BA-07 | Assigns channels from the lowest channel number up, and leaves unused channels empty | M | §3 |
| BA-08 | As a talker, does not send a Class B stream at Class A's frame rate, two 6-sample frames every 250 µs | R | §2 |
| BA-09 | As a talker, keeps the delay from the capture time of a sample to the transfer of its AVTPDU to the MAC layer constant, and states it in the `path_latency` of each AUDIO_CLUSTER of its stream output port, never as 0 | M | §4 |
| BA-10 | As a listener, states the delay from the presentation time of a sample to its output in the `path_latency` of each AUDIO_CLUSTER of its stream input port | R | §4 |
| BA-11 | Lists each format it offers or accepts in its STREAM_OUTPUT or STREAM_INPUT descriptor with the PCM stream format values of §5, and sets CLASS_B, and CLASS_A where it supports Class A, in the `stream_flags` | M | §5 |
| BA-12 | Describes its audio streams with an AUDIO_UNIT that lists 48 kHz, a stream port, and one AUDIO_CLUSTER for each channel with a `channel_count` of 1 and a `format` of MBLA | M | §5 |
| BA-13 | As a listener, has no AUDIO_MAP on a stream port input, and accepts a change of mapping at any time, including while the stream input is bound | M | §5 |
| BA-14 | As a talker, names in an AUDIO_MAP only a stream channel that exists in every format its stream lists, and names no stream channel twice | M | §5 |
| BA-15 | Responds to GET_STREAM_FORMAT and SET_STREAM_FORMAT for each stream, to GET_SAMPLING_RATE and SET_SAMPLING_RATE for each AUDIO_UNIT, and to GET_AUDIO_MAP, ADD_AUDIO_MAPPINGS and REMOVE_AUDIO_MAPPINGS for each stream port that has no AUDIO_MAP | M | §5 |
| BA-16 | Refuses SET_STREAM_FORMAT with STREAM_IS_RUNNING on a bound stream input or a streaming stream output, and with BAD_ARGUMENTS where a mapping names a channel that the new format does not have | M | §5 |
| BA-17 | Answers a mapping command that contains an invalid mapping with BAD_ARGUMENTS and adds none of its mappings, and answers a mapping command for a stream port output that has an AUDIO_MAP with NOT_SUPPORTED | M | §5 |
| BA-18 | Gives the same `number_of_maps` in a response to GET_AUDIO_MAP whatever the number of mappings | M | §5 |
| BA-19 | Keeps the sampling rate of each AUDIO_UNIT, the current format of each stream and its dynamic mappings across restarts | M | §5 |
