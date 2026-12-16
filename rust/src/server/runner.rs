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

use super::service;
use super::supervise::{self, Limits};
use super::systems::{LoadedPage, Manifest, install, load, load_pages};

const PORT_RANGE: std::ops::Range<u16> = 18100..18200;
const HEALTH_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone)]
struct Deployment {
    system_key: String,
    version: String,
    status: String,
    runtime_kind: String,
    command: String,
    args: Vec<String>,
    port: u16,
    release_dir: PathBuf,
    data_dir: PathBuf,
    log_path: PathBuf,
    env_path: PathBuf,
    pid: Option<u32>,
    limits: Limits,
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

/// 部署完成后的摘要，给命令行输出和站内页面提示用。
pub struct DeploySummary {
    pub system_key: String,
    pub version: String,
    pub port: u16,
    pub data_dir: String,
    pub log_path: String,
}

/// 安装或升级一个系统并启动：登记版本与部门、创建页面草稿、切换运行、写审计。
/// `package` 是系统包目录（清单和程序所在目录）；升级时端口与数据目录保持不变。
pub async fn deploy_package(
    pool: &PgPool,
    manifest: &Manifest,
    pages: &[LoadedPage],
    package: &Path,
    actor_username: &str,
) -> Result<DeploySummary, String> {
    install(pool, manifest, pages, actor_username, false)
        .await
        .map_err(|error| error.to_string())?;
    let deployment = deploy(pool, manifest, Some(package))
        .await
        .map_err(|error| error.to_string())?;
    let actor_id = member_id(pool, actor_username)
        .await
        .map_err(|error| error.to_string())?;
    audit(
        pool,
        actor_id.as_deref(),
        "system.deployed",
        &deployment.system_key,
        format!(
            "部署了系统 {} {}，端口 {}",
            deployment.system_key, deployment.version, deployment.port
        ),
        serde_json::json!({"version": deployment.version, "port": deployment.port}),
    )
    .await;
    Ok(DeploySummary {
        system_key: deployment.system_key,
        version: deployment.version,
        port: deployment.port,
        data_dir: deployment.data_dir.to_string_lossy().into_owned(),
        log_path: deployment.log_path.to_string_lossy().into_owned(),
    })
}

pub async fn deploy_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (path, actor) = manifest_args(args, "deploy")?;
    let manifest = load(&path)?;
    let pages = load_pages(&path, &manifest)?;
    let package = Path::new(&path).parent().unwrap_or(Path::new("."));
    let summary = deploy_package(pool, &manifest, &pages, package, &actor).await?;
    println!(
        "系统 {} {} 已运行：端口 {}，数据目录 {}，日志 {}",
        summary.system_key, summary.version, summary.port, summary.data_dir, summary.log_path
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
    package: Option<&Path>,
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
        if current.version == *version && deployment_alive(&current) {
            println!(
                "{} {} 已在运行，不重复启动",
                current.system_key, current.version
            );
            return Ok(current);
        }
        stop_deployment(&current)?;
        mark_stopped(pool, key).await?;
    }
    let existing_port: Option<i32> =
        sqlx::query_scalar("SELECT port FROM oams.system_deployments WHERE system_id = $1::uuid")
            .bind(&system_id)
            .fetch_optional(pool)
            .await?;
    let port = choose_port(pool, existing_port.map(|port| port as u32).or(runtime.port)).await?;
    let systems_home = home()?;
    let release_dir = systems_home.join(key).join("releases").join(version);
    match package {
        Some(package) => prepare_release(package, &release_dir)?,
        None if !release_dir.exists() => {
            return Err(format!(
                "{} {} 的程序副本不在了，无法回滚；请重新提供安装包",
                key, version
            )
            .into());
        }
        None => {}
    }
    let data_dir = systems_home.join(key).join("data");
    let log_dir = systems_home.join(key).join("logs");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&log_dir)?;
    restrict(&data_dir, 0o700)?;
    if let Some(quota) = std::env::var("OAMS_SYSTEMS_DISK_QUOTA_MB")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        let used = data_size(&data_dir) / (1024 * 1024);
        if used > quota {
            return Err(format!("数据目录已用 {used} MB，超过配额 {quota} MB").into());
        }
    }
    let log_path = log_dir.join("server.log");
    let env_path = data_dir.join("env");
    let mut env = BTreeMap::new();
    for (key, value) in &runtime.env {
        env.insert(
            key.clone(),
            value
                .replace("{port}", &port.to_string())
                .replace("{data_dir}", &data_dir.to_string_lossy())
                .replace("{version}", version),
        );
    }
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
    if runtime.kind == "windows_service" && !cfg!(windows) {
        println!("当前不是 Windows，按进程运行时执行；Windows 服务适配器只在团队服务器上生效");
    }
    if runtime.has_limits() && !cfg!(windows) {
        println!("内存/CPU 限额只在 Windows 服务运行时生效，这里按普通进程运行");
    }
    let pending = find_deployment(pool, key)
        .await?
        .ok_or("部署记录写入后读不回来")?;
    let pid = match service_spec_for(&pending)? {
        Some(spec) => {
            // 先停再更新配置：记录和真实服务状态可能不一致，重启一次最稳。
            if let Err(error) = service::stop(&spec.name)
                .and_then(|()| service::install(&spec))
                .and_then(|()| service::start(&spec.name))
            {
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
            None
        }
        None => Some(spawn_process(
            &command,
            &resolved_args,
            &release_dir,
            &env,
            &log_path,
        )?),
    };
    match wait_healthy(port, runtime.health_path.as_deref()).await {
        Ok(()) => {
            sqlx::query(
                "UPDATE oams.system_deployments
                    SET status = 'running', pid = $2, started_at = now(), updated_at = now()
                  WHERE system_id = $1::uuid",
            )
            .bind(&system_id)
            .bind(pid.map(|pid| pid as i32))
            .execute(pool)
            .await?;
        }
        Err(error) => {
            match pid {
                Some(pid) => {
                    let _ = terminate(pid);
                }
                None => {
                    let _ = stop_deployment(&pending);
                }
            }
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
    let running = deployment_alive(&deployment);
    if uses_service(&deployment) {
        let state = service::state(&service::service_name(&deployment.system_key))
            .map(|state| {
                state
                    .map(|state| state.as_str().to_owned())
                    .unwrap_or_else(|| "未安装".to_owned())
            })
            .unwrap_or_else(|error| error);
        println!(
            "系统 {} {}：记录 {}，服务 {}，端口 {}",
            deployment.system_key, deployment.version, deployment.status, state, deployment.port
        );
    } else {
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
    }
    println!(
        "数据目录：{}（已用 {:.1} MB）",
        deployment.data_dir.display(),
        data_size(&deployment.data_dir) as f64 / (1024.0 * 1024.0)
    );
    println!("日志：{}", deployment.log_path.display());
    if !running && deployment.status == "running" {
        println!("记录是运行中，但进程不在了；可以 system start 重新拉起。");
    }
    Ok(())
}

pub async fn start_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (key, actor) = key_and_actor(args, "start")?;
    let actor_id = actor_id_of(pool, actor.as_deref()).await?;
    println!("{}", start(pool, &key, actor_id.as_deref()).await?);
    Ok(())
}

/// 启动一个已部署的系统。返回给人看的一句话。
pub async fn start(pool: &PgPool, key: &str, actor: Option<&str>) -> Result<String, String> {
    let deployment = find_deployment(pool, key)
        .await
        .map_err(db)?
        .ok_or_else(|| format!("系统 {key} 没有部署记录，先 system deploy"))?;
    if deployment_alive(&deployment) {
        return Ok(format!("{} 已在运行", deployment.system_key));
    }
    let health_path = health_path_of(pool, key).await.map_err(db)?;
    let pid = match service_spec_for(&deployment)? {
        Some(spec) => {
            service::install(&spec)?;
            service::start(&spec.name)?;
            None
        }
        None => {
            let env = read_env(&deployment.env_path)?;
            Some(spawn_process(
                &deployment.command,
                &deployment.args,
                &deployment.release_dir,
                &env,
                &deployment.log_path,
            )?)
        }
    };
    match wait_healthy(deployment.port, health_path.as_deref()).await {
        Ok(()) => {
            sqlx::query(
                "UPDATE oams.system_deployments
                    SET status = 'running', pid = $2, started_at = now(), last_error = NULL, updated_at = now()
                  WHERE system_id = (SELECT system_id FROM oams.systems WHERE system_key = $1)",
            )
            .bind(key)
            .bind(pid.map(|pid| pid as i32))
            .execute(pool)
            .await
            .map_err(db)?;
            audit(
                pool,
                actor,
                "system.started",
                key,
                format!("启动了系统 {key}，端口 {}", deployment.port),
                serde_json::json!({"pid": pid, "port": deployment.port}),
            )
            .await;
            Ok(match pid {
                Some(pid) => format!(
                    "{} 已启动（pid {pid}，端口 {}）",
                    deployment.system_key, deployment.port
                ),
                None => format!(
                    "{} 服务已启动（端口 {}）",
                    deployment.system_key, deployment.port
                ),
            })
        }
        Err(error) => {
            match pid {
                Some(pid) => {
                    let _ = terminate(pid);
                }
                None => {
                    let _ = stop_deployment(&deployment);
                }
            }
            sqlx::query(
                "UPDATE oams.system_deployments SET status = 'failed', last_error = $2, updated_at = now()
                  WHERE system_id = (SELECT system_id FROM oams.systems WHERE system_key = $1)",
            )
            .bind(key)
            .bind(&error)
            .execute(pool)
            .await
            .map_err(db)?;
            Err(error)
        }
    }
}

pub async fn stop_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (key, actor) = key_and_actor(args, "stop")?;
    let actor_id = actor_id_of(pool, actor.as_deref()).await?;
    println!("{}", stop(pool, &key, actor_id.as_deref()).await?);
    Ok(())
}

