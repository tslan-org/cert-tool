//! Restarting the DUT as its PICS says: with ATDECC REBOOT, or by asking
//! the operator to power-cycle it, and waiting until its entity answers
//! again.

use core::fmt;

use atdecc::descriptor::EntityDescriptor;
use atdecc::{AemCommandType, DescriptorType};

use crate::atdecc::{Atdecc, AtdeccError};
use crate::pics::Restart;
use crate::{Harness, HarnessError, MILLISECOND, Nanos, OperatorTask, PortIndex, SECOND};

/// How long the DUT has to come back after REBOOT.
pub const REBOOT_LIMIT: Nanos = 60 * SECOND;

/// How long the DUT has to come back after the operator was asked to
/// restart it: their time to reach it, and its own start.
pub const OPERATOR_LIMIT: Nanos = 120 * SECOND;

/// How long the DUT may go on answering after REBOOT before the tester
/// takes it that it saw no restart.
const REBOOT_STARTS_WITHIN: Nanos = 10 * SECOND;

/// How often the tester asks the DUT's entity while it waits for it to go
/// or to come back.
const ASK_EVERY: Nanos = 100 * MILLISECOND;

/// A restart the tester asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restarting {
    /// When it was asked for: when REBOOT was answered or its answer given
    /// up on, or the operator asked.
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
    /// REBOOT was refused, or could not be sent.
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

const REBOOT_ANSWERED: &str = "REBOOT answered";

const REBOOT_UNANSWERED: &str = "REBOOT sent, with no answer, so the DUT may be restarting";

const ASKED_OPERATOR: &str = "asks the operator to restart the DUT";

/// Why a test that restarts the DUT does not apply, if it does not.
pub fn restartable(restart: Restart) -> Option<&'static str> {
    (restart == Restart::None).then_some(NOT_RESTARTABLE)
}

/// Sends REBOOT to the DUT's entity. `true` if it answered SUCCESS,
/// `false` if it gave no answer, as an entity may that reboots at once.
pub fn reboot(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<bool, AtdeccError> {
    let entity = [DescriptorType::ENTITY.0.to_be_bytes(), [0; 2]].concat();
    match atdecc.exchange_payload(harness, port, AemCommandType::REBOOT, &entity) {
        Ok(answer) => answer.success("REBOOT").map(|_| true),
        Err(AtdeccError::NoResponse(_)) => Ok(false),
        Err(error) => Err(error),
    }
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
            let answered = reboot(atdecc, harness, port).map_err(RestartError::Reboot)?;
            let asked = harness.now();
            Ok(Restarting {
                asked,
                back_by: asked + REBOOT_LIMIT,
                how: if answered {
                    REBOOT_ANSWERED
                } else {
                    REBOOT_UNANSWERED
                },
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

/// What a READ_DESCRIPTOR of the DUT's ENTITY came to.
enum Presence {
    Silent,
    /// It answered, with its available_index if it gave the descriptor.
    Answers(Option<u32>),
}

fn presence(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
) -> Result<Presence, HarnessError> {
    match atdecc.read_descriptor(harness, port, 0, DescriptorType::ENTITY, 0) {
        Ok(octets) => Ok(Presence::Answers(
            EntityDescriptor::decode(&octets)
                .ok()
                .map(|entity| entity.available_index),
        )),
        Err(AtdeccError::Refused { .. } | AtdeccError::Malformed(_)) => Ok(Presence::Answers(None)),
        Err(AtdeccError::Harness(error)) => Err(error),
        Err(_) => Ok(Presence::Silent),
    }
}

/// Waits until the DUT's entity gives its ENTITY descriptor again after a
/// restart, asking until `deadline`: when it first did.
pub fn wait_for_entity(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    deadline: Nanos,
) -> Result<Option<Nanos>, HarnessError> {
    loop {
        match atdecc.read_descriptor(harness, port, 0, DescriptorType::ENTITY, 0) {
            Ok(_) => return Ok(Some(harness.now())),
            Err(AtdeccError::Harness(error)) => return Err(error),
            Err(_) if harness.now() >= deadline => return Ok(None),
            Err(_) => {
                let next = harness.now() + ASK_EVERY;
                harness.wait_until(next.min(deadline))?;
            }
        }
    }
}

/// A restart the tester waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restarted {
    pub restarting: Restarting,
    /// When the tester found the entity gone: it stopped answering, or its
    /// available_index had started again. `None` if the tester saw neither,
    /// and cannot tell that it restarted.
    pub gone: Option<Nanos>,
    /// When the entity answered again: `None` if it did not in time.
    pub back: Option<Nanos>,
}

/// Restarts the DUT as [`restart_dut`] does, and returns once its entity
/// has gone and answers again, or the time for that is up.
/// What else arrives meanwhile is dropped.
pub fn restart_and_wait(
    atdecc: &mut Atdecc,
    harness: &mut dyn Harness,
    port: PortIndex,
    restart: Restart,
) -> Result<Restarted, RestartError> {
    let failed = |error| RestartError::Reboot(AtdeccError::Harness(error));
    atdecc.entity(harness, port).map_err(RestartError::Reboot)?;
    let mut last_index = match presence(atdecc, harness, port).map_err(failed)? {
        Presence::Answers(index) => index,
        Presence::Silent => None,
    };
    let restarting = restart_dut(atdecc, harness, port, restart)?;
    let gone_by = if restarting.how == ASKED_OPERATOR {
        restarting.back_by
    } else {
        restarting.asked + REBOOT_STARTS_WITHIN
    };
    let mut gone = (restarting.how == REBOOT_UNANSWERED).then_some(restarting.asked);
    while gone.is_none() && harness.now() < gone_by {
        let asked = harness.now();
        match presence(atdecc, harness, port).map_err(failed)? {
            Presence::Answers(index) if index.is_none() || index >= last_index => {
                last_index = index.or(last_index);
                harness
                    .wait_until((asked + ASK_EVERY).min(gone_by))
                    .map_err(failed)?;
            }
            _ => gone = Some(asked),
        }
    }
    let back = wait_for_entity(atdecc, harness, port, restarting.back_by).map_err(failed)?;
    Ok(Restarted {
        restarting,
        gone,
        back,
    })
}
