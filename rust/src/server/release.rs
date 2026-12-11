//! 发行版本、更新源与本机发布目录（站内更新）。
//!
//! 版本号来自构建时的 `OAMS_RELEASE_VERSION`；开发构建标记为 `0.0.0-dev`，
//! 不要伪装成某个发行版，否则接入方会拿旧站当新版本核对。更新源是
//! `OAMS_UPDATE_FEED` 指向的 JSON（本机路径或 http(s)），只描述「最新版本」：
//!
//! ```json
//! {"version":"0.2.1","released_at":"2026-12-08",
//!  "notes":"这次改了什么","url":"oams-server-0.2.1","sha256":"<64 位十六进制>"}
//! ```
//!
//! `url` 可以是 http(s)、绝对路径，或相对更新源所在目录的路径。`sha256` 必填，
//! 它是整条更新链的信任根：没有摘要的一律拒绝安装。
//!
//! 站内更新只在这种受管布局下执行：
//! `$OAMS_HOME/current -> releases/<版本>/oams-server`，外面由 `oams-run` 守着，
//! 进程退出码 3 表示「换好了，重启」。没有 `OAMS_HOME` 的部署照常提示新版本，
//! 但按钮是「当前部署请按文档手动更新」。

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const VERSION: &str = match option_env!("OAMS_RELEASE_VERSION") {
    Some(version) => version,
    None => "0.0.0-dev",
};
pub const BUILD: &str = match option_env!("OAMS_BUILD_ID") {
    Some(build) => build,
    None => "dev",
};

/// 退出码：受管部署的守护脚本看到它就把进程拉起来。
pub const RESTART_EXIT: i32 = 3;
const FEED_TTL: Duration = Duration::from_secs(30);
const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub released_at: String,
    #[serde(default)]
    pub notes: String,
    pub url: String,
    #[serde(default)]
    pub sha256: String,
}

type FeedResult = Result<Option<Manifest>, String>;
type CacheSlot = Option<(Instant, FeedResult)>;

static CACHE: Mutex<CacheSlot> = Mutex::new(None);

pub fn home() -> Option<PathBuf> {
    std::env::var("OAMS_HOME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// 受管布局：有发布目录，才允许在站内点「更新」。
pub fn managed() -> bool {
    home()
        .map(|home| home.join("releases").is_dir())
        .unwrap_or(false)
}

pub fn feed() -> Option<String> {
    std::env::var("OAMS_UPDATE_FEED")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 最新版本；没有配置更新源时是 `None`。结果缓存 30 秒，`force` 跳过缓存。
pub async fn latest(force: bool) -> Result<Option<Manifest>, String> {
    if !force
        && let Ok(cache) = CACHE.lock()
        && let Some((at, value)) = cache.as_ref()
        && at.elapsed() < FEED_TTL
    {
        return value.clone();
    }
    let value = match feed() {
        Some(source) => read_manifest(&source).await.map(Some),
        None => Ok(None),
    };
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((Instant::now(), value.clone()));
    }
    value
}

async fn read_manifest(source: &str) -> Result<Manifest, String> {
    let body = if is_http(source) {
        let response = reqwest::Client::new()
            .get(source)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|error| format!("更新源打不开：{error}"))?;
        if !response.status().is_success() {
            return Err(format!("更新源返回 {}", response.status()));
        }
        response
            .text()
            .await
            .map_err(|error| format!("读不了更新源：{error}"))?
    } else {
        std::fs::read_to_string(source).map_err(|error| format!("更新源打不开：{error}"))?
    };
    let manifest: Manifest =
        serde_json::from_str(&body).map_err(|error| format!("更新源格式不对：{error}"))?;
    if !valid_version(&manifest.version) {
        return Err(format!("更新源里的版本号不合法：{}", manifest.version));
    }
    Ok(manifest)
}

fn is_http(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

pub fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 40
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

/// 候选版本是否比正在运行的新：按 主.次.修 比数字，正式版高于同号预发布版。
pub fn newer(candidate: &str, running: &str) -> bool {
    let left = numbers(candidate);
    let right = numbers(running);
    left.0 > right.0
        || (left.0 == right.0
            && (left.1 > right.1
                || (left.1 == right.1
                    && (left.2 > right.2 || (left.2 == right.2 && left.3 < right.3)))))
}

/// (主, 次, 修, 预发布标记)：预发布 = 1，正式版 = 0；同号时正式版更新，
/// 所以比较时预发布标记要「更小才算新」。
fn numbers(value: &str) -> (u64, u64, u64, u8) {
    let core = value.split(['-', '+']).next().unwrap_or(value);
    let mut parts = core.split('.');
    let mut next = || {
        parts
            .next()
            .and_then(|part| part.parse::<u64>().ok())
            .unwrap_or(0)
    };
    let major = next();
    let minor = next();
    let patch = next();
    let prerelease = u8::from(value.contains('-'));
    (major, minor, patch, prerelease)
}

/// 下载安装包；`sha256` 不符或缺失都拒绝。
pub async fn fetch(manifest: &Manifest) -> Result<Vec<u8>, String> {
    let bytes = if is_http(&manifest.url) {
        let response = reqwest::Client::new()
            .get(&manifest.url)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|error| format!("下载失败：{error}"))?;
        if !response.status().is_success() {
            return Err(format!("下载返回 {}", response.status()));
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_ARTIFACT_BYTES)
        {
            return Err("安装包太大，已拒绝".to_owned());
        }
        response
            .bytes()
            .await
            .map_err(|error| format!("下载中断：{error}"))?
            .to_vec()
    } else {
        let path = artifact_path(manifest)?;
        std::fs::read(&path).map_err(|error| format!("读不了安装包：{error}"))?
    };
    if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err("安装包太大，已拒绝".to_owned());
    }
    verify(manifest, &bytes)?;
    Ok(bytes)
}

