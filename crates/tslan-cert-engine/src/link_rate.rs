//! The rate of the link to the DUT, which decides the formats Basic Video
//! asks of it: from the PICS's `video.link_rate_mbps`, or read from the
//! tester's port.

use core::fmt;

use crate::pics::Pics;
use crate::{Harness, PortIndex};

/// Why the link rate is not settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkRateError {
    /// The PICS and the tester's port give different rates, in Mb/s. On a
    /// cable both ends run at one.
    Differ { pics: u32, port: u32 },
    /// Neither the PICS nor the tester's port gives one.
    Unknown,
}

impl fmt::Display for LinkRateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Differ { pics, port } => write!(
                formatter,
                "the PICS gives a link rate of {pics} Mb/s, and tslan-cert's port runs at \
                 {port} Mb/s"
            ),
            Self::Unknown => write!(
                formatter,
                "the link rate is unknown: tslan-cert cannot read it from its port, and the \
                 PICS gives no video.link_rate_mbps"
            ),
        }
    }
}

impl std::error::Error for LinkRateError {}

/// The link rate in Mb/s, given the PICS's, 0 for none, and the tester's
/// port's.
pub fn resolve(pics: u32, port: Option<u32>) -> Result<u32, LinkRateError> {
    match (pics, port) {
        (0, None) => Err(LinkRateError::Unknown),
        (0, Some(port)) => Ok(port),
        (pics, Some(port)) if port != pics => Err(LinkRateError::Differ { pics, port }),
        (pics, _) => Ok(pics),
    }
}

/// The rate in Mb/s of the link to the DUT on tester port `port`.
pub fn link_rate_mbps(
    harness: &dyn Harness,
    pics: &Pics,
    port: PortIndex,
) -> Result<u32, LinkRateError> {
    resolve(pics.video.link_rate_mbps, harness.link_rate_mbps(port))
}
