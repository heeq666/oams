//! 系统运行：把已安装的系统拉起来、看着它、停下去。
//!
//! 目录布局（`OAMS_SYSTEMS_HOME`，默认 `$OAMS_HOME/systems`）：
//!
//! ```text
//! <key>/releases/<version>/   包的一份不可变副本
//! <key>/data/                 系统自己的数据，卸载不删
//! <key>/data/env              KEY=VALUE，600 权限，库里只记路径
//! <key>/logs/server.log       标准输出与错误
//! ```
//!
//! 第一版用可移植的进程运行时：进程与 OAMS 分离，OAMS 重启不影响它；启动、停止、
//! 状态、健康检查、日志都在这里。Windows 服务适配器在能上团队服务器验证时再接，
//! 它只替换“怎么把进程交给操作系统”，不改变这份部署记录。

use serde_json::Value;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::systems::{Manifest, install, load, load_pages};

const PORT_RANGE: std::ops::Range<u16> = 18100..18200;
const HEALTH_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone)]
struct Deployment {
    system_key: String,
    version: String,
    status: String,
    command: String,
    args: Vec<String>,
    port: u16,
    release_dir: PathBuf,
    data_dir: PathBuf,
    log_path: PathBuf,
    env_path: PathBuf,
    pid: Option<u32>,
}

/// 系统运行目录。显式配置优先，否则跟着受管部署的 `OAMS_HOME`。
pub fn home() -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("OAMS_SYSTEMS_HOME") {
        let value = value.trim();
        if !value.is_empty() {
            return Ok(PathBuf::from(value));
        }
    }
    if let Ok(value) = std::env::var("OAMS_HOME") {
        let value = value.trim();
        if !value.is_empty() {
            return Ok(PathBuf::from(value).join("systems"));
        }
    }
    Err("请设置 OAMS_SYSTEMS_HOME（系统运行目录）".into())
}

pub async fn deploy_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (path, actor) = manifest_args(args, "deploy")?;
    let manifest = load(&path)?;
    let pages = load_pages(&path, &manifest)?;
    install(pool, &manifest, &pages, &actor, false).await?;
    let deployment = deploy(pool, &manifest, &path).await?;
    println!(
        "系统 {} {} 已运行：端口 {}，数据目录 {}，日志 {}",
        deployment.system_key,
        deployment.version,
        deployment.port,
        deployment.data_dir.display(),
        deployment.log_path.display()
    );
    Ok(())
}

fn manifest_args(
    args: &[String],
    action: &str,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let mut actor = None;
    let mut path = None;
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        match arg.as_str() {
            "--as" => actor = Some(words.next().ok_or("--as 需要一个账号")?.clone()),
            other if other.starts_with("--") => return Err(format!("未知选项 {other}").into()),
            other => path = Some(other.to_owned()),
        }
    }
    let path = path.ok_or(format!(
        "用法：oams-server system {action} <oams-system.json> --as <账号>"
    ))?;
    let actor = actor.ok_or("要写明操作人：--as <账号>")?;
    Ok((path, actor))
}

