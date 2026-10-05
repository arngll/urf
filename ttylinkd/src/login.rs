// SPDX-License-Identifier: ISC

use sessiond::identity::Verified;
use sessiond::types::station;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NotAnOperator,
    Failed,
    Disabled,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAnOperator => "not an operator here",
            Self::Failed => "login failed",
            Self::Disabled => "this account is disabled",
        })
    }
}

pub fn operator(operators: &[station::Callsign], who: &str) -> Result<station::Callsign, Refused> {
    let who = station::Callsign::new(who.trim()).map_err(|_| Refused::NotAnOperator)?;
    operators.contains(&who).then_some(who).ok_or(Refused::NotAnOperator)
}

pub fn proven(verified: Verified) -> Result<(), Refused> {
    match verified {
        Verified::Authenticated { .. } => Ok(()),
        Verified::Failed => Err(Refused::Failed),
        Verified::Disabled => Err(Refused::Disabled),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operators() -> Vec<station::Callsign> {
        ["KZ2X", "N7LEM"].map(|call| station::Callsign::new(call).unwrap()).to_vec()
    }

    #[test]
    fn a_named_operator_is_admitted_however_they_type_it() {
        assert_eq!(operator(&operators(), "kz2x").unwrap().as_str(), "KZ2X");
        assert_eq!(operator(&operators(), " N7LEM \r").unwrap().as_str(), "N7LEM");
    }

    #[test]
    fn anyone_else_is_not_an_operator_here() {
        for who in ["W1AW", "KZ2X-2", "", "sysop"] {
            assert_eq!(operator(&operators(), who), Err(Refused::NotAnOperator), "{who:?}");
        }
    }

    #[test]
    fn a_password_the_identity_database_holds_is_what_admits() {
        assert_eq!(proven(Verified::Authenticated { sysop: false }), Ok(()));
        assert_eq!(proven(Verified::Authenticated { sysop: true }), Ok(()));
        assert_eq!(proven(Verified::Failed), Err(Refused::Failed));
        assert_eq!(proven(Verified::Disabled), Err(Refused::Disabled));
    }

    #[test]
    fn a_refusal_is_told_to_the_terminal_in_words() {
        assert_eq!(Refused::NotAnOperator.to_string(), "not an operator here");
        assert_eq!(Refused::Failed.to_string(), "login failed");
        assert_eq!(Refused::Disabled.to_string(), "this account is disabled");
    }
}
