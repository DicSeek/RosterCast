use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectClient {
    All,
    ClaudeCode,
    Codex,
    OpenCode,
}

impl ConnectClient {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "claude" | "claude-code" | "claudecode" => Ok(Self::ClaudeCode),
            "codex" | "codex-cli" => Ok(Self::Codex),
            "opencode" | "open-code" => Ok(Self::OpenCode),
            other => Err(format!(
                "unknown client '{other}'; expected one of: all, claude-code, codex, opencode"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeOptions {
    pub config: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub listen: Option<String>,
    pub allow_non_loopback: bool,
    pub watch: bool,
    pub no_persist: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOptions {
    pub config: PathBuf,
    pub listen: Option<String>,
    pub allow_non_loopback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectOptions {
    pub config: PathBuf,
    pub client: ConnectClient,
    pub base_url: Option<String>,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsOptions {
    pub data_dir: Option<PathBuf>,
    pub days: usize,
    pub tz_offset_minutes: i32,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowReportOptions {
    pub data_dir: Option<PathBuf>,
    pub log_path: Option<PathBuf>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve(ServeOptions),
    Check(CheckOptions),
    Connect(ConnectOptions),
    Stats(StatsOptions),
    ShadowReport(ShadowReportOptions),
    Help,
    Version,
}

pub fn help_text() -> String {
    format!(
        "model-router-cli {} - Headless OpenAI Responses, Anthropic Messages & Chat model router\n\n\
         USAGE:\n\
         \x20 model-router-cli serve --config <PATH> [--data-dir <DIR>] [--listen <ADDR>] [--allow-non-loopback] [--watch] [--no-persist]\n\
         \x20 model-router-cli check --config <PATH> [--listen <ADDR>] [--allow-non-loopback]\n\
         \x20 model-router-cli connect --config <PATH> [--client <all|claude-code|codex|opencode>] [--base-url <URL>] [--model <MODEL>]\n\
         \x20 model-router-cli stats [--data-dir <DIR>] [--days <N>] [--tz-offset <MINS>] [--json]\n\
         \x20 model-router-cli shadow-report [--data-dir <DIR>] [--log <PATH>] [--json]\n\
         \x20 model-router-cli --help\n\
         \x20 model-router-cli --version\n\n\
         COMMANDS:\n\
         \x20 serve          Validate config, attach persistent state, and run the HTTP/SSE gateway\n\
         \x20 check          Validate config, references, and required secrets without network calls\n\
         \x20 connect        Print ready-to-use client config snippets (Claude Code, Codex, OpenCode)\n\
         \x20 stats          Show persisted 7-day savings, cache hit rate, TTFT speedup, and Bandit stats\n\
         \x20 shadow-report  Analyze Bandit shadow logs and replay forgetting-factor / reward presets\n\n\
         ENVIRONMENT OVERRIDES (for Docker / systemd):\n\
         \x20 ROUTER_CONFIG              Fallback path when --config is omitted\n\
         \x20 ROUTER_DATA_DIR            Persistent state directory (ledger, semantic memory, bandit)\n\
         \x20 ROUTER_LISTEN              Override server.listen (e.g. 0.0.0.0:8787)\n\
         \x20 ROUTER_ALLOW_NON_LOOPBACK  Set to 1/true to opt into non-loopback listen (strong token required)\n\
         \x20 ROUTER_WATCH               Set to 1/true to auto-reload config file changes\n",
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
    parse_args_with_env(args, |k| std::env::var(k).ok())
}

pub fn parse_args_with_env<I, F>(args: I, env_get: F) -> Result<Command, String>
where
    I: IntoIterator<Item = String>,
    F: Fn(&str) -> Option<String>,
{
    let mut iter = args.into_iter();
    let _bin = iter.next();
    let Some(first) = iter.next() else {
        return Err("missing subcommand; run `model-router-cli --help`".to_string());
    };

    match first.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" | "version" => Ok(Command::Version),
        "serve" => parse_serve(iter, &env_get),
        "check" => parse_check(iter, &env_get),
        "connect" => parse_connect(iter, &env_get),
        "stats" => parse_stats(iter, &env_get),
        "shadow-report" => parse_shadow_report(iter, &env_get),
        other => Err(format!(
            "unknown command '{other}'; run `model-router-cli --help`"
        )),
    }
}

fn env_truthy<F: Fn(&str) -> Option<String>>(env_get: &F, key: &str) -> bool {
    env_get(key)
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

fn env_non_empty<F: Fn(&str) -> Option<String>>(env_get: &F, key: &str) -> Option<String> {
    env_get(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn parse_serve<I, F>(mut iter: I, env_get: &F) -> Result<Command, String>
where
    I: Iterator<Item = String>,
    F: Fn(&str) -> Option<String>,
{
    let mut config: Option<PathBuf> = env_non_empty(env_get, "ROUTER_CONFIG").map(PathBuf::from);
    let mut data_dir: Option<PathBuf> =
        env_non_empty(env_get, "ROUTER_DATA_DIR").map(PathBuf::from);
    let mut listen: Option<String> = env_non_empty(env_get, "ROUTER_LISTEN");
    let mut allow_non_loopback = env_truthy(env_get, "ROUTER_ALLOW_NON_LOOPBACK");
    let mut watch = env_truthy(env_get, "ROUTER_WATCH");
    let mut no_persist = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a file path"))?;
                config = Some(PathBuf::from(val));
            }
            val if val.starts_with("--config=") => {
                let p = val.trim_start_matches("--config=");
                if p.is_empty() {
                    return Err("--config= requires a non-empty file path".to_string());
                }
                config = Some(PathBuf::from(p));
            }
            "--data-dir" | "-d" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a directory path"))?;
                data_dir = Some(PathBuf::from(val));
            }
            val if val.starts_with("--data-dir=") => {
                let p = val.trim_start_matches("--data-dir=");
                if p.is_empty() {
                    return Err("--data-dir= requires a non-empty path".to_string());
                }
                data_dir = Some(PathBuf::from(p));
            }
            "--listen" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "flag '--listen' requires an address".to_string())?;
                listen = Some(val);
            }
            val if val.starts_with("--listen=") => {
                let addr = val.trim_start_matches("--listen=");
                if addr.is_empty() {
                    return Err("--listen= requires a non-empty address".to_string());
                }
                listen = Some(addr.to_string());
            }
            "--allow-non-loopback" => allow_non_loopback = true,
            "--watch" => watch = true,
            "--no-persist" => no_persist = true,
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }

    let config = config
        .ok_or_else(|| "missing required `--config <path>` (or ROUTER_CONFIG)".to_string())?;
    Ok(Command::Serve(ServeOptions {
        config,
        data_dir,
        listen,
        allow_non_loopback,
        watch,
        no_persist,
    }))
}

fn parse_check<I, F>(mut iter: I, env_get: &F) -> Result<Command, String>
where
    I: Iterator<Item = String>,
    F: Fn(&str) -> Option<String>,
{
    let mut config: Option<PathBuf> = env_non_empty(env_get, "ROUTER_CONFIG").map(PathBuf::from);
    let mut listen: Option<String> = env_non_empty(env_get, "ROUTER_LISTEN");
    let mut allow_non_loopback = env_truthy(env_get, "ROUTER_ALLOW_NON_LOOPBACK");

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a file path"))?;
                config = Some(PathBuf::from(val));
            }
            val if val.starts_with("--config=") => {
                let p = val.trim_start_matches("--config=");
                if p.is_empty() {
                    return Err("--config= requires a non-empty file path".to_string());
                }
                config = Some(PathBuf::from(p));
            }
            "--listen" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "flag '--listen' requires an address".to_string())?;
                listen = Some(val);
            }
            val if val.starts_with("--listen=") => {
                let addr = val.trim_start_matches("--listen=");
                if addr.is_empty() {
                    return Err("--listen= requires a non-empty address".to_string());
                }
                listen = Some(addr.to_string());
            }
            "--allow-non-loopback" => allow_non_loopback = true,
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }

    let config = config
        .ok_or_else(|| "missing required `--config <path>` (or ROUTER_CONFIG)".to_string())?;
    Ok(Command::Check(CheckOptions {
        config,
        listen,
        allow_non_loopback,
    }))
}

fn parse_connect<I, F>(mut iter: I, env_get: &F) -> Result<Command, String>
where
    I: Iterator<Item = String>,
    F: Fn(&str) -> Option<String>,
{
    let mut config: Option<PathBuf> = env_non_empty(env_get, "ROUTER_CONFIG").map(PathBuf::from);
    let mut client = ConnectClient::All;
    let mut base_url: Option<String> = None;
    let mut model = "auto".to_string();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a file path"))?;
                config = Some(PathBuf::from(val));
            }
            val if val.starts_with("--config=") => {
                let p = val.trim_start_matches("--config=");
                if p.is_empty() {
                    return Err("--config= requires a non-empty file path".to_string());
                }
                config = Some(PathBuf::from(p));
            }
            "--client" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "flag '--client' requires a client name".to_string())?;
                client = ConnectClient::parse(&val)?;
            }
            val if val.starts_with("--client=") => {
                client = ConnectClient::parse(val.trim_start_matches("--client="))?;
            }
            "--base-url" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "flag '--base-url' requires a URL".to_string())?;
                base_url = Some(val);
            }
            val if val.starts_with("--base-url=") => {
                let u = val.trim_start_matches("--base-url=");
                if u.is_empty() {
                    return Err("--base-url= requires a non-empty URL".to_string());
                }
                base_url = Some(u.to_string());
            }
            "--model" | "-m" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a model alias or route/<id>"))?;
                if val.trim().is_empty() {
                    return Err("model must not be empty".to_string());
                }
                model = val.trim().to_string();
            }
            val if val.starts_with("--model=") => {
                let m = val.trim_start_matches("--model=").trim();
                if m.is_empty() {
                    return Err("--model= requires a non-empty model alias".to_string());
                }
                model = m.to_string();
            }
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }

    let config = config
        .ok_or_else(|| "missing required `--config <path>` (or ROUTER_CONFIG)".to_string())?;
    Ok(Command::Connect(ConnectOptions {
        config,
        client,
        base_url,
        model,
    }))
}