async fn deploy(
    pool: &PgPool,
    manifest: &Manifest,
    manifest_path: &str,
) -> Result<Deployment, Box<dyn std::error::Error>> {
    let runtime = manifest
        .runtime
        .as_ref()
        .ok_or("清单没有 runtime，不能部署")?;
    let command = runtime
        .command
        .clone()
        .ok_or("清单没有 runtime.command，不能部署")?;
    let key = &manifest.system.key;
    let version = &manifest.system.version;
    let (system_id, version_id): (String, String) = sqlx::query_as(
        "SELECT s.system_id::text, v.system_version_id::text
           FROM oams.systems s
           JOIN oams.system_versions v ON v.system_id = s.system_id AND v.version = $2
          WHERE s.system_key = $1",
    )
    .bind(key)
    .bind(version)
    .fetch_one(pool)
    .await?;
    if let Some(current) = find_deployment(pool, key).await?
        && current.status == "running"
    {
        if current.version == *version && current.pid.map(alive).unwrap_or(false) {
            println!(
                "{} {} 已在运行，不重复启动",
                current.system_key, current.version
            );
            return Ok(current);
        }
        if let Some(pid) = current.pid.filter(|pid| alive(*pid)) {
            terminate(pid)?;
        }
        mark_stopped(pool, key).await?;
    }
    let existing_port: Option<i32> =
        sqlx::query_scalar("SELECT port FROM oams.system_deployments WHERE system_id = $1::uuid")
            .bind(&system_id)
            .fetch_optional(pool)
            .await?;
    let port = choose_port(pool, existing_port.map(|port| port as u32).or(runtime.port)).await?;
    let systems_home = home()?;
    let package_dir = Path::new(manifest_path).parent().unwrap_or(Path::new("."));
    let release_dir = systems_home.join(key).join("releases").join(version);
    prepare_release(package_dir, &release_dir)?;
    let data_dir = systems_home.join(key).join("data");
    let log_dir = systems_home.join(key).join("logs");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&log_dir)?;
    restrict(&data_dir, 0o700)?;
    let log_path = log_dir.join("server.log");
    let env_path = data_dir.join("env");
    let mut env = runtime.env.clone();
    env.insert("PORT".to_owned(), port.to_string());
    env.insert("OAMS_SYSTEM_KEY".to_owned(), key.clone());
    env.insert("OAMS_SYSTEM_VERSION".to_owned(), version.clone());
    env.insert(
        "OAMS_DATA_DIR".to_owned(),
        data_dir.to_string_lossy().into_owned(),
    );
    write_env(&env_path, &env)?;
    let resolved_args: Vec<String> = runtime
        .args
        .iter()
        .map(|arg| {
            arg.replace("{port}", &port.to_string())
                .replace("{data_dir}", &data_dir.to_string_lossy())
                .replace("{version}", version)
        })
        .collect();
    let args_json = serde_json::to_string(&resolved_args)?;
    sqlx::query(
        "INSERT INTO oams.system_deployments
             (system_id, system_version_id, status, runtime_kind, command, args, port,
              release_dir, data_dir, log_path, env_path)
         VALUES ($1::uuid, $2::uuid, 'pending', $3, $4, $5::jsonb, $6, $7, $8, $9, $10)
         ON CONFLICT (system_id) DO UPDATE
            SET system_version_id = EXCLUDED.system_version_id,
                status = 'pending',
                runtime_kind = EXCLUDED.runtime_kind,
                command = EXCLUDED.command,
                args = EXCLUDED.args,
                port = EXCLUDED.port,
                release_dir = EXCLUDED.release_dir,
                data_dir = EXCLUDED.data_dir,
                log_path = EXCLUDED.log_path,
                env_path = EXCLUDED.env_path,
                pid = NULL,
                last_error = NULL,
                stopped_at = NULL,
                updated_at = now()",
    )
    .bind(&system_id)
    .bind(&version_id)
    .bind(&runtime.kind)
    .bind(&command)
    .bind(&args_json)
    .bind(port as i32)
    .bind(release_dir.to_string_lossy().into_owned())
    .bind(data_dir.to_string_lossy().into_owned())
    .bind(log_path.to_string_lossy().into_owned())
    .bind(env_path.to_string_lossy().into_owned())
    .execute(pool)
    .await?;
    let pid = spawn_process(&command, &resolved_args, &release_dir, &env, &log_path)?;
    match wait_healthy(port, runtime.health_path.as_deref()).await {
        Ok(()) => {
            sqlx::query(
                "UPDATE oams.system_deployments
                    SET status = 'running', pid = $2, started_at = now(), updated_at = now()
                  WHERE system_id = $1::uuid",
            )
            .bind(&system_id)
            .bind(pid as i32)
            .execute(pool)
            .await?;
        }
        Err(error) => {
            let _ = terminate(pid);
            sqlx::query(
                "UPDATE oams.system_deployments
                    SET status = 'failed', last_error = $2, updated_at = now()
                  WHERE system_id = $1::uuid",
            )
            .bind(&system_id)
            .bind(&error)
            .execute(pool)
            .await?;
            return Err(error.into());
        }
    }
    find_deployment(pool, key)
        .await?
        .ok_or_else(|| "部署记录写入后读不回来".into())
}

pub async fn status_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let key = args
        .first()
        .ok_or("用法：oams-server system status <系统 key>")?;
    let deployment = find_deployment(pool, key)
        .await?
        .ok_or_else(|| format!("系统 {key} 没有部署记录"))?;
    let running = deployment.pid.map(alive).unwrap_or(false);
    println!(
        "系统 {} {}：记录 {}，进程 {}，pid {}，端口 {}",
        deployment.system_key,
        deployment.version,
        deployment.status,
        if running { "在" } else { "不在" },
        deployment
            .pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "无".to_owned()),
        deployment.port
    );
    println!("数据目录：{}", deployment.data_dir.display());
    println!("日志：{}", deployment.log_path.display());
    if !running && deployment.status == "running" {
        println!("记录是运行中，但进程不在了；可以 system start 重新拉起。");
    }
    Ok(())
}

