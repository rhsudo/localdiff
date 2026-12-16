use std::ffi::OsString;
use std::path::PathBuf;

pub const USAGE: &str = "\
Usage: localdiff [command] [options]

Commands:
  serve                 Run the server in the foreground (default)
  start, daemon         Start the server as a background daemon
  stop                  Stop the background daemon
  restart               Restart the background daemon
  status                Show daemon status (exit 0 running, 1 stopped)
  logs                  Show the daemon log (default last 50 lines)

Options:
  --config <path>       Config file (default: config/localdiff.toml)
  --ui-dir <dir>        Serve UI from disk (serve/start/restart)
  --lines <n>           Number of log lines for logs (default: 50)
  -f, --follow          Follow the daemon log
  -h, --help            Show this help";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Command {
    #[default]
    Serve,
    Start,
    Stop,
    Restart,
    Status,
    Logs {
        lines: usize,
        follow: bool,
    },
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub command: Command,
    pub config: PathBuf,
    pub ui_dir: Option<PathBuf>,
}

impl Default for Cli {
    fn default() -> Self {
        Self {
            command: Command::Serve,
            config: PathBuf::from("config/localdiff.toml"),
            ui_dir: None,
        }
    }
}

pub fn parse_args<I>(args: I) -> Result<Cli, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut cli = Cli::default();
    let mut command_name: Option<String> = None;
    let mut lines = 50usize;
    let mut follow = false;
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--config") => {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("--config needs a path\n{USAGE}"))?;
                cli.config = PathBuf::from(value);
            }
            Some("--ui-dir") => {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("--ui-dir needs a directory\n{USAGE}"))?;
                cli.ui_dir = Some(PathBuf::from(value));
            }
            Some("--lines") => {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("--lines needs a number\n{USAGE}"))?;
                let parsed = value
                    .to_str()
                    .ok_or_else(|| format!("invalid UTF-8 argument\n{USAGE}"))?
                    .parse::<usize>()
                    .map_err(|_| format!("--lines expects a non-negative integer\n{USAGE}"))?;
                lines = parsed;
            }
            Some("-f") | Some("--follow") => follow = true,
            Some("-h") | Some("--help") => {
                cli.command = Command::Help;
                return Ok(cli);
            }
            Some(
                name @ ("serve" | "start" | "daemon" | "stop" | "restart" | "status" | "logs"),
            ) => {
                if command_name.is_some() {
                    return Err(format!("multiple commands given: {name}\n{USAGE}"));
                }
                command_name = Some(name.to_string());
            }
            Some(other) => return Err(format!("unknown argument: {other}\n{USAGE}")),
            None => return Err(format!("invalid UTF-8 argument\n{USAGE}")),
        }
    }

    cli.command = match command_name.as_deref() {
        None | Some("serve") => Command::Serve,
        Some("start") | Some("daemon") => Command::Start,
        Some("stop") => Command::Stop,
        Some("restart") => Command::Restart,
        Some("status") => Command::Status,
        Some("logs") => Command::Logs { lines, follow },
        Some(other) => return Err(format!("unknown command: {other}\n{USAGE}")),
    };
    Ok(cli)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn empty_args_use_foreground_defaults() {
        let cli = parse_args(args(&[])).unwrap();
        assert_eq!(cli, Cli::default());
        assert_eq!(cli.command, Command::Serve);
        assert_eq!(cli.config, PathBuf::from("config/localdiff.toml"));
        assert_eq!(cli.ui_dir, None);
    }

    #[test]
    fn parses_config_and_ui_dir() {
        let cli = parse_args(args(&["--config", "x.toml", "--ui-dir", "ui/dist"])).unwrap();
        assert_eq!(cli.command, Command::Serve);
        assert_eq!(cli.config, PathBuf::from("x.toml"));
        assert_eq!(cli.ui_dir, Some(PathBuf::from("ui/dist")));
    }

    #[test]
    fn parses_lifecycle_commands() {
        assert_eq!(
            parse_args(args(&["serve"])).unwrap().command,
            Command::Serve
        );
        assert_eq!(
            parse_args(args(&["start", "--config", "x.toml"]))
                .unwrap()
                .command,
            Command::Start
        );
        assert_eq!(
            parse_args(args(&["daemon"])).unwrap().command,
            Command::Start
        );
        assert_eq!(parse_args(args(&["stop"])).unwrap().command, Command::Stop);
        assert_eq!(
            parse_args(args(&["restart"])).unwrap().command,
            Command::Restart
        );
        assert_eq!(
            parse_args(args(&["status"])).unwrap().command,
            Command::Status
        );
        let logs = parse_args(args(&["logs", "--lines", "12", "--follow"])).unwrap();
        assert_eq!(
            logs.command,
            Command::Logs {
                lines: 12,
                follow: true
            }
        );
        assert_eq!(
            parse_args(args(&["--help"])).unwrap().command,
            Command::Help
        );
    }

    #[test]
    fn rejects_missing_values() {
        assert!(
            parse_args(args(&["--config"]))
                .unwrap_err()
                .contains("--config")
        );
        assert!(
            parse_args(args(&["--ui-dir"]))
                .unwrap_err()
                .contains("--ui-dir")
        );
        assert!(
            parse_args(args(&["logs", "--lines"]))
                .unwrap_err()
                .contains("--lines")
        );
        assert!(
            parse_args(args(&["logs", "--lines", "many"]))
                .unwrap_err()
                .contains("--lines")
        );
    }

    #[test]
    fn rejects_unknown_argument_and_multiple_commands() {
        let err = parse_args(args(&["--nope"])).unwrap_err();
        assert!(err.contains("unknown argument"));
        assert!(err.contains(USAGE));
        let err = parse_args(args(&["start", "stop"])).unwrap_err();
        assert!(err.contains("multiple commands"));
    }
}
