// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! RHP JSON request/response types.
//!
//! Wire format uses serde tagged by the `"type"` field.

use serde::{Deserialize, Serialize};

// --- Error codes ---

pub const ERR_OK: u32 = 0;
pub const ERR_INVALID_HANDLE: u32 = 3;
pub const ERR_NO_RESOURCE: u32 = 5;
pub const ERR_BAD_PARAMETER: u32 = 6;
pub const ERR_ALREADY_OPEN: u32 = 9;
pub const ERR_UNAUTHORISED: u32 = 14;

// --- Requests ---

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RhpRequest {
    Open {
        id: u32,
        #[serde(default)]
        pfam: u32,
        #[serde(default)]
        mode: u32,
        #[serde(default)]
        port: u32,
        #[serde(default)]
        local: String,
        #[serde(default)]
        remote: String,
        #[serde(default)]
        flags: u32,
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

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RhpResponse {
    OpenReply {
        id: u32,
        handle: u32,
        #[serde(rename = "errCode")]
        err_code: u32,
        #[serde(rename = "errText")]
        err_text: String,
    },
    SendReply {
        id: u32,
        handle: u32,
        #[serde(rename = "errCode")]
        err_code: u32,
        #[serde(rename = "errText")]
        err_text: String,
        #[serde(default)]
        status: u32,
    },
    /// Note: C uses inconsistent casing for closeReply
    CloseReply {
        id: u32,
        handle: u32,
        errcode: u32,
        errtext: String,
    },
    Status {
        seqno: u32,
        handle: u32,
        flags: u32,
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
    pub fn open_ok(id: u32, handle: u32) -> Self {
        Self::OpenReply { id, handle, err_code: ERR_OK, err_text: String::new() }
    }

    pub fn open_err(id: u32, code: u32, text: &str) -> Self {
        Self::OpenReply { id, handle: 0, err_code: code, err_text: text.to_string() }
    }

    pub fn send_ok(id: u32, handle: u32) -> Self {
        Self::SendReply { id, handle, err_code: ERR_OK, err_text: String::new(), status: 0 }
    }

    pub fn send_err(id: u32, handle: u32, code: u32, text: &str) -> Self {
        Self::SendReply { id, handle, err_code: code, err_text: text.to_string(), status: 0 }
    }

    pub fn close_ok(id: u32, handle: u32) -> Self {
        Self::CloseReply { id, handle, errcode: ERR_OK, errtext: String::new() }
    }

    pub fn close_err(id: u32, handle: u32, code: u32, text: &str) -> Self {
        Self::CloseReply { id, handle, errcode: code, errtext: text.to_string() }
    }
}

#[cfg(test)]
mod tests {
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
        let resp = RhpResponse::open_ok(1, 42);
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"openReply\""));
        assert!(json.contains("\"errCode\":0"));
        assert!(json.contains("\"handle\":42"));
    }

    #[test]
    fn serialize_send_reply() {
        let resp = RhpResponse::send_ok(2, 42);
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"sendReply\""));
    }

    #[test]
    fn serialize_close_reply() {
        let resp = RhpResponse::close_ok(3, 42);
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"closeReply\""));
        assert!(json.contains("\"errcode\":0"));
    }

    #[test]
    fn serialize_recv() {
        let resp = RhpResponse::Recv { seqno: 1, handle: 42, data: "hello".into() };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"recv\""));
        assert!(json.contains("\"data\":\"hello\""));
    }

    #[test]
    fn serialize_status() {
        let resp = RhpResponse::Status { seqno: 1, handle: 42, flags: 2 };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"status\""));
        assert!(json.contains("\"flags\":2"));
    }

    #[test]
    fn serialize_server_close() {
        let resp = RhpResponse::Close { seqno: 1, handle: 42 };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"close\""));
    }

    #[test]
    fn serialize_keepalive_reply() {
        let resp = RhpResponse::KeepaliveReply;
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"keepaliveReply\""));
    }

    #[test]
    fn open_err_response() {
        let resp = RhpResponse::open_err(1, ERR_NO_RESOURCE, "no route");
        match &resp {
            RhpResponse::OpenReply { err_code, err_text, .. } => {
                assert_eq!(*err_code, ERR_NO_RESOURCE);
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
            RhpRequest::Open { id, remote, pfam, .. } => {
                assert_eq!(id, 5);
                assert_eq!(remote, "TEST");
                assert_eq!(pfam, 0); // default
            }
            _ => panic!("wrong variant"),
        }
    }
}
