<!-- From robotics_tscf.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# Robotics TSCF Streams Profile

Version: 1.0-draft

## 8. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **Sensor talker** | | |
| TSCF-01 | Sends sensor and event streams as TSCF streams of `ACF_SENSOR` messages, with `sz = 0` and one message per cluster | M | §2.1, §2.2 |
| TSCF-02 | Encodes values in a tsLAN value format or in its maker's documented format, as big-endian binary32 values, with NaN for missing values | M | §3 |
| TSCF-03 | Sets `avtp_timestamp` to the presentation time and `message_timestamp` to the acquisition time | M | §4 |
| TSCF-04 | Uses Class C for event streams and for sensor streams that feed a control loop if its port declares Class C, and Class A otherwise or if the Class C reservation fails; uses Class B or A for other sensor streams; declares a TSpec that conforms to §5.3 | M | §5 |
| TSCF-05 | Takes the Class C priority and VID from the Domain declaration, using 6 and 2 until it receives one, and counts frames against the SRP domain's Class C interval | M | §5.1 |
| TSCF-06 | Packs the clusters of one sample instant into one AVTPDU, and sends one stream per rate | M | §6 |
| TSCF-07 | Describes each stream with the TSCF stream format, SENSOR_CLUSTERs and a sensor mapping | M | §7 |
| TSCF-23 | Sends a sensor stream every sample period, whether or not the values have changed, and an event stream only when it detects an event, with the values that triggered it | M | §2.2 |
| TSCF-24 | Keeps a cluster's `num_sensors` fixed while the stream is running | M | §3.3 |
| TSCF-25 | Sends sensor streams at 1 Hz to 4 kHz, and event streams at a highest event rate of at most 4 kHz | M | §4.4 |
| TSCF-26 | Keeps each AVTPDU to 676 octets or less | R | §6 |
| | **Motion controller** | | |
| TSCF-08 | Sends setpoint streams as TSCF streams of `ACF_SENSOR` messages, or control streams as TSCF streams of `ACF_GPC` messages with a registered `gpc_msg_id` | M | §2 |
| TSCF-09 | Sets each AVTPDU's presentation time to the time at which its values apply | M | §4.1 |
| TSCF-10 | Uses SR class C if its port declares Class C, and Class A otherwise or if the Class C reservation fails | M | §5 |
| TSCF-11 | Takes the Class C priority and VID from the Domain declaration, using 6 and 2 until it receives one, and counts frames against the SRP domain's Class C interval | M | §5.1 |
| TSCF-12 | Sends one setpoint or control stream per actuator group | M | §6 |
| TSCF-27 | Sends a setpoint stream every control cycle | M | §2.2 |
| TSCF-28 | Does not send NaN in a setpoint stream | M | §3.1 |
| TSCF-29 | Treats a NaN value in a sensor or event stream as missing | M | §3.1 |
| TSCF-30 | Keeps a cluster's `num_sensors` fixed while the stream is running | M | §3.3 |
| TSCF-31 | Uses the configured indices of a received cluster whose format allows a variable number of values, and treats absent indices as missing | M | §3.3 |
| TSCF-32 | Sends setpoint and control streams at 10 Hz to 4 kHz | M | §4.4 |
| TSCF-33 | Declares a TSpec that conforms to §5.3 | M | §5.3 |
| TSCF-34 | Keeps each AVTPDU to 676 octets or less | R | §6 |
| TSCF-35 | Describes each stream with the TSCF stream format, SENSOR_CLUSTERs and a sensor mapping | M | §7 |
| | **Actuator listener** | | |
| TSCF-13 | Applies setpoint and control values at their presentation time | M | §4.1 |
| TSCF-14 | Treats a NaN setpoint as invalid, in the same way as a lost setpoint, and, for control streams, follows the defining profile | M | §3.1 |
| TSCF-15 | Uses the configured indices of a cluster whose format allows a variable number of values, and treats absent indices as missing | M | §3.3 |
| TSCF-16 | Describes its inputs with SENSOR_CLUSTERs whose formats identify what it accepts | M | §7 |
| | **Bridge** | | |
| TSCF-17 | Supports SR class C, at priority 6 unless configured otherwise, and states this in its PICS; or acts as an SRP domain boundary for Class C | M | §5.1 |
| TSCF-18 | Uses the same Class C priority and interval as the rest of its SRP domain, 6 and 500 µs by default | M | §5.1 |
| TSCF-19 | Regenerates the Class C priority to 0 on ports that are SRP domain boundary ports for Class C | M | §5.1 |
| TSCF-20 | Gives priority 6 a queue that uses the credit-based shaper, and priority 7 a shaped or policed queue, both above the queues of Classes A and B; on a port with four queues, polices priority 7 into the Class C queue and includes its rate in the Class C idle slope | M | §5.1 |
| TSCF-21 | Keeps the bandwidth reserved for Classes A, B and C within 75% of the port's transmit rate if Class A or Class B streams share the port | M | §5.1 |
| | **ATDECC controller** | | |
| TSCF-22 | Connects these streams only between clusters of matching format | M | §7.4 |
