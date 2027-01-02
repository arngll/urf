// SPDX-License-Identifier: ISC

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Typed {
    Line(String),
    Command(Command),
    Refused(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    List,
    End,
    CallAgain,
    Log { path: PathBuf },
    CloseLog,
    File(Transfer),
    Suspend,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Transfer {
    SendText { path: PathBuf },
    SendYapp { path: PathBuf },
    ReceiveYapp { name: Option<PathBuf> },
    Stop,
}

pub(crate) const LIST: [&str; 11] = [
    "~?         lists the commands",
    "~.         ends the call; again, leaves without waiting for the far end",
    "~~         sends a line that begins with ~",
    "~r         calls the same station again after the call has ended",
    "~o FILE    writes the conversation to a file from here on",
    "~c         closes that file",
    "~u FILE    sends a file of text, line by line",
    "~yu FILE   sends a file with YAPP",
    "~yd [NAME] receives a file with YAPP",
    "~s         stops a file that is being sent or received",
    "~z         suspends the program",
];

impl From<String> for Typed {
    fn from(line: String) -> Self {
        let Some(typed) = line.strip_prefix('~') else { return Self::Line(line) };
        if typed.starts_with('~') {
            return Self::Line(typed.to_owned());
        }
        let (word, rest) = typed.split_once(' ').unwrap_or((typed, ""));
        let file = Some(rest.trim()).filter(|file| !file.is_empty()).map(PathBuf::from);
        let command = match file {
            None => alone(word),
            Some(path) => with_a_file(word, path),
        };
        match (command, word) {
            (Some(command), _) => Self::Command(command),
            (None, "o" | "u" | "yu") => Self::Refused(format!("~{word} needs the name of a file.")),
            (None, _) => Self::Refused(format!("{line} is not a command; ~? lists them.")),
        }
    }
}

fn alone(word: &str) -> Option<Command> {
    Some(match word {
        "?" => Command::List,
        "." => Command::End,
        "r" => Command::CallAgain,
        "c" => Command::CloseLog,
        "yd" => Command::File(Transfer::ReceiveYapp { name: None }),
        "s" => Command::File(Transfer::Stop),
        "z" => Command::Suspend,
        _ => return None,
    })
}

fn with_a_file(word: &str, path: PathBuf) -> Option<Command> {
    Some(match word {
        "o" => Command::Log { path },
        "u" => Command::File(Transfer::SendText { path }),
        "yu" => Command::File(Transfer::SendYapp { path }),
        "yd" => Command::File(Transfer::ReceiveYapp { name: Some(path) }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(line: &str) -> Typed {
        Typed::from(line.to_owned())
    }

    #[test]
    fn a_line_is_for_the_far_end_unless_it_begins_with_a_tilde() {
        assert_eq!(typed("lm"), Typed::Line("lm".to_owned()));
        assert_eq!(typed(""), Typed::Line(String::new()));
        assert_eq!(typed(" ~."), Typed::Line(" ~.".to_owned()));
        assert_eq!(typed("~~."), Typed::Line("~.".to_owned()));
    }

    #[test]
    fn each_command_is_read() {
        let path = || PathBuf::from("my file.txt");
        for (line, command) in [
            ("~?", Command::List),
            ("~.", Command::End),
            ("~r", Command::CallAgain),
            ("~o my file.txt", Command::Log { path: path() }),
            ("~c", Command::CloseLog),
            ("~u  my file.txt ", Command::File(Transfer::SendText { path: path() })),
            ("~yu my file.txt", Command::File(Transfer::SendYapp { path: path() })),
            ("~yd", Command::File(Transfer::ReceiveYapp { name: None })),
            ("~yd my file.txt", Command::File(Transfer::ReceiveYapp { name: Some(path()) })),
            ("~s", Command::File(Transfer::Stop)),
            ("~z", Command::Suspend),
        ] {
            assert_eq!(typed(line), Typed::Command(command), "{line}");
        }
    }

    #[test]
    fn what_is_no_command_is_refused_and_not_sent() {
        let refused = |text: &str| Typed::Refused(text.to_owned());
        assert_eq!(typed("~x"), refused("~x is not a command; ~? lists them."));
        assert_eq!(typed("~"), refused("~ is not a command; ~? lists them."));
        assert_eq!(typed("~. now"), refused("~. now is not a command; ~? lists them."));
        assert_eq!(typed("~yu"), refused("~yu needs the name of a file."));
    }
}
