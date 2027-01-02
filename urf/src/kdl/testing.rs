// SPDX-License-Identifier: ISC

use proptest::prelude::*;

fn node(names: &'static str) -> impl Strategy<Value = String> {
    let name = prop_oneof![3 => names, 1 => "[a-zA-Z_][a-zA-Z0-9_-]{0,15}"];
    let argument = prop_oneof![
        r#""[a-zA-Z0-9_ ./-]{0,16}""#,
        any::<i64>().prop_map(|n| n.to_string()),
        any::<bool>().prop_map(|b| format!("#{b}")),
    ];
    (name, prop::collection::vec(argument, 0..=5))
        .prop_map(|(name, arguments)| format!("{name} {}", arguments.join(" ")))
}

pub fn text_or_document(
    node_names: &'static str,
    child_names: &'static str,
) -> impl Strategy<Value = String> {
    let block = prop::collection::vec(node(child_names), 0..=3);
    let line = (node(node_names), block).prop_map(|(node, children)| {
        if children.is_empty() {
            format!("{node}\n")
        } else {
            format!("{node} {{\n{}\n}}\n", children.join("\n"))
        }
    });
    let document = prop::collection::vec(line, 1..=5).prop_map(|lines| lines.concat());
    prop_oneof!["(?s:.*)", document]
}
