//! Restarting the DUT as its PICS says: with ATDECC REBOOT, or by asking
//! the operator to power-cycle it.

use core::fmt;

use crate::atdecc::{Atdecc, AtdeccError};
use crate::pics::Restart;
use crate::srp_atdecc;
use crate::{Harness, Nanos, OperatorTask, PortIndex, SECOND};

/// How long the DUT has to come back after it answered REBOOT.
pub const REBOOT_LIMIT: Nanos = 60 * SECOND;

/// How long the DUT has to come back after the operator was asked to
/// restart it: their time to reach it, and its own start.
pub const OPERATOR_LIMIT: Nanos = 120 * SECOND;

/// A restart the tester asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restarting {
    /// When it was asked for: when REBOOT was answered, or the operator asked.
    pub asked: Nanos,
    /// The latest the DUT may be back by.
    pub back_by: Nanos,
    /// How it was asked for, for the evidence.
    pub how: &'static str,
}

impl Restarting {
    /// How long the DUT has to come back, in words: "60 s after REBOOT".
    pub fn limit(&self) -> String {
        let seconds = (self.back_by - self.asked) / SECOND;
        if self.how == ASKED_OPERATOR {
            format!("{seconds} s after the operator was asked to restart it")
        } else {
            format!("{seconds} s after REBOOT")
        }
    }
}

/// Why the tester could not restart the DUT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartError {
    /// The PICS says it cannot be restarted during the run.
    NotOffered,
    /// The PICS says the operator restarts it, and no operator is there.
    NoOperator,
    /// REBOOT was not answered with SUCCESS.
    Reboot(AtdeccError),
}

impl fmt::Display for RestartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOffered => write!(formatter, "{NOT_RESTARTABLE}"),
            Self::NoOperator => write!(
                formatter,
                "the PICS says the operator restarts the DUT, and there is no operator to ask"
            ),
            Self::Reboot(error) => write!(formatter, "the DUT would not restart: {error}"),
        }
    }
}

impl std::error::Error for RestartError {}

const NOT_RESTARTABLE: &str = "the PICS gives no way to restart the DUT during the run \
     (restart = \"atdecc-reboot\" or \"operator\")";

const ASKED_OPERATOR: &str = "asks the operator to restart the DUT";

/// Why a test that restarts the DUT does not apply, if it does not.
pub fn restartable(restart: Restart) -> Option<&'static str> {
    (restart == Restart::None).then_some(NOT_RESTARTABLE)
}

/// Restarts the DUT as `restart` says, through port `port`: when it was
/// asked for, and by when it must be back.
pub fn restart_dut(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    restart: Restart,
) -> Result<Restarting, RestartError> {
    match restart {
        Restart::AtdeccReboot => {
            srp_atdecc::reboot(atdecc, harness, port).map_err(RestartError::Reboot)?;
            let asked = harness.now();
            Ok(Restarting {
                asked,
                back_by: asked + REBOOT_LIMIT,
                how: "REBOOT answered",
            })
        }
        Restart::Operator => {
            let asked = harness.now();
            if !harness.ask_operator(OperatorTask::RestartDut) {
                return Err(RestartError::NoOperator);
            }
            Ok(Restarting {
                asked,
                back_by: asked + OPERATOR_LIMIT,
                how: ASKED_OPERATOR,
            })
        }
        Restart::None => Err(RestartError::NotOffered),
    }
}
