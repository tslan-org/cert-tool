//! The Robotics TSCF Streams Profile's formats, as pure functions:
//! `ACF_SENSOR` messages, the tsLAN value formats (§3.3), the TSCF stream
//! format of IEEE 1722-2016 Annex I.2.7 (§7.1), and the sensor cluster
//! format, SENSOR_CLUSTER and SENSOR_MAP descriptors of IEEE 1722.1-2021
//! (§7.2, §7.3).

use crate::robotics::{
    ACF_GPC, ACF_SENSOR, AcfMessage, ControlHeader, DecodeError, SUBTYPE_TSCF, Tag, acf_messages,
    avtpdu, read_u16, read_u32, read_u64,
};
use crate::{Frame, MacAddress, Nanos};

/// How many values a value format carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueCount {
    /// Exactly this many.
    Fixed(u16),
    /// From 1 to 128, fixed while the stream runs.
    Variable,
}

/// A tsLAN value format (§3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueFormat {
    /// Its EUI-48.
    pub id: [u8; 6],
    pub name: &'static str,
    pub values: ValueCount,
}

/// The first five octets of every tsLAN value format's EUI-48.
const FORMAT_BASE: [u8; 5] = [0x8c, 0x1f, 0x64, 0x36, 0xc0];

/// The orientation format, whose four values are a unit quaternion.
pub const ORIENTATION: [u8; 6] = [0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x12];

const fn format(last: u8, name: &'static str, values: ValueCount) -> ValueFormat {
    let [a, b, c, d, e] = FORMAT_BASE;
    ValueFormat {
        id: [a, b, c, d, e, last],
        name,
        values,
    }
}

/// The tsLAN value formats of §3.3.
pub const VALUE_FORMATS: [ValueFormat; 10] = [
    format(0x10, "linear acceleration", ValueCount::Fixed(3)),
    format(0x11, "angular velocity", ValueCount::Fixed(3)),
    format(0x12, "orientation", ValueCount::Fixed(4)),
    format(0x13, "magnetic field", ValueCount::Fixed(3)),
    format(0x14, "force and torque", ValueCount::Fixed(6)),
    format(0x15, "joint position", ValueCount::Variable),
    format(0x16, "joint velocity", ValueCount::Variable),
    format(0x17, "joint torque or force", ValueCount::Variable),
    format(0x18, "pressure", ValueCount::Variable),
    format(0x19, "temperature", ValueCount::Variable),
];

/// The tsLAN value format with this EUI-48, if it is one.
pub fn value_format(id: [u8; 6]) -> Option<&'static ValueFormat> {
    VALUE_FORMATS.iter().find(|format| format.id == id)
}

/// Whether an EUI-48 is one of the tsLAN formats §3.3 reserves for later,
/// `8C:1F:64:36:C0:1A` to `8C:1F:64:36:C0:1F`.
pub fn is_reserved_format(id: [u8; 6]) -> bool {
    id[..5] == FORMAT_BASE && (0x1a..=0x1f).contains(&id[5])
}

/// Whether an EUI-48 can be an assigned identifier: an individual,
/// universally administered address that is not all zeros, as an
/// identifier assigned from an MA-L, MA-M or MA-S is.
pub fn is_assigned_eui48(id: [u8; 6]) -> bool {
    id[0] & 0x03 == 0 && id != [0; 6]
}

/// An EUI-48 as the profile writes it, `8C:1F:64:36:C0:10`.
pub fn eui48_text(id: [u8; 6]) -> String {
    let [a, b, c, d, e, f] = id;
    format!("{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}")
}

/// An `ACF_SENSOR` message (IEEE 1722-2016, 9.4.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorMessage {
    /// `mtv`: `message_timestamp` is valid.
    pub mtv: bool,
    /// The number of values, 1 to 128 (0 on the wire means 128).
    pub num_sensors: u16,
    /// `sz` as sent: 0 for 4-octet values.
    pub sz: u8,
    pub sensor_group: u8,
    pub message_timestamp: u64,
    /// What follows the timestamp, padding included.
    pub data: Vec<u8>,
}

impl SensorMessage {
    /// A message of 4-octet values (`sz = 0`), big-endian binary32.
    pub fn new(sensor_group: u8, message_timestamp: u64, values: &[f32]) -> Self {
        let data = values
            .iter()
            .flat_map(|value| value.to_bits().to_be_bytes())
            .collect();
        Self {
            mtv: true,
            num_sensors: u16::try_from(values.len()).unwrap_or(128).clamp(1, 128),
            sz: 0,
            sensor_group,
            message_timestamp,
            data,
        }
    }

