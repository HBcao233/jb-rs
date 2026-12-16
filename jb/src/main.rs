//! jb cli.

mod bili;
mod core;
mod utils;

use std::env;
use std::io;
use std::path::PathBuf;

use tokio::runtime;

use crate::core::options::{Options, OptionsParser};
use crate::core::{align_left, padding_left, terminal_width};
use crate::core::{curl, ffmpeg};

const NC: &str = "\x1b[0m";
const RED: &str = "\x1b[1;31m";
const GREEN: &str = "\x1b[1;32m";
const BLUE: &str = "\x1b[1;34m";
const CYAN: &str = "\x1b[36m";
// const YELLOW: &str = "\x1b[1;33m";

fn home_dir() -> Option<PathBuf> {
    Some(env::home_dir()?.join(".jb"))
}

async fn async_main() -> i32 {
    let (input, options) = match OptionsParser::new(env::args()).parse() {
        Ok((input, options)) => (input, options),
        Err(e) => {
            match e {
                core::options::Error::PrintHelp => {
                    print_help();
                }
                core::options::Error::ReadFileError { file_name, error } => {
                    if error.kind() == io::ErrorKind::NotFound {
                        eprintln!(
                            "{RED}error{NC}: cookie file \"{file_name}\" not found.\n\
                            \n\
                            {BLUE}note{NC}: cookie string without char '=' will be treated as filename."
                        );
                    } else {
                        eprintln!("{RED}error{NC}: reading file failed: {error}");
                    }
                }
                _ => {
                    eprintln!("{RED}error{NC}: {e}");
                }
            }
            return 1;
        }
    };

    let Some(input) = input else {
        eprintln!(
            "{RED}error{NC}: url not found.\n\n\
             {BLUE}note{NC}: run `jb -h` for help"
        );
        return 1;
    };

    match bili::crawler_bili(&input, &options).await {
        Ok(matched) => {
            if matched {
                return 0;
            }
        }
        Err(e) => return e,
    };

    eprintln!("{RED}error{NC}: Unsupported url: \"{input}\".");
    1
}

fn main() {
    use tracing_subscriber::{EnvFilter, fmt, prelude::*};

    let layer = fmt::layer().without_time();
    tracing_subscriber::registry()
        .with(layer)
        .with(EnvFilter::from_default_env())
        .init();

    runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async_main());
}

fn print_help() {
    eprintln!(
        "\
{GREEN}Usage{NC}: jb [Options] <url>

{BLUE}Options{NC}:
  -c cookie, --cookie cookie      Use cookie
  -i, --info-only                 Only show infomation, no download.
  -a, --audio-only                Only download audio stream.
  -v, --video-only                Only download video stream.
  -h, --help                      Show this message.
  -q, --quality                   Choose quality of video.
  --keep-temps                    Do not delete the temporary files.
  --allow-pcdn                    Allows to using PCDN links to download.

{BLUE}tip{NC}: set environment variable `RUST_LOG=log` to enable verbose.
"
    );
}
