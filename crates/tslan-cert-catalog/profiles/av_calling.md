<!-- From av_calling.md in tslan-org/profiles: its title, version and Conformance section. -->

# AV Calling Profile

Version: 1.0-draft

## 5. Conformance

| ID | Requirement | Reference |
|----|-------------|-----------|
| | **Call endpoint** | |
| CALL-01 | Has a sound STREAM_OUTPUT and STREAM_INPUT for calls, apart from its other sound streams, and a picture output and input if it sends or shows pictures | §2.1 |
| CALL-02 | Supports Class B for every call stream, and may support Class A | §2.2, §2.3, §4.6 |
| CALL-03 | Meets the Basic Audio Profile for its call sound, sent as a 2-channel AAF stream at 48 kHz, with a maximum transit time of 12 ms in Class B or 2 ms in Class A | §2.2 |
| CALL-04 | If it sends or shows pictures, meets the Basic Video Profile in full for its call pictures, with a maximum transit time of 50 ms in Class B or 2 ms in Class A | §2.3 |
| CALL-05 | Stamps sound and pictures with their capture time plus the maximum transit time | §2.4 |
| CALL-06 | Plays sound and shows pictures the same time after their capture | §2.4 |
| CALL-07 | Delays its pictures' presentation times by any amount by which it cannot stamp its sound back to capture | §2.4 |
| CALL-08 | Sends silence while muted, and stops sending pictures, keeping the binding, while its camera is off | §2.5 |
| CALL-09 | Starts every message with the common fields, accepts any protocol version from 1, and ignores fields it does not know | §3.2 |
| CALL-10 | Sends a command again after 0.5 s without a response, up to three times in all | §3.2 |
| CALL-11 | Sends its streams in its response to CALL_RINGING as a caller, and in CALL_ACCEPT as a callee | §3.6 |
| CALL-12 | Addresses CALL_PROBE and CALL_RING to the call entity, and later commands to the other side's controller | §3.3 |
| CALL-13 | Sends CALL_ALIVE every 2 s while a call rings and while it lasts, and ends a call after 10 s of silence | §3.7, §4.1 |
| CALL-14 | Keeps the timers of a call, and ends the call as they specify | §4.1 |
| CALL-15 | Sends sound and pictures on its call outputs only while it has an answered call, or as a caller during a preview that it permitted, whoever has bound them, and stops at once when the call ends | §4.2, §4.8 |
| CALL-16 | Answers CALL_RINGING, CALL_ACCEPT or CALL_ALIVE for a call it does not have with SUCCESS, then sends CALL_CANCEL | §3.7 |
| CALL-17 | Binds only its own inputs, in the formats that the other side stated or that §4.6 agreed, and unbinds them when the call ends for any reason | §4.2 |
| CALL-18 | In a call with sound alone, states and binds no picture stream (protocol version 3) | §4.4 |
| CALL-19 | Makes an auto-answered call known where it is for as long as it lasts, and sets AUTO_ANSWERED (protocol version 3) | §4.5 |
| CALL-20 | As callee, uses the caller's format and class for its own outputs, stream for stream, or falls back to Class B; binds an input only to an output whose stated format and class the input accepts; and ends the call with NO_MATCHING_FORMAT only where they cannot match even there (protocol version 3) | §4.6 |
| CALL-21 | Probes only entities that set VENDOR_UNIQUE_SUPPORTED: at most once when each appears or changes, and otherwise only while its list of people to call is shown | §4.7 |
| | **Call entity** | |
| CALL-22 | Sets the VENDOR_UNIQUE_SUPPORTED entity capability in ADP | §4.7 |
| CALL-23 | Answers CALL_PROBE with its flags and name | §3.4 |
| CALL-24 | Answers CALL_RING, and starts the call application if it is not running | §3.3, §3.5 |
| CALL-25 | Answers a repeated CALL_RING within 30 s with SUCCESS, without ringing again | §3.5, §4.3 |
| CALL-26 | Limits new rings to one from each controller every 2 s and one a second in all, and answers NO_RESOURCES beyond the limits | §4.3 |
| | **Call endpoint that supports call preview (protocol version 3)** | |
| CALL-27 | Sets PREVIEW in its CALL_PROBE response | §4.8 |
| CALL-28 | As callee, sends CALL_PREVIEW only for a call whose ring set PREVIEW_OK, after it has the caller's streams and before CALL_ACCEPT | §4.8 |
| CALL-29 | As caller, answers CALL_PREVIEW with SUCCESS only if its ring set PREVIEW_OK and it still permits the preview, and with NOT_SUPPORTED otherwise | §4.8 |
| CALL-30 | As caller, shows for as long as a preview lasts that the other side can already see and hear it, starting before it answers CALL_PREVIEW with SUCCESS | §4.8 |
| CALL-31 | As callee, sends no sound or pictures on its call outputs during a preview, and keeps its bound inputs when it answers | §4.8 |