/// 停止一个系统，并把部署记录标为停止。
pub async fn stop(pool: &PgPool, key: &str, actor: Option<&str>) -> Result<String, String> {
    let deployment = find_deployment(pool, key)
        .await
        .map_err(db)?
        .ok_or_else(|| format!("系统 {key} 没有部署记录"))?;
    let message = if deployment_alive(&deployment) {
        stop_deployment(&deployment)?;
        mark_stopped(pool, key).await.map_err(db)?;
        format!("{} 已停止", deployment.system_key)
    } else {
        mark_stopped(pool, key).await.map_err(db)?;
        format!("{} 本来就不在运行，记录已标为停止", deployment.system_key)
    };
    audit(
        pool,
        actor,
        "system.stopped",
        key,
        format!("停止了系统 {key}"),
        serde_json::json!({}),
    )
    .await;
    Ok(message)
}

/// 卸载运行时：停服务、删服务，保留数据与发布目录，部署记录标为停止。
pub async fn uninstall_cli(
    pool: &PgPool,
    args: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let (key, actor) = key_and_actor(args, "uninstall")?;
    let actor_id = actor_id_of(pool, actor.as_deref()).await?;
    println!("{}", uninstall(pool, &key, actor_id.as_deref()).await?);
    Ok(())
}

/// 卸载运行时：停服务、删服务，保留数据与发布目录，部署记录标为停止。
pub async fn uninstall(pool: &PgPool, key: &str, actor: Option<&str>) -> Result<String, String> {
    let deployment = find_deployment(pool, key)
        .await
        .map_err(db)?
        .ok_or_else(|| format!("系统 {key} 没有部署记录"))?;
    stop_deployment(&deployment)?;
    if uses_service(&deployment) {
        service::uninstall(&service::service_name(key))?;
    }
    mark_stopped(pool, key).await.map_err(db)?;
    audit(
        pool,
        actor,
        "system.uninstalled",
        key,
        format!("卸载了系统 {key} 的运行时，数据和发布目录保留"),
        serde_json::json!({
            "data_dir": deployment.data_dir.to_string_lossy(),
            "release_dir": deployment.release_dir.to_string_lossy()
        }),
    )
    .await;
    Ok(format!(
        "{key} 已卸载；数据目录保留：{}",
        deployment.data_dir.display()
    ))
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

pub async fn rollback_cli(
    pool: &PgPool,
    args: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let (key, actor) = key_and_actor(args, "rollback")?;
    let actor_id = actor_id_of(pool, actor.as_deref()).await?;
    println!("{}", rollback(pool, &key, actor_id.as_deref()).await?);
    Ok(())
}

/// 回到上一个已登记的版本。端口与数据目录不变。
pub async fn rollback(pool: &PgPool, key: &str, actor: Option<&str>) -> Result<String, String> {
    let current: Option<String> = sqlx::query_scalar(
        "SELECT v.version
           FROM oams.system_deployments d
           JOIN oams.system_versions v ON v.system_version_id = d.system_version_id
           JOIN oams.systems s ON s.system_id = d.system_id
          WHERE s.system_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let current = current.ok_or_else(|| format!("系统 {key} 还没有部署，不能回滚"))?;
    let previous: Option<(String, Value)> = sqlx::query_as(
        "SELECT v.version, v.manifest
           FROM oams.system_versions v
           JOIN oams.systems s ON s.system_id = v.system_id
          WHERE s.system_key = $1 AND v.version <> $2
          ORDER BY v.created_at DESC
          LIMIT 1",
    )
    .bind(key)
    .bind(&current)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let (version, manifest) = previous.ok_or("没有更早的版本可以回滚")?;
    let manifest: Manifest =
        serde_json::from_value(manifest).map_err(|error| format!("版本清单读不出来：{error}"))?;
    let deployment = deploy(pool, &manifest, None)
        .await
        .map_err(|error| error.to_string())?;
    audit(
        pool,
        actor,
        "system.rolled_back",
        key,
        format!("把系统 {key} 从 {current} 回滚到 {version}"),
        serde_json::json!({"from": current, "to": version, "port": deployment.port}),
    )
    .await;
    Ok(format!(
        "{key} 已回滚到 {version}（端口 {}）",
        deployment.port
    ))
}

/// 切换到任意一个已登记版本。端口与数据目录不变，旧版本仍留在版本列表里。
pub async fn switch_version(
    pool: &PgPool,
    key: &str,
    target: &str,
    actor: Option<&str>,
) -> Result<String, String> {
    let current: Option<String> = sqlx::query_scalar(
        "SELECT v.version
           FROM oams.system_deployments d
           JOIN oams.system_versions v ON v.system_version_id = d.system_version_id
           JOIN oams.systems s ON s.system_id = d.system_id
          WHERE s.system_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(current) = current else {
        return Err(format!("系统 {key} 还没有部署，不能切换版本"));
    };
    if current == target {
        return Ok(format!("{key} 当前已经是版本 {target}"));
    }
    let found: Option<(String, Value)> = sqlx::query_as(
        "SELECT v.version, v.manifest
           FROM oams.system_versions v
           JOIN oams.systems s ON s.system_id = v.system_id
          WHERE s.system_key = $1 AND v.version = $2",
    )
    .bind(key)
    .bind(target)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some((version, manifest)) = found else {
        return Err(format!("系统 {key} 没有登记版本 {target}"));
    };
    let manifest: Manifest =
        serde_json::from_value(manifest).map_err(|error| format!("版本清单读不出来：{error}"))?;
    let deployment = deploy(pool, &manifest, None)
        .await
        .map_err(|error| format!("切换到版本 {version} 失败：{error}"))?;
    audit(
        pool,
        actor,
        "system.version_switched",
        key,
        format!("把系统 {key} 从版本 {current} 切换到 {version}"),
        serde_json::json!({"from": current, "to": version, "port": deployment.port}),
    )
    .await;
    Ok(format!(
        "{key} 已切换到版本 {version}（端口 {}）",
        deployment.port
    ))
}

pub async fn backup_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut key = None;
    let mut out = None;
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        match arg.as_str() {
            "--out" => out = Some(PathBuf::from(words.next().ok_or("--out 需要一个路径")?)),
            other if other.starts_with("--") => return Err(format!("未知选项 {other}").into()),
            other => key = Some(other.to_owned()),
        }
    }
    let key = key.ok_or("用法：oams-server system backup <系统 key> [--out <文件>]")?;
    let path = backup(pool, &key, out.as_deref()).await?;
    println!("已备份 {key} 的数据目录到 {}", path.display());
    Ok(())
}

/// 用 tar 打包系统数据目录（含 600 权限的 env 文件），返回备份文件路径。
pub async fn backup(pool: &PgPool, key: &str, out: Option<&Path>) -> Result<PathBuf, String> {
    let deployment = find_deployment(pool, key)
        .await
        .map_err(db)?
        .ok_or_else(|| format!("系统 {key} 没有部署记录"))?;
    let out = out.map(Path::to_path_buf).unwrap_or_else(|| {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        deployment
            .data_dir
            .parent()
            .unwrap_or(Path::new("."))
            .join("backups")
            .join(format!("system-data-{stamp}.tar.gz"))
    });
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let base = deployment.data_dir.parent().ok_or("数据目录没有上级")?;
    let name = deployment.data_dir.file_name().ok_or("数据目录没有名字")?;
    let status = Command::new("tar")
        .arg("-czf")
        .arg(&out)
        .arg("-C")
        .arg(base)
        .arg(name)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("打包失败".to_owned());
    }
    audit(
        pool,
        None,
        "system.backed_up",
        key,
        format!("备份了系统 {key} 的数据目录到 {}", out.display()),
        serde_json::json!({"path": out.to_string_lossy()}),
    )
    .await;
    Ok(out)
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
    String,
    i32,
    String,
    String,
    String,
    String,
    Option<i32>,
    Value,
);

