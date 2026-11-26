use std::io::{BufRead, stdin};

use betake_machine::known_time_zone;

fn main() {
    let names: Vec<String> = stdin().lock().lines().map_while(Result::ok).collect();
    let refused: Vec<&String> = names.iter().filter(|name| !known_time_zone(name)).collect();
    for name in &refused {
        println!("refused {name}");
    }
    println!(
        "{} of {} names known",
        names.len() - refused.len(),
        names.len()
    );
}
