//! Write the invented dataset at one of its sizes into a directory:
//!
//!     cargo run --example invented-dataset -- typical /tmp/typical
//!
//! `docs/invented-dataset.md` says what is in it and how to run an executable
//! against it.

#[path = "../tests/invented/mod.rs"]
mod invented;

use std::io;
use std::path::Path;
use std::process::ExitCode;

use invented::Size;

fn main() -> ExitCode {
    let asked: Vec<String> = std::env::args().skip(1).collect();
    let [size, directory] = asked.as_slice() else {
        eprintln!("usage: invented-dataset small|typical|large <new directory>");
        return ExitCode::from(2);
    };
    let Some(size) = Size::ALL.into_iter().find(|known| known.name() == size) else {
        eprintln!("there is no size {size}; the sizes are small, typical and large");
        return ExitCode::from(2);
    };
    if let Err(error) = write(size, Path::new(directory)) {
        eprintln!("writing {directory}: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn write(size: Size, directory: &Path) -> io::Result<()> {
    std::fs::create_dir(directory)?;
    let directory = directory.canonicalize()?;
    invented::fill(size, &directory, &directory)
}
