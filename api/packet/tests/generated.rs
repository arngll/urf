// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

struct Protocol {
    name: &'static str,
    service: &'static str,
    failure: &'static str,
    ending: &'static str,
    source: &'static str,
    data: &'static str,
    parts: &'static [&'static str],
}

const PROTOCOLS: [Protocol; 4] = [
    Protocol {
        name: "ax25",
        service: "Ax25",
        failure: "NotConnected",
        ending: "Ended",
        source: "Address",
        data: "Data",
        parts: &["calls", "packets", "reset", "drops", "asks"],
    },
    Protocol {
        name: "netrom",
        service: "Netrom",
        failure: "NotConnected",
        ending: "Ended",
        source: "packet.v1.ax25.Address",
        data: "bytes",
        parts: &["calls", "packets", "through"],
    },
    Protocol {
        name: "rose",
        service: "Rose",
        failure: "Cleared",
        ending: "Cleared",
        source: "Station",
        data: "bytes",
        parts: &["calls", "clear", "qualified", "reset", "interrupt"],
    },
    Protocol {
        name: "arngll",
        service: "Arngll",
        failure: "",
        ending: "",
        source: "",
        data: "",
        parts: &["packets"],
    },
];

impl Protocol {
    fn expand(&self, template: &str) -> String {
        template
            .lines()
            .filter_map(|line| self.keep(line))
            .map(|line| line + "\n")
            .collect::<String>()
            .replace("{Service}", self.service)
            .replace("{protocol}", self.name)
            .replace("{Failure}", self.failure)
            .replace("{Ending}", self.ending)
            .replace("{Source}", self.source)
            .replace("{Data}", self.data)
    }

    fn keep(&self, line: &str) -> Option<String> {
        let Some((part, rest)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) else {
            return Some(line.to_owned());
        };
        self.parts.contains(&part).then(|| rest.to_owned())
    }

    fn definition(&self) -> String {
        let own = generic(&format!("{}.proto", self.name));
        let mut whole = own.clone() + &self.expand(&generic("endpoint.proto.in"));
        if self.parts.contains(&"calls") {
            whole += &self.expand(&generic("call.proto.in"));
            whole += &option_names(&own);
        }
        whole
    }
}

fn option_names(own: &str) -> String {
    let options = own
        .lines()
        .skip_while(|line| *line != "message Option {")
        .skip(2)
        .take_while(|line| line.trim() != "}")
        .map(|line| {
            let (field, number) = line.split(';').next().unwrap().split_once('=').unwrap();
            let name = field.split_whitespace().last().unwrap().to_uppercase();
            format!("  OPTION_NAME_{name} = {};\n", number.trim())
        });
    format!(
        "\nenum OptionName {{\n  OPTION_NAME_UNSPECIFIED = 0;\n{}}}\n",
        options.collect::<String>()
    )
}

fn directory(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

fn generic(file: &str) -> String {
    fs::read_to_string(directory("generic").join(file)).unwrap()
}

#[test]
fn each_protocols_definition_is_what_the_generic_ones_make() {
    for protocol in PROTOCOLS {
        let path = directory("proto/packet/v1").join(format!("{}.proto", protocol.name));
        let definition = protocol.definition();
        if std::env::var_os("PACKET_GENERATE").is_some() {
            fs::write(&path, &definition).unwrap();
        }
        let checked_in = fs::read_to_string(&path).unwrap_or_default();
        assert!(
            checked_in == definition,
            "{} is out of date: run PACKET_GENERATE=1 cargo test -p packet --test generated",
            path.display()
        );
    }
}

#[test]
fn every_template_part_is_some_protocols_and_not_every_ones() {
    let known: BTreeSet<_> = PROTOCOLS.iter().flat_map(|p| p.parts).copied().collect();
    let used: BTreeSet<_> = ["endpoint.proto.in", "call.proto.in"]
        .iter()
        .flat_map(|file| generic(file).lines().map(str::to_owned).collect::<Vec<_>>())
        .filter_map(|l| Some(l.strip_prefix('[')?.split_once(']')?.0.to_owned()))
        .collect();
    assert_eq!(used, known.iter().map(|&part| part.to_owned()).collect());
}

#[test]
fn the_option_names_are_the_options() {
    assert_eq!(
        option_names(
            "message Option {\n  oneof value {\n    a.B t1 = 6;  // = 2\n    uint32 n2 = 5;\n  }\n}\n"
        ),
        "\nenum OptionName {\n  OPTION_NAME_UNSPECIFIED = 0;\n  OPTION_NAME_T1 = 6;\n  OPTION_NAME_N2 = 5;\n}\n"
    );
}
