#[path = "lang/lang.rs"]
mod lang;

#[path = "interpreter/interpreter.rs"]
mod interpreter;

use interpreter::Dndi;
use std::env;
use std::fs;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() != 2 {
        eprintln!("Usage: cargo run -- <program.dnd>");
        process::exit(1);
    }

    let filename = &args[1];

    let source = match fs::read_to_string(filename) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("Could not read {}: {}", filename, error);
            process::exit(1);
        }
    };

    let mut interpreter = Dndi::new();

    match interpreter.interpret_source(&source) {
        Ok(()) => {
            println!("Program executed successfully!");

            println!("{}", interpreter.format_state());
        }
        Err(error) => {
            eprintln!("Interpreter error: {:?}", error);
            process::exit(1);
        }
    }
}
