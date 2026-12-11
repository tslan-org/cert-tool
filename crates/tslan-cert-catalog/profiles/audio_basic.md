<!-- From audio_basic.md in tslan-org/profiles: its title, version and Conformance section. -->

# Basic Audio Profile

Version: 1.1-draft

## 4. Conformance

| ID | Requirement | Reference |
|----|-------------|-----------|
| | **Talker and listener** | |
| BA-01 | Uses AAF with 24-bit samples packed in 32-bit integers, at 48 kHz | §1 |
| BA-02 | Supports SR Class B, with one frame every 250 µs that carries 12 samples per channel | §2 |
| BA-03 | Supports SR Class A, with one frame every 125 µs that carries 6 samples per channel, if it can handle 8000 frames per second on each of its streams | §2 |
| BA-04 | Supports the 2-channel stream and the 8-channel stream in each SR class it supports, however many channels it has | §3 |
| BA-05 | If it supports a larger stream size, supports every smaller stream size of the table | §3 |
| BA-06 | Keeps each frame of a stream within one Ethernet frame, with an AVTPDU of at most 1500 octets | §3 |
| BA-07 | Assigns channels from the lowest channel number up, and leaves unused channels empty | §3 |
| BA-08 | As a talker, does not send a Class B stream at Class A's frame rate, two 6-sample frames every 250 µs (recommended) | §2 |
