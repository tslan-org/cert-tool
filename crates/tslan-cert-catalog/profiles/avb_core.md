<!-- From avb_core.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# AVB Core Profile

Version: 1.0-draft

## 7. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **All devices** | | |
| CORE-01 | Sends `Pdelay_Req` within the interval limits at the default interval, and lengthens its Pdelay interval to no more than 1 s | M | §2.2 |
| CORE-02 | In domain 0, sends Announce and Sync within the interval limits, and times out within the timeout limits | M | §2.3 |
| CORE-03 | Sets `asCapable` to TRUE after 2 to 5 successful Pdelay exchanges | M | §2.2 |
| CORE-04 | Sends `Pdelay_Resp` within 15 ms | M | §2.2 |
| CORE-05 | Keeps `asCapable` TRUE for a measured link delay between −80 ns and 0 ns | M | §2.2 |
| CORE-06 | Stops sending `Pdelay_Req` after three successive requests answered by more than one clock identity, counted over at least 3 s at a Pdelay interval shorter than 1 s, or falls back to AVB Lite | M | §2.2 |
| CORE-34 | Resumes sending `Pdelay_Req`, after stopping for several responders, when the link goes down and comes up, when the port is disabled and enabled, or after 5 minutes | M | §2.2 |
| CORE-35 | Keeps `asCapable` TRUE when responses arrive later than 10 ms but before its next `Pdelay_Req` | R | §2.2 |
| | **Device that takes part in stream reservation** | | |
| CORE-07 | Keeps its MRP timers within the limits | M | §3.1 |
| CORE-08 | Sends the EndMark as `0x0000` where padding follows the MRPDU | M | §3.1 |
| CORE-09 | Splits its declarations among several MRPDUs when they do not fit in one | M | §3.1 |
| CORE-10 | Uses a LeaveTime of 5 s together with the immediate Leave for Talker and Listener attributes, or the LeaveTime of IEEE 802.1Q without it; never applies an immediate Leave to a Domain attribute | M | §3.1 |
| CORE-11 | Discards everything that follows an invalid field in an MRPDU | M | §3.1 |
| CORE-12 | Sends MSRP Domain declarations whatever the state of gPTP | M | §3.2 |
| CORE-44 | Uses the LeaveTime of 5 s together with the immediate Leave for Talker and Listener attributes | R | §3.1 |
| | **Talker and Listener** | | |
| CORE-13 | Declares an MSRP Domain for each SR class it supports, with that class's default values, and adopts the values that it receives | M | §3.2 |
| CORE-36 | If it has a media clock, holds it for at least 5 s without losing samples | R | §2.3 |
| | **Talker** | | |
| CORE-14 | Sets the `tu` bit as IEEE 1722 specifies | M | §2.3 |
| CORE-15 | Joins a stream's VLAN through MVRP before sending the stream | M | §3.3 |
| CORE-16 | Declares each stream with its largest AVTPDU and its frames per class measurement interval, and shapes each stream and each SR class | M | §3.4 |
| CORE-17 | Keeps the same stream ID for a stream output across restarts | M | §4.1 |
| CORE-18 | Advertises each valid stream at all times, or from the time it is probed | M | §4.2 |
| CORE-19 | Starts sending on a registered Listener Ready, with no ACMP command, and stops when none remains | M | §4.2 |
| CORE-20 | Answers CONNECT_TX with the stream's parameters | M | §4.4 |
| CORE-37 | Keeps the `tu` bit set for 0.25 s after a change of grandmaster | R | §2.3 |
| CORE-38 | Computes each stream's bandwidth as §3.4 specifies, with the 68-octet minimum and, for a stream paced by a media clock, the extra octet | M | §3.4 |
| | **Listener** | | |
| CORE-21 | Declares each VLAN of its bound streams through MVRP | M | §3.3 |
| CORE-22 | Stores its bindings and keeps them across restarts | M | §4.1 |
| CORE-23 | Declares Listener Ready on a matching Talker Advertise, with no command from a controller | M | §4.3 |
| CORE-24 | Discards AVTPDUs that do not have the configured format | M | §4.3 |
| CORE-25 | Probes a talker whose stream it does not see advertised | R | §4.4 |
| CORE-39 | If it recovers a media clock from a stream, lets the media clock run free while `tu` is set and for a time after it is cleared | R | §2.3 |
| CORE-40 | Declares Listener Asking Failed on a matching Talker Failed | M | §4.3 |
| CORE-41 | Stores the stream ID from the talker's answer to a probe where it differs from the one it has stored | M | §4.4 |
| | **Device that uses a Working Clock** | | |
| CORE-26 | Keeps domain 1 undisturbed by steps, rate changes and grandmaster changes in domain 0 | M | §2.1 |
| CORE-27 | Supports an `initialLogPdelayReqInterval` of `-5` on each port that carries domain 1 | M | §2.2 |
| CORE-28 | Runs domain 1 with `externalPortConfigurationEnabled` TRUE and fixed port roles | M | §2.4 |
| CORE-29 | Supports `initialLogSyncInterval` values of `-7` and `-6` in domain 1 | M | §2.4 |
| CORE-30 | As the Working Clock grandmaster, never steps while the clock is in use, changes its rate by no more than 1 ppm over any 1 s, and stays within ±100 ppm of nominal | M | §2.4 |
| CORE-31 | Sets `asCapable` to TRUE after 2 successful Pdelay exchanges on each port that carries domain 1 | M | §2.2 |
| CORE-32 | As an endpoint, checks each domain 1 Sync for plausibility, enters holdover after `syncReceiptTimeout` Sync intervals, counts the holdover time from the last valid Sync, and indicates holdover and loss of the clock | M | §2.4 |
| CORE-33 | If it has an ATDECC entity, answers GET_WORKING_CLOCK_STATUS for each interface that carries domain 1 | R | §2.5 |
| CORE-42 | As a talker of a stream whose timestamps are in Working Clock time, sets the `tu` bit while it is in holdover and after any discontinuity of the Working Clock | R | §2.4 |
| CORE-43 | If it answers GET_WORKING_CLOCK_STATUS, sets at most one of LOCKED, HOLDOVER and LOST, and none of them as grandmaster; and returns NOT_IMPLEMENTED when it has no Working Clock status to give and NO_SUCH_DESCRIPTOR for an interface that the entity does not have | M | §2.5 |
| | **Talker and Listener: ATDECC entity** | | |
| CORE-45 | Has an ATDECC entity with one ENTITY, and in each configuration at least one stream, one AVB_INTERFACE with the same index in every configuration, one CLOCK_DOMAIN and a CLOCK_SOURCE for each clock domain | M | §5.1 |
| CORE-46 | Sets the `entity_model_id`, `entity_capabilities`, stream counts, `interface_flags` and `buffer_length` of §5.1, and changes the `entity_model_id` when the static model changes | M | §5.1 |
| CORE-47 | Keeps each name that a controller sets across restarts | M | §5.1 |
| CORE-48 | Implements LOCK_ENTITY for its ENTITY descriptor with the UNLOCK flag, and while locked refuses changes from other controllers and makes none by other means | M | §5.2 |
| CORE-49 | Does not answer ACQUIRE_ENTITY with SUCCESS | M | §5.2 |
| CORE-50 | Answers ACQUIRE_ENTITY with NOT_SUPPORTED | R | §5.2 |
| CORE-51 | Registers at least 16 controllers for each AVB interface for unsolicited notifications, answers NO_RESOURCES when it can register no more, and keeps no registration across restarts | M | §5.3 |
| CORE-52 | Sends an unsolicited notification to each registered controller, other than the one that made the change, when its dynamic state changes | M | §5.3 |
| CORE-53 | Sends CONTROLLER_AVAILABLE to a registered controller that has been silent for 30 s to 60 s, and removes one that does not answer | M | §5.3 |
| CORE-54 | Responds to the commands of §5.4, refusing SET_CONFIGURATION and SET_MAX_TRANSIT_TIME with STREAM_IS_RUNNING while a stream is in use, and START_STREAMING and STOP_STREAMING on a stream output with NOT_SUPPORTED | M | §5.4 |
| CORE-55 | Answers GET_PROFILES with one entry for each tsLAN profile it follows, each with the version it was built to, its roles and the DRAFT flag, and lists a profile only if it meets every mandatory requirement of that profile for those roles | M | §5.5 |

---

