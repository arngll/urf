#[test]
fn ready_under_loom() {
    loom::model(|| assert!(super::wire::ready()));
}