fn artifact_path(manifest: &Manifest) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(&manifest.url);
    if candidate.is_absolute() {
        return Ok(candidate);
    }
    let source = feed().ok_or("没有配置更新源")?;
    let base = Path::new(&source)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Ok(base.join(candidate))
}

pub fn verify(manifest: &Manifest, bytes: &[u8]) -> Result<(), String> {
    let expected = manifest.sha256.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("更新源缺少有效的 sha256，已拒绝安装".to_owned());
    }
    let actual = format!("{:x}", Sha256::digest(bytes));
    if actual != expected {
        return Err("安装包摘要不符，已拒绝安装".to_owned());
    }
    Ok(())
}

/// 写进 releases/<版本>/，再把 current 指过去；最后一步是一次 rename，失败不会留半截。
pub fn install(manifest: &Manifest, bytes: &[u8]) -> Result<PathBuf, String> {
    let home = home().ok_or("这个部署没有配置 OAMS_HOME，不能在站内更新")?;
    if !valid_version(&manifest.version) {
        return Err("版本号不合法".to_owned());
    }
    let releases = home.join("releases");
    std::fs::create_dir_all(&releases).map_err(|error| format!("建发布目录失败：{error}"))?;
    let dir = releases.join(&manifest.version);
    std::fs::create_dir_all(&dir).map_err(|error| format!("建版本目录失败：{error}"))?;
    let target = dir.join(format!("oams-server{}", std::env::consts::EXE_SUFFIX));
    let temp = dir.join(".oams-server.new");
    std::fs::write(&temp, bytes).map_err(|error| format!("写二进制失败：{error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("设置可执行权限失败：{error}"))?;
    }
    std::fs::rename(&temp, &target).map_err(|error| format!("替换二进制失败：{error}"))?;
    let link = home.join("current");
    let staging = home.join(".current.new");
    let _ = std::fs::remove_file(&staging);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(Path::new("releases").join(&manifest.version), &staging)
            .map_err(|error| format!("切换版本失败：{error}"))?;
        std::fs::rename(&staging, &link).map_err(|error| format!("切换版本失败：{error}"))?;
    }
    #[cfg(windows)]
    {
        // Windows 用目录符号链接，需要开发者模式或管理员权限；rename 不能覆盖
        // 已有目录，所以先移除旧指针。
        std::os::windows::fs::symlink_dir(Path::new("releases").join(&manifest.version), &staging)
            .map_err(|error| format!("切换版本失败（需要符号链接权限）：{error}"))?;
        if std::fs::symlink_metadata(&link).is_ok() {
            std::fs::remove_dir(&link).map_err(|error| format!("移除旧版本指针失败：{error}"))?;
        }
        std::fs::rename(&staging, &link).map_err(|error| format!("切换版本失败：{error}"))?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (&link, &staging);
        return Err("这个平台不支持站内更新".to_owned());
    }
    Ok(target)
}

/// 进程重启后把中断的更新记录收尾，并保证当前版本有一条系统公告。
pub async fn reconcile(pool: &sqlx::PgPool) {
    let _ = sqlx::query(
        "UPDATE oams.system_updates
            SET status = 'done', finished_at = now(),
                message = COALESCE(message, '新版本已启动')
          WHERE status = 'restarting' AND to_version = $1",
    )
    .bind(VERSION)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
                (event_type, subject_type, reason, after_state)
         SELECT 'system.updated', 'system', $1, jsonb_build_object('version', $1)
          WHERE NOT EXISTS (
                SELECT 1 FROM oams.workforce_audit_events
                 WHERE event_type = 'system.updated' AND after_state->>'version' = $1)",
    )
    .bind(VERSION)
    .execute(pool)
    .await;
}

#[cfg(test)]
mod tests {
    use super::{newer, numbers, valid_version};

    #[test]
    fn versions_compare() {
        assert!(newer("0.2.1", "0.2.0"));
        assert!(newer("0.3.0", "0.2.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.1.9", "0.2.0"));
        assert!(newer("0.2.1", "0.2.1-rc1"));
        assert!(!newer("0.2.1-rc1", "0.2.1"));
    }

    #[test]
    fn versions_parse_and_validate() {
        assert_eq!(numbers("0.2.10"), (0, 2, 10, 0));
        assert_eq!(numbers("1.2.3-rc1"), (1, 2, 3, 1));
        assert!(valid_version("0.2.1"));
        assert!(!valid_version("../etc/passwd"));
        assert!(!valid_version(""));
        assert!(!valid_version(".0.1"));
        assert!(!valid_version("0.2.1/../x"));
    }
}
