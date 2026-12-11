//! A voice endpoint on a tester port, for testing an assistant (Voice
//! Assistant Profile, §4).
//!
//! [`EndpointPeer`] advertises itself in ADP with VENDOR_UNIQUE_SUPPORTED,
//! answers ENTITY_DISCOVER, the four commands of the voice protocol and
//! REGISTER_UNSOLICITED_NOTIFICATION, answers every other AEM command
//! NOT_IMPLEMENTED, and logs every AECP command addressed to it, with its
//! time and sender, for the tests to judge. A test can have it detect a
//! voice event, which it sends to its registered controllers.

use atdecc::{
    AdpMessageType, Adpdu, AecpHeader, AecpMessageType, AemCommandType, AemPdu, AemStatus,
    EntityCapabilities, EntityId, MacAddress as AtdeccMac, VendorUniquePdu,
};

use crate::atdecc::{ADP_DESTINATION, ETHERTYPE};
use crate::peer::Control;
use crate::voice::{
    Capabilities, ChannelEntry, Event, PROTOCOL_ID, State, Status, VoiceCommand, VoiceMessage,
    capability, channel_kind, state,
};
use crate::{Frame, Harness, HarnessError, MacAddress, Nanos, PortIndex, Received, SECOND};

/// How often the endpoint advertises itself.
pub const ADVERTISE_EVERY: Nanos = 5 * SECOND;

/// What an AECP command addressed to the endpoint was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    Voice(VoiceCommand),
    Aem(AemCommandType),
    /// Any other AECP command, by message type.
    Other(AecpMessageType),
}

/// An AECP command addressed to the endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceivedCommand {
    pub time: Nanos,
    pub source: MacAddress,
    pub header: AecpHeader,
    pub kind: CommandKind,
}

impl ReceivedCommand {
    /// The controller that sent it.
    pub fn controller(&self) -> EntityId {
        self.header.controller_entity_id
    }

    /// One line for the evidence.
    pub fn describe(&self) -> String {
        let what = match self.kind {
            CommandKind::Voice(command) => command.name().to_owned(),
            CommandKind::Aem(command_type) => format!("AEM command {:#06x}", command_type.0),
            CommandKind::Other(message_type) => {
                format!("AECP message type {}", message_type.0)
            }
        };
        format!(
            "{what} from controller {:016x} at {}, sequence {}",
            self.controller().0,
            self.source,
            self.header.sequence_id
        )
    }
}

/// A voice endpoint on a tester port.
pub struct EndpointPeer {
    pub port: PortIndex,
    /// Its entity ID, from the port's MAC address.
    pub entity: EntityId,
    pub capabilities: Capabilities,
    pub status: Status,
    /// Every AECP command addressed to it, in order.
    pub log: Vec<ReceivedCommand>,
    /// The controllers registered for its unsolicited notifications.
    pub registered: Vec<EntityId>,
    /// The latest event it sent, which VOICE_EVENT returns.
    pub latest_event: Event,
    /// Each registered controller and the MAC address it registered from.
    registered_from: Vec<(EntityId, MacAddress)>,
    /// The sequence ID of its next unsolicited response.
    unsolicited_sequence: u16,
    next_advertisement: Option<Nanos>,
    available_index: u32,
}

impl EndpointPeer {
    /// A voice endpoint on `port` whose voice unit is STREAM_OUTPUT 0,
    /// with the voice and one microphone, and no controls.
    pub fn new(harness: &dyn Harness, port: PortIndex) -> Self {
        let entity = EntityId::from_mac(AtdeccMac(harness.mac(port).0));
        let channels = vec![
            ChannelEntry {
                kind: channel_kind::VOICE,
                ..ChannelEntry::default()
            },
            ChannelEntry {
                kind: channel_kind::MICROPHONE,
                ..ChannelEntry::default()
            },
        ];
        Self {
            port,
            entity,
            capabilities: Capabilities {
                protocol_version: 1,
                channel_count: channels.len() as u8,
                flags: capability::AEC | capability::WAKE_WORD,
                capture_delay_ns: 1_000_000,
                playback_delay_ns: 2_000_000,
                channels,
                ..Capabilities::default()
            },
            status: Status {
                state_flags: state::CAPTURE_RUNNING | state::PLAYBACK_RUNNING,
                erle_db: 20,
                ..Status::default()
            },
            log: Vec::new(),
            registered: Vec::new(),
            latest_event: Event::default(),
            registered_from: Vec::new(),
            unsolicited_sequence: 0x3c00,
            next_advertisement: None,
            available_index: 0,
        }
    }