async fn find_deployment(pool: &PgPool, key: &str) -> Result<Option<Deployment>, sqlx::Error> {
    let row: Option<DeploymentRow> = sqlx::query_as(
        "SELECT s.system_key, v.version, d.status, d.runtime_kind, d.command, d.args::text,
                d.port, d.release_dir, d.data_dir, d.log_path, d.env_path, d.pid, v.manifest
           FROM oams.system_deployments d
           JOIN oams.systems s USING (system_id)
           JOIN oams.system_versions v USING (system_version_id)
          WHERE s.system_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| {
        let limits = serde_json::from_value::<Manifest>(row.12)
            .ok()
            .and_then(|manifest| manifest.runtime)
            .map(|runtime| Limits {
                memory_mb: runtime.memory_mb,
                cpu_percent: runtime.cpu_percent,
            })
            .unwrap_or_default();
        Deployment {
            system_key: row.0,
            version: row.1,
            status: row.2,
            runtime_kind: row.3,
            command: row.4,
            args: serde_json::from_str(&row.5).unwrap_or_default(),
            port: row.6 as u16,
            release_dir: PathBuf::from(row.7),
            data_dir: PathBuf::from(row.8),
            log_path: PathBuf::from(row.9),
            env_path: PathBuf::from(row.10),
            pid: row.11.map(|pid| pid as u32),
            limits,
        }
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

fn key_and_actor(
    args: &[String],
    action: &str,
) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    let mut key = None;
    let mut actor = None;
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        match arg.as_str() {
            "--as" => actor = Some(words.next().ok_or("--as 需要一个账号")?.clone()),
            other if other.starts_with("--") => return Err(format!("未知选项 {other}").into()),
            other => key = Some(other.to_owned()),
        }
    }
    let key = key.ok_or(format!(
        "用法：oams-server system {action} <系统 key> [--as <账号>]"
    ))?;
    Ok((key, actor))
}

async fn member_id(pool: &PgPool, username: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT member_id::text FROM oams.workforce_members
          WHERE username = $1 AND employment_status = 'active'",
    )
    .bind(username)
    .fetch_optional(pool)
    .await
}