pub async fn start_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let key = args
        .first()
        .ok_or("用法：oams-server system start <系统 key>")?;
    let deployment = find_deployment(pool, key)
        .await?
        .ok_or_else(|| format!("系统 {key} 没有部署记录，先 system deploy"))?;
    if deployment.pid.map(alive).unwrap_or(false) {
        println!(
            "{} 已在运行（pid {}）",
            deployment.system_key,
            deployment.pid.unwrap_or(0)
        );
        return Ok(());
    }
    let env = read_env(&deployment.env_path)?;
    let health_path = health_path_of(pool, key).await?;
    let pid = spawn_process(
        &deployment.command,
        &deployment.args,
        &deployment.release_dir,
        &env,
        &deployment.log_path,
    )?;
    match wait_healthy(deployment.port, health_path.as_deref()).await {
        Ok(()) => {
            sqlx::query(
                "UPDATE oams.system_deployments
                    SET status = 'running', pid = $2, started_at = now(), last_error = NULL, updated_at = now()
                  WHERE system_id = (SELECT system_id FROM oams.systems WHERE system_key = $1)",
            )
            .bind(key)
            .bind(pid as i32)
            .execute(pool)
            .await?;
            println!(
                "{} 已启动（pid {pid}，端口 {}）",
                deployment.system_key, deployment.port
            );
            Ok(())
        }
        Err(error) => {
            let _ = terminate(pid);
            sqlx::query(
                "UPDATE oams.system_deployments SET status = 'failed', last_error = $2, updated_at = now()
                  WHERE system_id = (SELECT system_id FROM oams.systems WHERE system_key = $1)",
            )
            .bind(key)
            .bind(&error)
            .execute(pool)
            .await?;
            Err(error.into())
        }
    }
}

pub async fn stop_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let key = args
        .first()
        .ok_or("用法：oams-server system stop <系统 key>")?;
    let deployment = find_deployment(pool, key)
        .await?
        .ok_or_else(|| format!("系统 {key} 没有部署记录"))?;
    match deployment.pid.filter(|pid| alive(*pid)) {
        Some(pid) => {
            terminate(pid)?;
            mark_stopped(pool, key).await?;
            println!("{} 已停止（pid {pid}）", deployment.system_key);
        }
        None => {
            mark_stopped(pool, key).await?;
            println!("{} 的进程本来就不在，记录已标为停止", deployment.system_key);
        }
    }
    Ok(())
}

pub async fn logs_cli(_pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let key = args
        .first()
        .ok_or("用法：oams-server system logs <系统 key> [--lines N]")?;
    let mut lines = 40usize;
    let mut words = args.iter().skip(1);
    while let Some(arg) = words.next() {
        match arg.as_str() {
            "--lines" => {
                lines = words
                    .next()
                    .ok_or("--lines 需要一个数字")?
                    .parse()
                    .map_err(|_| "--lines 需要一个数字")?;
            }
            other => return Err(format!("未知选项 {other}").into()),
        }
    }
    let deployment = find_deployment(_pool, key)
        .await?
        .ok_or_else(|| format!("系统 {key} 没有部署记录"))?;
    for line in tail(&deployment.log_path, lines)? {
        println!("{line}");
    }
    Ok(())
}

async fn health_path_of(pool: &PgPool, key: &str) -> Result<Option<String>, sqlx::Error> {
    let manifest: Option<Value> = sqlx::query_scalar(
        "SELECT v.manifest
           FROM oams.system_deployments d
           JOIN oams.system_versions v ON v.system_version_id = d.system_version_id
           JOIN oams.systems s ON s.system_id = d.system_id
          WHERE s.system_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await?;
    Ok(manifest.and_then(|manifest| {
        manifest["runtime"]["health_path"]
            .as_str()
            .map(str::to_owned)
    }))
}

type DeploymentRow = (
    String,
    String,
    String,
    String,
    String,
    i32,
    String,
    String,
    String,
    String,
    Option<i32>,
);

async fn find_deployment(pool: &PgPool, key: &str) -> Result<Option<Deployment>, sqlx::Error> {
    let row: Option<DeploymentRow> = sqlx::query_as(
        "SELECT s.system_key, v.version, d.status, d.command, d.args::text,
                d.port, d.release_dir, d.data_dir, d.log_path, d.env_path, d.pid
           FROM oams.system_deployments d
           JOIN oams.systems s USING (system_id)
           JOIN oams.system_versions v USING (system_version_id)
          WHERE s.system_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| Deployment {
        system_key: row.0,
        version: row.1,
        status: row.2,
        command: row.3,
        args: serde_json::from_str(&row.4).unwrap_or_default(),
        port: row.5 as u16,
        release_dir: PathBuf::from(row.6),
        data_dir: PathBuf::from(row.7),
        log_path: PathBuf::from(row.8),
        env_path: PathBuf::from(row.9),
        pid: row.10.map(|pid| pid as u32),
    }))
}

async fn mark_stopped(pool: &PgPool, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE oams.system_deployments d
            SET status = 'stopped', pid = NULL, stopped_at = now(), updated_at = now()
           FROM oams.systems s
          WHERE d.system_id = s.system_id AND s.system_key = $1",
    )
    .bind(key)
    .execute(pool)
    .await?;
    Ok(())
}

