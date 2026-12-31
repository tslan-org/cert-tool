<!-- From avb_wireless.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# AVB Wireless Profile

Version: 1.0-draft

## 6. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| WL-01 | Station recovers time in Mode A or Mode B, never by converting FTM `t1` through the beacon's TSF mapping | M | §2.1 |
| WL-02 | AP sends individually addressed Announce and gPTP-capable Signaling to each station | M | §2.2 |
| WL-03 | Mode A: IEEE 802.1AS-2020 §12.7 element in FTM or TM frames, the frames' timestamp counter mapped to gPTP time in hardware, FTM `t1` and `t4` compared modulo 2^48 | M | §2.3 |
| WL-04 | Mode A over FTM: station requests the log -5 burst parameters, those of IEEE 802.1AS-2020 §12.6, or interim ones with asCapable FALSE and the grant reported | M | §2.3 |
| WL-05 | Mode A over FTM: station re-phases its schedule at random after a refused, failed or late session, once any wait has passed | R | §2.3 |
| WL-06 | Mode B: AP publishes the beacon time element with both values sampled together, refreshes it without blocking wired gPTP, and keeps the TLV's grandmaster fields current | M | §2.4.1 |
| WL-07 | Mode B: FTM used for link delay only; invalid measurements never used as samples | M | §2.4.2 |
| WL-08 | Mode B: station reports asCapable FALSE for its Wi-Fi port | M | §2.4 |
| WL-09 | Mode B: station deduplicates elements and tracks the upper envelope of the offset | M | §2.4.3 |
| WL-10 | AP runs an FTM responder, sets the FTM Responder Extended Capability, and keeps a fixed channel width | M | §2.5 |
| WL-11 | Station stays in active mode, treats a new BSSID or a TSF going backward as a new time source, and presents no media until locked | M | §2.6 |
| WL-12 | Stream frames individually addressed on the WLAN | M | §3.1 |
| WL-13 | Bridge translates downlink streams to listener MAC addresses using SRP state | M | §3.2 |
| WL-14 | Bridge never switches to group addressing on the wireless port | M | §3.2 |
| WL-15 | Wireless talker advertises a MAAP DA and transmits to the BSSID carrier with the U/L bit set | M | §3.3 |
| WL-16 | AP uses a universally administered BSSID for each BSS that carries streams, or treats stream frames addressed to that BSSID as carrier frames | M | §3.3 |
| WL-17 | Bridge never forwards a frame addressed to the carrier with that destination unchanged | M | §3.3 |
| WL-18 | Listener accepts its own MAC address or the advertised DA as destination, and matches streams by stream_id | M | §3.4 |
| WL-19 | AP forwards ADP and AECP unchanged in both directions | M | §3.5 |
| WL-20 | AP uses a `leavealltimer` of 30 s to 60 s on its wireless port, and sends no LeaveAll while no station is associated | O | §4 |
| WL-21 | AP also sends each ACMP frame, individually addressed, to the station running the entity that the frame is for | M | §3.5 |
| WL-22 | Station accepts ACMP addressed to its own address, and answers a repeated command only once | M | §3.5 |
| WL-23 | Station listener sets CLASS_B in its CONNECT_TX commands | M | §3.6 |
| WL-24 | Talker keeping ACMP state takes a stream's class from its listeners, answers a request for the other class with the current class, and never refuses a command because of its class | M | §3.6 |
| WL-25 | One stream frame per MSDU on the air, combined only by A-MSDU or A-MPDU; other encapsulations used only toward a peer that has indicated support | M | §3.7 |
| WL-26 | AP transmits stream frames toward stations at UP 5 | R | §3.8 |
| WL-27 | Station transmits its stream frames at the UP given by their PCP | M | §3.8 |
| WL-28 | AP gives stream frames the PCP of their SR class on wired egress, never one derived from the UP used on the air | M | §3.8 |
| WL-29 | AP admits streams by checking their TSpecs against its frame budget and SRP's bandwidth, counting each listener station's copy and counting the deliverable rate in stream frames | M | §4 |
| WL-30 | AP counts a listener station that it does not serve as AskingFailed in the declaration it passes upstream, and sends that station no stream frames | M | §4 |
| WL-31 | AP admits Class A only if it delivers at least 12000 frames a second and only while CLASS_A_ALLOWED is set; the flag is clear by default | M | §4 |
| WL-32 | AP's portTcMaxLatency on its wireless port includes the hop's queuing, contention and retransmissions | M | §4 |
| WL-33 | Stations and talkers serving a wireless hop offer AAF at one frame per Class B interval, with 2 channels and with their full channel count | M | §4 |
| WL-34 | Stations, and APs running an ATDECC entity, answer GET_WIRELESS_STATUS and send the response unsolicited on change | M | §5.1 |
| WL-35 | Mode B: AP applies a station's message interval request only to what it sends to that station; a station that has asked the AP to stop ignores the beacon element | M | §2.2 |
| WL-36 | Mode A over FTM: station starts its first session at a random point in the sync interval | R | §2.3 |
| WL-37 | Mode A over FTM: AP grants both the burst parameters of IEEE 802.1AS-2020 §12.6 and those for log -5 | M | §2.5 |
| WL-38 | Mode B: AP samples the gPTP time before the TSF, so that any residual gap is one-sided | R | §2.4.1 |
| WL-39 | Mode B: station matches the beacon time element on OUI `8C:1F:64`, type `0x36` and the leading data `C0 06` | M | §2.4.1 |
| WL-40 | Mode B: station filters the FTM round trip on its signed value being positive, and keeps the last good link delay when a measurement fails | M | §2.4.2 |
| WL-41 | Mode B: on a change of `gmTimeBaseIndicator`, station applies a known, small `lastGmPhaseChange` to its offset, and acquires again only on a large or unknown step | M | §2.4.3 |
| WL-42 | Station gates its media again on loss of lock | M | §2.6 |
| WL-43 | Station treats the beacon time element as optional | M | §2.7 |
| WL-44 | AP counts the listeners that it does not serve in `listeners_unserved` | R | §3.2 |
| WL-45 | Bridge restores the advertised destination address of a station talker's stream frames on wired egress, looked up by stream_id | M | §3.3 |
| WL-46 | If it treats stream frames addressed to its BSSID as carrier frames, AP identifies them by their stream_id and the station that advertised the stream, not by their destination | M | §3.3 |
| WL-47 | If a listener is another station in the same BSS, wireless talker sends a unicast copy to each such listener, addressed as in AVB Lite unicast transport | M | §3.3 |
| WL-48 | Listener reserves the stream in the class that the CLASS_B flag of the CONNECT_TX response indicates | M | §3.6 |
| WL-49 | AP declares Talker Failed toward its wireless port with `insufficient_bandwidth` if a stream's first listener station does not fit, and with `insufficient_bandwidth_for_traffic_class` if it does not admit Class A | M | §4 |
| WL-50 | Answers GET_WIRELESS_STATUS with SUCCESS, with NO_SUCH_DESCRIPTOR for an interface index it does not have, or with NOT_SUPPORTED for an interface that is not wireless | M | §5.1 |
| WL-51 | Reports each GET_WIRELESS_STATUS field that does not apply to its role, or whose value it does not know, with the value given for that case | M | §5.1 |
| WL-52 | Sets the unassigned bits of `flags` and `config_flags`, and the reserved field of SET_WIRELESS_CONFIG, to zero | M | §5.1, §5.2 |
| WL-53 | Answers SET_WIRELESS_CONFIG with the interface's configuration after the command has been applied; with BAD_ARGUMENTS for a set reserved bit, or for CLASS_A_ALLOWED set on a station or on an AP that delivers fewer than 12000 frames a second; and with ENTITY_LOCKED when another controller has locked the entity, or ENTITY_ACQUIRED when another controller has acquired the entity of an AP | M | §5.2 |
| WL-54 | AP applies a change of CLASS_A_ALLOWED to streams already declared by running admission again, and does not keep the flag across restarts | M | §5.2 |
| WL-55 | AP implements SET_WIRELESS_CONFIG; a station that does not implement it answers NOT_IMPLEMENTED | M | §5.2 |
| WL-56 | Mode A over FTM: station requests the log -5 burst parameters | R | §2.3 |