    /// Its octets, its ACF header included, padded to whole quadlets.
    pub fn encode(&self) -> Vec<u8> {
        let length = (12 + self.data.len()).div_ceil(4) * 4;
        let mut out = vec![0; length];
        let quadlets = u16::try_from(length / 4).unwrap_or(0x01ff) & 0x01ff;
        out[..2].copy_from_slice(&((u16::from(ACF_SENSOR) << 9) | quadlets).to_be_bytes());
        let count = if self.num_sensors >= 128 {
            0
        } else {
            self.num_sensors as u8
        };
        out[2] = (u8::from(self.mtv) << 7) | (count & 0x7f);
        out[3] = ((self.sz & 0x03) << 6) | (self.sensor_group & 0x3f);
        out[4..12].copy_from_slice(&self.message_timestamp.to_be_bytes());
        out[12..12 + self.data.len()].copy_from_slice(&self.data);
        out
    }

    /// The message an ACF message carries, if it is an `ACF_SENSOR`.
    pub fn decode(message: &AcfMessage<'_>) -> Result<Self, DecodeError> {
        if message.message_type != ACF_SENSOR {
            return Err(DecodeError::NoMessage);
        }
        let octets = message.octets;
        if octets.len() < 12 {
            return Err(DecodeError::Truncated);
        }
        let count = u16::from(octets[2] & 0x7f);
        Ok(Self {
            mtv: octets[2] & 0x80 != 0,
            num_sensors: if count == 0 { 128 } else { count },
            sz: octets[3] >> 6,
            sensor_group: octets[3] & 0x3f,
            message_timestamp: read_u64(octets, 4),
            data: octets[12..].to_vec(),
        })
    }

    /// Its values as big-endian binary32, if `sz` is 0 and the message
    /// holds them all.
    pub fn values(&self) -> Option<Vec<f32>> {
        let length = usize::from(self.num_sensors) * 4;
        if self.sz != 0 || self.data.len() < length {
            return None;
        }
        Some(
            self.data[..length]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|value| f32::from_bits(u32::from_be_bytes(*value)))
                .collect(),
        )
    }
}

/// Whether a binary32 NaN is a quiet one: the most significant bit of its
/// fraction set (IEEE 754-2019, 6.2.1).
pub fn is_quiet_nan(value: f32) -> bool {
    value.is_nan() && value.to_bits() & 0x0040_0000 != 0
}

/// A TSCF frame of sensor, event or setpoint messages, as the tester
/// received it.
#[derive(Debug, Clone, PartialEq)]
pub struct SensorFrame {
    pub time: Nanos,
    pub source: MacAddress,
    pub destination: MacAddress,
    pub tag: Option<Tag>,
    pub header: ControlHeader,
    /// Its `ACF_SENSOR` messages, in order.
    pub sensors: Vec<SensorMessage>,
    /// The types of its other ACF messages.
    pub other_types: Vec<u8>,
    /// The `gpc_msg_id` of each `ACF_GPC` message.
    pub gpc_ids: Vec<[u8; 6]>,
    /// The length of its AVTPDU, in octets.
    pub length: usize,
}

impl SensorFrame {
    /// The frame an Ethernet frame carries, if it is a TSCF or NTSCF
    /// AVTPDU whose messages decode.
    pub fn decode(frame: &Frame, time: Nanos) -> Result<Self, DecodeError> {
        let (tag, avtpdu) = avtpdu(frame).ok_or(DecodeError::NotAvtp)?;
        let (header, acf) = ControlHeader::decode(avtpdu)?;
        let mut sensors = Vec::new();
        let mut other_types = Vec::new();
        let mut gpc_ids = Vec::new();
        for message in acf_messages(acf)? {
            match message.message_type {
                ACF_SENSOR => sensors.push(SensorMessage::decode(&message)?),
                ACF_GPC => {
                    let (id, _) = crate::robotics::decode_gpc(&message)?;
                    gpc_ids.push(id);
                    other_types.push(ACF_GPC);
                }
                other => other_types.push(other),
            }
        }
        Ok(Self {
            time,
            source: frame.source,
            destination: frame.destination,
            tag,
            header,
            sensors,
            other_types,
            gpc_ids,
            length: avtpdu.len(),
        })
    }

    /// Whether every ACF message it carries is of one type.
    pub fn single_type(&self) -> bool {
        let mut types = self.other_types.clone();
        if !self.sensors.is_empty() {
            types.push(ACF_SENSOR);
        }
        types.dedup();
        types.windows(2).all(|pair| pair[0] == pair[1])
    }
}

