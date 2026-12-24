//! The tester's answers to CONTROLLER_AVAILABLE, with which an entity asks
//! whether a controller registered with it is still there (IEEE
//! 1722.1-2021, 7.4.4).
//!
//! [`run`](crate::run) puts [`AnsweringHarness`] between a test and its
//! harness, so that no test loses its registration for want of an answer,
//! or has to know of the question.

use atdecc::{AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus, EntityId, aem};
use tslan_cert_engine::atdecc::{ETHERTYPE, is_silent};
use tslan_cert_engine::playback::AudioRecording;
use tslan_cert_engine::{
    Evidence, Frame, Harness, HarnessError, MacAddress, Nanos, OperatorTask, PortIndex, Received,
};

/// A CONTROLLER_AVAILABLE that came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub time: Nanos,
    /// The entity that asked.
    pub entity: EntityId,
    /// The controller it asked for.
    pub controller: EntityId,
    /// Whether the answer went out.
    pub answered: Result<(), HarnessError>,
}

/// A harness that answers each CONTROLLER_AVAILABLE sent to a tester port
/// as it is received, logs it, and does not hand it to the test. Those to
/// the silent controllers ([`is_silent`]) go to the test unanswered, as
/// does everything else.
pub struct AnsweringHarness<'a> {
    inner: &'a mut dyn Harness,
    /// The commands it answered, in order.
    pub asked: Vec<Asked>,
}

impl<'a> AnsweringHarness<'a> {
    pub fn new(inner: &'a mut dyn Harness) -> Self {
        Self {
            inner,
            asked: Vec::new(),
        }
    }

    /// Answers a frame that is a CONTROLLER_AVAILABLE for a controller that
    /// is not silent, and gives back whether it was one.
    fn answer(&mut self, port: PortIndex, received: &Received) -> bool {
        let frame = &received.frame;
        let own = self.inner.mac(port);
        if frame.ethertype != ETHERTYPE || frame.destination != own {
            return false;
        }
        let Ok(command) = AemPdu::decode(&frame.payload) else {
            return false;
        };
        let controller = command.header.target_entity_id;
        if command.header.message_type != AecpMessageType::AEM_COMMAND
            || command.command_type != AemCommandType::CONTROLLER_AVAILABLE
            || is_silent(controller)
        {
            return false;
        }
        let mut payload = vec![0; AecpHeader::LEN + 2 + command.payload.len()];
        let Ok(length) = aem::encode_response(&command, AemStatus::SUCCESS, &mut payload) else {
            return false;
        };
        payload.truncate(length);
        let sent = self.inner.send(
            port,
            &Frame {
                destination: frame.source,
                source: own,
                ethertype: ETHERTYPE,
                payload,
            },
        );
        self.asked.push(Asked {
            time: received.time,
            entity: command.header.controller_entity_id,
            controller,
            answered: sent.map(|_| ()),
        });
        true
    }

    /// The log, for the evidence.
    pub fn evidence(&self) -> Vec<Evidence> {
        self.asked
            .iter()
            .map(|asked| Evidence {
                time: asked.time,
                note: format!(
                    "entity {:016x} asked CONTROLLER_AVAILABLE of controller {:016x}: {}",
                    asked.entity.0,
                    asked.controller.0,
                    match &asked.answered {
                        Ok(()) => "answered SUCCESS".to_owned(),
                        Err(error) => format!("not answered, as {error}"),
                    }
                ),
            })
            .collect()
    }
}

