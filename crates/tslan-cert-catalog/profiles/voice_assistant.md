<!-- From voice_assistant.md in tslan-org/profiles: its title, version and Conformance section. -->

# Voice Assistant Profile

Version: 1.0-draft

## 7. Conformance

| ID | Requirement | Reference |
|----|-------------|-----------|
| | **Voice endpoint** | |
| VA-01 | Offers a voice unit: a capture STREAM_OUTPUT and a playback STREAM_INPUT that meet the Basic Audio Profile | §2.1 |
| VA-02 | Carries the voice on capture channel 1, and carries every capture channel as one of the kinds of §2.2 | §2.2 |
| VA-03 | If it sets AUX, offers INT_32BIT with a `bit_depth` of 32 on its capture stream | §2.2 |
| VA-04 | If it sets PLAYED_COPY, carries what it passes to its DAC in a played channel, at a fixed offset that it reports, or reports the offset as not fixed | §2.2 |
| VA-05 | Reports its fixed capture and playback delays, and keeps them fixed while its streams run | §2.2, §2.3 |
| VA-06 | Presents playback at its presentation time, or reports in `playout_adjust_us` how much later it presents playback | §2.3, §4.4 |
| VA-07 | If it sets AUX, writes the voice activity byte after all gain and only at a `bit_depth` of 32, and leaves the other low bytes zero | §3 |
| VA-08 | Leaves unused sample bits zero at a `bit_depth` of 24 | §3 |
| VA-09 | Answers GET_VOICE_CAPABILITIES, GET_VOICE_STATUS, SET_VOICE_STATE and VOICE_EVENT within 240 ms, with the status codes of §4.2 | §4.2 to §4.6 |
| VA-10 | Sends GET_VOICE_CAPABILITIES and GET_VOICE_STATUS responses unsolicited when their content changes, and each event as it happens, to registered controllers | §4.3 to §4.6 |
| VA-11 | Gates its streams without unbinding them, and keeps no gate across a restart | §4.5 |
| VA-12 | Exposes its settings as CONTROL descriptors of standard types, identifies them in its capabilities, and sends unsolicited notifications when they change | §5 |
| VA-13 | If it offers the playout delay control, reports the delay read-only, in microseconds, with the notifications of §5 | §5 |
| VA-14 | On a wireless hop, meets the AVB Wireless Profile | §6 |
| VA-19 | If it sets AUX, sets the byte's `double_talk` bit and `speech_probability` field only if it sets DOUBLE_TALK and SPEECH_PROBABILITY, and writes a byte of zero while no one is speaking | §3 |
| VA-20 | Sets the MIX bit, the other reserved bits and the reserved fields of its responses to zero | §4.2 to §4.6 |
| VA-21 | If it sets LOCAL_PLAYBACK, lowers its own sounds by the ducking level on DUCK_LOCAL and stops them on STOP_LOCAL; if it sets INDICATOR, shows the indicator state that the command sets | §4.5 |
| VA-22 | Returns in the SET_VOICE_STATE response the state that results from the command; if it lacks INDICATOR or LOCAL_PLAYBACK, accepts the fields that it cannot act on and reports them with the values that the command set | §4.5 |
| VA-23 | Acts on SET_VOICE_STATE within 5 ms of receiving it, and applies its gates at a block boundary (recommended) | §4.5 |
| VA-24 | Gives each event an `event_sequence` one more than that of the previous event, starting at 1 and wrapping from `0xFFFF` to 1, and an `event_time` on the PTP timescale that it follows; sends an event again only with the same `event_sequence` | §4.6 |
| VA-25 | Sends an event within 10 ms of detecting it (recommended) | §4.6 |
| VA-26 | Names each control in its descriptor, and keeps its settings across restarts | §5 |
| | **Assistant** | |
| VA-15 | Runs an ATDECC controller and registers for unsolicited notifications with each voice endpoint it serves | §4.2 |
| VA-16 | Keeps its streams with an endpoint bound between conversations, and silences them with gates | §2.4 |
| VA-17 | If it uses the voice activity byte, reads it from the raw 32-bit sample | §3 |
| VA-18 | Polls `erle_db` no more often than once a second | §4.4 |
| VA-27 | Drops a repeated event, one that has the `event_sequence` of an event it has already received | §4.6 |
