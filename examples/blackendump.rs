//! Debug tool: format each input line like black and print the result.
use std::io::Read;
fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    for line in input.split('\n') {
        match ansible_lint::pyfmt::blacken(line.trim_start()) {
            Ok(s) => println!("OK  {s}"),
            Err(_) => println!("ERR"),
        }
    }
}
