<!-- From robotics.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# Robotics Profile

Version: 1.0-draft

## 7. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **All Devices** | | |
| ROBO-19 | Declares its conformance tier, Tier 1 or Tier 2 | M | §1.2 |
| | **Bridge** | | |
| ROBO-01 | Relays IEEE 802.1AS Domain 1 (Working Clock) as the AVB Core Profile specifies (§2.2, §2.4), with fixed port roles, support for `initialLogPdelayReqInterval = -5` and `initialLogSyncInterval` of `-7` and `-6`, and a steady-state Pdelay interval of at most 1 s | M | §2.1, §2.2 |
| ROBO-02 | When it is the Working Clock grandmaster, keeps to the grandmaster rules of the AVB Core Profile (§2.4) while any actuator is armed or active | M | §2.1 |
| ROBO-03 | Runs IEEE 802.1AS Domain 0 with BTCA active whenever AVB media endpoints are present | M | §2.1 |
| ROBO-04 | Transmits and receives gPTP frames untagged, at the highest internal priority (express on a port that uses Frame Preemption) | M | §3.1 |
| ROBO-05 | Supports 8 priorities, preserves priorities 3 and 2 for SR Classes A and B, supports SR Class C at priority 6, places no unshaped strict-priority queue above priorities 2 and 3, maps priorities to queues as §3.1 specifies for ports with eight and with four queues, and carries robotics control traffic in SR Class C, on VID 2 or on the Robotics Control VLAN (VID 3) | M | §3.1 |
| ROBO-06 | Configures static CBS idle slopes for priority 7 and for the SR Class C reservations of core body streams, keeps the total shaped plus gated bandwidth within 75% of the port rate, and enforces either the Tier 1 store-and-forward cycle bounds or Tier 2 TAS with a guard band sized as §3.2 specifies | M | §1.2, §3.2 |
| ROBO-31 | In Tier 2, supports Frame Preemption (802.1Qbu / 802.3br) on its trunk and limb ports, with priorities 7 and 6 express and all other priorities preemptable | R | §1.2, §3.2 |
| ROBO-07 | Enforces PSFP (802.1Qci) or equivalent ingress policing on every port, including the controller and safety supervisor ports, and isolates perception streams from limb ports | M | §3.3 |
| ROBO-20 | Does not let an external service, tether, or docking port join Domain 1 as a `TimeReceiverPort` | M | §2.2 |
| | **Controller and Safety Supervisor** | | |
| ROBO-08 | When it is the Working Clock grandmaster, keeps to the grandmaster rules of the AVB Core Profile (§2.4) while any actuator is armed or active | M | §2.1 |
| ROBO-09 | Paces `JointCommandArray` TSCF frames by the Domain 1 Working Clock, with `t_exec` in `avtp_timestamp` and `gpc_msg_id = 8C:1F:64:36:C0:08` | M | §2.1, §4.1, §4.2 |
| ROBO-10 | Computes and verifies CRC-32C over `data_id \|\| gpc_msg_id \|\| avtp_timestamp \|\| payload` on all robotics frames | M | §5.1 |
| ROBO-11 | Emits `SafetyHeartbeat` frames at 100 Hz or faster on priority 7, with `group_id = 0xFFFF` (for robot-wide streams), a persisted monotonic `supervisor_epoch`, `active_group_mask`, and `estop_reason` codes | M | §4.3.4, §5.1 |
| ROBO-12 | Uses statically provisioned multicast MAC addresses for fast-boot core streams and MAAP for dynamically bound tools | M | §6.1 |
| ROBO-21 | When it is a controller, implements the Domain 1 Working Clock as the AVB Core Profile specifies (§2.2, §2.4), with support for `initialLogPdelayReqInterval = -5` and `initialLogSyncInterval` of `-7` and `-6` | M | §2.1, §2.2 |
| ROBO-22 | Sends `SafetyHeartbeat` as an `ACF_GPC` message with `gpc_msg_id = 8C:1F:64:36:C0:08`, in TSCF with `tv = 1` and `avtp_timestamp = (tx_time_ns + max_transit_time_ns) mod 2^32` when the stream is described through ATDECC | M | §4.1, §4.2 |
| ROBO-23 | Encodes multi-octet integer fields big-endian and `float32` fields as IEEE 754 binary32, big-endian, sets the reserved bits of `system_flags` and `command_flags` to 0, and ignores the reserved bits of `fault_flags` and `status_flags` | M | §4.3 |
| ROBO-30 | Does not use the measured fields of a `JointState` slot that has `JOINT_UNREACHABLE` set | M | §4.3.3 |
| | **Actuator and Zonal Endpoint** | | |
| ROBO-13 | Synchronizes to the Domain 1 Working Clock as the AVB Core Profile specifies (§2.2, §2.4), with support for `initialLogPdelayReqInterval = -5` and `initialLogSyncInterval` of `-7` and `-6`, a steady-state Pdelay interval of at most 1 s, outlier filtering, and `max_clock_holdover_ns` enforcement | M | §2.1 to §2.3 |
| ROBO-14 | Decodes `JointCommandArray` at its configured `slot_index`, checking the CRC-32C (covering `data_id`, `gpc_msg_id`, and `t_exec`), the `t_exec` window, a monotonic `cycle_counter` with the §5.2 restart rules, and finite floats | M | §4.3.2, §5.1, §5.2 |
| ROBO-15 | Validates `SafetyHeartbeat` frames (CRC-32C, `supervisor_epoch`, counter, group bit, and `heartbeat_timeout_ns`) | M | §4.3.4, §5.2 |
| ROBO-16 | Implements the 6-state safety FSM (`Init`, `Armed`, `Active`, `CommandCoast`, `Damping`, `SafeTorqueOff`) with `damping_kd` and `damping_max_torque` persisted per joint, and 0.0 (a zero-torque coast) where not configured | M | §5.3, §5.4 |
| ROBO-17 | Emits `JointStateArray` with 64-bit `reference_obs_ns`, `obs_offset_ns`, `temp_c_ddeg`, `bus_voltage_cv`, `fault_flags`, `status_flags`, and a valid presentation-time `avtp_timestamp` when using TSCF | M | §4.1, §4.3.3 |
| ROBO-18 | Exposes an IEEE 1722.1 Entity on priority 0 for ADP discovery, AEM controls, `MEMORY_OBJECT` metadata/firmware, and AECP notifications | M | §6.2 |
| ROBO-24 | Sends `JointStateArray` as an `ACF_GPC` message with `gpc_msg_id = 8C:1F:64:36:C0:08` and a CRC-32C trailer computed as §5.1 specifies, in TSCF whenever the stream is described and connected through ATDECC | M | §4.1, §4.2, §5.1 |
| ROBO-25 | Encodes multi-octet integer fields big-endian and `float32` fields as IEEE 754 binary32, big-endian, and sets the reserved bits of `system_flags`, `fault_flags`, and `status_flags` to 0 | M | §4.3 |
| ROBO-26 | Latches each accepted command into its local control loop at the command's `t_exec` | M | §4.1, §5.4 |
| ROBO-27 | Supports configuring the safety parameters of §5.3 per joint or per group, and uses the §5.3 default for each parameter that is not specified | M | §5.3 |
| ROBO-28 | If it is dynamically attached or hot-swappable, acquires its stream multicast addresses with MAAP, and does not reuse a persisted MAAP address without first re-acquiring or defending it on link-up | M | §6.1 |
| ROBO-29 | If it reports a joint that a separate device drives, sets `JOINT_UNREACHABLE` and reports SafeTorqueOff for that joint when it loses contact with the device, until it reaches the device again and the fault is cleared, and sets the flag in no other case | M | §4.3.3 |

---

