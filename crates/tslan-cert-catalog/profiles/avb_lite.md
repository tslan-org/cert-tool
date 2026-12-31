<!-- From avb_lite.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# AVB Lite Profile

Version: 1.0-draft

## 10. Conformance

A device is AVB Lite conformant if it meets the following requirements.

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| LITE-01 | Implements the AVB Lite PTP profile over Layer-2 Ethernet with hardware timestamping, follows PTP whether it is tagged or untagged, and applies the link-speed correction when the grandmaster announces its link speed | M | [§5](#5-timing-avb-lite-ptp-profile) |
| LITE-02 | Marks media streams and CVU SRP with the VLAN and 802.1p values in §7, and also marks PTP if the platform can tag it | M | [§7](#7-forwarding--qos) |
| LITE-03 | Paces each stream it sends as specified in §6 | M | [§6](#6-admission-control-cvu-srp) |
| LITE-04 | Supports the `cvu_srp_talker` and `cvu_srp_listener` messages with the format and timing of §6, admits streams against its own link (egress as a talker, ingress as a listener), and, as a talker, refuses a listener it cannot serve with a unicast Talker Failed declaration | M | [§6](#6-admission-control-cvu-srp) |
| LITE-05 | Answers GET_LITE_STATUS and SET_LITE_CONFIG, and escalates a stream to multicast only if escalation is allowed | M | [§2.4](#24-mode-reporting) |
| LITE-06 | Keeps EEE and PAUSE off its own link | M | [§6](#6-admission-control-cvu-srp) |
| LITE-07 | Sends the Grandmaster Link TLV in its Announce messages, if it can be grandmaster | M | [§5](#5-timing-avb-lite-ptp-profile) |
| LITE-08 | Maintains presentation-time accuracy within ±2× the sync target of §5 under nominal load | M | [§5](#expected-sync-performance) |
| LITE-09 | Appends the Endpoint Declaration TLV to every `Pdelay_Req`, `Pdelay_Resp` and `Pdelay_Resp_Follow_Up` it sends, and recognizes the TLV with a `tlvType` of either `0x8000` or `0x0003` | M | [§2.1](#21-endpoint-declaration-tlv) |
| LITE-10 | Evaluates the three fallback conditions from every link-up for as long as the link is up, falls back to AVB Lite when the first of them fires, and then stays in AVB Lite, without MSRP reservations, until the next link-up or an external restart of its PTP | M | [§2.2](#22-fallback-conditions) |
| LITE-11 | Stays in standard AVB operation while none of the fallback conditions is met, unless the operator or a controller configures it otherwise | R | [§2.2](#22-fallback-conditions) |
| LITE-12 | After fallback, sends a beacon `Pdelay_Req` carrying the Endpoint Declaration TLV to `01:80:C2:00:00:0E` every 3 s, formed as a gPTP `Pdelay_Req` that continues its `sequenceId` sequence, and neither expects nor processes a response to it | M | [§2.3](#23-post-fallback-endpoint-beacon) |
| LITE-13 | Sends the GET_LITE_STATUS response unsolicited to each registered controller when any field other than `offset_from_grandmaster` changes, including after a change of configuration, and when the offset crosses 50 µs in either direction | M | [§2.4](#24-mode-reporting) |
| LITE-14 | Keeps the SET_LITE_CONFIG configuration across restarts, and does not allow escalation until a controller or the operator allows it | M | [§2.4](#24-mode-reporting) |
| LITE-15 | As a talker, sends each admitted stream unicast to the MAC address of each listener, one copy per listener up to its fan-out limit, returns an escalated stream to unicast once its Ready listeners fit within that limit, and declares the destination address currently in use, changing the declaration and the frames in the order given for each direction | M | [Stream transport addressing](#stream-transport-addressing) |
| LITE-16 | As a listener, accepts stream frames sent to its own MAC address and, while the talker declares a multicast address, frames sent to that address, matches streams by `stream_id`, and follows a change of the declared address without tearing down the stream | M | [Stream transport addressing](#stream-transport-addressing) |
| LITE-17 | Has a configurable media VLAN ID, with a default of 2, and accepts 0 for priority-only tagging | M | [§7](#7-forwarding--qos) |
| LITE-18 | Receives frames in the media VLAN for as long as it runs AVB Lite, whether or not it is listening to a stream, adding the media VLAN to its interface's VLAN filter or turning the filter off where needed, and with media VLAN 0 also accepts untagged media frames | M | [§7](#7-forwarding--qos) |

A baseline network is AVB Lite conformant if every switch in the media path behaves as [Baseline networks](#baseline-networks-unmanaged-switches) assumes. An enhanced network is AVB Lite conformant if every switch in the media path is configured as [Enhanced networks](#enhanced-networks-managed-switch-configuration) specifies.
