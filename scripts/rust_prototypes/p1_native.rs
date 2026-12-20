//! P1 scalar native control. Built only in an owned generated fixture manifest.
use std::{
    io::{self, BufRead, Write},
    time::Instant,
};
fn speed(_time: f64, _base: f64) -> f64 {
    p1_dependency::value()
        + std::fs::read_to_string("data.txt")
            .unwrap()
            .trim()
            .parse::<f64>()
            .unwrap()
}
fn main() {
    for line in io::stdin().lock().lines() {
        let started = Instant::now();
        let line = line.unwrap();
        let input: Vec<_> = line.split_whitespace().collect();
        if input.len() != 2 {
            println!("ERROR invalid input");
            continue;
        }
        let result = speed(input[0].parse().unwrap(), input[1].parse().unwrap());
        println!(
            "{{\"value\":{result:?},\"pid\":{},\"execute_ns\":{}}}",
            std::process::id(),
            started.elapsed().as_nanos()
        );
        io::stdout().flush().unwrap();
    }
}
