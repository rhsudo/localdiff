//! Cross-platform (Linux/macOS) daemon lifecycle: background start, PID file, status, stop, restart, logs.
//!
//! The daemon is a detached copy of this binary running `serve` in a new session (`setsid`).
//! Its PID is written to `<data_dir>/localdiff.pid` and held under an exclusive `flock`;
//! logs go to `<data_dir>/logs/localdiff.log`. There is no dependency on systemd/launchd.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::cli::Cli;
use crate::config::Config;

#[cfg(unix)]
use std::os::unix::io::AsRawFd;
#[cfg(unix)]
use std::os::unix::process::CommandExt;

pub const DAEMON_CHILD_ENV: &str = "LOCALDIFF_DAEMON_CHILD";
const PID_FILE_NAME: &str = "localdiff.pid";
const LOG_FILE_NAME: &str = "localdiff.log";
const START_TIMEOUT: Duration = Duration::from_secs(20);
// Actix gets 5 s for graceful HTTP shutdown, then ActorTree shutdown gets the
// remaining budget for runner children (up to 6.5 s each). 45 s is a safe backstop.
const STOP_TIMEOUT: Duration = Duration::from_secs(45);

pub fn pid_path(config: &Config) -> PathBuf {
    config.server.data_dir.join(PID_FILE_NAME)
}

pub fn log_path(config: &Config) -> PathBuf {
    config.server.data_dir.join("logs").join(LOG_FILE_NAME)
}

pub fn daemon_child_requested() -> bool {
    std::env::var_os(DAEMON_CHILD_ENV).is_some()
}

/// Guard holding the daemon PID file lock; removing the guard removes the PID file.
pub struct PidFile {
    path: PathBuf,
    _file: File,
    pid: u32,
}

impl PidFile {
    pub fn acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("opening PID file {}", path.display()))?;
        if let Err(err) = try_lock_exclusive(&file) {
            if is_lock_busy(&err) {
                let existing = read_pid(path)
                    .map(|pid| format!(" (pid {pid})"))
                    .unwrap_or_default();
                bail!("localdiff is already running{existing}");
            }
            return Err(err).with_context(|| format!("locking PID file {}", path.display()));
        }
        let pid = std::process::id();
        file.set_len(0)
            .with_context(|| format!("truncating {}", path.display()))?;
        file.seek(SeekFrom::Start(0))?;
        writeln!(file, "{pid}")?;
        file.flush()?;
        Ok(Self {
            path: path.to_path_buf(),
            _file: file,
            pid,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }
}

impl Drop for PidFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        // `file` drops afterwards, releasing the flock.
    }
}

fn read_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<u32>().ok())
}

fn try_lock_exclusive(file: &File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "daemon mode is supported on Linux and macOS only",
        ))
    }
}

fn is_lock_busy(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        matches!(
            err.raw_os_error(),
            Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN
        )
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

fn running_pid(path: &Path) -> Result<Option<u32>> {
    if !path.exists() {
        return Ok(None);
    }
    let file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("opening PID file {}", path.display()));
        }
    };
    match try_lock_exclusive(&file) {
        Ok(()) => {
            // Unlocked: the daemon is gone and the file is stale. Closing drops the probe lock.
            Ok(None)
        }
        Err(err) if is_lock_busy(&err) => {
            let pid = read_pid(path)
                .ok_or_else(|| anyhow::anyhow!("PID file {} has no valid pid", path.display()))?;
            Ok(Some(pid))
        }
        Err(err) => Err(err).with_context(|| format!("probing PID file {}", path.display())),
    }
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let rc = unsafe { libc::kill(pid as i32, 0) };
        if rc == 0 {
            true
        } else {
            std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn health_probe_addr(bind: &str) -> Result<SocketAddr> {
    let parsed: Option<SocketAddr> = bind.parse().ok();
    let addr = match parsed {
        Some(addr) => addr,
        None => bind
            .to_socket_addrs()
            .with_context(|| format!("resolving server.bind {bind:?}"))?
            .next()
            .ok_or_else(|| anyhow::anyhow!("server.bind {bind:?} did not resolve"))?,
    };
    if addr.port() == 0 {
        bail!("server.bind must use a fixed port for daemon health checks");
    }
    let ip = if addr.ip().is_unspecified() {
        match addr.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        }
    } else {
        addr.ip()
    };
    Ok(SocketAddr::new(ip, addr.port()))
}

fn probe_health(addr: SocketAddr) -> bool {
    let mut stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
        Ok(stream) => stream,
        Err(_) => return false,
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let request = b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    if stream.write_all(request).is_err() {
        return false;
    }
    let mut buf = [0u8; 128];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => {
            let text = String::from_utf8_lossy(&buf[..n]);
            text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/1.0 200")
        }
        _ => false,
    }
}

fn tail_file(path: &Path, max_lines: usize) -> String {
    match fs::read_to_string(path) {
        Ok(text) => {
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(max_lines);
            lines[start..].join("\n")
        }
        Err(_) => "(no log file)".to_string(),
    }
}

