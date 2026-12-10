<!-- From robotics.md in tslan-org/profiles: its title, version and Conformance section. -->

# Robotics Profile

Version: 1.0-draft

## 7. Conformance

| ID | Requirement | Reference |
|----|-------------|-----------|
| | **Bridge** | |
| ROBO-01 | Relays IEEE 802.1AS Domain 1 (Working Clock) as the AVB Core Profile specifies (§2.2, §2.4), with fixed port roles, support for `initialLogPdelayReqInterval = -5` and `initialLogSyncInterval` of `-7` and `-6`, and a steady-state Pdelay interval of at most 1 s | §2.1, §2.2 |
| ROBO-02 | When it is the Working Clock grandmaster, keeps to the grandmaster rules of the AVB Core Profile (§2.4) while any actuator is armed or active | §2.1 |
| ROBO-03 | Runs IEEE 802.1AS Domain 0 with BTCA active whenever AVB media endpoints are present | §2.1 |
| ROBO-04 | Transmits and receives gPTP frames untagged, at the highest internal priority (express in Tier 2) | §3.1 |
| ROBO-05 | Supports 8 priorities, preserves priorities 3 and 2 for SR Classes A and B, supports SR Class C at priority 6, places no unshaped strict-priority queue above priorities 2 and 3, maps priorities to queues as §3.1 specifies for ports with eight and with four queues, and carries robotics control traffic in SR Class C, on VID 2 or on the Robotics Control VLAN (VID 3) | §3.1 |
| ROBO-06 | Configures static CBS idle slopes for priority 7 and for the SR Class C reservations of core body streams, keeps the total shaped plus gated bandwidth within 75% of the port rate, and enforces either the Tier 1 store-and-forward cycle bounds or Tier 2 TAS plus Frame Preemption | §1.2, §3.2 |
| ROBO-07 | Enforces PSFP (802.1Qci) or equivalent ingress policing on every port, including the controller and safety supervisor ports, and isolates perception streams from limb ports | §3.3 |
| | **Controller and Safety Supervisor** | |
| ROBO-08 | When it is the Working Clock grandmaster, keeps to the grandmaster rules of the AVB Core Profile (§2.4) while any actuator is armed or active | §2.1 |
| ROBO-09 | Paces `JointCommandArray` TSCF frames by the Domain 1 Working Clock, with `t_exec` in `avtp_timestamp` and `gpc_msg_id = 8C:1F:64:36:C0:08` | §2.1, §4.1, §4.2 |
| ROBO-10 | Computes and verifies CRC-32C over `data_id \|\| gpc_msg_id \|\| avtp_timestamp \|\| payload` on all robotics frames | §5.1 |
| ROBO-11 | Emits `SafetyHeartbeat` frames at 100 Hz or faster on priority 7, with `group_id = 0xFFFF` (for robot-wide streams), a persisted monotonic `supervisor_epoch`, `active_group_mask`, and `estop_reason` codes | §4.3.4, §5.1 |
| ROBO-12 | Uses statically provisioned multicast MAC addresses for fast-boot core streams and MAAP for dynamically bound tools | §6.1 |
| | **Actuator and Zonal Endpoint** | |
| ROBO-13 | Synchronizes to the Domain 1 Working Clock as the AVB Core Profile specifies (§2.2, §2.4), with support for `initialLogPdelayReqInterval = -5` and `initialLogSyncInterval` of `-7` and `-6`, a steady-state Pdelay interval of at most 1 s, outlier filtering, and `max_clock_holdover_ns` enforcement | §2.1 to §2.3 |
| ROBO-14 | Decodes `JointCommandArray` at its configured `slot_index`, checking the CRC-32C (covering `data_id`, `gpc_msg_id`, and `t_exec`), the `t_exec` window, a monotonic `cycle_counter` with the §5.2 restart rules, and finite floats | §4.3.2, §5.1, §5.2 |
| ROBO-15 | Validates `SafetyHeartbeat` frames (CRC-32C, `supervisor_epoch`, counter, group bit, and `heartbeat_timeout_ns`) | §4.3.4, §5.2 |
| ROBO-16 | Implements the 6-state safety FSM (`Init`, `Armed`, `Active`, `CommandCoast`, `Damping`, `SafeTorqueOff`) with `damping_kd` and `damping_max_torque` persisted per joint, and 0.0 (a zero-torque coast) where not configured | §5.3, §5.4 |
| ROBO-17 | Emits `JointStateArray` with 64-bit `reference_obs_ns`, `obs_offset_ns`, `temp_c_ddeg`, `bus_voltage_cv`, `fault_flags`, `status_flags`, and a valid presentation-time `avtp_timestamp` when using TSCF | §4.1, §4.3.3 |
| ROBO-18 | Exposes an IEEE 1722.1 Entity on priority 0 for ADP discovery, AEM controls, `MEMORY_OBJECT` metadata/firmware, and AECP notifications | §6.2 |

---

