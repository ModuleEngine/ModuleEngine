//! A genuinely distinct source implementation; not a runtime parameter of A.
pub fn advance(counter: i64, dependency: i64) -> (i64, i64) {
    let next = counter.checked_add(2).expect("bounded fixture counter");
    (
        next,
        dependency
            .checked_add(next)
            .expect("bounded fixture dependency"),
    )
}
