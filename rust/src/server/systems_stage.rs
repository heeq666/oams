//! 站内安装的系统包暂存：上传后先解压、解析并校验，等管理员核对确认后再部署。
//!
//! 暂存目录在 `$OAMS_SYSTEMS_HOME/staging/<32 位十六进制 id>/`：
//! `package/` 是解压出来的系统包，`meta.json` 记原始文件名、大小、上传时间、上传人和包根相对路径。
//! 暂存包 24 小时后自动清理；部署成功或取消时立即删除。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::runner;
use super::systems::{self, LoadedPage, Manifest};

/// 暂存包多久没人确认就清理（秒）。
pub const STAGE_TTL_SECONDS: u64 = 24 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedMeta {
    pub filename: String,
    pub size: u64,
    pub uploaded_at: u64,
    pub uploaded_by: String,
    /// 包根相对暂存目录的路径，例如 `package` 或 `package/demo-web`。
    pub root: String,
}

pub struct StagedPackage {
    pub meta: StagedMeta,
    pub root: PathBuf,
    pub manifest: Manifest,
    pub pages: Vec<LoadedPage>,
}

pub fn staging_root() -> Result<PathBuf, String> {
    Ok(runner::home()?.join("staging"))
}

pub fn new_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// 暂存编号只允许 32 位小写十六进制：直接拼进路径，必须挡住 `..` 和分隔符。
pub fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn allowed_archive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".zip") || lower.ends_with(".tar.gz") || lower.ends_with(".tgz")
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// 清掉超过 24 小时还没确认部署的暂存包；清理失败不影响本次上传。
pub fn purge_expired() {
    let Ok(root) = staging_root() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let now = unix_now();
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if !meta.is_dir() {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(now);
        if now.saturating_sub(modified) > STAGE_TTL_SECONDS {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// 解压目录里的系统包根：清单直接在顶层，或只套了一层文件夹（压缩文件夹的常见形态）。
fn package_root(dir: &Path) -> Result<PathBuf, String> {
    if dir.join("oams-system.json").is_file() {
        return Ok(dir.to_path_buf());
    }
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)
        .map_err(|error| format!("读不了解压目录：{error}"))?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            !name.starts_with('.') && name != "__MACOSX"
        })
        .collect();
    if entries.len() == 1 {
        let only = entries[0].path();
        if only.is_dir() && only.join("oams-system.json").is_file() {
            return Ok(only);
        }
    }
    Err("压缩包里找不到 oams-system.json：请把清单、页面描述和程序文件放在包顶层，或整体套一层文件夹"
        .to_owned())
}