/// A TSCF AVTPDU of `ACF_SENSOR` messages.
pub fn sensor_avtpdu(header: &ControlHeader, messages: &[SensorMessage]) -> Vec<u8> {
    let acf: Vec<u8> = messages.iter().flat_map(SensorMessage::encode).collect();
    header.encode(&acf)
}

/// A TSCF stream format (IEEE 1722-2016, Annex I.2.7), as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TscfFormat {
    /// The `v` bit: a vendor-defined format.
    pub vendor: bool,
    /// The `m` bit: more than four message types.
    pub more_than_four: bool,
    /// Whether every reserved bit is 0.
    pub reserved_clear: bool,
    /// `type_0` to `type_3`, each when its valid bit is set.
    pub types: [Option<u8>; 4],
}

impl TscfFormat {
    /// The TSCF stream format a stream format carries, if its subtype is
    /// TSCF.
    pub fn decode(format: u64) -> Option<Self> {
        let octets = format.to_be_bytes();
        if octets[0] & 0x7f != SUBTYPE_TSCF {
            return None;
        }
        let slot = |octet: u8| (octet & 0x80 != 0).then_some(octet & 0x7f);
        Some(Self {
            vendor: octets[0] & 0x80 != 0,
            more_than_four: octets[1] & 0x80 != 0,
            reserved_clear: octets[1] & 0x7f == 0 && octets[2] == 0 && octets[3] == 0,
            types: [
                slot(octets[7]),
                slot(octets[6]),
                slot(octets[5]),
                slot(octets[4]),
            ],
        })
    }

    /// The format of a stream of one message type, as §7.1 lists it:
    /// `m = 0`, `t0v = 1`, the other types not valid.
    pub fn single(message_type: u8) -> u64 {
        u64::from_be_bytes([SUBTYPE_TSCF, 0, 0, 0, 0, 0, 0, 0x80 | (message_type & 0x7f)])
    }

    /// The one message type it lists, if it is a format §7.1 allows:
    /// not vendor-defined, `m = 0`, `t0v = 1` with `ACF_SENSOR` or
    /// `ACF_GPC`, and the other types not valid.
    pub fn profile_type(&self) -> Option<u8> {
        let [first, second, third, fourth] = self.types;
        let allowed = !self.vendor
            && !self.more_than_four
            && self.reserved_clear
            && second.is_none()
            && third.is_none()
            && fourth.is_none();
        first.filter(|kind| allowed && (*kind == ACF_SENSOR || *kind == ACF_GPC))
    }
}

/// A sensor cluster format (IEEE 1722.1-2021, 7.3.12), as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterFormat {
    /// The `v` bit: a vendor-defined format.
    pub vendor: bool,
    /// The type and reserved bits, which §7.2 sets to 0.
    pub type_and_reserved: u16,
    pub eui48: [u8; 6],
}

impl ClusterFormat {
    /// The vendor-defined format §7.2 uses: `v = 1`, `type = 0`, reserved
    /// bits 0, and the EUI-48.
    pub fn vendor(eui48: [u8; 6]) -> u64 {
        let mut octets = [0; 8];
        octets[0] = 0x80;
        octets[2..].copy_from_slice(&eui48);
        u64::from_be_bytes(octets)
    }

    pub fn decode(format: u64) -> Self {
        let octets = format.to_be_bytes();
        let mut eui48 = [0; 6];
        eui48.copy_from_slice(&octets[2..]);
        Self {
            vendor: octets[0] & 0x80 != 0,
            type_and_reserved: u16::from_be_bytes([octets[0] & 0x7f, octets[1]]),
            eui48,
        }
    }

    /// Whether it is a format §7.2 allows: vendor-defined, type and
    /// reserved bits 0.
    pub fn is_profile_format(&self) -> bool {
        self.vendor && self.type_and_reserved == 0
    }
}

/// The length of a SENSOR_CLUSTER descriptor before its arrays.
pub const SENSOR_CLUSTER_LEN: usize = 104;

/// A SENSOR_CLUSTER descriptor (IEEE 1722.1-2021, 7.2.18), the fields a
/// test uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorCluster {
    pub index: u16,
    pub object_name: String,
    pub current_format: u64,
    /// `current_sampling_rate`, its pull and base frequency.
    pub current_sampling_rate: u32,
    pub formats: Vec<u64>,
}