async fn choose_port(
    pool: &PgPool,
    preferred: Option<u32>,
) -> Result<u16, Box<dyn std::error::Error>> {
    if let Some(port) = preferred.filter(|port| (1..=65535).contains(port)) {
        return Ok(port as u16);
    }
    let used: Vec<i32> = sqlx::query_scalar("SELECT port FROM oams.system_deployments")
        .fetch_all(pool)
        .await?;
    for port in PORT_RANGE {
        if used.contains(&(port as i32)) {
            continue;
        }
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    Err("18100 到 18199 没有空闲端口".into())
}

fn prepare_release(package: &Path, release: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if release.exists() {
        return Ok(());
    }
    let package = std::fs::canonicalize(package)?;
    if release.starts_with(&package) {
        return Err("运行目录不能放在系统包里面".into());
    }
    let parent = release.parent().ok_or("运行目录没有上级")?;
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(
        ".{}.tmp",
        release
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("release")
    ));
    let _ = std::fs::remove_dir_all(&staging);
    copy_dir(&package, &staging)?;
    std::fs::rename(&staging, release)?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn restrict(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

fn write_env(path: &Path, env: &BTreeMap<String, String>) -> Result<(), String> {
    let mut text = String::new();
    for (key, value) in env {
        text.push_str(&format!("{key}={value}\n"));
    }
    std::fs::write(path, text).map_err(|error| format!("写不了环境文件：{error}"))?;
    restrict(path, 0o600).map_err(|error| format!("改不了环境文件权限：{error}"))
}

fn read_env(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("读不了环境文件：{error}"))?;
    let mut env = BTreeMap::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            env.insert(key.to_owned(), value.to_owned());
        }
    }
    Ok(env)
}

fn spawn_process(
    command: &str,
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    log: &Path,
) -> Result<u32, String> {
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|error| format!("打不开日志 {}：{error}", log.display()))?;
    let error_file = log_file
        .try_clone()
        .map_err(|error| format!("复制日志句柄失败：{error}"))?;
    let mut cmd = {
        #[cfg(unix)]
        {
            let mut cmd = Command::new("nohup");
            cmd.arg(command).args(args);
            cmd
        }
        #[cfg(not(unix))]
        {
            let mut cmd = Command::new(command);
            cmd.args(args);
            cmd
        }
    };
    cmd.current_dir(cwd)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(log_file)
        .stderr(error_file);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let child = cmd
        .spawn()
        .map_err(|error| format!("启动 {command} 失败：{error}"))?;
    Ok(child.id())
}

fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }
}

fn terminate(pid: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status();
        for _ in 0..20 {
            if !alive(pid) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        let _ = Command::new("kill")
            .arg("-KILL")
            .arg(pid.to_string())
            .status();
        Ok(())
    }
    #[cfg(windows)]
    {
        let status = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status()
            .map_err(|error| format!("taskkill 失败：{error}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("taskkill 结束 {pid} 失败"))
        }
    }
}

async fn wait_healthy(port: u16, health_path: Option<&str>) -> Result<(), String> {
    let deadline = Instant::now() + HEALTH_TIMEOUT;
    let Some(path) = health_path else {
        std::thread::sleep(Duration::from_millis(800));
        return Ok(());
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .map_err(|error| format!("建不了健康检查客户端：{error}"))?;
    let url = format!("http://127.0.0.1:{port}{path}");
    loop {
        if let Ok(response) = client.get(&url).send().await
            && response.status().is_success()
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{} 秒内 {url} 没有就绪，看日志排查",
                HEALTH_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn tail(path: &Path, lines: usize) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    Ok(all[start..].iter().map(|line| (*line).to_owned()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("oams-runner-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("env");
        let env = BTreeMap::from([
            ("PORT".to_owned(), "18123".to_owned()),
            ("OAMS_SYSTEM_KEY".to_owned(), "demo".to_owned()),
        ]);
        write_env(&path, &env).unwrap();
        assert_eq!(read_env(&path).unwrap(), env);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        let dir = std::env::temp_dir().join(format!("oams-tail-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.log");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        assert_eq!(tail(&path, 2).unwrap(), vec!["two", "three"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copy_dir_copies_nested_files() {
        let dir = std::env::temp_dir().join(format!("oams-copy-test-{}", std::process::id()));
        let from = dir.join("from");
        let to = dir.join("to");
        std::fs::create_dir_all(from.join("app")).unwrap();
        std::fs::write(from.join("app/server.py"), "print(1)").unwrap();
        copy_dir(&from, &to).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("app/server.py")).unwrap(),
            "print(1)"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