fn db(error: sqlx::Error) -> String {
    error.to_string()
}

async fn actor_id_of(pool: &PgPool, actor: Option<&str>) -> Result<Option<String>, sqlx::Error> {
    match actor {
        Some(username) => member_id(pool, username).await,
        None => Ok(None),
    }
}

async fn audit(
    pool: &PgPool,
    actor: Option<&str>,
    event: &str,
    key: &str,
    reason: String,
    after: Value,
) {
    let system_id: Option<String> =
        sqlx::query_scalar("SELECT system_id::text FROM oams.systems WHERE system_key = $1")
            .bind(key)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    let Some(system_id) = system_id else {
        return;
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
             (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, $2, 'system', $3::uuid, $4, $5::jsonb)",
    )
    .bind(actor.map(str::to_owned))
    .bind(event)
    .bind(&system_id)
    .bind(reason)
    .bind(after)
    .execute(pool)
    .await;
}

/// 只有 Windows 上的 `windows_service` 清单才走服务适配器；其他地方按进程运行时。
fn uses_service_kind(kind: &str) -> bool {
    cfg!(windows) && kind == "windows_service"
}

fn uses_service(deployment: &Deployment) -> bool {
    uses_service_kind(&deployment.runtime_kind)
}

fn service_spec_for(deployment: &Deployment) -> Result<Option<service::ServiceSpec>, String> {
    if !uses_service(deployment) {
        return Ok(None);
    }
    let name = service::service_name(&deployment.system_key);
    let mut command = deployment.release_dir.join(&deployment.command);
    let mut args = deployment.args.clone();
    if deployment.limits.any() {
        // 限额要有人一直持有 Job 句柄：服务启动的是监督进程，不是系统本身。
        command = place_supervisor(&deployment.release_dir)?;
        args = supervise::command_args(
            deployment.limits,
            &deployment.release_dir.join(&deployment.command),
            &deployment.args,
        );
    }
    Ok(Some(service::ServiceSpec {
        name: name.clone(),
        display_name: format!("OAMS 系统 {}", deployment.system_key),
        command,
        args,
        cwd: deployment.release_dir.clone(),
        env: read_env(&deployment.env_path)?,
        log_path: deployment.log_path.clone(),
        data_dir: deployment.data_dir.clone(),
        release_dir: deployment.release_dir.clone(),
        env_path: deployment.env_path.clone(),
        account: service::account_for(&name),
    }))
}

