//! A separate source implementation, used unchanged by every process topology.
pub fn advance(counter: i64, dependency: i64) -> (i64, i64) {
    (counter + 1, dependency + 1)
}
