#![forbid(unsafe_code)]

mod console;

use std::io::{self, BufWriter, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());
    let result = console::run(std::env::args().skip(1), &mut output)
        .and_then(|status| {
            output.flush()?;
            Ok(status)
        });
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let _ = output.flush();
            eprintln!("voxeldrift: {error}");
            ExitCode::from(1)
        }
    }
}
