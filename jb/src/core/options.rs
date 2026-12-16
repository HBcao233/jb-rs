use std::borrow::Cow;
use std::env::Args;
use std::fs;
use std::io;

use tracing::trace;

/// crawler options.
#[derive(Default, Clone, Debug)]
pub struct Options {
    pub info_only: bool,
    pub video_only: bool,
    pub audio_only: bool,
    pub cookies: Vec<(String, String)>,
    pub quality: Option<String>,
    pub keep_temps: bool,
    pub allow_pcdn: bool,
}

pub struct OptionsParser {
    args: Args,
    options: Options,
    audio_only_arg: Option<String>,
    video_only_arg: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Print help.")]
    PrintHelp,
    #[error("Too more args, try to remove \"{more}\".")]
    TooMoreArgs { more: String },
    #[error("Unknown option `{0}`")]
    UnknownOption(String),
    #[error("\"{current}\" must be followed by a value.")]
    NeedFollowValue { current: String },
    #[error("reading file `{file_name}` failed: {error}")]
    ReadFileError { file_name: String, error: io::Error },
    #[error("option `{option1}` and `{option2}` are conflict, try to remove one.")]
    OptionConflict { option1: String, option2: String },
}

impl OptionsParser {
    pub fn new(args: Args) -> Self {
        Self {
            args,
            options: Options::default(),
            audio_only_arg: None,
            video_only_arg: None,
        }
    }

    pub fn parse(mut self) -> Result<(Option<String>, Options), Error> {
        self.args.next();

        let mut input = None;

        while let Some(arg) = self.args.next() {
            if arg.starts_with('-') {
                self.parse_option(&arg)?;
            } else {
                if input.is_some() {
                    return Err(Error::TooMoreArgs { more: arg });
                } else {
                    input = Some(arg);
                }
            }
        }

        Ok((input, self.options))
    }

    pub fn parse_option(&mut self, arg: &str) -> Result<(), Error> {
        match arg {
            "-h" | "--help" => return Err(Error::PrintHelp),
            "-i" | "--info" | "--info-only" => {
                self.options.info_only = true;
            }
            "-c" | "--cookie" | "--cookies" => {
                let cookie = self.parse_next(arg)?;

                self.parse_cookie_option(&cookie)?;
            }
            "-q" | "--quality" => {
                let quality = self.parse_next(arg)?;

                self.options.quality = Some(quality);
            }
            "--keep-temps" => {
                self.options.keep_temps = true;
            }
            "--allow-pcdn" => {
                self.options.allow_pcdn = true;
            }
            "-v" | "--video" | "--video-only" => {
                if let Some(arg1) = &self.audio_only_arg {
                    return Err(Error::OptionConflict {
                        option1: arg1.to_string(),
                        option2: arg.to_string(),
                    });
                }
                self.options.video_only = true;
                self.video_only_arg = Some(arg.to_string());
            }
            "-a" | "--audio" | "--audio-only" => {
                if let Some(arg2) = &self.video_only_arg {
                    return Err(Error::OptionConflict {
                        option1: arg.to_string(),
                        option2: arg2.to_string(),
                    });
                }
                self.options.audio_only = true;
                self.audio_only_arg = Some(arg.to_string());
            }
            &_ => {
                return Err(Error::UnknownOption(arg.to_string()));
            }
        }

        Ok(())
    }

    fn parse_cookie_option(&mut self, cookie: &str) -> Result<(), Error> {
        let cookies = if cookie.contains('=') {
            Cow::Borrowed(cookie)
        } else {
            trace!("Read cookie file: `{cookie}`");
            match fs::read_to_string(cookie) {
                Ok(text) => Cow::Owned(text),
                Err(error) => {
                    return Err(Error::ReadFileError {
                        file_name: cookie.to_string(),
                        error,
                    });
                }
            }
        };
        let cookies = cookies.trim();
        let cookies = parse_cookies(cookies);
        trace!(?cookies, "Use cookies");

        self.options.cookies = cookies;
        Ok(())
    }

    fn parse_next(&mut self, current: &str) -> Result<String, Error> {
        match self.args.next() {
            Some(next) if !next.is_empty() => Ok(next),
            _ => Err(Error::NeedFollowValue {
                current: current.to_string(),
            }),
        }
    }
}

fn parse_cookies(cookies: &str) -> Vec<(String, String)> {
    cookies
        .split(";")
        .filter_map(|c| {
            let mut parts = c.trim().splitn(2, '=');
            if let (Some(key), Some(value)) = (parts.next(), parts.next()) {
                Some((key.trim().to_string(), value.trim().to_string()))
            } else {
                None
            }
        })
        .collect()
}
