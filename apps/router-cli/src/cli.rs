use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve { config: PathBuf },
    Check { config: PathBuf },
    Help,
    Version,
}

pub fn help_text() -> String {
    format!(
        "model-router-cli {} - Local OpenAI Responses & Anthropic Messages model router\n\n\
         USAGE:\n\
         \x20 model-router-cli serve --config <PATH>\n\
         \x20 model-router-cli check --config <PATH>\n\
         \x20 model-router-cli --help\n\
         \x20 model-router-cli --version\n\n\
         COMMANDS:\n\
         \x20 serve   Validate config and start loopback HTTP gateway\n\
         \x20 check   Validate config, references, and required env vars without network calls\n",
        env!("CARGO_PKG_VERSION")
    )
}

pub fn version_text() -> String {
    format!("model-router-cli {}", env!("CARGO_PKG_VERSION"))
}

pub fn parse_args<I>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let _bin = iter.next();
    let Some(first) = iter.next() else {
        return Err("missing subcommand; run `model-router-cli --help`".to_string());
    };

    match first.as_str() {
        "-h" | "--help" => Ok(Command::Help),
        "-V" | "--version" => Ok(Command::Version),
        "serve" => {
            let config = parse_config_flag(iter)?;
            Ok(Command::Serve { config })
        }
        "check" => {
            let config = parse_config_flag(iter)?;
            Ok(Command::Check { config })
        }
        other => Err(format!(
            "unknown command '{other}'; run `model-router-cli --help`"
        )),
    }
}

fn parse_config_flag<I>(mut iter: I) -> Result<PathBuf, String>
where
    I: Iterator<Item = String>,
{
    let mut config_path: Option<PathBuf> = None;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a file path"))?;
                config_path = Some(PathBuf::from(val));
            }
            val if val.starts_with("--config=") => {
                let p = val.trim_start_matches("--config=");
                if p.is_empty() {
                    return Err("--config= requires a non-empty file path".to_string());
                }
                config_path = Some(PathBuf::from(p));
            }
            "-h" | "--help" => {
                return Err(help_text());
            }
            other => {
                return Err(format!("unexpected argument '{other}'"));
            }
        }
    }
    config_path.ok_or_else(|| "missing required `--config <path>` argument".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_serve_and_check() {
        let cmd = parse_args(
            [
                "model-router-cli",
                "serve",
                "--config",
                "examples/mock.toml",
            ]
            .map(String::from),
        )
        .unwrap();
        assert_eq!(
            cmd,
            Command::Serve {
                config: PathBuf::from("examples/mock.toml")
            }
        );

        let cmd2 =
            parse_args(["model-router-cli", "check", "--config=a.toml"].map(String::from)).unwrap();
        assert_eq!(
            cmd2,
            Command::Check {
                config: PathBuf::from("a.toml")
            }
        );
    }

    #[test]
    fn parses_version_and_help() {
        assert_eq!(
            parse_args(["model-router-cli", "--version"].map(String::from)).unwrap(),
            Command::Version
        );
        assert_eq!(
            parse_args(["model-router-cli", "--help"].map(String::from)).unwrap(),
            Command::Help
        );
    }
}