fn parse_stats<I, F>(mut iter: I, env_get: &F) -> Result<Command, String>
where
    I: Iterator<Item = String>,
    F: Fn(&str) -> Option<String>,
{
    let mut data_dir: Option<PathBuf> =
        env_non_empty(env_get, "ROUTER_DATA_DIR").map(PathBuf::from);
    let mut days: usize = 7;
    let mut tz_offset_minutes: i32 = 0;
    let mut json = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--data-dir" | "-d" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a directory path"))?;
                data_dir = Some(PathBuf::from(val));
            }
            val if val.starts_with("--data-dir=") => {
                let p = val.trim_start_matches("--data-dir=");
                if p.is_empty() {
                    return Err("--data-dir= requires a non-empty path".to_string());
                }
                data_dir = Some(PathBuf::from(p));
            }
            "--days" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "flag '--days' requires a number".to_string())?;
                days = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --days value '{val}'"))?;
            }
            val if val.starts_with("--days=") => {
                let s = val.trim_start_matches("--days=");
                days = s
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --days value '{s}'"))?;
            }
            "--tz-offset" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "flag '--tz-offset' requires minutes (e.g. 480)".to_string())?;
                tz_offset_minutes = val
                    .parse::<i32>()
                    .map_err(|_| format!("invalid --tz-offset value '{val}'"))?;
            }
            val if val.starts_with("--tz-offset=") => {
                let s = val.trim_start_matches("--tz-offset=");
                tz_offset_minutes = s
                    .parse::<i32>()
                    .map_err(|_| format!("invalid --tz-offset value '{s}'"))?;
            }
            "--json" => json = true,
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }

    Ok(Command::Stats(StatsOptions {
        data_dir,
        days: days.clamp(1, 31),
        tz_offset_minutes,
        json,
    }))
}

