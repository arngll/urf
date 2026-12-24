// SPDX-License-Identifier: ISC

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq)]
pub struct Key([u8; 32]);

impl Key {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<[u8; 32]> for Key {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Password(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("an ABTP password is not empty")]
pub struct EmptyPassword;

impl Password {
    pub(crate) fn new(password: &str) -> Result<Self, EmptyPassword> {
        if password.is_empty() {
            return Err(EmptyPassword);
        }
        Ok(Self(password.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(..)")
    }
}

impl From<Password> for String {
    fn from(password: Password) -> Self {
        password.0
    }
}

impl TryFrom<String> for Password {
    type Error = EmptyPassword;

    fn try_from(password: String) -> Result<Self, Self::Error> {
        Self::new(&password)
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing;

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1024))]

        #[test]
        fn password_serde_agrees_with_construction(text in ".{0,80}") {
            let decoded = serde_json::from_value::<Password>(serde_json::json!(&text)).map_err(|e| e.to_string());
            let expected = Password::new(&text).map_err(|e| e.to_string());
            proptest::prop_assert_eq!(&decoded, &expected);
            if let Ok(password) = decoded {
                proptest::prop_assert_eq!(serde_json::to_value(password).unwrap(), serde_json::json!(text));
            }
        }
    }

    #[test]
    fn neither_a_key_nor_a_password_is_printed() {
        assert_eq!(format!("{:?}", Key::from([7u8; 32])), "Key(..)");
        assert_eq!(format!("{:?}", Password::new("s3cret").unwrap()), "Password(..)");
    }

    #[test]
    fn a_key_is_its_bytes() {
        let bytes: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(Key::from(bytes).as_bytes(), &bytes);
    }

    #[test]
    fn a_password_is_not_empty() {
        assert_eq!(Password::new(""), Err(EmptyPassword));
        assert_eq!(Password::new("s3cret").unwrap().as_str(), "s3cret");
    }

    #[test]
    fn a_password_serializes_as_itself() {
        let password = Password::new("s3cret").unwrap();
        assert_eq!(serde_json::to_string(&password).unwrap(), "\"s3cret\"");
        assert_eq!(serde_json::from_str::<Password>("\"s3cret\"").unwrap(), password);
        assert!(serde_json::from_str::<Password>("\"\"").is_err());
    }
}
