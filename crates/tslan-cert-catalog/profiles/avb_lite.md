<!-- From avb_lite.md in tslan-org/profiles: its title, version and Conformance section. -->

# AVB Lite Profile

Version: 1.0-draft

## 10. Conformance

A device is AVB Lite conformant if it:

- LITE-01: Implements the AVB Lite PTP profile over Layer-2 Ethernet with hardware timestamping, follows PTP whether it is tagged or untagged, and applies the link-speed correction when the grandmaster announces its link speed ([§5](#5-timing-avb-lite-ptp-profile)).
- LITE-02: Marks media streams and CVU SRP with the VLAN and 802.1p values in [§7](#7-forwarding--qos), and also marks PTP if the platform can tag it.
- LITE-03: Paces each stream it sends as specified in [§6](#6-admission-control-cvu-srp).
- LITE-04: Supports the `cvu_srp_talker` and `cvu_srp_listener` messages with the format and timing of [§6](#6-admission-control-cvu-srp), admits streams against its own link (egress as a talker, ingress as a listener), and, as a talker, refuses a listener it cannot serve with a unicast Talker Failed declaration.
- LITE-05: Answers GET_LITE_STATUS and SET_LITE_CONFIG ([§2.4](#24-mode-reporting)), and escalates a stream to multicast only if escalation is allowed.
- LITE-06: Keeps EEE and PAUSE off its own link.
- LITE-07: Sends the Grandmaster Link TLV in its Announce messages, if it can be grandmaster.
- LITE-08: Maintains presentation-time accuracy within ±2× the [§5 sync target](#expected-sync-performance) under nominal load.

A baseline network is AVB Lite conformant if every switch in the media path behaves as [Baseline networks](#baseline-networks-unmanaged-switches) assumes. An enhanced network is AVB Lite conformant if every switch in the media path is configured as [Enhanced networks](#enhanced-networks-managed-switch-configuration) specifies.