fn extract_archive(archive: &Path, into: &Path) -> Result<(), String> {
    let output = std::process::Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .output()
        .map_err(|error| format!("无法调用解压程序：{error}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err("解压失败：不是有效的系统压缩包（支持 .zip、.tar.gz、.tgz）".to_owned())
}

/// 把上传的压缩包解压到新的暂存目录并校验清单与页面；校验失败时删掉暂存目录并返回原因。
pub fn stage_upload(
    archive: &Path,
    filename: &str,
    size: u64,
    uploaded_by: &str,
) -> Result<String, String> {
    purge_expired();
    let root = staging_root()?;
    std::fs::create_dir_all(&root).map_err(|error| format!("建不了暂存目录：{error}"))?;
    let id = new_id();
    let dir = root.join(&id);
    std::fs::create_dir_all(&dir).map_err(|error| format!("建不了暂存目录：{error}"))?;
    let result = stage_into(&dir, archive, filename, size, uploaded_by);
    if let Err(error) = result {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(error);
    }
    Ok(id)
}

fn stage_into(
    dir: &Path,
    archive: &Path,
    filename: &str,
    size: u64,
    uploaded_by: &str,
) -> Result<(), String> {
    let extract_dir = dir.join("package");
    std::fs::create_dir_all(&extract_dir).map_err(|error| format!("建不了解压目录：{error}"))?;
    extract_archive(archive, &extract_dir)?;
    let root = package_root(&extract_dir)?;
    let dir_canon =
        std::fs::canonicalize(dir).map_err(|error| format!("找不到暂存目录：{error}"))?;
    let extract_canon =
        std::fs::canonicalize(&extract_dir).map_err(|error| format!("找不到解压目录：{error}"))?;
    let root_canon =
        std::fs::canonicalize(&root).map_err(|error| format!("找不到解压后的系统包：{error}"))?;
    if !root_canon.starts_with(&extract_canon) {
        return Err("压缩包的目录结构不合法".to_owned());
    }
    let manifest_path = root_canon.join("oams-system.json");
    let manifest_text = manifest_path.to_string_lossy().into_owned();
    let manifest = systems::load(&manifest_text)?;
    systems::load_pages(&manifest_text, &manifest)?;
    let relative = root_canon
        .strip_prefix(&dir_canon)
        .map_err(|_| "压缩包的目录结构不合法".to_owned())?;
    let meta = StagedMeta {
        filename: filename.to_owned(),
        size,
        uploaded_at: unix_now(),
        uploaded_by: uploaded_by.to_owned(),
        root: relative.to_string_lossy().replace('\\', "/"),
    };
    let meta_text = serde_json::to_string(&meta).map_err(|error| error.to_string())?;
    std::fs::write(dir.join("meta.json"), meta_text)
        .map_err(|error| format!("写不了暂存信息：{error}"))?;
    Ok(())
}

/// 读回暂存包并重新解析校验：页面每次打开都以磁盘上的清单和描述为准，不信任旧结论。
pub fn load_staged(id: &str) -> Result<StagedPackage, String> {
    if !valid_id(id) {
        return Err("暂存包不存在或已过期，请重新上传".to_owned());
    }
    let dir = staging_root()?.join(id);
    let meta_text = std::fs::read_to_string(dir.join("meta.json"))
        .map_err(|_| "暂存包不存在或已过期，请重新上传".to_owned())?;
    let meta: StagedMeta =
        serde_json::from_str(&meta_text).map_err(|_| "暂存包信息损坏，请重新上传".to_owned())?;
    let dir_canon =
        std::fs::canonicalize(&dir).map_err(|_| "暂存包不存在或已过期，请重新上传".to_owned())?;
    let root_canon = std::fs::canonicalize(dir.join(&meta.root))
        .map_err(|_| "暂存包不存在或已过期，请重新上传".to_owned())?;
    if !root_canon.starts_with(&dir_canon) {
        return Err("暂存包的目录结构不合法".to_owned());
    }
    let manifest_path = root_canon.join("oams-system.json");
    let manifest_text = manifest_path.to_string_lossy().into_owned();
    let manifest = systems::load(&manifest_text)?;
    let pages = systems::load_pages(&manifest_text, &manifest)?;
    Ok(StagedPackage {
        meta,
        root: root_canon,
        manifest,
        pages,
    })
}

/// 删除一个暂存包；已经不存在也算成功。
pub fn discard(id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("暂存包不存在或已过期，请重新上传".to_owned());
    }
    let dir = staging_root()?.join(id);
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() => {
            std::fs::remove_dir_all(&dir).map_err(|error| format!("删除暂存包失败：{error}"))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_32_lowercase_hex() {
        let id = new_id();
        assert_eq!(id.len(), 32);
        assert!(valid_id(&id));
        assert!(valid_id("0123456789abcdef0123456789abcdef"));
        assert!(!valid_id("0123456789ABCDEF0123456789abcdef"));
        assert!(!valid_id("../0123456789abcdef0123456789"));
        assert!(!valid_id("0123456789abcdef"));
        assert!(!valid_id(""));
    }

    #[test]
    fn only_archives_are_accepted() {
        assert!(allowed_archive("sampling.zip"));
        assert!(allowed_archive("Sampling.TAR.GZ"));
        assert!(allowed_archive("app.tgz"));
        assert!(!allowed_archive("oams-system.json"));
        assert!(!allowed_archive("notes.txt"));
        assert!(!allowed_archive(""));
    }

    #[test]
    fn package_root_accepts_flat_or_single_folder() {
        let base = std::env::temp_dir().join(format!("oams-package-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let flat = base.join("flat");
        std::fs::create_dir_all(&flat).unwrap();
        std::fs::write(flat.join("oams-system.json"), "{}").unwrap();
        assert_eq!(package_root(&flat).unwrap(), flat);

        let nested = base.join("nested");
        std::fs::create_dir_all(nested.join("sampling")).unwrap();
        std::fs::write(nested.join("sampling/oams-system.json"), "{}").unwrap();
        std::fs::write(nested.join(".DS_Store"), "").unwrap();
        assert_eq!(package_root(&nested).unwrap(), nested.join("sampling"));

        let missing = base.join("missing");
        std::fs::create_dir_all(missing.join("a")).unwrap();
        std::fs::create_dir_all(missing.join("b")).unwrap();
        assert!(package_root(&missing).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
