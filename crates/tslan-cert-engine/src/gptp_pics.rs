//! The PICS items of gPTP beyond those every device shares, the `gptp`
//! table of a PICS file.

use serde::{Deserialize, Serialize};

/// The gPTP items beyond those every device shares: whether it may be
/// domain 0's grandmaster, and, for a DUT that runs the Working Clock
/// (`working_clock`), its role and settings in domain 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GptpPics {
    /// Its priority1 in domain 0: 255 when it may never be grandmaster,
    /// 248 by default for an end station.
    pub priority1: u8,
    /// It is the Working Clock grandmaster: its port toward the tester is
    /// a TimeTransmitterPort in domain 1. Otherwise it follows the clock,
    /// its port a TimeReceiverPort.
    pub working_clock_grandmaster: bool,
    /// log2 of the seconds between the Working Clock Syncs it sends as
    /// grandmaster: -7 (7.8125 ms, the default) or -6 (15.625 ms).
    pub working_clock_log_sync_interval: i8,
    /// syncReceiptTimeout in domain 1, in Sync intervals: 3 by default.
    pub working_clock_sync_receipt_timeout: u8,
    /// The Working Clock's holdover time, counted from the last valid
    /// Sync, in nanoseconds: 50 ms by default (Robotics Profile's
    /// `max_clock_holdover_ns`).
    pub max_clock_holdover_ns: u64,
}

impl Default for GptpPics {
    fn default() -> Self {
        Self {
            priority1: 248,
            working_clock_grandmaster: false,
            working_clock_log_sync_interval: -7,
            working_clock_sync_receipt_timeout: 3,
            max_clock_holdover_ns: 50_000_000,
        }
    }
}

impl GptpPics {
    /// Whether it may be domain 0's grandmaster.
    pub fn grandmaster_capable(&self) -> bool {
        self.priority1 < 255
    }
}