impl SensorCluster {
    /// The rate in hertz, from the base frequency, pull left out.
    pub fn rate_hertz(&self) -> u32 {
        self.current_sampling_rate & 0x1fff_ffff
    }

    /// Its octets, from descriptor_type on.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0; SENSOR_CLUSTER_LEN];
        out[..2].copy_from_slice(&0x0016u16.to_be_bytes());
        out[2..4].copy_from_slice(&self.index.to_be_bytes());
        let name = self.object_name.as_bytes();
        let length = name.len().min(64);
        out[4..4 + length].copy_from_slice(&name[..length]);
        out[68..70].copy_from_slice(&0xffffu16.to_be_bytes());
        out[70..72].copy_from_slice(&0xffffu16.to_be_bytes());
        out[84..92].copy_from_slice(&self.current_format.to_be_bytes());
        out[92..94].copy_from_slice(&(SENSOR_CLUSTER_LEN as u16).to_be_bytes());
        let formats = u16::try_from(self.formats.len()).unwrap_or(0);
        out[94..96].copy_from_slice(&formats.to_be_bytes());
        out[96..100].copy_from_slice(&self.current_sampling_rate.to_be_bytes());
        let rates_offset = SENSOR_CLUSTER_LEN + self.formats.len() * 8;
        out[100..102].copy_from_slice(&u16::try_from(rates_offset).unwrap_or(0).to_be_bytes());
        out[102..104].copy_from_slice(&1u16.to_be_bytes());
        for format in &self.formats {
            out.extend_from_slice(&format.to_be_bytes());
        }
        out.extend_from_slice(&self.current_sampling_rate.to_be_bytes());
        out
    }

    /// The descriptor in a READ_DESCRIPTOR response's descriptor octets.
    pub fn decode(octets: &[u8]) -> Result<Self, DecodeError> {
        if octets.len() < SENSOR_CLUSTER_LEN {
            return Err(DecodeError::Truncated);
        }
        let name_end = octets[4..68]
            .iter()
            .position(|octet| *octet == 0)
            .unwrap_or(64);
        let offset = usize::from(read_u16(octets, 92));
        let count = usize::from(read_u16(octets, 94));
        let formats = octets
            .get(offset..offset + count * 8)
            .ok_or(DecodeError::Truncated)?
            .as_chunks::<8>()
            .0
            .iter()
            .map(|format| u64::from_be_bytes(*format))
            .collect();
        Ok(Self {
            index: read_u16(octets, 2),
            object_name: String::from_utf8_lossy(&octets[4..4 + name_end]).into_owned(),
            current_format: read_u64(octets, 84),
            current_sampling_rate: read_u32(octets, 96),
            formats,
        })
    }
}

/// One sensor mapping: a cluster of a stream port to a signal of a
/// stream (IEEE 1722.1-2021, Table 7-37).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorMapping {
    /// The STREAM_INPUT or STREAM_OUTPUT.
    pub stream_index: u16,
    /// `mapping_stream_signal`: the `sensor_group` of the cluster's
    /// messages (§7.3).
    pub stream_signal: u16,
    /// The cluster, counted from the stream port's `base_cluster`.
    pub cluster_offset: u16,
}

/// A SENSOR_MAP descriptor's mappings (IEEE 1722.1-2021, 7.2.21).
pub fn encode_sensor_map(index: u16, mappings: &[SensorMapping]) -> Vec<u8> {
    let mut out = vec![0; 8];
    out[..2].copy_from_slice(&0x0019u16.to_be_bytes());
    out[2..4].copy_from_slice(&index.to_be_bytes());
    out[4..6].copy_from_slice(&8u16.to_be_bytes());
    out[6..8].copy_from_slice(&u16::try_from(mappings.len()).unwrap_or(0).to_be_bytes());
    for mapping in mappings {
        out.extend_from_slice(&mapping.stream_index.to_be_bytes());
        out.extend_from_slice(&mapping.stream_signal.to_be_bytes());
        out.extend_from_slice(&mapping.cluster_offset.to_be_bytes());
    }
    out
}

