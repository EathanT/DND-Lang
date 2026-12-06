#[path = "lang/lang.rs"]
mod lang;

#[path = "interpreter/interpreter.rs"]
mod interpreter;

use interpreter::Dndi;
use std::env;
use std::fs;
use std::process;

fn main() {
    let mut debug = false;
    let mut paths: Vec<String> = Vec::new();

    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--debug" | "-d" => debug = true,
            _ => paths.push(arg),
        }
    }

    if paths.len() != 1 {
        eprintln!("Usage: cargo run -- [--debug] <program.dnd>");
        process::exit(1);
    }

    let filename = &paths[0];

    let source = match fs::read_to_string(filename) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("Could not read {}: {}", filename, error);
            process::exit(1);
        }
    };

    let mut interpreter = Dndi::new(debug);

    let result = interpreter
        .interpret_source(&source)
        .and_then(|()| interpreter.format_state());

    match result {
        Ok(state) => {
            println!("Program executed successfully!");

            println!("{}", state);
        }
        Err(error) => {
            eprintln!("Interpreter error: {}", error);
            process::exit(1);
        }
    }
}
