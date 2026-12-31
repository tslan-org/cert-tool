<!-- From av_calling.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# AV Calling Profile

Version: 1.0-draft

## 5. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **Call endpoint** | | |
| CALL-01 | Has a sound STREAM_OUTPUT and STREAM_INPUT for calls, apart from its other sound streams, and a picture output and input if it sends or shows pictures | M | §2.1 |
| CALL-02 | Supports Class B for every call stream | M | §2.2, §2.3 |
| CALL-03 | Meets the Basic Audio Profile for its call sound, sent as a 2-channel AAF stream at 48 kHz, with a maximum transit time of 12 ms in Class B or 2 ms in Class A | M | §2.2 |
| CALL-04 | If it sends or shows pictures, meets the Basic Video Profile in full for its call pictures, with a maximum transit time of 50 ms in Class B or 2 ms in Class A | M | §2.3 |
| CALL-06 | Reads the `path_latency` of the clusters of the outputs it binds to before it plays a call's streams, and presents the call's sound and pictures the same time after their capture, as the Basic Video Profile specifies for paired audio and video | M | §2.4 |
| CALL-08 | Sends silence while muted, and stops sending pictures, keeping the binding, while its camera is off | M | §2.5 |
| CALL-09 | Starts every message with the common fields, accepts any protocol version from 1, and ignores fields it does not know | M | §3.2 |
| CALL-10 | Sends a command again after 0.5 s without a response, up to three times in all | M | §3.2 |
| CALL-11 | Sends its streams in its response to CALL_RINGING as a caller, and in CALL_ACCEPT as a callee | M | §3.6 |
| CALL-12 | Addresses CALL_PROBE and CALL_RING to the call entity, and later commands to the other side's controller | M | §3.3 |
| CALL-13 | Sends CALL_ALIVE every 2 s while a call rings and while it lasts, and ends a call after 10 s of silence | M | §3.7, §4.1 |
| CALL-14 | Keeps the timers of a call, and ends the call as they specify | M | §4.1 |
| CALL-15 | Sends sound and pictures on its call outputs only while it has an answered call, or as a caller during a preview that it permitted, whoever has bound them, and stops at once when the call ends | M | §4.2, §4.8 |
| CALL-16 | Answers CALL_RINGING, CALL_ACCEPT or CALL_ALIVE for a call it does not have with SUCCESS, then sends CALL_CANCEL | M | §3.7 |
| CALL-17 | Binds only its own inputs, in the formats that the other side stated or that §4.6 agreed, and unbinds them when the call ends for any reason | M | §4.2 |
| CALL-18 | In a call with sound alone, states and binds no picture stream (protocol version 3) | M | §4.4 |
| CALL-19 | Makes an auto-answered call known where it is for as long as it lasts, and sets AUTO_ANSWERED (protocol version 3) | M | §4.5 |
| CALL-20 | As callee, uses the caller's format and class for its own outputs, stream for stream, or falls back to Class B; binds an input only to an output whose stated format and class the input accepts; and ends the call with NO_MATCHING_FORMAT only where they cannot match even there (protocol version 3) | M | §4.6 |
| CALL-21 | Probes only entities that set VENDOR_UNIQUE_SUPPORTED: at most once when each appears or changes, and otherwise only while its list of people to call is shown | M | §4.7 |
| CALL-32 | With one microphone, sends the same signal on both channels of its sound stream | M | §2.2 |
| CALL-33 | As a listener bound to a picture stream, shows that the other side's camera is off when it has received no picture for 1 s | M | §2.5 |
| CALL-34 | In a response, repeats the command's `message_type` and `call_id`, and carries its own protocol version | M | §3.2 |
| CALL-35 | Answers a `message_type` that it does not know with NOT_IMPLEMENTED, and a field that is short or out of range, or a version of 0, with BAD_ARGUMENTS; in a response whose status is not SUCCESS, sends only the common fields | M | §3.2 |
| CALL-36 | Sends a name as one octet of length followed by that many octets of UTF-8, at most 64, with no control characters | M | §3.2 |
| CALL-37 | Answers CALL_PROBE or CALL_RING addressed to its controller with NOT_IMPLEMENTED | M | §3.3 |
| CALL-38 | As caller, sends CALL_RING with a new `call_id` for each call | M | §3.5 |
| CALL-39 | As caller, sends nothing when it abandons a call before CALL_RINGING has arrived | M | §3.3 |
| CALL-40 | Ends a call whose CALL_RING, CALL_RINGING or CALL_ACCEPT gets no response after three attempts or a response other than SUCCESS, and a call whose CALL_ALIVE is refused | M | §4.1 |
| CALL-41 | Sets the bits of `ring_flags`, `stream_classes` and `accept_flags` that this profile does not define to zero (protocol version 3) | M | §4.4, §4.5, §4.6 |
| CALL-42 | As caller, sets AUDIO_ONLY in CALL_RING for a call with sound alone (protocol version 3) | M | §4.4 |
| CALL-43 | As a callee that answers without a person, sends CALL_RINGING as for any call, and sends CALL_ACCEPT only when it has the caller's response (protocol version 3) | M | §4.5 |
| CALL-44 | States the class of each of its streams in `stream_classes`, with the sound stream's bit in agreement with the samples per frame of its format (protocol version 3) | M | §4.6 |
| CALL-45 | As caller, chooses Class A for a stream only if the callee's CALL_PROBE response set CLASS_A, and states its choice with its streams in its response to CALL_RINGING (protocol version 3) | M | §4.6 |
| CALL-46 | As caller, changes its output to the format and class that CALL_ACCEPT states for that stream before it answers CALL_ACCEPT, except after a preview; as a callee that stated another format or class than the caller's, binds that input only after the caller has answered CALL_ACCEPT with SUCCESS (protocol version 3) | M | §4.6 |
| CALL-47 | As caller, treats an entity that has not answered CALL_PROBE after three attempts as one that takes no calls, and removes from its list of people to call an entity that ADP shows as departed or that has stopped answering | M | §3.4, §4.7 |
| CALL-55 | As callee, sends CALL_RINGING when its application shows the call, and CALL_ACCEPT when the person answers | M | §3.6 |
| CALL-56 | As callee, sends CALL_DECLINE when it refuses a call, or CALL_BUSY when its application refuses because it is in another call | M | §3.7 |
| CALL-57 | As caller, sends CALL_CANCEL when it abandons a call after CALL_RINGING has arrived and before the call is answered | M | §3.7 |
| CALL-58 | Sends CALL_HANG_UP when it ends an answered call | M | §3.7 |
| CALL-59 | Supports Class A for its call streams | O | §2.2, §2.3, §4.6 |
| | **Call entity** | | |
| CALL-22 | Sets the VENDOR_UNIQUE_SUPPORTED entity capability in ADP | M | §4.7 |
| CALL-23 | Answers CALL_PROBE with its flags and name | M | §3.4 |
| CALL-24 | Answers CALL_RING, and starts the call application if it is not running | M | §3.3, §3.5 |
| CALL-25 | Answers a repeated CALL_RING within 30 s with SUCCESS, without ringing again | M | §3.5, §4.3 |
| CALL-26 | Limits new rings to one from each controller every 2 s and one a second in all, and answers NO_RESOURCES beyond the limits | M | §4.3 |
| CALL-48 | Sets PICTURES, AUTO_ANSWER and CLASS_A in its CALL_PROBE response where each applies, and sets the other bits of `flags` to zero (protocol version 3) | M | §3.4, §4.4, §4.5, §4.6 |
| CALL-49 | Answers CALL_PROBE with an empty name if its own name is not a valid name | M | §3.4 |
| | **Call endpoint that supports call preview (protocol version 3)** | | |
| CALL-27 | Sets PREVIEW in its CALL_PROBE response | M | §4.8 |
| CALL-28 | As callee, sends CALL_PREVIEW only for a call whose ring set PREVIEW_OK, after it has the caller's streams and before CALL_ACCEPT | M | §4.8 |
| CALL-29 | As caller, answers CALL_PREVIEW with SUCCESS only if its ring set PREVIEW_OK and it still permits the preview, and with NOT_SUPPORTED otherwise | M | §4.8 |
| CALL-30 | As caller, shows for as long as a preview lasts that the other side can already see and hear it, starting before it answers CALL_PREVIEW with SUCCESS | M | §4.8 |
| CALL-31 | As callee, sends no sound or pictures on its call outputs during a preview, and keeps its bound inputs when it answers | M | §4.8 |
| CALL-50 | As caller, sets PREVIEW_OK in CALL_RING for a call of which it permits a preview | M | §4.8 |
| CALL-51 | As callee, does not send CALL_ACCEPT while a CALL_PREVIEW is unanswered, and continues to ring without a preview when CALL_PREVIEW gets a response other than SUCCESS, or none after three attempts | M | §4.1, §4.8 |
| CALL-52 | As caller, answers a repeated CALL_PREVIEW for the same call as before, or with SUCCESS and no change once the call is answered; answers CALL_PREVIEW for a call it does not have with NOT_SUPPORTED, then sends CALL_CANCEL | M | §4.8 |
| CALL-53 | As callee, binds its inputs to the caller's outputs only after the caller's SUCCESS, and asks for a preview only if its inputs accept the formats and classes that the caller stated | M | §4.8 |
| CALL-54 | As caller, when a previewed call is answered, keeps the formats and classes of its outputs, binds its inputs in those that the callee stated, and removes the indication | M | §4.6, §4.8 |
