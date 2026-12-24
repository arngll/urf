// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use interop::lsockemud as support;

#[test]
fn every_program_built_with_libax25_needs_it_alone_and_runs_with_librax25_preloaded() {
    let linked = support::linked_programs();
    assert_eq!(linked.ax25_libraries, BTreeMap::from([("libax25.so.0".to_owned(), 45)]));
    assert_eq!(
        linked.needing_none,
        ["bin/axgetput", "bin/bget", "bin/bput", "bin/fpacmd5", "sbin/fpaccfg", "sbin/ttylinkd"]
    );
    assert_eq!(support::preload(), Some(support::librax25().join("librax25.so")));
}
