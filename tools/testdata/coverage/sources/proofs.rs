#[kani::proof]
fn answer_is_even() {
    assert!(crate::answer() % 2 == 0);
}
