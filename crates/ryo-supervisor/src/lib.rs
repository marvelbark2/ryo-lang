//! Process supervisor for `ryo` applications: carried unchanged from Ryo 0.1
//! (plan Annex B.1, task T-G-02), except that process signals go through
//! `rustix`'s safe wrappers instead of `unsafe` calls to `libc`.

#![forbid(unsafe_code)]

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
const LOG_ROTATIONS: usize = 5;

#[derive(Debug)]
pub enum SupervisorError {
    Usage(String),
    NotFound(String),
    StateConflict(String),
    Startup(String),
    Other(String),
}

impl std::fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usage(s)
            | Self::NotFound(s)
            | Self::StateConflict(s)
            | Self::Startup(s)
            | Self::Other(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for SupervisorError {}

impl SupervisorError {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) => 2,
            Self::NotFound(_) => 3,
            Self::StateConflict(_) => 4,
            Self::Startup(_) => 5,
            Self::Other(_) => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    No,
    OnFailure,
    Always,
}

impl RestartPolicy {
    pub fn parse(value: &str) -> Result<Self, SupervisorError> {
        match value {
            "no" => Ok(Self::No),
            "on-failure" => Ok(Self::OnFailure),
            "always" => Ok(Self::Always),
            _ => Err(SupervisorError::Usage(format!(
                "invalid --restart value '{value}' (expected no|on-failure|always)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AppStatus {
    Created,
    Running,
    Restarting,
    Exited,
    Crashed,
    Stopped,
    Gone,
}

impl AppStatus {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Restarting => "restarting",
            Self::Exited => "exited",
            Self::Crashed => "crashed",
            Self::Stopped => "stopped",
            Self::Gone => "gone",
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpOptions {
    pub name: String,
    pub app: String,
    pub port: Option<u16>,
    pub cwd: Option<String>,
    pub env: Vec<(String, String)>,
    pub env_file: Option<String>,
    pub restart: RestartPolicy,
    pub max_restarts: u32,
    pub restart_window: Duration,
    pub log_dir: Option<String>,
    pub config: Option<String>,
    pub verbose: bool,
    pub admin: bool,
}

#[derive(Debug, Clone)]
pub struct LogsOptions {
    pub follow: bool,
    pub tail: Option<usize>,
    pub since: Option<Duration>,
    pub stderr_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppMeta {
    name: String,
    app: String,
    port: Option<u16>,
    cwd: String,
    env: HashMap<String, String>,
    env_file: Option<String>,
    restart_policy: RestartPolicy,
    max_restarts: u32,
    restart_window_secs: u64,
    log_dir: String,
    config: Option<String>,
    verbose: bool,
    admin: bool,
    command: String,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppState {
    status: AppStatus,
    pid: Option<u32>,
    supervisor_pid: Option<u32>,
    port: Option<u16>,
    started: Option<String>,
    restarts: u32,
    last_exit: Option<i32>,
    last_crash: Option<String>,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PsRow {
    pub name: String,
    pub status: String,
    pub pid: Option<u32>,
    pub port: Option<u16>,
    pub uptime: Option<String>,
    pub restarts: u32,
    pub exit: Option<i32>,
}

fn now_iso() -> String {
    Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn parse_duration_simple(input: &str) -> Result<Duration, SupervisorError> {
    let trimmed = input.trim();
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .ok_or_else(|| SupervisorError::Usage(format!("invalid duration '{input}'")))?;
    let (num, unit) = trimmed.split_at(split);
    let value = num
        .parse::<f64>()
        .map_err(|_| SupervisorError::Usage(format!("invalid duration '{input}'")))?;
    let secs = match unit.trim().to_ascii_lowercase().as_str() {
        "ms" => value / 1000.0,
        "s" => value,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        _ => {
            return Err(SupervisorError::Usage(format!(
                "invalid duration '{input}'"
            )));
        }
    };
    Ok(Duration::from_secs_f64(secs.max(0.0)))
}

pub fn parse_since_duration(input: &str) -> Result<Duration, SupervisorError> {
    parse_duration_simple(input)
}

fn home_dir() -> Result<PathBuf, SupervisorError> {
    std::env::var("HOME")
        .map(PathBuf::from)
        .map_err(|_| SupervisorError::Other("cannot resolve HOME directory".to_string()))
}

fn state_root() -> Result<PathBuf, SupervisorError> {
    Ok(home_dir()?.join(".ryo").join("state"))
}

fn apps_root() -> Result<PathBuf, SupervisorError> {
    Ok(state_root()?.join("apps"))
}

fn app_dir(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(apps_root()?.join(name))
}

fn ensure_state_dirs() -> Result<(), SupervisorError> {
    fs::create_dir_all(apps_root()?)
        .map_err(|e| SupervisorError::Other(format!("cannot create state dir: {e}")))
}

fn state_path(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(app_dir(name)?.join("state.json"))
}

fn meta_path(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(app_dir(name)?.join("meta.json"))
}

fn pid_path(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(app_dir(name)?.join("pid"))
}

fn stop_request_path(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(app_dir(name)?.join("stop.request"))
}

fn default_stdout_log_path(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(app_dir(name)?.join("stdout.log"))
}

fn default_stderr_log_path(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(app_dir(name)?.join("stderr.log"))
}

fn log_dir_for_meta(meta: &AppMeta) -> PathBuf {
    PathBuf::from(&meta.log_dir)
}

fn stdout_log_path_for_meta(meta: &AppMeta) -> PathBuf {
    log_dir_for_meta(meta).join("stdout.log")
}

fn stderr_log_path_for_meta(meta: &AppMeta) -> PathBuf {
    log_dir_for_meta(meta).join("stderr.log")
}

fn stdout_log_path(name: &str) -> Result<PathBuf, SupervisorError> {
    match load_meta(name) {
        Ok(meta) => Ok(stdout_log_path_for_meta(&meta)),
        Err(_) => default_stdout_log_path(name),
    }
}

fn stderr_log_path(name: &str) -> Result<PathBuf, SupervisorError> {
    match load_meta(name) {
        Ok(meta) => Ok(stderr_log_path_for_meta(&meta)),
        Err(_) => default_stderr_log_path(name),
    }
}

fn env_snapshot_path(name: &str) -> Result<PathBuf, SupervisorError> {
    Ok(app_dir(name)?.join("env.snapshot"))
}

fn index_path() -> Result<PathBuf, SupervisorError> {
    Ok(state_root()?.join("index.json"))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), SupervisorError> {
    let tmp = path.with_extension("tmp");
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| SupervisorError::Other(format!("cannot serialize json: {e}")))?;
    fs::write(&tmp, bytes).map_err(|e| SupervisorError::Other(format!("write failed: {e}")))?;
    fs::rename(&tmp, path).map_err(|e| SupervisorError::Other(format!("rename failed: {e}")))
}

fn write_atomic(path: &Path, content: &[u8]) -> Result<(), SupervisorError> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content).map_err(|e| SupervisorError::Other(format!("write failed: {e}")))?;
    fs::rename(&tmp, path).map_err(|e| SupervisorError::Other(format!("rename failed: {e}")))
}

fn write_pid_file(name: &str, pid: u32) -> Result<(), SupervisorError> {
    write_atomic(&pid_path(name)?, format!("{}\n", pid).as_bytes())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, SupervisorError> {
    let bytes = fs::read(path).map_err(|e| SupervisorError::Other(format!("read failed: {e}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| SupervisorError::Other(format!("invalid json {}: {e}", path.display())))
}

fn load_meta(name: &str) -> Result<AppMeta, SupervisorError> {
    let path = meta_path(name)?;
    if !path.exists() {
        return Err(SupervisorError::NotFound(format!("unknown app '{name}'")));
    }
    read_json(&path)
}

fn load_state(name: &str) -> Result<AppState, SupervisorError> {
    let path = state_path(name)?;
    if !path.exists() {
        return Err(SupervisorError::NotFound(format!("unknown app '{name}'")));
    }
    read_json(&path)
}

fn save_meta(meta: &AppMeta) -> Result<(), SupervisorError> {
    write_json(&meta_path(&meta.name)?, meta)
}

fn save_state(name: &str, state: &AppState) -> Result<(), SupervisorError> {
    write_json(&state_path(name)?, state)
}

fn update_index(name: &str, present: bool) -> Result<(), SupervisorError> {
    let path = index_path()?;
    let mut names: Vec<String> = if path.exists() {
        read_json(&path).unwrap_or_default()
    } else {
        Vec::new()
    };

    if present {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    } else {
        names.retain(|n| n != name);
    }

    names.sort();
    write_json(&path, &names)
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // kill(pid, 0) is a liveness probe and does not signal; rustix wraps it safely.
        match i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            Some(p) => rustix::process::test_kill_process(p).is_ok(),
            None => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn terminate_pid(pid: u32) {
    #[cfg(unix)]
    {
        // Best-effort process termination for the user-scoped supervisor.
        if let Some(p) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::TERM);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

fn format_uptime(started: Option<&String>) -> Option<String> {
    let started = started?;
    let ts: Timestamp = started.parse().ok()?;
    let secs = Timestamp::now().duration_since(ts).as_secs().max(0);
    if secs < 60 {
        Some(format!("{}s", secs))
    } else if secs < 3600 {
        Some(format!("{}m", secs / 60))
    } else {
        Some(format!("{}h{}m", secs / 3600, (secs % 3600) / 60))
    }
}

fn format_window_secs(secs: u64) -> String {
    if secs == 0 {
        return "0s".to_string();
    }
    if secs.is_multiple_of(3600) {
        return format!("{}h", secs / 3600);
    }
    if secs.is_multiple_of(60) {
        return format!("{}m", secs / 60);
    }
    format!("{}s", secs)
}

fn rotate_log_if_needed(path: &Path) -> Result<(), SupervisorError> {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() < LOG_MAX_BYTES {
            return Ok(());
        }

        for idx in (1..=LOG_ROTATIONS).rev() {
            let from = if idx == 1 {
                path.to_path_buf()
            } else {
                PathBuf::from(format!("{}.{}", path.display(), idx - 1))
            };
            let to = PathBuf::from(format!("{}.{}", path.display(), idx));
            if from.exists() {
                let _ = fs::rename(&from, &to);
            }
        }
    }
    Ok(())
}

fn append_log_line(path: &Path, line: &str) -> Result<(), SupervisorError> {
    rotate_log_if_needed(path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| SupervisorError::Other(format!("cannot open log {}: {e}", path.display())))?;
    file.write_all(line.as_bytes())
        .map_err(|e| SupervisorError::Other(format!("cannot write log {}: {e}", path.display())))
}

fn pump_stream<R: Read + Send + 'static>(reader: R, path: PathBuf) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut br = BufReader::new(reader);
        let mut buf = String::new();
        loop {
            buf.clear();
            let read = br.read_line(&mut buf).unwrap_or(0);
            if read == 0 {
                break;
            }
            let stamped = format!("{} {}", now_iso(), buf);
            let _ = append_log_line(&path, &stamped);
        }
    })
}

fn parse_env_file(path: &Path) -> Result<HashMap<String, String>, SupervisorError> {
    let content = fs::read_to_string(path).map_err(|e| {
        SupervisorError::Usage(format!("cannot read env file {}: {e}", path.display()))
    })?;
    let mut out = HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            out.insert(
                k.trim().to_string(),
                v.trim().trim_matches('"').trim_matches('\'').to_string(),
            );
        }
    }
    Ok(out)
}

fn write_env_snapshot(path: &Path, env: &HashMap<String, String>) -> Result<(), SupervisorError> {
    let mut lines = env
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>();
    lines.sort();
    fs::write(path, lines.join("\n") + "\n")
        .map_err(|e| SupervisorError::Other(format!("cannot write env snapshot: {e}")))
}

pub fn up(opts: UpOptions) -> Result<(), SupervisorError> {
    if opts.name.trim().is_empty() {
        return Err(SupervisorError::Usage("missing --name".to_string()));
    }

    ensure_state_dirs()?;
    let app_path = PathBuf::from(&opts.app);
    if !app_path.exists() {
        return Err(SupervisorError::Startup(format!(
            "app file not found: {}",
            opts.app
        )));
    }

    let dir = app_dir(&opts.name)?;
    fs::create_dir_all(&dir)
        .map_err(|e| SupervisorError::Other(format!("cannot create app state dir: {e}")))?;

    if let Some(custom_log_dir) = &opts.log_dir {
        fs::create_dir_all(custom_log_dir)
            .map_err(|e| SupervisorError::Other(format!("cannot create log dir: {e}")))?;
    }

    if let Ok(state) = load_state(&opts.name)
        && state.status == AppStatus::Running
        && let Some(pid) = state.supervisor_pid.or(state.pid)
        && pid_alive(pid)
    {
        return Err(SupervisorError::StateConflict(format!(
            "app '{}' is already running",
            opts.name
        )));
    }

    let mut env_map = HashMap::new();
    if let Some(env_file) = &opts.env_file {
        let path = if PathBuf::from(env_file).is_absolute() {
            PathBuf::from(env_file)
        } else {
            PathBuf::from(opts.cwd.clone().unwrap_or_else(|| ".".to_string())).join(env_file)
        };
        env_map.extend(parse_env_file(&path)?);
    }
    for (k, v) in &opts.env {
        env_map.insert(k.clone(), v.clone());
    }

    write_env_snapshot(&env_snapshot_path(&opts.name)?, &env_map)?;

    let cwd = opts.cwd.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .display()
            .to_string()
    });

    let command = format!("ryo run {}", opts.app);
    let now = now_iso();

    let meta = AppMeta {
        name: opts.name.clone(),
        app: opts.app.clone(),
        port: opts.port,
        cwd,
        env: env_map,
        env_file: opts.env_file.clone(),
        restart_policy: opts.restart,
        max_restarts: opts.max_restarts,
        restart_window_secs: opts.restart_window.as_secs(),
        log_dir: opts
            .log_dir
            .clone()
            .unwrap_or_else(|| dir.display().to_string()),
        config: opts.config.clone(),
        verbose: opts.verbose,
        admin: opts.admin,
        command,
        created_at: now.clone(),
        updated_at: now.clone(),
    };

    let mut state = AppState {
        status: AppStatus::Created,
        pid: None,
        supervisor_pid: None,
        port: opts.port,
        started: None,
        restarts: 0,
        last_exit: None,
        last_crash: None,
        updated_at: now,
    };

    save_meta(&meta)?;
    save_state(&opts.name, &state)?;
    update_index(&opts.name, true)?;

    let exe = std::env::current_exe()
        .map_err(|e| SupervisorError::Startup(format!("cannot resolve current executable: {e}")))?;
    let mut cmd = Command::new(exe);
    cmd.arg("__supervise").arg("--name").arg(&opts.name);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let child = cmd
        .spawn()
        .map_err(|e| SupervisorError::Startup(format!("cannot start supervisor: {e}")))?;

    state.status = AppStatus::Running;
    state.supervisor_pid = Some(child.id());
    state.updated_at = now_iso();
    save_state(&opts.name, &state)?;
    write_pid_file(&opts.name, child.id())?;

    Ok(())
}

pub fn supervise(name: &str) -> Result<(), SupervisorError> {
    let mut meta = load_meta(name)?;
    let mut state = load_state(name)?;

    let _ = fs::remove_file(stop_request_path(name)?);

    let mut restart_attempts: Vec<Instant> = Vec::new();
    let mut backoff = Duration::from_millis(500);

    loop {
        if stop_request_path(name)?.exists() {
            state.status = AppStatus::Stopped;
            state.pid = None;
            state.updated_at = now_iso();
            save_state(name, &state)?;
            let _ = fs::remove_file(stop_request_path(name)?);
            return Ok(());
        }

        state.status = if state.restarts == 0 {
            AppStatus::Running
        } else {
            AppStatus::Restarting
        };
        state.updated_at = now_iso();
        save_state(name, &state)?;

        let exe = std::env::current_exe().map_err(|e| {
            SupervisorError::Startup(format!("cannot resolve current executable: {e}"))
        })?;

        let mut cmd = Command::new(exe);
        cmd.arg("run").arg(&meta.app);
        if let Some(port) = meta.port {
            cmd.arg("--port").arg(port.to_string());
        }
        if let Some(config) = &meta.config {
            cmd.arg("--config").arg(config);
        }
        if meta.verbose {
            cmd.arg("--verbose");
        }
        if meta.admin {
            cmd.arg("--admin");
        }
        cmd.current_dir(&meta.cwd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        for (k, v) in &meta.env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| SupervisorError::Startup(format!("cannot start app process: {e}")))?;

        let stdout_path = stdout_log_path_for_meta(&meta);
        let stderr_path = stderr_log_path_for_meta(&meta);

        let out_handle = child.stdout.take().map(|r| pump_stream(r, stdout_path));
        let err_handle = child.stderr.take().map(|r| pump_stream(r, stderr_path));

        state.status = AppStatus::Running;
        state.pid = Some(child.id());
        state.supervisor_pid = Some(std::process::id());
        state.started.get_or_insert_with(now_iso);
        state.updated_at = now_iso();
        save_state(name, &state)?;
        write_pid_file(name, child.id())?;

        let status = child
            .wait()
            .map_err(|e| SupervisorError::Startup(format!("wait failed: {e}")))?;

        if let Some(h) = out_handle {
            let _ = h.join();
        }
        if let Some(h) = err_handle {
            let _ = h.join();
        }

        let code = status.code().unwrap_or(1);
        state.last_exit = Some(code);
        state.pid = None;
        state.updated_at = now_iso();
        save_state(name, &state)?;

        if stop_request_path(name)?.exists() {
            state.status = AppStatus::Stopped;
            state.updated_at = now_iso();
            save_state(name, &state)?;
            let _ = fs::remove_file(stop_request_path(name)?);
            return Ok(());
        }

        let should_restart = match meta.restart_policy {
            RestartPolicy::No => false,
            RestartPolicy::OnFailure => code != 0,
            RestartPolicy::Always => true,
        };

        if !should_restart {
            state.status = if code == 0 {
                AppStatus::Exited
            } else {
                AppStatus::Crashed
            };
            if code != 0 {
                state.last_crash = Some(now_iso());
            }
            state.updated_at = now_iso();
            save_state(name, &state)?;
            return Ok(());
        }

        let now = Instant::now();
        restart_attempts.push(now);
        restart_attempts
            .retain(|t| now.duration_since(*t) <= Duration::from_secs(meta.restart_window_secs));

        if restart_attempts.len() as u32 > meta.max_restarts {
            state.status = AppStatus::Crashed;
            state.last_crash = Some(now_iso());
            state.updated_at = now_iso();
            save_state(name, &state)?;
            return Ok(());
        }

        state.restarts += 1;
        state.status = AppStatus::Restarting;
        state.updated_at = now_iso();
        save_state(name, &state)?;

        thread::sleep(backoff);
        backoff = std::cmp::min(backoff * 2, Duration::from_secs(30));

        if let Some(started) = &state.started
            && let Ok(dt) = started.parse::<Timestamp>()
            && Timestamp::now().duration_since(dt).as_secs() >= 60
        {
            backoff = Duration::from_millis(500);
        }

        meta.updated_at = now_iso();
        save_meta(&meta)?;
    }
}

fn refresh_state_liveness(name: &str, state: &mut AppState) {
    if state.status == AppStatus::Running {
        let running =
            state.pid.is_some_and(pid_alive) || state.supervisor_pid.is_some_and(pid_alive);
        if !running {
            state.status = AppStatus::Gone;
            state.pid = None;
            state.supervisor_pid = None;
            state.updated_at = now_iso();
            let _ = save_state(name, state);
        }
    }
}

fn list_app_names() -> Result<Vec<String>, SupervisorError> {
    ensure_state_dirs()?;
    let mut out = Vec::new();
    for entry in fs::read_dir(apps_root()?)
        .map_err(|e| SupervisorError::Other(format!("cannot read apps dir: {e}")))?
    {
        let entry = entry.map_err(|e| SupervisorError::Other(format!("dir entry error: {e}")))?;
        if entry
            .file_type()
            .map_err(|e| SupervisorError::Other(format!("file type error: {e}")))?
            .is_dir()
        {
            out.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    out.sort();
    Ok(out)
}

pub fn ps() -> Result<Vec<PsRow>, SupervisorError> {
    let mut rows = Vec::new();
    for name in list_app_names()? {
        let meta = match load_meta(&name) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let mut state = match load_state(&name) {
            Ok(s) => s,
            Err(_) => continue,
        };

        refresh_state_liveness(&name, &mut state);

        rows.push(PsRow {
            name,
            status: state.status.as_str().to_string(),
            pid: state.pid,
            port: state.port.or(meta.port),
            uptime: format_uptime(state.started.as_ref()),
            restarts: state.restarts,
            exit: state.last_exit,
        });
    }
    Ok(rows)
}

pub fn status_text(name: &str) -> Result<String, SupervisorError> {
    let meta = load_meta(name)?;
    let mut state = load_state(name)?;
    refresh_state_liveness(name, &mut state);

    Ok(format!(
        "name:           {name}\nstatus:         {}\npid:            {}\nport:           {}\nstarted:        {}\nuptime:         {}\nrestarts:       {}\nrestart_policy: {}\nmax_restarts:   {}\nrestart_window: {}\ncwd:            {}\napp:            {}\nlog_dir:        {}\nenv_file:       {}\nlast_exit:      {}\nlast_crash:     {}",
        state.status.as_str(),
        state
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string()),
        state
            .port
            .or(meta.port)
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string()),
        state.started.clone().unwrap_or_else(|| "-".to_string()),
        format_uptime(state.started.as_ref()).unwrap_or_else(|| "-".to_string()),
        state.restarts,
        match meta.restart_policy {
            RestartPolicy::No => "no",
            RestartPolicy::OnFailure => "on-failure",
            RestartPolicy::Always => "always",
        },
        meta.max_restarts,
        format_window_secs(meta.restart_window_secs),
        meta.cwd,
        meta.app,
        meta.log_dir,
        meta.env_file.unwrap_or_else(|| "-".to_string()),
        state
            .last_exit
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_string()),
        state.last_crash.unwrap_or_else(|| "-".to_string()),
    ))
}

pub fn inspect_json(name: &str) -> Result<serde_json::Value, SupervisorError> {
    let meta = load_meta(name)?;
    let mut state = load_state(name)?;
    refresh_state_liveness(name, &mut state);

    Ok(serde_json::json!({
        "name": meta.name,
        "status": state.status.as_str(),
        "pid": state.pid,
        "port": state.port.or(meta.port),
        "started": state.started,
        "uptime": format_uptime(state.started.as_ref()),
        "restarts": state.restarts,
        "restart_policy": match meta.restart_policy {
            RestartPolicy::No => "no",
            RestartPolicy::OnFailure => "on-failure",
            RestartPolicy::Always => "always",
        },
        "max_restarts": meta.max_restarts,
        "restart_window": format_window_secs(meta.restart_window_secs),
        "cwd": meta.cwd,
        "app": meta.app,
        "log_dir": meta.log_dir,
        "env_file": meta.env_file,
        "last_exit": state.last_exit,
        "last_crash": state.last_crash,
        "command": meta.command,
        "env": {
            "snapshot_path": env_snapshot_path(name)?.display().to_string()
        },
        "stdout_log": stdout_log_path_for_meta(&meta).display().to_string(),
        "stderr_log": stderr_log_path_for_meta(&meta).display().to_string(),
        "state_file": state_path(name)?.display().to_string(),
        "pid_file": pid_path(name)?.display().to_string(),
        "created_at": meta.created_at,
        "updated_at": state.updated_at,
    }))
}

pub fn stop(name: &str) -> Result<(), SupervisorError> {
    let mut state = load_state(name)?;

    let _ = File::create(stop_request_path(name)?);

    if let Some(pid) = state.pid {
        terminate_pid(pid);
    }
    if let Some(pid) = state.supervisor_pid {
        terminate_pid(pid);
    }

    state.status = AppStatus::Stopped;
    state.pid = None;
    state.supervisor_pid = None;
    state.updated_at = now_iso();
    save_state(name, &state)?;
    Ok(())
}

pub fn restart(name: &str) -> Result<(), SupervisorError> {
    let meta = load_meta(name)?;
    let _ = stop(name);

    up(UpOptions {
        name: meta.name,
        app: meta.app,
        port: meta.port,
        cwd: Some(meta.cwd),
        env: meta.env.into_iter().collect(),
        env_file: meta.env_file,
        restart: meta.restart_policy,
        max_restarts: meta.max_restarts,
        restart_window: Duration::from_secs(meta.restart_window_secs),
        log_dir: Some(meta.log_dir),
        config: meta.config,
        verbose: meta.verbose,
        admin: meta.admin,
    })
}

pub fn remove(name: &str) -> Result<(), SupervisorError> {
    let mut state = load_state(name)?;
    refresh_state_liveness(name, &mut state);
    if state.status == AppStatus::Running || state.status == AppStatus::Restarting {
        return Err(SupervisorError::StateConflict(format!(
            "cannot remove running app '{name}'"
        )));
    }

    fs::remove_dir_all(app_dir(name)?)
        .map_err(|e| SupervisorError::Other(format!("cannot remove app state: {e}")))?;
    update_index(name, false)?;
    Ok(())
}

fn parse_log_file(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.lines().map(|l| l.to_string()).collect())
        .unwrap_or_default()
}

fn filter_since(lines: Vec<String>, since: Option<Duration>) -> Vec<String> {
    let Some(since) = since else {
        return lines;
    };
    // A window longer than any timestamp can express covers every line.
    let cutoff = SignedDuration::try_from(since)
        .ok()
        .and_then(|since| Timestamp::now().checked_sub(since).ok())
        .unwrap_or(Timestamp::MIN);
    lines
        .into_iter()
        .filter(|line| {
            let ts = line.split_whitespace().next().unwrap_or("");
            ts.parse::<Timestamp>()
                .ok()
                .map(|dt| dt >= cutoff)
                .unwrap_or(true)
        })
        .collect()
}

pub fn logs(name: &str, options: LogsOptions) -> Result<(), SupervisorError> {
    let _ = load_meta(name)?;
    let stdout = parse_log_file(&stdout_log_path(name)?);
    let stderr = parse_log_file(&stderr_log_path(name)?);

    let mut lines = if options.stderr_only {
        stderr
    } else {
        let mut merged = stdout;
        merged.extend(stderr);
        merged.sort();
        merged
    };

    lines = filter_since(lines, options.since);

    if let Some(tail) = options.tail
        && lines.len() > tail
    {
        lines = lines.split_off(lines.len() - tail);
    }

    for line in &lines {
        println!("{line}");
    }

    if options.follow {
        loop {
            thread::sleep(Duration::from_millis(500));
            let mut fresh = if options.stderr_only {
                parse_log_file(&stderr_log_path(name)?)
            } else {
                let mut merged = parse_log_file(&stdout_log_path(name)?);
                merged.extend(parse_log_file(&stderr_log_path(name)?));
                merged.sort();
                merged
            };
            fresh = filter_since(fresh, options.since);
            if let Some(tail) = options.tail
                && fresh.len() > tail
            {
                fresh = fresh.split_off(fresh.len() - tail);
            }
            if fresh.len() > lines.len() {
                for line in &fresh[lines.len()..] {
                    println!("{line}");
                }
                lines = fresh;
            }
        }
    }

    Ok(())
}

pub fn generate_systemd(name: &str) -> Result<String, SupervisorError> {
    let meta = load_meta(name)?;
    let exe = std::env::current_exe()
        .map_err(|e| SupervisorError::Other(format!("cannot resolve executable path: {e}")))?;

    let env_file_line = meta
        .env_file
        .as_ref()
        .map(|f| format!("EnvironmentFile={}\n", f))
        .unwrap_or_default();

    let config_flag = meta
        .config
        .as_ref()
        .map(|c| format!(" --config {}", c))
        .unwrap_or_default();

    let unit = format!(
        "[Unit]\nDescription=Ryo app {name}\nAfter=network.target\n\n[Service]\nType=simple\nWorkingDirectory={}\n{}ExecStart={} up {} --name {}{}\nRestart=no\n\n[Install]\nWantedBy=default.target\n",
        meta.cwd,
        env_file_line,
        exe.display(),
        meta.app,
        meta.name,
        config_flag,
    );

    Ok(unit)
}

#[cfg(test)]
mod time_tests {
    use super::*;

    #[test]
    fn now_iso_is_rfc3339_in_utc_to_the_second() {
        let s = now_iso();
        assert_eq!(s.len(), "2026-12-21T00:00:00Z".len(), "{s}");
        assert!(s.ends_with('Z'), "{s}");
        let ts: Timestamp = s.parse().expect("now_iso parses back");
        assert_eq!(ts.subsec_nanosecond(), 0);
    }

    #[test]
    fn uptime_is_formatted_from_an_rfc3339_start() {
        let ago = |secs: i64| {
            (Timestamp::now() - SignedDuration::from_secs(secs))
                .strftime("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        };
        assert_eq!(format_uptime(Some(&ago(5))).as_deref(), Some("5s"));
        assert_eq!(format_uptime(Some(&ago(125))).as_deref(), Some("2m"));
        assert_eq!(
            format_uptime(Some(&ago(3 * 3600 + 7 * 60))).as_deref(),
            Some("3h7m")
        );
        // An offset other than Z is accepted, as RFC 3339 allows.
        assert!(format_uptime(Some(&"2020-01-01T01:00:00+01:00".to_string())).is_some());
        assert_eq!(format_uptime(Some(&"not a time".to_string())), None);
        assert_eq!(format_uptime(None), None);
    }

    #[test]
    fn since_keeps_recent_and_undated_lines() {
        let recent = format!("{} recent", now_iso());
        let lines = vec![
            "2000-01-01T00:00:00Z old".to_string(),
            recent.clone(),
            "no timestamp".to_string(),
        ];
        let kept = filter_since(lines.clone(), Some(Duration::from_secs(3600)));
        assert_eq!(kept, vec![recent, "no timestamp".to_string()]);
        assert_eq!(filter_since(lines.clone(), None), lines);
        // A window too large for a timestamp keeps everything rather than panicking.
        assert_eq!(filter_since(lines.clone(), Some(Duration::MAX)).len(), 3);
    }
}
