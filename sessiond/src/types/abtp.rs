// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, PartialEq, Eq)]
pub struct Key([u8; 32]);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("an ABTP key is 64 hex digits, not {0}")]
    Length(usize),
    #[error("an ABTP key is hex digits only: {0:?}")]
    NotHex(char),
}

impl Key {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl From<[u8; 32]> for Key {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl FromStr for Key {
    type Err = KeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(c) = s.chars().find(|c| !c.is_ascii_hexdigit()) {
            return Err(KeyError::NotHex(c));
        }
        if s.len() != 64 {
            return Err(KeyError::Length(s.len()));
        }
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(s, &mut bytes).map_err(|_| KeyError::Length(s.len()))?;
        Ok(Self(bytes))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn a_key_is_sixty_four_hex_digits() {
        let key: Key = HEX.parse().unwrap();
        assert_eq!(key.as_bytes()[1], 0x01);
        assert_eq!(key.as_bytes()[31], 0x1f);
        assert_eq!(key.to_hex(), HEX);
        assert_eq!(Key::from_str("0A0B"), Err(KeyError::Length(4)));
        assert_eq!(Key::from_str("zz"), Err(KeyError::NotHex('z')));
    }

    #[test]
    fn a_key_is_not_printed() {
        let key: Key = HEX.parse().unwrap();
        assert_eq!(format!("{key:?}"), "Key(..)");
    }

    #[test]
    fn a_key_serializes_as_its_hex() {
        let key: Key = HEX.parse().unwrap();
        assert_eq!(serde_json::to_string(&key).unwrap(), format!("\"{HEX}\""));
        assert_eq!(serde_json::from_str::<Key>(&format!("\"{HEX}\"")).unwrap(), key);
    }
}
