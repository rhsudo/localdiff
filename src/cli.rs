use std::ffi::OsString;
use std::path::PathBuf;

pub const USAGE: &str = "Usage: localdiff [--config <path>] [--ui-dir <dir>]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub config: PathBuf,
    pub ui_dir: Option<PathBuf>,
}

impl Default for Cli {
    fn default() -> Self {
        Self {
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
            Some(other) => return Err(format!("unknown argument: {other}\n{USAGE}")),
            None => return Err(format!("invalid UTF-8 argument\n{USAGE}")),
        }
    }
    Ok(cli)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn empty_args_use_defaults() {
        let cli = parse_args(args(&[])).unwrap();
        assert_eq!(cli, Cli::default());
        assert_eq!(cli.config, PathBuf::from("config/localdiff.toml"));
        assert_eq!(cli.ui_dir, None);
    }

    #[test]
    fn parses_config_and_ui_dir() {
        let cli = parse_args(args(&["--config", "x.toml", "--ui-dir", "ui/dist"])).unwrap();
        assert_eq!(cli.config, PathBuf::from("x.toml"));
        assert_eq!(cli.ui_dir, Some(PathBuf::from("ui/dist")));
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
    }

    #[test]
    fn rejects_unknown_argument() {
        let err = parse_args(args(&["--nope"])).unwrap_err();
        assert!(err.contains("unknown argument"));
        assert!(err.contains(USAGE));
    }
}
