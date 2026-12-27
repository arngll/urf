// SPDX-License-Identifier: ISC

use urf::rose::codec::packet::PacketBody;

use super::state::State;

const INVALID_FOR_P1: u8 = 20;
const INVALID_FOR_P2: u8 = 21;
const INVALID_FOR_P3: u8 = 22;
const INVALID_FOR_P4: u8 = 23;
const INVALID_FOR_D1: u8 = 27;
pub const UNIDENTIFIABLE: u8 = 33;
pub const UNASSIGNED_LOGICAL_CHANNEL: u8 = 36;
pub const PACKET_TOO_SHORT: u8 = 38;
pub const INVALID_GENERAL_FORMAT_IDENTIFIER: u8 = 40;
pub const INVALID_CALLED_ADDRESS: u8 = 67;
pub const INVALID_CALLING_ADDRESS: u8 = 68;
pub const INVALID_FACILITY_LENGTH: u8 = 69;
const RESTART_ON_A_CALLS_CHANNEL: u8 = 41;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    CallRequest,
    CallAccepted,
    ClearRequest,
    ClearConfirmation,
    ResetRequest,
    ResetConfirmation,
    DataInterruptOrFlowControl,
    Restart,
    NoType,
    UnknownType,
}

impl From<&PacketBody> for Received {
    fn from(body: &PacketBody) -> Self {
        match body {
            PacketBody::CallRequest { .. } => Self::CallRequest,
            PacketBody::CallAccepted => Self::CallAccepted,
            PacketBody::ClearRequest { .. } => Self::ClearRequest,
            PacketBody::ClearConfirmation => Self::ClearConfirmation,
            PacketBody::ResetRequest { .. } => Self::ResetRequest,
            PacketBody::ResetConfirmation => Self::ResetConfirmation,
            PacketBody::Data { .. }
            | PacketBody::Rr { .. }
            | PacketBody::Rnr { .. }
            | PacketBody::Rej { .. }
            | PacketBody::Interrupt { .. }
            | PacketBody::InterruptConfirmation => Self::DataInterruptOrFlowControl,
            PacketBody::RestartRequest { .. } | PacketBody::RestartConfirmation => Self::Restart,
            PacketBody::Diagnostic { .. } => Self::UnknownType,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Take,
    NewCall,
    CallCollision,
    Discard,
    Clear { diagnostic: u8 },
    Reset { diagnostic: u8 },
}

pub fn action(state: State, received: Received) -> Action {
    match state {
        State::Ready => ready(received),
        State::AwaitingCallAccepted => awaiting_call_accepted(received),
        State::DeferredCallAcceptance => deferred_call_acceptance(received),
        State::DataTransfer => data_transfer(received),
        State::AwaitingResetConfirmation => awaiting_reset_confirmation(received),
        State::AwaitingClearConfirmation => awaiting_clear_confirmation(received),
    }
}

fn ready(received: Received) -> Action {
    match received {
        Received::CallRequest => Action::NewCall,
        Received::ClearRequest => Action::Take,
        Received::CallAccepted
        | Received::ClearConfirmation
        | Received::ResetRequest
        | Received::ResetConfirmation
        | Received::DataInterruptOrFlowControl => Action::Clear { diagnostic: INVALID_FOR_P1 },
        Received::Restart => Action::Clear { diagnostic: RESTART_ON_A_CALLS_CHANNEL },
        Received::NoType => Action::Clear { diagnostic: PACKET_TOO_SHORT },
        Received::UnknownType => Action::Clear { diagnostic: UNIDENTIFIABLE },
    }
}

fn awaiting_call_accepted(received: Received) -> Action {
    match received {
        Received::CallRequest => Action::CallCollision,
        Received::CallAccepted | Received::ClearRequest => Action::Take,
        Received::ClearConfirmation
        | Received::ResetRequest
        | Received::ResetConfirmation
        | Received::DataInterruptOrFlowControl => Action::Clear { diagnostic: INVALID_FOR_P3 },
        Received::Restart => Action::Clear { diagnostic: RESTART_ON_A_CALLS_CHANNEL },
        Received::NoType => Action::Clear { diagnostic: PACKET_TOO_SHORT },
        Received::UnknownType => Action::Clear { diagnostic: UNIDENTIFIABLE },
    }
}

fn deferred_call_acceptance(received: Received) -> Action {
    match received {
        Received::ClearRequest => Action::Take,
        Received::CallRequest
        | Received::CallAccepted
        | Received::ClearConfirmation
        | Received::ResetRequest
        | Received::ResetConfirmation
        | Received::DataInterruptOrFlowControl => Action::Clear { diagnostic: INVALID_FOR_P2 },
        Received::Restart => Action::Clear { diagnostic: RESTART_ON_A_CALLS_CHANNEL },
        Received::NoType => Action::Clear { diagnostic: PACKET_TOO_SHORT },
        Received::UnknownType => Action::Clear { diagnostic: UNIDENTIFIABLE },
    }
}

fn data_transfer(received: Received) -> Action {
    match received {
        Received::ClearRequest | Received::ResetRequest | Received::DataInterruptOrFlowControl => {
            Action::Take
        }
        Received::CallRequest | Received::CallAccepted | Received::ClearConfirmation => {
            Action::Clear { diagnostic: INVALID_FOR_P4 }
        }
        Received::ResetConfirmation => Action::Reset { diagnostic: INVALID_FOR_D1 },
        Received::Restart => Action::Reset { diagnostic: RESTART_ON_A_CALLS_CHANNEL },
        Received::NoType => Action::Reset { diagnostic: PACKET_TOO_SHORT },
        Received::UnknownType => Action::Reset { diagnostic: UNIDENTIFIABLE },
    }
}

fn awaiting_reset_confirmation(received: Received) -> Action {
    match received {
        Received::ClearRequest | Received::ResetRequest | Received::ResetConfirmation => {
            Action::Take
        }
        Received::CallRequest | Received::CallAccepted | Received::ClearConfirmation => {
            Action::Clear { diagnostic: INVALID_FOR_P4 }
        }
        Received::DataInterruptOrFlowControl
        | Received::Restart
        | Received::NoType
        | Received::UnknownType => Action::Discard,
    }
}

fn awaiting_clear_confirmation(received: Received) -> Action {
    match received {
        Received::ClearRequest | Received::ClearConfirmation => Action::Take,
        Received::CallRequest
        | Received::CallAccepted
        | Received::ResetRequest
        | Received::ResetConfirmation
        | Received::DataInterruptOrFlowControl
        | Received::Restart
        | Received::NoType
        | Received::UnknownType => Action::Discard,
    }
}

#[cfg(test)]
mod tests;
