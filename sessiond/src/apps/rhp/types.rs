// SPDX-License-Identifier: MIT

//! RHP JSON request/response types.
//!
//! Wire format uses serde tagged by the `"type"` field.

use serde::{Deserialize, Serialize};

// --- Error codes ---

/// Why a request was refused, as the C client numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, num_enum::IntoPrimitive)]
#[repr(u32)]
pub(crate) enum ErrCode {
    Ok = 0,
    InvalidHandle = 3,
    NoResource = 5,
    BadParameter = 6,
    AlreadyOpen = 9,
}

impl Serialize for ErrCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(u32::from(*self))
    }
}

bitflags::bitflags! {
    /// What a status reply says about a session.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct StatusFlags: u32 {
        const CONNECTED = 2;
    }
}

impl Serialize for StatusFlags {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.bits())
    }
}

// --- Requests ---

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(tag = "type", rename_all = "lowercase")]
pub(crate) enum RhpRequest {
    Open {
        id: u32,
        #[serde(default)]
        port: u32,
        #[serde(default)]
        local: String,
        #[serde(default)]
        remote: String,
    },
    Send {
        id: u32,
        handle: u32,
        #[serde(default)]
        data: String,
    },
    Close {
        id: u32,
        handle: u32,
    },
    Status {
        handle: u32,
    },
    Keepalive,
}

// --- Responses ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum RhpResponse {
    OpenReply {
        id: u32,
        handle: u32,
        #[serde(rename = "errCode")]
        err_code: ErrCode,
        #[serde(rename = "errText")]
        err_text: String,
    },
    SendReply {
        id: u32,
        handle: u32,
        #[serde(rename = "errCode")]
        err_code: ErrCode,
        #[serde(rename = "errText")]
        err_text: String,
        #[serde(default)]
        status: u32,
    },
    /// Note: C uses inconsistent casing for closeReply
    CloseReply {
        id: u32,
        handle: u32,
        errcode: ErrCode,
        errtext: String,
    },
    Status {
        seqno: u32,
        handle: u32,
        flags: StatusFlags,
    },
    Recv {
        seqno: u32,
        handle: u32,
        data: String,
    },
    Close {
        seqno: u32,
        handle: u32,
    },
    KeepaliveReply,
}

impl RhpResponse {
    pub(crate) fn open_ok(id: u32, handle: u32) -> Self {
        Self::OpenReply { id, handle, err_code: ErrCode::Ok, err_text: String::new() }
    }

    pub(crate) fn open_err(id: u32, code: ErrCode, text: &str) -> Self {
        Self::OpenReply { id, handle: 0, err_code: code, err_text: text.to_string() }
    }

    pub(crate) fn send_ok(id: u32, handle: u32) -> Self {
        Self::SendReply { id, handle, err_code: ErrCode::Ok, err_text: String::new(), status: 0 }
    }

    pub(crate) fn send_err(id: u32, handle: u32, code: ErrCode, text: &str) -> Self {
        Self::SendReply { id, handle, err_code: code, err_text: text.to_string(), status: 0 }
    }

    pub(crate) fn close_ok(id: u32, handle: u32) -> Self {
        Self::CloseReply { id, handle, errcode: ErrCode::Ok, errtext: String::new() }
    }

    pub(crate) fn close_err(id: u32, handle: u32, code: ErrCode, text: &str) -> Self {
        Self::CloseReply { id, handle, errcode: code, errtext: text.to_string() }
    }
}

#[cfg(test)]
mod tests {
    mod properties;

    use super::*;

    #[test]
    fn deserialize_open() {
        let json = r#"{"type":"open","id":1,"pfam":0,"mode":0,"port":0,"local":"N7LEM","remote":"W1AW","flags":0}"#;
        let req: RhpRequest = serde_json::from_str(json).unwrap();
        match req {
            RhpRequest::Open { id, local, remote, .. } => {
                assert_eq!(id, 1);
                assert_eq!(local, "N7LEM");
                assert_eq!(remote, "W1AW");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn deserialize_send() {
        let json = r#"{"type":"send","id":2,"handle":1,"data":"hello\r"}"#;
        let req: RhpRequest = serde_json::from_str(json).unwrap();
        match req {
            RhpRequest::Send { id, handle, data } => {
                assert_eq!(id, 2);
                assert_eq!(handle, 1);
                assert_eq!(data, "hello\r");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn deserialize_close() {
        let json = r#"{"type":"close","id":3,"handle":1}"#;
        let req: RhpRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(req, RhpRequest::Close { id: 3, handle: 1 }));
    }

    #[test]
    fn deserialize_status() {
        let json = r#"{"type":"status","handle":1}"#;
        let req: RhpRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(req, RhpRequest::Status { handle: 1 }));
    }

    #[test]
    fn deserialize_keepalive() {
        let json = r#"{"type":"keepalive"}"#;
        let req: RhpRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(req, RhpRequest::Keepalive));
    }

    #[test]
    fn serialize_open_reply() {
        assert_eq!(
            serde_json::to_string(&RhpResponse::open_ok(1, 42)).unwrap(),
            r#"{"type":"openReply","id":1,"handle":42,"errCode":0,"errText":""}"#
        );
    }

    #[test]
    fn serialize_send_reply() {
        assert_eq!(
            serde_json::to_string(&RhpResponse::send_ok(2, 42)).unwrap(),
            r#"{"type":"sendReply","id":2,"handle":42,"errCode":0,"errText":"","status":0}"#
        );
    }

    #[test]
    fn serialize_close_reply() {
        assert_eq!(
            serde_json::to_string(&RhpResponse::close_ok(3, 42)).unwrap(),
            r#"{"type":"closeReply","id":3,"handle":42,"errcode":0,"errtext":""}"#
        );
    }

    #[test]
    fn serialize_recv() {
        let resp = RhpResponse::Recv { seqno: 1, handle: 42, data: "hello".into() };
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"type":"recv","seqno":1,"handle":42,"data":"hello"}"#
        );
    }

    #[test]
    fn serialize_status() {
        let resp = RhpResponse::Status { seqno: 1, handle: 42, flags: StatusFlags::CONNECTED };
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"type":"status","seqno":1,"handle":42,"flags":2}"#
        );
    }

    #[test]
    fn serialize_server_close() {
        let resp = RhpResponse::Close { seqno: 1, handle: 42 };
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"type":"close","seqno":1,"handle":42}"#
        );
    }

    #[test]
    fn serialize_keepalive_reply() {
        assert_eq!(
            serde_json::to_string(&RhpResponse::KeepaliveReply).unwrap(),
            r#"{"type":"keepaliveReply"}"#
        );
    }

    #[test]
    fn open_err_response() {
        let resp = RhpResponse::open_err(1, ErrCode::NoResource, "no route");
        match &resp {
            RhpResponse::OpenReply { err_code, err_text, .. } => {
                assert_eq!(*err_code, ErrCode::NoResource);
                assert_eq!(err_text, "no route");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn roundtrip_open() {
        let json = r#"{"type":"open","id":5,"remote":"TEST"}"#;
        let req: RhpRequest = serde_json::from_str(json).unwrap();
        match req {
            RhpRequest::Open { id, remote, port, .. } => {
                assert_eq!(id, 5);
                assert_eq!(remote, "TEST");
                assert_eq!(port, 0); // default
            }
            _ => panic!("wrong variant"),
        }
    }
}