impl Harness for AnsweringHarness<'_> {
    fn now(&self) -> Nanos {
        self.inner.now()
    }

    fn port_count(&self) -> usize {
        self.inner.port_count()
    }

    fn mac(&self, port: PortIndex) -> MacAddress {
        self.inner.mac(port)
    }

    fn send(&mut self, port: PortIndex, frame: &Frame) -> Result<Nanos, HarnessError> {
        self.inner.send(port, frame)
    }

    fn receive(&mut self, deadline: Nanos) -> Result<Option<(PortIndex, Received)>, HarnessError> {
        while let Some((port, received)) = self.inner.receive(deadline)? {
            if !self.answer(port, &received) {
                return Ok(Some((port, received)));
            }
        }
        Ok(None)
    }

    fn give_back(&mut self, frames: Vec<(PortIndex, Received)>) {
        self.inner.give_back(frames);
    }

    fn set_link(&mut self, port: PortIndex, up: bool) -> Result<(), HarnessError> {
        self.inner.set_link(port, up)
    }

    /// Waits through its own [`receive`](Self::receive), as the inner
    /// harness's wait would drop a CONTROLLER_AVAILABLE unanswered.
    fn wait_until(&mut self, deadline: Nanos) -> Result<(), HarnessError> {
        while self.receive(deadline)?.is_some() {}
        Ok(())
    }

    fn precise_time_stamps(&self) -> bool {
        self.inner.precise_time_stamps()
    }

    fn link_rate_mbps(&self, port: PortIndex) -> Option<u32> {
        self.inner.link_rate_mbps(port)
    }

    fn ask_operator(&mut self, task: OperatorTask) -> bool {
        self.inner.ask_operator(task)
    }

    fn operator_answer(&mut self) -> Option<bool> {
        self.inner.operator_answer()
    }

    fn audio_inputs(&self) -> u16 {
        self.inner.audio_inputs()
    }

    fn start_recording(&mut self) -> Result<(), HarnessError> {
        self.inner.start_recording()
    }

    fn stop_recording(&mut self) -> Result<AudioRecording, HarnessError> {
        self.inner.stop_recording()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use atdecc::aem::Addressing;
    use tslan_cert_engine::atdecc::Controllers;
    use tslan_cert_engine::pics::Pics;
    use tslan_cert_engine::sim::{Emission, SimConfig, SimDevice, SimHarness};
    use tslan_cert_engine::{MILLISECOND, Outcome};

    use super::*;
    use crate::TestCase;

    const DEVICE: MacAddress = MacAddress([0x02, 0, 0, 0, 0, 0x99]);
    const ENTITY: EntityId = EntityId(0x99);

    /// A device that sends the frames it is given, and keeps what comes
    /// back with its time.
    struct Asker {
        frames: Vec<Frame>,
        due: Option<Nanos>,
        heard: Rc<RefCell<Vec<(Nanos, Frame)>>>,
    }

    impl SimDevice for Asker {
        fn mac(&self, _port: PortIndex) -> MacAddress {
            DEVICE
        }

        fn poll_timeout(&self) -> Option<Nanos> {
            self.due
        }

        fn handle_timeout(&mut self, _now: Nanos, out: &mut Vec<Emission>) {
            self.due = None;
            out.extend(self.frames.drain(..).map(|frame| Emission {
                port: 0,
                frame,
                delay: 0,
                token: None,
            }));
        }

        fn handle_frame(
            &mut self,
            now: Nanos,
            _port: PortIndex,
            frame: &Frame,
            _out: &mut Vec<Emission>,
        ) {
            self.heard.borrow_mut().push((now, frame.clone()));
        }

        fn handle_transmitted(&mut self, _now: Nanos, _token: u64, _out: &mut Vec<Emission>) {}

        fn set_link(&mut self, _now: Nanos, _port: PortIndex, _up: bool) {}
    }

    fn command(
        destination: MacAddress,
        controller: EntityId,
        command_type: AemCommandType,
    ) -> Frame {
        let addressing = Addressing {
            target: controller,
            controller: ENTITY,
            sequence_id: 9,
        };
        let pdu = AemPdu {
            header: AecpHeader {
                message_type: AecpMessageType::AEM_COMMAND,
                status: 0,
                target_entity_id: addressing.target,
                controller_entity_id: addressing.controller,
                sequence_id: addressing.sequence_id,
            },
            unsolicited: false,
            controller_request: false,
            command_type,
            payload: &[],
        };
        let mut payload = vec![0; 64];
        let length = pdu.encode(&mut payload).expect("a command");
        payload.truncate(length);
        Frame {
            destination,
            source: DEVICE,
            ethertype: ETHERTYPE,
            payload,
        }
    }

    type Heard = Rc<RefCell<Vec<(Nanos, Frame)>>>;

    /// A harness whose device sends a CONTROLLER_AVAILABLE to a controller,
    /// one to a silent one and one to another station, and a GET_NAME, all
    /// 10 ms from the start.
    fn asked() -> (SimHarness, Heard) {
        let config = SimConfig::default();
        let tester = config.tester_mac;
        let probe = SimHarness::new(
            Box::new(Asker {
                frames: Vec::new(),
                due: None,
                heard: Heard::default(),
            }),
            config,
        );
        let answering = Controllers::new(&probe, 1).ids()[0];
        let silent = Controllers::silent(&probe, 1).ids()[0];
        let available = AemCommandType::CONTROLLER_AVAILABLE;
        let heard = Heard::default();
        let device = Asker {
            frames: vec![
                command(tester, answering, available),
                command(tester, silent, available),
                command(MacAddress([0x02, 0, 0, 0, 0, 0x55]), answering, available),
                command(tester, answering, AemCommandType::GET_NAME),
            ],
            due: Some(config.start + 10 * MILLISECOND),
            heard: heard.clone(),
        };
        (SimHarness::new(Box::new(device), config), heard)
    }

    #[test]
    fn answers_at_once_and_hides_only_what_it_answers() {
        let (mut sim, heard) = asked();
        let mut harness = AnsweringHarness::new(&mut sim);
        let deadline = harness.now() + 100 * MILLISECOND;
        let mut seen = Vec::new();
        while let Some((_, received)) = harness.receive(deadline).expect("harness") {
            seen.push(received.frame);
        }
        assert!(
            !seen.iter().any(|frame| {
                frame.destination == harness.mac(0)
                    && AemPdu::decode(&frame.payload).is_ok_and(|pdu| {
                        pdu.command_type == AemCommandType::CONTROLLER_AVAILABLE
                            && !is_silent(pdu.header.target_entity_id)
                    })
            }),
            "the answered one is hidden"
        );
        assert!(seen.len() >= 2, "the silent one and GET_NAME stay");
        assert_eq!(harness.asked.len(), 1);
        assert_eq!(harness.asked[0].entity, ENTITY);
        assert_eq!(harness.asked[0].answered, Ok(()));

        let heard = heard.borrow();
        assert_eq!(heard.len(), 1);
        let (time, frame) = &heard[0];
        assert!(*time < harness.asked[0].time + MILLISECOND);
        let answer = AemPdu::decode(&frame.payload).expect("an answer");
        assert_eq!(answer.header.message_type, AecpMessageType::AEM_RESPONSE);
        assert_eq!(answer.status(), AemStatus::SUCCESS);
        assert_eq!(answer.header.sequence_id, 9);
        assert_eq!(answer.header.target_entity_id, harness.asked[0].controller);
    }

    #[test]
    fn answers_while_a_test_only_waits_and_notes_it() {
        fn wait(harness: &mut dyn Harness, _pics: &Pics) -> Result<Outcome, HarnessError> {
            let deadline = harness.now() + 100 * MILLISECOND;
            harness.wait_until(deadline)?;
            Ok(Outcome::pass("waited", Vec::new()))
        }
        let (mut sim, heard) = asked();
        let case = TestCase {
            run: wait,
            ..*crate::all()[0]
        };
        let outcome = crate::run(&case, &mut sim, &Pics::default()).outcome;
        assert_eq!(heard.borrow().len(), 1);
        assert_eq!(outcome.summary, "waited");
        assert_eq!(outcome.evidence.len(), 1);
        assert!(outcome.evidence[0].note.ends_with("answered SUCCESS"));
    }

    /// A harness whose every answer differs from the trait's defaults.
    #[derive(Default)]
    struct Marked {
        calls: Vec<&'static str>,
    }

    impl Harness for Marked {
        fn now(&self) -> Nanos {
            11
        }
        fn port_count(&self) -> usize {
            3
        }
        fn mac(&self, port: PortIndex) -> MacAddress {
            MacAddress([port as u8; 6])
        }
        fn send(&mut self, _port: PortIndex, _frame: &Frame) -> Result<Nanos, HarnessError> {
            Ok(12)
        }
        fn receive(
            &mut self,
            _deadline: Nanos,
        ) -> Result<Option<(PortIndex, Received)>, HarnessError> {
            Ok(None)
        }
        fn give_back(&mut self, _frames: Vec<(PortIndex, Received)>) {
            self.calls.push("give_back");
        }
        fn set_link(&mut self, _port: PortIndex, _up: bool) -> Result<(), HarnessError> {
            self.calls.push("set_link");
            Ok(())
        }
        fn precise_time_stamps(&self) -> bool {
            false
        }
        fn link_rate_mbps(&self, _port: PortIndex) -> Option<u32> {
            Some(100)
        }
        fn ask_operator(&mut self, _task: OperatorTask) -> bool {
            true
        }
        fn operator_answer(&mut self) -> Option<bool> {
            Some(false)
        }
        fn audio_inputs(&self) -> u16 {
            4
        }
        fn start_recording(&mut self) -> Result<(), HarnessError> {
            self.calls.push("start_recording");
            Ok(())
        }
        fn stop_recording(&mut self) -> Result<AudioRecording, HarnessError> {
            self.calls.push("stop_recording");
            Err(HarnessError::NoSuchPort(7))
        }
    }

    #[test]
    fn passes_every_method_through() {
        let mut marked = Marked::default();
        let mut harness = AnsweringHarness::new(&mut marked);
        let frame = command(DEVICE, ENTITY, AemCommandType::GET_NAME);
        assert_eq!((harness.now(), harness.port_count()), (11, 3));
        assert_eq!(harness.mac(2), MacAddress([2; 6]));
        assert_eq!(harness.send(0, &frame), Ok(12));
        assert!(matches!(harness.receive(0), Ok(None)));
        harness.give_back(Vec::new());
        assert_eq!(harness.set_link(0, false), Ok(()));
        assert!(!harness.precise_time_stamps());
        assert_eq!(harness.link_rate_mbps(0), Some(100));
        assert!(harness.ask_operator(OperatorTask::RestartDut));
        assert_eq!(harness.operator_answer(), Some(false));
        assert_eq!(harness.audio_inputs(), 4);
        assert_eq!(harness.start_recording(), Ok(()));
        assert!(harness.stop_recording().is_err());
        assert_eq!(
            marked.calls,
            ["give_back", "set_link", "start_recording", "stop_recording"]
        );
    }
}
