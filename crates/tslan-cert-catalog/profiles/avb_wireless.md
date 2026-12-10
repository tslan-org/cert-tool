<!-- From avb_wireless.md in tslan-org/profiles: its title, version and Conformance section. -->

# AVB Wireless Profile

Version: 1.1-draft

## 6. Conformance

| ID | Requirement | Reference |
|----|-------------|-----------|
| WL-01 | Station recovers time in Mode A or Mode B, never by converting FTM `t1` through the beacon's TSF mapping | §2.1 |
| WL-02 | AP sends individually addressed Announce and gPTP-capable Signaling to each station | §2.2 |
| WL-03 | Mode A: IEEE 802.1AS-2020 §12.7 element in FTM or TM frames, the frames' timestamp counter mapped to gPTP time in hardware, FTM `t1` and `t4` compared modulo 2^48 | §2.3 |
| WL-04 | Mode A over FTM: station requests the log -5 burst parameters (recommended), those of IEEE 802.1AS-2020 §12.6, or interim ones with asCapable FALSE and the grant reported | §2.3 |
| WL-05 | Mode A over FTM: station re-phases its schedule at random after a refused, failed or late session, once any wait has passed (recommended) | §2.3 |
| WL-06 | Mode B: AP publishes the beacon time element with both values sampled together, refreshes it without blocking wired gPTP, and keeps the TLV's grandmaster fields current | §2.4.1 |
| WL-07 | Mode B: FTM used for link delay only; invalid measurements never used as samples | §2.4.2 |
| WL-08 | Mode B: station reports asCapable FALSE for its Wi-Fi port | §2.4 |
| WL-09 | Mode B: station deduplicates elements and tracks the upper envelope of the offset | §2.4.3 |
| WL-10 | AP runs an FTM responder, sets the FTM Responder Extended Capability, and keeps a fixed channel width | §2.5 |
| WL-11 | Station stays in active mode, treats a new BSSID or a TSF going backward as a new time source, and presents no media until locked | §2.6 |
| WL-12 | Stream frames individually addressed on the WLAN | §3.1 |
| WL-13 | Bridge translates downlink streams to listener MAC addresses using SRP state | §3.2 |
| WL-14 | Bridge never switches to group addressing on the wireless port | §3.2 |
| WL-15 | Wireless talker advertises a MAAP DA and transmits to the BSSID carrier with the U/L bit set | §3.3 |
| WL-16 | AP uses a universally administered BSSID for each BSS that carries streams, or treats stream frames addressed to that BSSID as carrier frames | §3.3 |
| WL-17 | Bridge never forwards a frame addressed to the carrier with that destination unchanged | §3.3 |
| WL-18 | Listener accepts its own MAC address or the advertised DA as destination, and matches streams by stream_id | §3.4 |
| WL-19 | AP forwards ADP and AECP unchanged in both directions | §3.5 |
| WL-20 | AP may use a `leavealltimer` of 30 s to 60 s on its wireless port, and sends no LeaveAll while no station is associated (optional) | §4 |
| WL-21 | AP also sends each ACMP frame, individually addressed, to the station running the entity that the frame is for | §3.5 |
| WL-22 | Station accepts ACMP addressed to its own address, and answers a repeated command only once | §3.5 |
| WL-23 | Station listener sets CLASS_B in its CONNECT_TX commands | §3.6 |
| WL-24 | Talker keeping ACMP state takes a stream's class from its listeners, answers a request for the other class with the current class, and never refuses a command because of its class | §3.6 |
| WL-25 | One stream frame per MSDU on the air, combined only by A-MSDU or A-MPDU; other encapsulations used only toward a peer that has indicated support | §3.7 |
| WL-26 | AP transmits stream frames toward stations at UP 5 (recommended) | §3.8 |
| WL-27 | Station transmits its stream frames at the UP given by their PCP | §3.8 |
| WL-28 | AP gives stream frames the PCP of their SR class on wired egress, never one derived from the UP used on the air | §3.8 |
| WL-29 | AP admits streams by checking their TSpecs against its frame budget and SRP's bandwidth, counting each listener station's copy and counting the deliverable rate in stream frames | §4 |
| WL-30 | AP counts a listener station that it does not serve as AskingFailed in the declaration it passes upstream, and sends that station no stream frames | §4 |
| WL-31 | AP admits Class A only if it delivers at least 12000 frames a second and only while CLASS_A_ALLOWED is set; the flag is clear by default | §4 |
| WL-32 | AP's portTcMaxLatency on its wireless port includes the hop's queuing, contention and retransmissions | §4 |
| WL-33 | Stations and talkers serving a wireless hop offer AAF at one frame per Class B interval, with 2 channels and with their full channel count | §4 |
| WL-34 | Stations, and APs running an ATDECC entity, answer GET_WIRELESS_STATUS and send the response unsolicited on change | §5.1 |
