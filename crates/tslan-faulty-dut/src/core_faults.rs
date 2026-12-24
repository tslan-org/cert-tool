//! The faults of AVB Core's entity model and of its recommended
//! LeaveTime (§3.1 and §5), each checked where `entity.rs` or `srp.rs`
//! does what it breaks.

use tslan_cert_engine::Verdict;
use tslan_cert_engine::pics::Pics;

use crate::{Fault, FaultKind};

/// An entity model requirement broken on purpose, or the LeaveTime AVB
/// Core recommends left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoreFault {
    /// Keeps a withdrawn attribute 800 ms, with no immediate Leave, as
    /// IEEE 802.1Q has it.
    IeeeLeaveTime,
    /// Has no CLOCK_SOURCE of type INTERNAL, though it has a stream output.
    NoInternalClockSource,
    /// Has a second configuration, where its port is AVB_INTERFACE 1.
    InterfaceIndexMoves,
    /// Gives an `entity_model_id` of zero.
    EntityModelIdZero,
    /// Leaves CLASS_A_SUPPORTED and CLASS_B_SUPPORTED clear.
    ClassCapabilitiesClear,
    /// Gives its stream inputs a `buffer_length` of 2 ms.
    BufferLengthShort,
    /// Forgets the names controllers set when it restarts.
    NamesLostOnRestart,
    /// Answers LOCK_ENTITY with SUCCESS, and locks nothing.
    LockIgnored,
    /// Answers LOCK_ENTITY's UNLOCK with SUCCESS, and stays locked.
    UnlockIgnored,
    /// Answers ACQUIRE_ENTITY with SUCCESS.
    AcquireSucceeds,
    /// Answers ACQUIRE_ENTITY with NOT_IMPLEMENTED.
    AcquireNotImplemented,
    /// Registers eight controllers at most.
    RegistersEightControllers,
    /// Keeps its registrations over a restart.
    RegistrationsSurviveRestart,
    /// Numbers its notifications in one sequence for every controller.
    SharedNotificationSequence,
    /// Tells only the first registered controller of a stream that was
    /// bound or unbound.
    NotifiesFirstControllerOnly,
    /// Never asks whether a silent controller is there.
    NoControllerAvailable,
    /// Keeps a controller that does not answer CONTROLLER_AVAILABLE.
    KeepsSilentController,
    /// Does not implement GET_AS_PATH.
    NoGetAsPath,
    /// Answers START_STREAMING and STOP_STREAMING of a stream output with
    /// SUCCESS.
    StartStreamingOnOutput,
    /// Takes SET_CONFIGURATION while a stream is in use.
    SetConfigurationWhileStreaming,
    /// Leaves VENDOR_UNIQUE_SUPPORTED clear.
    VendorUniqueClear,
    /// Does not implement GET_PROFILES.
    NoGetProfiles,
    /// Lists AVB Core and no other profile it follows.
    ProfileLeftOut,
    /// Lists its profiles in descending order of number.
    ProfilesOutOfOrder,
    /// Lists a draft version with the DRAFT flag clear.
    ProfileDraftClear,
    /// Leaves LISTENER out of the roles in its profiles.
    ProfileRoleLeftOut,
    /// Answers GET_PROFILES of a descriptor that is not the ENTITY.
    ProfilesOfAnyDescriptor,
}

impl CoreFault {
    /// Every fault of this module.
    pub const ALL: &[Self] = &[
        Self::IeeeLeaveTime,
        Self::NoInternalClockSource,
        Self::InterfaceIndexMoves,
        Self::EntityModelIdZero,
        Self::ClassCapabilitiesClear,
        Self::BufferLengthShort,
        Self::NamesLostOnRestart,
        Self::LockIgnored,
        Self::UnlockIgnored,
        Self::AcquireSucceeds,
        Self::AcquireNotImplemented,
        Self::RegistersEightControllers,
        Self::RegistrationsSurviveRestart,
        Self::SharedNotificationSequence,
        Self::NotifiesFirstControllerOnly,
        Self::NoControllerAvailable,
        Self::KeepsSilentController,
        Self::NoGetAsPath,
        Self::StartStreamingOnOutput,
        Self::SetConfigurationWhileStreaming,
        Self::VendorUniqueClear,
        Self::NoGetProfiles,
        Self::ProfileLeftOut,
        Self::ProfilesOutOfOrder,
        Self::ProfileDraftClear,
        Self::ProfileRoleLeftOut,
        Self::ProfilesOfAnyDescriptor,
    ];
}