/// 把当前 OAMS 程序复制进发布目录，作为监督进程。
///
/// 服务账户对发布目录只有只读执行权限，放在这里就不用再单独授权；发布目录按版本
/// 不可变，回滚到旧版本时用的是当时那份副本。
fn place_supervisor(release_dir: &Path) -> Result<PathBuf, String> {
    let target = release_dir.join("oams-supervisor.exe");
    let source =
        std::env::current_exe().map_err(|error| format!("找不到 OAMS 程序路径：{error}"))?;
    if source == target {
        return Ok(target);
    }
    std::fs::copy(&source, &target)
        .map_err(|error| format!("复制监督进程到 {} 失败：{error}", target.display()))?;
    Ok(target)
}

fn deployment_alive(deployment: &Deployment) -> bool {
    if uses_service(deployment) {
        service::state(&service::service_name(&deployment.system_key))
            .ok()
            .flatten()
            .map(|state| {
                matches!(
                    state,
                    service::ServiceState::Running | service::ServiceState::StartPending
                )
            })
            .unwrap_or(false)
    } else {
        deployment.pid.map(alive).unwrap_or(false)
    }
}

fn stop_deployment(deployment: &Deployment) -> Result<(), String> {
    if uses_service(deployment) {
        service::stop(&service::service_name(&deployment.system_key))
    } else if let Some(pid) = deployment.pid.filter(|pid| alive(*pid)) {
        terminate(pid)
    } else {
        Ok(())
    }
}