fn parse_shadow_report<I, F>(mut iter: I, env_get: &F) -> Result<Command, String>
where
    I: Iterator<Item = String>,
    F: Fn(&str) -> Option<String>,
{
    let mut data_dir: Option<PathBuf> =
        env_non_empty(env_get, "ROUTER_DATA_DIR").map(PathBuf::from);
    let mut log_path: Option<PathBuf> = None;
    let mut json = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--data-dir" | "-d" => {
                let val = iter
                    .next()
                    .ok_or_else(|| format!("flag '{arg}' requires a directory path"))?;
                data_dir = Some(PathBuf::from(val));
            }
            val if val.starts_with("--data-dir=") => {
                let p = val.trim_start_matches("--data-dir=");
                if p.is_empty() {
                    return Err("--data-dir= requires a non-empty path".to_string());
                }
                data_dir = Some(PathBuf::from(p));
            }
            "--log" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "flag '--log' requires a file path".to_string())?;
                log_path = Some(PathBuf::from(val));
            }
            val if val.starts_with("--log=") => {
                let p = val.trim_start_matches("--log=");
                if p.is_empty() {
                    return Err("--log= requires a non-empty path".to_string());
                }
                log_path = Some(PathBuf::from(p));
            }
            "--json" => json = true,
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }

    Ok(Command::ShadowReport(ShadowReportOptions {
        data_dir,
        log_path,
        json,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn parses_serve_and_check_with_docker_flags() {
        let cmd = parse_args_with_env(
            [
                "model-router-cli",
                "serve",
                "--config",
                "examples/mock.toml",
                "--data-dir",
                "/data",
                "--listen",
                "0.0.0.0:8787",
                "--allow-non-loopback",
                "--watch",
            ]
            .map(String::from),
            no_env,
        )
        .unwrap();
        assert_eq!(
            cmd,
            Command::Serve(ServeOptions {
                config: PathBuf::from("examples/mock.toml"),
                data_dir: Some(PathBuf::from("/data")),
                listen: Some("0.0.0.0:8787".into()),
                allow_non_loopback: true,
                watch: true,
                no_persist: false,
            })
        );

        let cmd2 = parse_args_with_env(
            ["model-router-cli", "check", "--config=a.toml"].map(String::from),
            no_env,
        )
        .unwrap();
        assert_eq!(
            cmd2,
            Command::Check(CheckOptions {
                config: PathBuf::from("a.toml"),
                listen: None,
                allow_non_loopback: false,
            })
        );
    }

    #[test]
    fn parses_env_overrides_for_container_execution() {
        let env = |k: &str| match k {
            "ROUTER_CONFIG" => Some("/config/config.toml".into()),
            "ROUTER_DATA_DIR" => Some("/data".into()),
            "ROUTER_LISTEN" => Some("0.0.0.0:8787".into()),
            "ROUTER_ALLOW_NON_LOOPBACK" => Some("true".into()),
            "ROUTER_WATCH" => Some("1".into()),
            _ => None,
        };
        let cmd =
            parse_args_with_env(["model-router-cli", "serve"].map(String::from), env).unwrap();
        assert_eq!(
            cmd,
            Command::Serve(ServeOptions {
                config: PathBuf::from("/config/config.toml"),
                data_dir: Some(PathBuf::from("/data")),
                listen: Some("0.0.0.0:8787".into()),
                allow_non_loopback: true,
                watch: true,
                no_persist: false,
            })
        );
    }

    #[test]
    fn parses_connect_stats_and_shadow_report() {
        let c = parse_args_with_env(
            [
                "model-router-cli",
                "connect",
                "--config=c.toml",
                "--client=claude-code",
                "--model",
                "route/work",
                "--base-url",
                "http://127.0.0.1:9000",
            ]
            .map(String::from),
            no_env,
        )
        .unwrap();
        assert_eq!(
            c,
            Command::Connect(ConnectOptions {
                config: PathBuf::from("c.toml"),
                client: ConnectClient::ClaudeCode,
                base_url: Some("http://127.0.0.1:9000".into()),
                model: "route/work".into(),
            })
        );

        let s = parse_args_with_env(
            [
                "model-router-cli",
                "stats",
                "--days=14",
                "--tz-offset=480",
                "--json",
            ]
            .map(String::from),
            no_env,
        )
        .unwrap();
        assert_eq!(
            s,
            Command::Stats(StatsOptions {
                data_dir: None,
                days: 14,
                tz_offset_minutes: 480,
                json: true,
            })
        );

        let r = parse_args_with_env(
            [
                "model-router-cli",
                "shadow-report",
                "--log",
                "/tmp/shadow.jsonl",
            ]
            .map(String::from),
            no_env,
        )
        .unwrap();
        assert_eq!(
            r,
            Command::ShadowReport(ShadowReportOptions {
                data_dir: None,
                log_path: Some(PathBuf::from("/tmp/shadow.jsonl")),
                json: false,
            })
        );
    }

    #[test]
    fn parses_version_and_help() {
        assert_eq!(
            parse_args_with_env(["model-router-cli", "--version"].map(String::from), no_env)
                .unwrap(),
            Command::Version
        );
        assert_eq!(
            parse_args_with_env(["model-router-cli", "--help"].map(String::from), no_env).unwrap(),
            Command::Help
        );
    }
}