impl FaultKind for CoreFault {
    fn name(&self) -> &'static str {
        match self {
            Self::IeeeLeaveTime => "ieee-leave-time",
            Self::NoInternalClockSource => "no-internal-clock-source",
            Self::InterfaceIndexMoves => "interface-index-moves",
            Self::EntityModelIdZero => "entity-model-id-zero",
            Self::ClassCapabilitiesClear => "class-capabilities-clear",
            Self::BufferLengthShort => "buffer-length-short",
            Self::NamesLostOnRestart => "names-lost-on-restart",
            Self::LockIgnored => "lock-ignored",
            Self::UnlockIgnored => "unlock-ignored",
            Self::AcquireSucceeds => "acquire-succeeds",
            Self::AcquireNotImplemented => "acquire-not-implemented",
            Self::RegistersEightControllers => "registers-eight-controllers",
            Self::RegistrationsSurviveRestart => "registrations-survive-restart",
            Self::SharedNotificationSequence => "shared-notification-sequence",
            Self::NotifiesFirstControllerOnly => "notifies-first-controller-only",
            Self::NoControllerAvailable => "no-controller-available",
            Self::KeepsSilentController => "keeps-silent-controller",
            Self::NoGetAsPath => "no-get-as-path",
            Self::StartStreamingOnOutput => "start-streaming-on-output",
            Self::SetConfigurationWhileStreaming => "set-configuration-while-streaming",
            Self::VendorUniqueClear => "vendor-unique-clear",
            Self::NoGetProfiles => "no-get-profiles",
            Self::ProfileLeftOut => "profile-left-out",
            Self::ProfilesOutOfOrder => "profiles-out-of-order",
            Self::ProfileDraftClear => "profile-draft-clear",
            Self::ProfileRoleLeftOut => "profile-role-left-out",
            Self::ProfilesOfAnyDescriptor => "profiles-of-any-descriptor",
        }
    }

    fn requirement(&self) -> &'static str {
        match self {
            Self::IeeeLeaveTime => "CORE-44",
            Self::NoInternalClockSource | Self::InterfaceIndexMoves => "CORE-45",
            Self::EntityModelIdZero
            | Self::ClassCapabilitiesClear
            | Self::BufferLengthShort
            | Self::VendorUniqueClear => "CORE-46",
            Self::NamesLostOnRestart => "CORE-47",
            Self::LockIgnored | Self::UnlockIgnored => "CORE-48",
            Self::AcquireSucceeds => "CORE-49",
            Self::AcquireNotImplemented => "CORE-50",
            Self::RegistersEightControllers | Self::RegistrationsSurviveRestart => "CORE-51",
            Self::SharedNotificationSequence | Self::NotifiesFirstControllerOnly => "CORE-52",
            Self::NoControllerAvailable | Self::KeepsSilentController => "CORE-53",
            Self::NoGetAsPath
            | Self::StartStreamingOnOutput
            | Self::SetConfigurationWhileStreaming => "CORE-54",
            Self::NoGetProfiles
            | Self::ProfileLeftOut
            | Self::ProfilesOutOfOrder
            | Self::ProfileDraftClear
            | Self::ProfileRoleLeftOut
            | Self::ProfilesOfAnyDescriptor => "CORE-55",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::IeeeLeaveTime => {
                "keeps a withdrawn Talker or Listener 800 ms, with no immediate Leave"
            }
            Self::NoInternalClockSource => {
                "has a stream output and no CLOCK_SOURCE of type INTERNAL"
            }
            Self::InterfaceIndexMoves => {
                "gives its port another AVB_INTERFACE index in its second configuration"
            }
            Self::EntityModelIdZero => "gives an entity_model_id of zero",
            Self::ClassCapabilitiesClear => {
                "leaves CLASS_A_SUPPORTED and CLASS_B_SUPPORTED clear in its ENTITY"
            }
            Self::BufferLengthShort => "gives its stream inputs a buffer_length of 2 ms",
            Self::NamesLostOnRestart => "forgets the names controllers set when it restarts",
            Self::LockIgnored => "answers LOCK_ENTITY with SUCCESS and locks nothing",
            Self::UnlockIgnored => "answers UNLOCK with SUCCESS and stays locked",
            Self::AcquireSucceeds => "answers ACQUIRE_ENTITY with SUCCESS",
            Self::AcquireNotImplemented => "answers ACQUIRE_ENTITY with NOT_IMPLEMENTED",
            Self::RegistersEightControllers => {
                "registers eight controllers at most for unsolicited notifications"
            }
            Self::RegistrationsSurviveRestart => {
                "keeps its registered controllers when it restarts"
            }
            Self::SharedNotificationSequence => {
                "numbers its notifications in one sequence for every controller"
            }
            Self::NotifiesFirstControllerOnly => {
                "tells only the first registered controller of a stream bound or unbound"
            }
            Self::NoControllerAvailable => "never sends CONTROLLER_AVAILABLE",
            Self::KeepsSilentController => {
                "keeps a registered controller that leaves CONTROLLER_AVAILABLE unanswered"
            }
            Self::NoGetAsPath => "answers GET_AS_PATH with NOT_IMPLEMENTED",
            Self::StartStreamingOnOutput => {
                "answers START_STREAMING of a stream output with SUCCESS"
            }
            Self::SetConfigurationWhileStreaming => {
                "takes SET_CONFIGURATION while a stream is in use"
            }
            Self::VendorUniqueClear => "leaves VENDOR_UNIQUE_SUPPORTED clear in its ENTITY",
            Self::NoGetProfiles => "answers GET_PROFILES with NOT_IMPLEMENTED",
            Self::ProfileLeftOut => "lists AVB Core and leaves out the other profile it follows",
            Self::ProfilesOutOfOrder => "lists its profiles in descending order of number",
            Self::ProfileDraftClear => {
                "lists a draft version of a profile with the DRAFT flag clear"
            }
            Self::ProfileRoleLeftOut => {
                "is a listener and leaves LISTENER clear in the profiles it lists"
            }
            Self::ProfilesOfAnyDescriptor => "answers GET_PROFILES of any descriptor with SUCCESS",
        }
    }

    fn pics(&self) -> Pics {
        match self {
            Self::ProfileLeftOut | Self::ProfilesOutOfOrder => crate::media::basic_audio(),
            _ => crate::srp::stream_endpoint(),
        }
    }

    fn verdict(&self) -> Verdict {
        match self {
            Self::IeeeLeaveTime | Self::AcquireNotImplemented => Verdict::Warn,
            _ => Verdict::Fail,
        }
    }

    fn also_misses(&self) -> &'static [&'static str] {
        match self {
            Self::AcquireSucceeds => &["CORE-50"],
            _ => &[],
        }
    }
}

/// The fault of this module among the DUT's, if it has one.
pub(crate) fn fault(fault: Option<Fault>) -> Option<CoreFault> {
    match fault {
        Some(Fault::Core(fault)) => Some(fault),
        _ => None,
    }
}