fn data_size(path: &Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                total += data_size(&entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    total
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

/// 托管系统拿到干净的环境：只有清单声明的变量和几项运行必需值，
/// 不继承 OAMS 自己的数据库地址、密钥或会话配置。
fn apply_env(cmd: &mut Command, env: &BTreeMap<String, String>) {
    cmd.env_clear();
    #[cfg(unix)]
    for key in ["PATH", "HOME", "TMPDIR", "LANG", "LC_ALL"] {
        if let Ok(value) = std::env::var(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(windows)]
    for key in [
        "PATH",
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "ComSpec",
    ] {
        if let Ok(value) = std::env::var(key) {
            cmd.env(key, value);
        }
    }
    cmd.envs(env);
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
        .stdin(Stdio::null())
        .stdout(log_file)
        .stderr(error_file);
    apply_env(&mut cmd, env);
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

pub(super) fn tail(path: &Path, lines: usize) -> Result<Vec<String>, String> {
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

    /// 带限额的 windows_service 部署:服务跑的是监督进程,原程序作为它的参数。
    #[cfg(windows)]
    #[test]
    fn service_spec_wraps_limited_deployments() {
        let root = std::env::temp_dir().join(format!("oams-wrap-test-{}", std::process::id()));
        let release = root.join("release");
        let data = root.join("data");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let env_path = data.join("env");
        std::fs::write(&env_path, "PORT=18100\n").unwrap();
        let deployment = Deployment {
            system_key: "demo".to_owned(),
            version: "1.0.0".to_owned(),
            status: "stopped".to_owned(),
            runtime_kind: "windows_service".to_owned(),
            command: "app\\server.exe".to_owned(),
            args: vec!["--port".to_owned(), "18100".to_owned()],
            port: 18100,
            release_dir: release.clone(),
            data_dir: data,
            log_path: root.join("logs/server.log"),
            env_path,
            pid: None,
            limits: Limits {
                memory_mb: Some(256),
                cpu_percent: Some(50),
            },
        };
        let spec = service_spec_for(&deployment).unwrap().expect("服务配置");
        assert!(spec.command.ends_with("oams-supervisor.exe"));
        assert!(spec.command.exists(), "监督进程应已复制到发布目录");
        assert_eq!(spec.args[0], "supervise");
        let joined = spec.args.join(" ");
        assert!(joined.contains("--memory-mb 256"));
        assert!(joined.contains("--cpu-percent 50"));
        let program = spec.args.iter().position(|arg| arg == "--").unwrap() + 1;
        assert!(spec.args[program].ends_with("app\\server.exe"));
        let _ = std::fs::remove_dir_all(&root);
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