    /// Sends ENTITY_AVAILABLE, or ENTITY_DEPARTING.
    fn advertise(
        &mut self,
        harness: &mut dyn Harness,
        message_type: AdpMessageType,
    ) -> Result<(), HarnessError> {
        let available = message_type == AdpMessageType::ENTITY_AVAILABLE;
        let adpdu = Adpdu {
            message_type,
            valid_time: if available { 10 } else { 0 },
            entity_id: self.entity,
            entity_capabilities: EntityCapabilities::AEM_SUPPORTED
                | EntityCapabilities::VENDOR_UNIQUE_SUPPORTED
                | EntityCapabilities::GPTP_SUPPORTED,
            available_index: self.available_index,
            ..Adpdu::default()
        };
        self.available_index = self.available_index.wrapping_add(1);
        let Ok(bytes) = adpdu.to_bytes() else {
            return Ok(());
        };
        let source = harness.mac(self.port);
        harness.send(
            self.port,
            &Frame {
                destination: ADP_DESTINATION,
                source,
                ethertype: ETHERTYPE,
                payload: bytes.to_vec(),
            },
        )?;
        Ok(())
    }

    /// Says it is leaving, so that an assistant stops serving it.
    pub fn depart(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        self.next_advertisement = None;
        self.advertise(harness, AdpMessageType::ENTITY_DEPARTING)
    }

    fn reply(
        &mut self,
        harness: &mut dyn Harness,
        destination: MacAddress,
        payload: Vec<u8>,
    ) -> Result<(), HarnessError> {
        if payload.is_empty() {
            return Ok(());
        }
        let source = harness.mac(self.port);
        harness.send(
            self.port,
            &Frame {
                destination,
                source,
                ethertype: ETHERTYPE,
                payload,
            },
        )?;
        Ok(())
    }

    /// The response to a voice command, and its status.
    fn voice_answer(&mut self, message: &VoiceMessage<'_>) -> (AemStatus, Vec<u8>) {
        if message.stream_output_index != 0 {
            return (AemStatus::NO_SUCH_DESCRIPTOR, Vec::new());
        }
        match message.command {
            VoiceCommand::GET_VOICE_CAPABILITIES => {
                (AemStatus::SUCCESS, self.capabilities.encode())
            }
            VoiceCommand::GET_VOICE_STATUS => (AemStatus::SUCCESS, self.status.encode()),
            VoiceCommand::SET_VOICE_STATE => match State::decode(message.data) {
                Ok(asked) => {
                    self.status.state_flags = (self.status.state_flags & !state::SETTABLE)
                        | (asked.state_flags & state::SETTABLE);
                    self.status.indicator = asked.indicator;
                    let now = State {
                        state_flags: self.status.state_flags,
                        indicator: self.status.indicator,
                    };
                    (AemStatus::SUCCESS, now.encode())
                }
                Err(_) => (AemStatus::BAD_ARGUMENTS, Vec::new()),
            },
            VoiceCommand::VOICE_EVENT => (AemStatus::SUCCESS, self.latest_event.encode()),
            _ => (AemStatus::NOT_IMPLEMENTED, Vec::new()),
        }
    }

    /// Answers and logs an AECP command addressed to it.
    fn handle_command(
        &mut self,
        harness: &mut dyn Harness,
        received: &Received,
        header: AecpHeader,
    ) -> Result<Option<ReceivedCommand>, HarnessError> {
        let payload = &received.frame.payload;
        let (kind, reply) = match header.message_type {
            AecpMessageType::VENDOR_UNIQUE_COMMAND => {
                let Ok(pdu) = VendorUniquePdu::decode(payload) else {
                    return Ok(None);
                };
                if pdu.protocol_id != PROTOCOL_ID {
                    return Ok(None);
                }
                let Ok(message) = VoiceMessage::decode(pdu.protocol_id, pdu.payload) else {
                    return Ok(None);
                };
                let (status, data) = self.voice_answer(&message);
                let answer = VoiceMessage {
                    unsolicited: false,
                    data: &data,
                    ..message
                };
                let response = AecpHeader {
                    message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                    status: status.0,
                    ..header
                };
                (
                    CommandKind::Voice(message.command),
                    answer.encode(&response),
                )
            }
            AecpMessageType::AEM_COMMAND => {
                let Ok(command) = AemPdu::decode(payload) else {
                    return Ok(None);
                };
                let controller = header.controller_entity_id;
                let status = match command.command_type {
                    AemCommandType::REGISTER_UNSOLICITED_NOTIFICATION => {
                        if !self.registered.contains(&controller) {
                            self.registered.push(controller);
                        }
                        self.registered_from
                            .retain(|(registered, _)| *registered != controller);
                        self.registered_from
                            .push((controller, received.frame.source));
                        AemStatus::SUCCESS
                    }
                    AemCommandType::DEREGISTER_UNSOLICITED_NOTIFICATION => {
                        self.registered
                            .retain(|registered| *registered != controller);
                        self.registered_from
                            .retain(|(registered, _)| *registered != controller);
                        AemStatus::SUCCESS
                    }
                    _ => AemStatus::NOT_IMPLEMENTED,
                };
                let response = AemPdu {
                    header: AecpHeader {
                        message_type: AecpMessageType::AEM_RESPONSE,
                        status: status.0,
                        ..header
                    },
                    unsolicited: false,
                    controller_request: false,
                    command_type: command.command_type,
                    payload: command.payload,
                };
                let mut bytes = vec![0; AecpHeader::LEN + 2 + command.payload.len()];
                let bytes = match response.encode(&mut bytes) {
                    Ok(length) => bytes[..length].to_vec(),
                    Err(_) => Vec::new(),
                };
                (CommandKind::Aem(command.command_type), bytes)
            }
            other => (CommandKind::Other(other), Vec::new()),
        };
        self.reply(harness, received.frame.source, reply)?;
        Ok(Some(ReceivedCommand {
            time: received.time,
            source: received.frame.source,
            header,
            kind,
        }))
    }