/// The mappings of a SENSOR_MAP descriptor.
pub fn decode_sensor_map(octets: &[u8]) -> Result<Vec<SensorMapping>, DecodeError> {
    if octets.len() < 8 {
        return Err(DecodeError::Truncated);
    }
    let offset = usize::from(read_u16(octets, 4));
    let count = usize::from(read_u16(octets, 6));
    Ok(octets
        .get(offset..offset + count * 6)
        .ok_or(DecodeError::Truncated)?
        .as_chunks::<6>()
        .0
        .iter()
        .map(|mapping| SensorMapping {
            stream_index: read_u16(mapping, 0),
            stream_signal: read_u16(mapping, 2),
            cluster_offset: read_u16(mapping, 4),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::robotics::{AVTP_ETHERTYPE, ControlHeader};

    #[test]
    fn a_sensor_frame_reads_back() {
        let accel = SensorMessage::new(0, 5_000_000_123, &[0.0, 0.1, 9.81]);
        let gyro = SensorMessage::new(1, 5_000_000_123, &[f32::NAN, 0.0, -0.5]);
        let header = ControlHeader::tscf(0x0200_5e10_0002_0001, 3, Some(77));
        let frame = Frame {
            destination: MacAddress([0x03, 0, 0x5e, 0x53, 0, 1]),
            source: MacAddress([0x02, 0, 0x5e, 0x10, 0, 1]),
            ethertype: AVTP_ETHERTYPE,
            payload: sensor_avtpdu(&header, &[accel.clone(), gyro.clone()]),
        };
        let read = SensorFrame::decode(&frame, 10).expect("a sensor frame");
        assert_eq!(read.header, header);
        assert_eq!(read.sensors, vec![accel, gyro]);
        assert!(read.single_type());
        let values = read.sensors[1].values().expect("values");
        assert!(is_quiet_nan(values[0]));
        assert_eq!(values[2], -0.5);
        // 24 TSCF, then two messages of 12 octets and 3 values each.
        assert_eq!(frame.payload.len(), 24 + 2 * (12 + 12));
    }

    #[test]
    fn a_count_of_128_is_sent_as_0() {
        let message = SensorMessage::new(5, 1, &[1.0; 128]);
        let octets = message.encode();
        assert_eq!(octets[2] & 0x7f, 0);
        let read = SensorMessage::decode(&AcfMessage {
            message_type: ACF_SENSOR,
            octets: &octets,
        })
        .expect("a message");
        assert_eq!(read.num_sensors, 128);
        assert_eq!(read.values().map(|values| values.len()), Some(128));
    }

    #[test]
    fn signalling_nans_are_not_quiet() {
        assert!(is_quiet_nan(f32::NAN));
        assert!(!is_quiet_nan(f32::from_bits(0x7f80_0001)));
        assert!(!is_quiet_nan(1.0));
    }

    #[test]
    fn stream_formats_read_back() {
        let sensor = TscfFormat::single(ACF_SENSOR);
        let read = TscfFormat::decode(sensor).expect("TSCF");
        assert_eq!(read.profile_type(), Some(ACF_SENSOR));
        let two_types = sensor | ((0x80 | u64::from(ACF_GPC)) << 8);
        let read = TscfFormat::decode(two_types).expect("TSCF");
        assert_eq!(read.profile_type(), None);
        assert_eq!(TscfFormat::decode(0x0205_0220_0200_6000), None);
    }

    #[test]
    fn cluster_formats_read_back() {
        let format = ClusterFormat::vendor(ORIENTATION);
        let read = ClusterFormat::decode(format);
        assert!(read.is_profile_format());
        assert_eq!(read.eui48, ORIENTATION);
        assert!(!ClusterFormat::decode(format | (1 << 50)).is_profile_format());
        assert_eq!(
            value_format(ORIENTATION).map(|f| f.values),
            Some(ValueCount::Fixed(4))
        );
        assert!(is_reserved_format([0x8c, 0x1f, 0x64, 0x36, 0xc0, 0x1b]));
        assert!(is_assigned_eui48(ORIENTATION));
        assert!(!is_assigned_eui48([0x0e, 0, 0, 0, 0, 1]));
    }

    #[test]
    fn descriptors_read_back() {
        let cluster = SensorCluster {
            index: 2,
            object_name: "wrist force/torque".to_owned(),
            current_format: ClusterFormat::vendor(VALUE_FORMATS[4].id),
            current_sampling_rate: 1000,
            formats: vec![ClusterFormat::vendor(VALUE_FORMATS[4].id)],
        };
        assert_eq!(SensorCluster::decode(&cluster.encode()), Ok(cluster));
        let mappings = [
            SensorMapping {
                stream_index: 0,
                stream_signal: 0,
                cluster_offset: 0,
            },
            SensorMapping {
                stream_index: 0,
                stream_signal: 1,
                cluster_offset: 1,
            },
        ];
        assert_eq!(
            decode_sensor_map(&encode_sensor_map(0, &mappings)),
            Ok(mappings.to_vec())
        );
    }
}
