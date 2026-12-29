// SPDX-License-Identifier: ISC

use super::*;

static STATION: Section = Section { keys: &[key("callsign", Type::Value)] };

static ROOT: Section = Section {
    keys: &[key("station", Type::Block(&STATION)), key("peers", Type::Table(values(1)))],
};

fn audited(source: &str) -> Result<(), Mismatches> {
    audit(source, &source.parse().unwrap(), &ROOT)
}

static NEIGHBOR: Section = Section { keys: &[key("via", Type::Value)] };

static ENTRIES: Section = Section {
    keys: &[with(
        "neighbor",
        Type::Entries(&NEIGHBOR),
        Args { positional: Positional::Exactly(1), properties: &["mode"] },
    )],
};

#[test]
fn an_entry_repeats_and_takes_a_block_or_none() {
    let audited = |source: &str| audit(source, &source.parse().unwrap(), &ENTRIES);
    let both = "neighbor \"W1AW\" mode=\"vc\"\nneighbor \"N7LEM\" {\n    via \"RELAY\"\n}\n";
    assert_eq!(audited(both), Ok(()));
    assert_eq!(
        audited("neighbor \"N7LEM\" {\n    vie \"RELAY\"\n}\n"),
        Err(Mismatches(vec![
            "line 2: unknown key \"vie\" in neighbor (did you mean \"via\"?)".into()
        ]))
    );
}

#[test]
fn a_table_takes_the_names_the_operator_gives_each_with_its_values() {
    assert_eq!(audited("peers {\n    \"NJ7P\" \"v22\"\n    \"TM-D710\" \"v20\"\n}\n"), Ok(()));
    assert_eq!(
        audited(
            "peers {\n    \"NJ7P\"\n    \"W1AW\" \"v22\" \"v20\"\n    \"K1ABC\" \"v20\" { x 1 }\n}\n"
        ),
        Err(Mismatches(vec![
            "line 2: \"NJ7P\" in peers takes 1 value, got 0".into(),
            "line 3: \"W1AW\" in peers takes 1 value, got 2".into(),
            "line 4: \"K1ABC\" in peers takes a value, not a block".into(),
        ]))
    );
}

#[test]
fn every_mismatch_is_named_in_document_order() {
    let refused =
        audited("station {\n    calsign \"N7LEM\"\n}\nstation {}\npeer {}\n").unwrap_err();
    assert_eq!(
        refused.to_string(),
        "configuration does not match the schema:\n  \
         line 2: unknown key \"calsign\" in station (did you mean \"callsign\"?)\n  \
         line 4: \"station\" is already configured at the top level\n  \
         line 5: unknown key \"peer\" at the top level (did you mean \"peers\"?)"
    );
}

#[test]
fn a_key_written_where_it_does_not_belong_is_named_with_where_it_does() {
    let source = "station {\n    peers {}\n    aprs {}\n}\ndigipeat {}\n";
    let elsewhere = [
        Elsewhere { is: |key| key == "digipeat", note: "digipeating is packetd's" },
        Elsewhere { is: |key| key == "aprs", note: "APRS is aprsd's" },
    ];
    assert_eq!(
        audit_noting(source, &source.parse().unwrap(), &ROOT, &elsewhere),
        Err(Mismatches(vec![
            "line 2: unknown key \"peers\" in station".into(),
            "line 3: unknown key \"aprs\" in station (APRS is aprsd's)".into(),
            "line 5: unknown key \"digipeat\" at the top level (digipeating is packetd's)".into(),
        ]))
    );
}