fn print_tail(text: &str, max_lines: usize) {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    for line in &lines[start..] {
        println!("{line}");
    }
}

pub fn start_daemon(cli: &Cli) -> Result<()> {
    let config = Config::from_path(&cli.config)?;
    config.validate_models()?;
    config.validate_bind_auth()?;
    if let Some(dir) = &cli.ui_dir {
        if !dir.is_dir() {
            bail!("--ui-dir {} is not a directory", dir.display());
        }
    }
    let pid_path = pid_path(&config);
    if let Some(pid) = running_pid(&pid_path)? {
        bail!("localdiff is already running (pid {pid})");
    }
    // Validate the health-check address before creating any child or log side effects.
    let health_addr = health_probe_addr(&config.server.bind)?;
    let log_path = log_path(&config);
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("opening log file {}", log_path.display()))?;
    let stderr_log = log
        .try_clone()
        .with_context(|| format!("cloning log file {}", log_path.display()))?;

    let exe = std::env::current_exe().context("resolving localdiff executable path")?;
    let mut command = ProcessCommand::new(exe);
    command.arg("serve").arg("--config").arg(&cli.config);
    if let Some(ui_dir) = &cli.ui_dir {
        command.arg("--ui-dir").arg(ui_dir);
    }
    command
        .env(DAEMON_CHILD_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr_log));
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = command
        .spawn()
        .with_context(|| format!("starting daemon {}", cli.config.display()))?;
    let deadline = Instant::now() + START_TIMEOUT;

    loop {
        if let Some(status) = child.try_wait().context("checking daemon startup")? {
            let tail = tail_file(&log_path, 30);
            bail!(
                "localdiff daemon exited before becoming ready ({status}); log {}:\n{tail}",
                log_path.display()
            );
        }
        if let Some(pid) = running_pid(&pid_path)? {
            if probe_health(health_addr) {
                println!("localdiff daemon started (pid {pid})");
                println!("  pid file: {}", pid_path.display());
                println!("  log:      {}", log_path.display());
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            if pid_path.exists() {
                let _ = fs::remove_file(&pid_path);
            }
            let tail = tail_file(&log_path, 30);
            bail!(
                "timed out waiting for localdiff daemon health at {health_addr}; log {}:\n{tail}",
                log_path.display()
            );
        }
        thread::sleep(Duration::from_millis(50));
    }
}

pub fn stop_daemon(cli: &Cli) -> Result<()> {
    let config = Config::from_path(&cli.config)?;
    let pid_path = pid_path(&config);
    let Some(pid) = running_pid(&pid_path)? else {
        if pid_path.exists() {
            let _ = fs::remove_file(&pid_path);
        }
        println!("localdiff is not running");
        return Ok(());
    };

    #[cfg(unix)]
    let rc = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    #[cfg(not(unix))]
    let rc = -1;
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            let _ = fs::remove_file(&pid_path);
            println!("localdiff daemon stopped (pid {pid})");
            return Ok(());
        }
        return Err(err).with_context(|| format!("sending SIGTERM to daemon pid {pid}"));
    }

    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        if !process_alive(pid) {
            if pid_path.exists() {
                let _ = fs::remove_file(&pid_path);
            }
            println!("localdiff daemon stopped (pid {pid})");
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for localdiff daemon (pid {pid}) to stop after {STOP_TIMEOUT:?}"
            );
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Returns 0 if running, 1 if stopped.
pub fn status_daemon(cli: &Cli) -> Result<i32> {
    let config = Config::from_path(&cli.config)?;
    let pid_path = pid_path(&config);
    match running_pid(&pid_path)? {
        Some(pid) => {
            println!("localdiff is running (pid {pid})");
            Ok(0)
        }
        None => {
            println!("localdiff is stopped");
            Ok(1)
        }
    }
}

pub fn logs_daemon(cli: &Cli, lines: usize, follow: bool) -> Result<()> {
    let config = Config::from_path(&cli.config)?;
    let path = log_path(&config);
    if !path.exists() {
        bail!("no daemon log at {}", path.display());
    }
    let mut file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
    let mut content = String::new();
    file.read_to_string(&mut content)?;
    print_tail(&content, lines);
    if !follow {
        return Ok(());
    }
    let mut pos = content.len() as u64;
    loop {
        thread::sleep(Duration::from_millis(250));
        let len = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(pos);
        if len < pos {
            // Log was truncated or replaced.
            file = File::open(&path).with_context(|| format!("reopening {}", path.display()))?;
            pos = 0;
        }
        if len > pos {
            file.seek(SeekFrom::Start(pos))?;
            let mut chunk = Vec::new();
            file.read_to_end(&mut chunk)?;
            if !chunk.is_empty() {
                pos += chunk.len() as u64;
                print!("{}", String::from_utf8_lossy(&chunk));
                let _ = std::io::stdout().flush();
            }
        }
    }
}