    /// Runs the endpoint until `deadline`, or until `on_command` says
    /// stop: advertises it, answers what is addressed to it and logs the
    /// commands. Other frames are dropped.
    pub fn run_until(
        &mut self,
        harness: &mut dyn Harness,
        deadline: Nanos,
        on_command: &mut dyn FnMut(&ReceivedCommand) -> Control,
    ) -> Result<(), HarnessError> {
        loop {
            let now = harness.now();
            let due = *self.next_advertisement.get_or_insert(now);
            if due <= now {
                self.advertise(harness, AdpMessageType::ENTITY_AVAILABLE)?;
                self.next_advertisement = Some(now + ADVERTISE_EVERY);
            }
            let wake = self
                .next_advertisement
                .map_or(deadline, |next| next.min(deadline));
            let Some((from, received)) = harness.receive(wake)? else {
                if harness.now() >= deadline {
                    return Ok(());
                }
                continue;
            };
            if from != self.port || received.frame.ethertype != ETHERTYPE {
                continue;
            }
            let is_adp = received.frame.payload.first() == Some(&atdecc::avtp::subtype::ADP);
            if is_adp && let Ok(adpdu) = Adpdu::decode(&received.frame.payload) {
                let for_it = adpdu.entity_id == EntityId(0) || adpdu.entity_id == self.entity;
                if adpdu.message_type == AdpMessageType::ENTITY_DISCOVER && for_it {
                    self.advertise(harness, AdpMessageType::ENTITY_AVAILABLE)?;
                }
                continue;
            }
            let Ok((header, _)) = AecpHeader::decode(&received.frame.payload) else {
                continue;
            };
            if header.message_type.is_response() || header.target_entity_id != self.entity {
                continue;
            }
            if let Some(command) = self.handle_command(harness, &received, header)? {
                self.log.push(command);
                if on_command(&command) == Control::Stop {
                    return Ok(());
                }
            }
        }
    }

    /// Detects an event of `event_type` now: numbers it one more than the
    /// latest (§4.6), stamps it with the tester's clock, and sends it to
    /// every registered controller as an unsolicited VOICE_EVENT response.
    pub fn send_event(
        &mut self,
        harness: &mut dyn Harness,
        event_type: u8,
    ) -> Result<Event, HarnessError> {
        let event = Event {
            event_sequence: Event::next_sequence(self.latest_event.event_sequence),
            event_type,
            event_detail: 0,
            event_time: u64::try_from(harness.now()).unwrap_or(0),
            event_span_ns: 0,
        };
        self.latest_event = event;
        self.status.last_event_sequence = event.event_sequence;
        self.repeat_event(harness)?;
        Ok(event)
    }

    /// Sends its events to `controller` at `destination` too, as though
    /// that controller had registered for its notifications.
    pub fn send_events_to(&mut self, controller: EntityId, destination: MacAddress) {
        if !self
            .registered_from
            .iter()
            .any(|(registered, _)| *registered == controller)
        {
            self.registered_from.push((controller, destination));
        }
    }

    /// Sends the latest event again, with its `event_sequence`, to every
    /// registered controller, as §4.6 lets an endpoint.
    pub fn repeat_event(&mut self, harness: &mut dyn Harness) -> Result<(), HarnessError> {
        let data = self.latest_event.encode();
        for (controller, destination) in self.registered_from.clone() {
            let header = AecpHeader {
                message_type: AecpMessageType::VENDOR_UNIQUE_RESPONSE,
                status: AemStatus::SUCCESS.0,
                target_entity_id: self.entity,
                controller_entity_id: controller,
                sequence_id: self.unsolicited_sequence,
            };
            self.unsolicited_sequence = self.unsolicited_sequence.wrapping_add(1);
            let message = VoiceMessage {
                unsolicited: true,
                command: VoiceCommand::VOICE_EVENT,
                stream_output_index: 0,
                data: &data,
            };
            self.reply(harness, destination, message.encode(&header))?;
        }
        Ok(())
    }

    /// The commands of one kind, in order.
    pub fn commands(&self, kind: CommandKind) -> Vec<&ReceivedCommand> {
        self.log
            .iter()
            .filter(|command| command.kind == kind)
            .collect()
    }
}
