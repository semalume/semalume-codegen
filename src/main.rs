use std::io::Write;
use std::path::PathBuf;

use semalume_codegen::{generate, load_request};

fn usage() -> ! {
    eprintln!(
        "usage: semalume-codegen <command> [options]\n\
         commands:\n\
           generate --grammar G --classification C [--language ID] [--languages-dir DIR] [--no-embedded] [--output FILE]\n\
           version"
    );
    std::process::exit(64);
}

struct Args {
    values: std::collections::HashMap<String, String>,
    flags: std::collections::HashSet<String>,
}

impl Args {
    fn parse(rest: Vec<String>) -> Self {
        let mut values = std::collections::HashMap::new();
        let mut flags = std::collections::HashSet::new();
        let mut iter = rest.into_iter();
        while let Some(arg) = iter.next() {
            let Some(name) = arg.strip_prefix("--") else {
                usage();
            };
            if name == "no-embedded" {
                flags.insert(name.to_string());
                continue;
            }
            let value = match iter.next() {
                Some(value) => value,
                None => usage(),
            };
            values.insert(name.to_string(), value);
        }
        Self { values, flags }
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    fn require(&self, name: &str) -> &str {
        match self.get(name) {
            Some(value) => value,
            None => {
                eprintln!("missing --{name}");
                usage();
            }
        }
    }

    fn has(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let Some(command) = arguments.next() else {
        usage();
    };
    match command.as_str() {
        "version" => {
            println!("{}", env!("CARGO_PKG_VERSION"));
        }
        "generate" | "--help" | "-h" | "help" => {
            if command != "generate" {
                usage();
            }
            let args = Args::parse(arguments.collect());
            if let Err(error) = run_generate(&args) {
                eprintln!("error: {error}");
                std::process::exit(1);
            }
        }
        _ => usage(),
    }
}

fn run_generate(args: &Args) -> Result<(), semalume_codegen::CodegenError> {
    let grammar_path = PathBuf::from(args.require("grammar"));
    let classification_path = PathBuf::from(args.require("classification"));
    let languages_dir = args.get("languages-dir").map(PathBuf::from);
    let request = load_request(
        &grammar_path,
        &classification_path,
        args.get("language"),
        languages_dir.as_deref(),
        !args.has("no-embedded"),
    )?;
    let source = generate(&request)?;
    match args.get("output") {
        Some(path) => {
            std::fs::write(PathBuf::from(path), source)?;
        }
        None => {
            let mut stdout = std::io::stdout();
            stdout.write_all(source.as_bytes())?;
            stdout.flush()?;
        }
    }
    Ok(())
}
