// SPDX-License-Identifier: ISC

use super::*;

fn parsed(words: &[&str]) -> Result<Arguments, Usage> {
    Arguments::parse(words.iter().map(OsString::from))
}

fn runs(attach: Attach, program: &str, args: &[&str]) -> Arguments {
    let args = args.iter().map(OsString::from).collect();
    Arguments { attach, program: program.into(), args }
}

#[test]
fn the_first_words_say_how_to_attach_the_program_that_follows_the_dashes() {
    assert_eq!(
        parsed(&["pty", "--", "/usr/bin/wx", "--raw", "--", "KZ2X"]),
        Ok(runs(Attach::Pty { signals: true }, "/usr/bin/wx", &["--raw", "--", "KZ2X"]))
    );
    assert_eq!(
        parsed(&["pty", "--no-signals", "--", "/usr/bin/wx"]),
        Ok(runs(Attach::Pty { signals: false }, "/usr/bin/wx", &[]))
    );
    assert_eq!(parsed(&["socket", "--", "wx"]), Ok(runs(Attach::Socket, "wx", &[])));
}

#[test]
fn anything_else_is_answered_with_the_usage() {
    let wrong: [&[&str]; 7] = [
        &[],
        &["pty"],
        &["pty", "--"],
        &["pty", "/usr/bin/wx"],
        &["--", "/usr/bin/wx"],
        &["tty", "--", "/usr/bin/wx"],
        &["socket", "--no-signals", "--", "/usr/bin/wx"],
    ];
    for words in wrong {
        assert_eq!(parsed(words), Err(Usage), "{words:?}");
    }
    assert_eq!(
        Usage.to_string(),
        "usage: term pty [--no-signals] -- program [argument ...]\n       \
         term socket -- program [argument ...]"
    );
}
