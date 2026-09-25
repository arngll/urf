// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

impl<'de> Deserialize<'de> for ErrCode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match u32::deserialize(deserializer)? {
            0 => Ok(Self::Ok),
            3 => Ok(Self::InvalidHandle),
            5 => Ok(Self::NoResource),
            6 => Ok(Self::BadParameter),
            9 => Ok(Self::AlreadyOpen),
            value => Err(serde::de::Error::custom(format!("unknown RHP error {value}"))),
        }
    }
}

impl<'de> Deserialize<'de> for StatusFlags {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bits = u32::deserialize(deserializer)?;
        Self::from_bits(bits).ok_or_else(|| serde::de::Error::custom("unknown RHP status bits"))
    }
}

fn request() -> impl Strategy<Value = RhpRequest> {
    prop_oneof![
        (any::<u32>(), any::<u32>(), any::<String>(), any::<String>())
            .prop_map(|(id, port, local, remote)| RhpRequest::Open { id, port, local, remote }),
        (any::<u32>(), any::<u32>(), any::<String>())
            .prop_map(|(id, handle, data)| RhpRequest::Send { id, handle, data }),
        (any::<u32>(), any::<u32>()).prop_map(|(id, handle)| RhpRequest::Close { id, handle }),
        any::<u32>().prop_map(|handle| RhpRequest::Status { handle }),
        Just(RhpRequest::Keepalive),
    ]
}

fn code() -> impl Strategy<Value = ErrCode> {
    prop::sample::select(vec![
        ErrCode::Ok,
        ErrCode::InvalidHandle,
        ErrCode::NoResource,
        ErrCode::BadParameter,
        ErrCode::AlreadyOpen,
    ])
}

fn response() -> impl Strategy<Value = RhpResponse> {
    prop_oneof![
        (any::<u32>(), any::<u32>(), code(), any::<String>()).prop_map(
            |(id, handle, err_code, err_text)| RhpResponse::OpenReply {
                id,
                handle,
                err_code,
                err_text
            }
        ),
        (any::<u32>(), any::<u32>(), code(), any::<String>(), any::<u32>()).prop_map(
            |(id, handle, err_code, err_text, status)| RhpResponse::SendReply {
                id,
                handle,
                err_code,
                err_text,
                status
            }
        ),
        (any::<u32>(), any::<u32>(), code(), any::<String>()).prop_map(
            |(id, handle, errcode, errtext)| RhpResponse::CloseReply {
                id,
                handle,
                errcode,
                errtext
            }
        ),
        (
            any::<u32>(),
            any::<u32>(),
            prop::sample::select(vec![StatusFlags::empty(), StatusFlags::CONNECTED])
        )
            .prop_map(|(seqno, handle, flags)| RhpResponse::Status {
                seqno,
                handle,
                flags
            }),
        (any::<u32>(), any::<u32>(), any::<String>())
            .prop_map(|(seqno, handle, data)| RhpResponse::Recv { seqno, handle, data }),
        (any::<u32>(), any::<u32>())
            .prop_map(|(seqno, handle)| RhpResponse::Close { seqno, handle }),
        Just(RhpResponse::KeepaliveReply),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn request_round_trip(value in request()) {
        let bytes = serde_json::to_vec(&value).unwrap();
        prop_assert_eq!(serde_json::from_slice::<RhpRequest>(&bytes).unwrap(), value);
    }

    #[test]
    #[ignore]
    fn request_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = serde_json::from_slice::<RhpRequest>(&input);
    }

    #[test]
    #[ignore]
    fn response_round_trip(value in response()) {
        let bytes = serde_json::to_vec(&value).unwrap();
        prop_assert_eq!(serde_json::from_slice::<RhpResponse>(&bytes).unwrap(), value);
    }

    #[test]
    #[ignore]
    fn response_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = serde_json::from_slice::<RhpResponse>(&input);
    }
}
