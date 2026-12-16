//! 系统托管的地基：系统清单、静态校验、系统与安装登记。
//!
//! 清单是纯数据，OAMS 不执行其中任何逻辑。这里只做三件事：
//! 把 `oams-system.json` 解析成类型、给出指到字段的问题、把系统和部门安装写进库。
//! 运行托管系统（Windows 服务、入口代理、嵌入令牌）是后续分片，不在这里。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};

pub const MANIFEST_SCHEMA: &str = "0.1";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: String,
    pub system: SystemInfo,
    pub owner_departments: Vec<String>,
    #[serde(default)]
    pub departments: Vec<DepartmentDecl>,
    #[serde(default)]
    pub presentation: Presentation,
    #[serde(default)]
    pub runtime: Option<Runtime>,
    #[serde(default)]
    pub pages: Vec<PageDecl>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SystemInfo {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DepartmentDecl {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub parent_code: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub height: Option<u64>,
}

fn default_entry() -> String {
    "embedded".to_owned()
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            entry: default_entry(),
            path: None,
            height: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    pub kind: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub port: Option<u32>,
    #[serde(default)]
    pub health_path: Option<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// Windows Job Objects 的内存上限（MB），只用于 windows_service。
    #[serde(default)]
    pub memory_mb: Option<u64>,
    /// Windows Job Objects 的 CPU 硬上限（百分比 1 到 100）。
    #[serde(default)]
    pub cpu_percent: Option<u8>,
}

impl Runtime {
    pub fn has_limits(&self) -> bool {
        self.memory_mb.is_some() || self.cpu_percent.is_some()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PageDecl {
    pub interface_id: String,
    pub name: String,
    pub descriptor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub path: String,
    pub message: String,
}

impl Problem {
    fn new(code: &'static str, path: &str, message: impl Into<String>) -> Self {
        Self {
            code,
            path: path.to_owned(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() {
            write!(f, "[{}] {}", self.code, self.message)
        } else {
            write!(f, "[{}] {}: {}", self.code, self.path, self.message)
        }
    }
}

impl Manifest {
    pub fn parse(value: &Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value.clone())
    }

    /// 规范化序列化后的 SHA-256；同版本清单靠它判断是否被改过。
    pub fn digest(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("清单可以序列化");
        hex(&Sha256::digest(bytes))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn validate(value: &Value) -> Vec<Problem> {
    let manifest: Manifest = match Manifest::parse(value) {
        Ok(manifest) => manifest,
        Err(error) => {
            return vec![Problem::new(
                "MANIFEST_INVALID",
                "",
                format!("清单结构不符：{error}"),
            )];
        }
    };
    let mut problems = Vec::new();
    if manifest.schema_version != MANIFEST_SCHEMA {
        problems.push(Problem::new(
            "SCHEMA_UNSUPPORTED",
            "schema_version",
            format!(
                "只支持 {MANIFEST_SCHEMA}，清单写的是 {}",
                manifest.schema_version
            ),
        ));
    }
    if !is_key(&manifest.system.key) {
        problems.push(Problem::new(
            "SYSTEM_KEY_INVALID",
            "system.key",
            "小写字母开头，只含小写字母、数字和连字符，2 到 40 位",
        ));
    }
    if manifest.system.name.trim().is_empty() || chars(&manifest.system.name) > 60 {
        problems.push(Problem::new(
            "SYSTEM_NAME_INVALID",
            "system.name",
            "显示名 1 到 60 字",
        ));
    }
    if chars(&manifest.system.vendor) > 60 {
        problems.push(Problem::new(
            "SYSTEM_VENDOR_TOO_LONG",
            "system.vendor",
            "最多 60 字",
        ));
    }
    if chars(&manifest.system.description) > 200 {
        problems.push(Problem::new(
            "SYSTEM_DESCRIPTION_TOO_LONG",
            "system.description",
            "最多 200 字",
        ));
    }
    if !is_semver(&manifest.system.version) {
        problems.push(Problem::new(
            "SYSTEM_VERSION_INVALID",
            "system.version",
            "要写成 1.0.0 这样的版本号",
        ));
    }
    if manifest.owner_departments.is_empty() {
        problems.push(Problem::new(
            "OWNER_DEPARTMENT_REQUIRED",
            "owner_departments",
            "至少写一个归属部门",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for (index, code) in manifest.owner_departments.iter().enumerate() {
        if !is_code(code) {
            problems.push(Problem::new(
                "DEPARTMENT_CODE_INVALID",
                &format!("owner_departments[{index}]"),
                "部门代码形如 DESIGN，大写字母、数字或下划线",
            ));
        }
        if !seen.insert(code.as_str()) {
            problems.push(Problem::new(
                "DEPARTMENT_DUPLICATE",
                &format!("owner_departments[{index}]"),
                format!("部门 {code} 重复"),
            ));
        }
    }
    let mut declared = std::collections::HashSet::new();
    for (index, department) in manifest.departments.iter().enumerate() {
        let path = format!("departments[{index}]");
        if !is_code(&department.code) {
            problems.push(Problem::new(
                "DEPARTMENT_CODE_INVALID",
                &format!("{path}.code"),
                "部门代码形如 DESIGN，大写字母、数字或下划线",
            ));
        }
        if !declared.insert(department.code.as_str()) {
            problems.push(Problem::new(
                "DEPARTMENT_DUPLICATE",
                &format!("{path}.code"),
                format!("部门 {} 重复声明", department.code),
            ));
        }
        if department.name.trim().is_empty() || chars(&department.name) > 40 {
            problems.push(Problem::new(
                "DEPARTMENT_NAME_INVALID",
                &format!("{path}.name"),
                "部门名 1 到 40 字",
            ));
        }
        if let Some(parent) = &department.parent_code {
            if !is_code(parent) {
                problems.push(Problem::new(
                    "DEPARTMENT_CODE_INVALID",
                    &format!("{path}.parent_code"),
                    "上级部门代码格式不对",
                ));
            }
            if parent == &department.code {
                problems.push(Problem::new(
                    "DEPARTMENT_PARENT_SELF",
                    &format!("{path}.parent_code"),
                    "上级不能是自己",
                ));
            }
        }
    }
    if !matches!(
        manifest.presentation.entry.as_str(),
        "embedded" | "standalone" | "both"
    ) {
        problems.push(Problem::new(
            "PRESENTATION_ENTRY_INVALID",
            "presentation.entry",
            "只能是 embedded、standalone 或 both",
        ));
    }
    if let Some(path) = &manifest.presentation.path
        && (!path.starts_with('/') || path.contains("//") || path.chars().any(char::is_whitespace))
    {
        problems.push(Problem::new(
            "PRESENTATION_PATH_INVALID",
            "presentation.path",
            "以 / 开头，不能有空格或双斜杠",
        ));
    }
    if let Some(height) = manifest.presentation.height
        && !(320..=4000).contains(&height)
    {
        problems.push(Problem::new(
            "PRESENTATION_HEIGHT_INVALID",
            "presentation.height",
            "嵌入高度 320 到 4000",
        ));
    }
    if let Some(runtime) = &manifest.runtime {
        if !matches!(
            runtime.kind.as_str(),
            "windows_service" | "process" | "container"
        ) {
            problems.push(Problem::new(
                "RUNTIME_KIND_INVALID",
                "runtime.kind",
                "只能是 windows_service、process 或 container",
            ));
        }
        match &runtime.command {
            Some(command) if is_relative_path(command) => {}
            Some(_) => problems.push(Problem::new(
                "RUNTIME_COMMAND_INVALID",
                "runtime.command",
                "包内相对路径，不能是绝对路径或含 ..",
            )),
            None => problems.push(Problem::new(
                "RUNTIME_COMMAND_REQUIRED",
                "runtime.command",
                "声明了 runtime 就要写启动命令",
            )),
        }
        if runtime.args.len() > 32 {
            problems.push(Problem::new(
                "RUNTIME_ARGS_TOO_MANY",
                "runtime.args",
                "参数最多 32 个",
            ));
        }
        for (index, arg) in runtime.args.iter().enumerate() {
            if arg.contains('\n') || arg.contains('\r') {
                problems.push(Problem::new(
                    "RUNTIME_ARG_INVALID",
                    &format!("runtime.args[{index}]"),
                    "参数不能换行",
                ));
            }
        }
        if let Some(port) = runtime.port
            && port > 65535
        {
            problems.push(Problem::new(
                "RUNTIME_PORT_INVALID",
                "runtime.port",
                "端口 0 到 65535，0 表示由 OAMS 分配",
            ));
        }
        if let Some(path) = &runtime.health_path
            && !path.starts_with('/')
        {
            problems.push(Problem::new(
                "RUNTIME_HEALTH_PATH_INVALID",
                "runtime.health_path",
                "以 / 开头",
            ));
        }
        for (key, value) in &runtime.env {
            if !is_env_key(key) {
                problems.push(Problem::new(
                    "RUNTIME_ENV_KEY_INVALID",
                    &format!("runtime.env.{key}"),
                    "环境变量名要大写字母、数字或下划线",
                ));
            }
            if value.contains('\n') || value.contains('\r') {
                problems.push(Problem::new(
                    "RUNTIME_ENV_VALUE_INVALID",
                    &format!("runtime.env.{key}"),
                    "值不能换行",
                ));
            }
        }
        if let Some(memory) = runtime.memory_mb
            && !(16..=262_144).contains(&memory)
        {
            problems.push(Problem::new(
                "RUNTIME_MEMORY_LIMIT_INVALID",
                "runtime.memory_mb",
                "内存上限 16 到 262144 MB",
            ));
        }
        if let Some(cpu) = runtime.cpu_percent
            && !(1..=100).contains(&cpu)
        {
            problems.push(Problem::new(
                "RUNTIME_CPU_LIMIT_INVALID",
                "runtime.cpu_percent",
                "CPU 上限 1 到 100 的百分比",
            ));
        }
        if runtime.has_limits() && runtime.kind != "windows_service" {
            problems.push(Problem::new(
                "RUNTIME_LIMITS_REQUIRE_SERVICE",
                "runtime",
                "内存与 CPU 限额只用于 windows_service 运行时",
            ));
        }
    }
    let mut page_ids = std::collections::HashSet::new();
    for (index, page) in manifest.pages.iter().enumerate() {
        let path = format!("pages[{index}]");
        if !is_page_id(&page.interface_id) {
            problems.push(Problem::new(
                "PAGE_ID_INVALID",
                &format!("{path}.interface_id"),
                "小写字母或数字开头，只含小写字母、数字和连字符",
            ));
        }
        if !page_ids.insert(page.interface_id.as_str()) {
            problems.push(Problem::new(
                "PAGE_ID_DUPLICATE",
                &format!("{path}.interface_id"),
                format!("页面 {} 重复", page.interface_id),
            ));
        }
        if page.name.trim().is_empty() || chars(&page.name) > 60 {
            problems.push(Problem::new(
                "PAGE_NAME_INVALID",
                &format!("{path}.name"),
                "页面名 1 到 60 字",
            ));
        }
        if !is_relative_path(&page.descriptor) || !page.descriptor.ends_with(".json") {
            problems.push(Problem::new(
                "PAGE_DESCRIPTOR_INVALID",
                &format!("{path}.descriptor"),
                "包内相对 .json 路径",
            ));
        }
    }
    let mut capabilities = std::collections::HashSet::new();
    for (index, capability) in manifest.capabilities.iter().enumerate() {
        if !is_capability(capability) {
            problems.push(Problem::new(
                "CAPABILITY_INVALID",
                &format!("capabilities[{index}]"),
                "形如 entries:read:dept，不能是通配符",
            ));
        }
        if !capabilities.insert(capability.as_str()) {
            problems.push(Problem::new(
                "CAPABILITY_DUPLICATE",
                &format!("capabilities[{index}]"),
                format!("能力 {capability} 重复"),
            ));
        }
    }
    problems
}

fn chars(value: &str) -> usize {
    value.chars().count()
}

fn is_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    (2..=40).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn is_code(value: &str) -> bool {
    let bytes = value.as_bytes();
    (2..=32).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_')
}

fn is_semver(value: &str) -> bool {
    let core = value.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_relative_path(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || value.starts_with('/') || value.starts_with('\\') || value.contains(':')
    {
        return false;
    }
    value
        .split(['/', '\\'])
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn is_env_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    (2..=64).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_')
}

fn is_page_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (2..=64).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
        })
}

fn is_capability(value: &str) -> bool {
    let bytes = value.as_bytes();
    (3..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b':' | b'_' | b'-')
        })
        && !value.contains('*')
}

/// 读清单文件并校验；成功时返回解析好的清单。
pub fn load(path: &str) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("读不了 {path}：{error}"))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("{path} 不是合法 JSON：{error}"))?;
    let problems = validate(&value);
    if !problems.is_empty() {
        return Err(problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"));
    }
    Manifest::parse(&value).map_err(|error| error.to_string())
}

pub fn check_cli(args: &[String]) -> Result<(), String> {
    let [path] = args else {
        return Err("用法：oams-server system check <oams-system.json>".into());
    };
    let manifest = load(path)?;
    println!(
        "清单有效：{}（{} {}）",
        manifest.system.name, manifest.system.key, manifest.system.version
    );
    println!("归属部门：{}", manifest.owner_departments.join(", "));
    println!(
        "页面：{}，能力：{}，呈现：{}",
        manifest.pages.len(),
        manifest.capabilities.len(),
        manifest.presentation.entry
    );
    println!("摘要：{}", manifest.digest());
    Ok(())
}

#[derive(Debug, Default)]
pub struct RegisterReport {
    pub system_key: String,
    pub version: String,
    pub created_departments: Vec<String>,
    pub installed_departments: Vec<String>,
    pub already_installed: Vec<String>,
}

pub async fn register_cli(
    pool: &PgPool,
    args: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut dry_run = false;
    let mut path = None;
    for arg in args {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            other if other.starts_with("--") => {
                return Err(format!("未知选项 {other}").into());
            }
            other => path = Some(other.to_owned()),
        }
    }
    let path = path.ok_or("用法：oams-server system register <oams-system.json> [--dry-run]")?;
    let manifest = load(&path)?;
    let report = register(pool, &manifest, dry_run).await?;
    if dry_run {
        println!("试运行，未写入数据库。");
    }
    println!(
        "系统 {} {}：新建部门 {}，新装部门 {}，已装部门 {}",
        report.system_key,
        report.version,
        if report.created_departments.is_empty() {
            "无".to_owned()
        } else {
            report.created_departments.join(", ")
        },
        if report.installed_departments.is_empty() {
            "无".to_owned()
        } else {
            report.installed_departments.join(", ")
        },
        if report.already_installed.is_empty() {
            "无".to_owned()
        } else {
            report.already_installed.join(", ")
        }
    );
    Ok(())
}

/// 登记系统、不可变版本和部门安装。`dry_run` 在同一事务里执行后整体回滚。
pub async fn register(
    pool: &PgPool,
    manifest: &Manifest,
    dry_run: bool,
) -> Result<RegisterReport, Box<dyn std::error::Error>> {
    let mut report = RegisterReport {
        system_key: manifest.system.key.clone(),
        version: manifest.system.version.clone(),
        ..RegisterReport::default()
    };
    let mut tx = pool.begin().await?;
    register_in_tx(&mut tx, manifest, &mut report).await?;
    if dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    Ok(report)
}

/// 在同一事务里登记系统、版本与部门安装；安装器复用它，避免嵌套事务。
async fn register_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    manifest: &Manifest,
    report: &mut RegisterReport,
) -> Result<(), Box<dyn std::error::Error>> {
    let digest = manifest.digest();
    let system_id: String = sqlx::query_scalar(
        "INSERT INTO oams.systems (system_key, name, vendor, description)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (system_key) DO UPDATE
            SET name = EXCLUDED.name,
                vendor = EXCLUDED.vendor,
                description = EXCLUDED.description,
                updated_at = now()
         RETURNING system_id::text",
    )
    .bind(&manifest.system.key)
    .bind(manifest.system.name.trim())
    .bind(manifest.system.vendor.trim())
    .bind(manifest.system.description.trim())
    .fetch_one(&mut **tx)
    .await?;
    let inserted: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.system_versions (system_id, version, manifest, manifest_sha256)
         VALUES ($1::uuid, $2, $3, $4)
         ON CONFLICT (system_id, version) DO NOTHING
         RETURNING system_version_id::text",
    )
    .bind(&system_id)
    .bind(&manifest.system.version)
    .bind(serde_json::to_value(manifest)?)
    .bind(&digest)
    .fetch_optional(&mut **tx)
    .await?;
    if inserted.is_none() {
        let existing: String = sqlx::query_scalar(
            "SELECT manifest_sha256 FROM oams.system_versions
              WHERE system_id = $1::uuid AND version = $2",
        )
        .bind(&system_id)
        .bind(&manifest.system.version)
        .fetch_one(&mut **tx)
        .await?;
        if existing != digest {
            return Err(format!(
                "系统 {} 的 {} 已经登记过，但清单内容不同；请改版本号再提交",
                manifest.system.key, manifest.system.version
            )
            .into());
        }
    }
    for department in &manifest.departments {
        ensure_department(tx, department, report).await?;
    }
    for code in &manifest.owner_departments {
        let found: Option<(String, String)> = sqlx::query_as(
            "SELECT org_unit_id::text, unit_type
               FROM oams.org_units
              WHERE org_code = $1 AND status = 'active'",
        )
        .bind(code)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((org_unit_id, unit_type)) = found else {
            return Err(format!(
                "部门 {code} 不存在：请在清单 departments 里声明，或先由管理员建好"
            )
            .into());
        };
        if unit_type == "company" {
            return Err(format!("{code} 是公司级单位，不能作为系统的归属部门").into());
        }
        let installed: Option<String> = sqlx::query_scalar(
            "INSERT INTO oams.system_installations (system_id, org_unit_id)
             VALUES ($1::uuid, $2::uuid)
             ON CONFLICT (system_id, org_unit_id) DO NOTHING
             RETURNING installation_id::text",
        )
        .bind(&system_id)
        .bind(&org_unit_id)
        .fetch_optional(&mut **tx)
        .await?;
        if installed.is_some() {
            report.installed_departments.push(code.clone());
        } else {
            report.already_installed.push(code.clone());
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct InstallReport {
    pub system_key: String,
    pub version: String,
    pub created_departments: Vec<String>,
    pub installed_departments: Vec<String>,
    pub already_installed: Vec<String>,
    pub created_pages: Vec<String>,
    pub existing_pages: Vec<String>,
}

pub struct LoadedPage {
    key: String,
    name: String,
    org_code: String,
    descriptor: Value,
}

pub async fn install_cli(pool: &PgPool, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut dry_run = false;
    let mut actor = None;
    let mut path = None;
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--as" => actor = Some(words.next().ok_or("--as 需要一个账号")?.clone()),
            other if other.starts_with("--") => return Err(format!("未知选项 {other}").into()),
            other => path = Some(other.to_owned()),
        }
    }
    let path =
        path.ok_or("用法：oams-server system install <oams-system.json> --as <账号> [--dry-run]")?;
    let actor = actor.ok_or("安装要写明操作人：--as <账号>")?;
    let manifest = load(&path)?;
    let pages = load_pages(&path, &manifest)?;
    let report = install(pool, &manifest, &pages, &actor, dry_run).await?;
    if dry_run {
        println!("试运行，未写入数据库。");
    }
    println!(
        "系统 {} {}：新建部门 {}，新装部门 {}，已装部门 {}",
        report.system_key,
        report.version,
        list_or_none(&report.created_departments),
        list_or_none(&report.installed_departments),
        list_or_none(&report.already_installed)
    );
    println!(
        "页面：新建 {}，已存在 {}",
        list_or_none(&report.created_pages),
        list_or_none(&report.existing_pages)
    );
    Ok(())
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "无".to_owned()
    } else {
        items.join(", ")
    }
}

pub(super) fn load_pages(
    manifest_path: &str,
    manifest: &Manifest,
) -> Result<Vec<LoadedPage>, String> {
    let base = std::path::Path::new(manifest_path)
        .parent()
        .unwrap_or(std::path::Path::new("."));
    let allowed: std::collections::HashSet<&str> = manifest
        .owner_departments
        .iter()
        .chain(
            manifest
                .departments
                .iter()
                .map(|department| &department.code),
        )
        .map(String::as_str)
        .collect();
    let mut pages = Vec::new();
    for page in &manifest.pages {
        let full = base.join(&page.descriptor);
        let text = std::fs::read_to_string(&full)
            .map_err(|error| format!("读不了页面描述 {}：{error}", full.display()))?;
        let descriptor: Value = serde_json::from_str(&text)
            .map_err(|error| format!("{} 不是合法 JSON：{error}", full.display()))?;
        if descriptor.get("interface_id").and_then(Value::as_str)
            != Some(page.interface_id.as_str())
        {
            return Err(format!(
                "清单页面 {} 与描述里的 interface_id 不一致",
                page.interface_id
            ));
        }
        let org_code = descriptor
            .get("org_unit_code")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !allowed.contains(org_code) {
            return Err(format!(
                "页面 {} 的部门 {org_code} 不在系统清单声明的部门里",
                page.interface_id
            ));
        }
        let problems = oams_descriptor::check_structure(&descriptor);
        if !problems.is_empty() {
            return Err(format!(
                "页面 {} 描述不合法：{}",
                page.interface_id,
                problems
                    .iter()
                    .map(format_descriptor_problem)
                    .collect::<Vec<_>>()
                    .join("；")
            ));
        }
        pages.push(LoadedPage {
            key: page.interface_id.clone(),
            name: page.name.clone(),
            org_code: org_code.to_owned(),
            descriptor,
        });
    }
    Ok(pages)
}

fn format_descriptor_problem(problem: &Value) -> String {
    match problem {
        Value::Array(parts) => parts
            .iter()
            .map(|part| part.as_str().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

/// 安装：登记系统与部门，再把清单里的页面建成草稿。任何一步失败整体回滚。
pub async fn install(
    pool: &PgPool,
    manifest: &Manifest,
    pages: &[LoadedPage],
    actor_username: &str,
    dry_run: bool,
) -> Result<InstallReport, Box<dyn std::error::Error>> {
    let mut report = InstallReport {
        system_key: manifest.system.key.clone(),
        version: manifest.system.version.clone(),
        ..InstallReport::default()
    };
    let mut tx = pool.begin().await?;
    let actor: Option<String> = sqlx::query_scalar(
        "SELECT member_id::text
           FROM oams.workforce_members
          WHERE username = $1 AND employment_status = 'active'",
    )
    .bind(actor_username)
    .fetch_optional(&mut *tx)
    .await?;
    let actor = actor.ok_or_else(|| format!("账号 {actor_username} 不存在或已离职"))?;
    let mut registry = RegisterReport::default();
    register_in_tx(&mut tx, manifest, &mut registry).await?;
    report.created_departments = registry.created_departments;
    report.installed_departments = registry.installed_departments;
    report.already_installed = registry.already_installed;
    for page in pages {
        let org_unit_id: String = sqlx::query_scalar(
            "SELECT org_unit_id::text
               FROM oams.org_units
              WHERE org_code = $1 AND status = 'active'",
        )
        .bind(&page.org_code)
        .fetch_one(&mut *tx)
        .await?;
        let existing: Option<(String, String, bool)> = sqlx::query_as(
            "SELECT interface_id::text, status, descriptor = $3::jsonb
               FROM oams.interfaces
              WHERE org_unit_id = $1::uuid AND slug = $2
              ORDER BY version_no DESC
              LIMIT 1",
        )
        .bind(&org_unit_id)
        .bind(&page.key)
        .bind(page.descriptor.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((_, status, same)) = existing {
            if !same {
                return Err(format!(
                    "页面 {} 已存在且内容不同（{status}）；改版请走 revisions，安装器不会覆盖",
                    page.key
                )
                .into());
            }
            report.existing_pages.push(page.key.clone());
            continue;
        }
        let version_no: i32 = sqlx::query_scalar(
            "SELECT COALESCE(max(version_no), 0) + 1
               FROM oams.interfaces
              WHERE org_unit_id = $1::uuid AND slug = $2",
        )
        .bind(&org_unit_id)
        .bind(&page.key)
        .fetch_one(&mut *tx)
        .await?;
        let interface_id: String = sqlx::query_scalar(
            "INSERT INTO oams.interfaces
                 (org_unit_id, slug, name, schema_version, descriptor, version_no, created_by, updated_by)
             VALUES ($1::uuid, $2, $3, $4, $5::jsonb, $6, $7::uuid, $7::uuid)
             RETURNING interface_id::text",
        )
        .bind(&org_unit_id)
        .bind(&page.key)
        .bind(&page.name)
        .bind(
            page.descriptor
                .get("schema_version")
                .and_then(Value::as_str)
                .unwrap_or("0.1"),
        )
        .bind(page.descriptor.to_string())
        .bind(version_no)
        .bind(&actor)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events
                 (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
             VALUES ($1::uuid, 'interface.created', 'interface', $2::uuid, $3, $4, $5)",
        )
        .bind(&actor)
        .bind(&interface_id)
        .bind(format!(
            "系统 {} {} 安装页面草稿「{}」",
            manifest.system.key, manifest.system.version, page.name
        ))
        .bind(serde_json::json!({
            "system_key": manifest.system.key,
            "system_version": manifest.system.version,
            "slug": page.key,
            "version_no": version_no,
        }))
        .bind(serde_json::json!({
            "system_key": manifest.system.key,
            "system_version": manifest.system.version,
        }))
        .execute(&mut *tx)
        .await?;
        report.created_pages.push(page.key.clone());
    }
    if dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    Ok(report)
}

async fn ensure_department(
    tx: &mut Transaction<'_, Postgres>,
    department: &DepartmentDecl,
    report: &mut RegisterReport,
) -> Result<(), Box<dyn std::error::Error>> {
    let existing: Option<(String, String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, name, unit_type
           FROM oams.org_units
          WHERE org_code = $1",
    )
    .bind(&department.code)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((_, name, unit_type)) = existing {
        if unit_type != "department" {
            return Err(format!(
                "{} 已存在，类型是 {}；系统清单只能登记部门",
                department.code, unit_type
            )
            .into());
        }
        if name != department.name {
            return Err(format!(
                "部门 {} 已存在，名字是「{}」，清单写的是「{}」；OAMS 不会自动改名",
                department.code, name, department.name
            )
            .into());
        }
        return Ok(());
    }
    let parent_id: Option<String> = match &department.parent_code {
        Some(code) => Some(
            sqlx::query_scalar(
                "SELECT org_unit_id::text
                   FROM oams.org_units
                  WHERE org_code = $1 AND status = 'active'",
            )
            .bind(code)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| format!("上级部门 {code} 不存在"))?,
        ),
        None => None,
    };
    sqlx::query(
        "INSERT INTO oams.org_units (org_code, name, unit_type, parent_org_unit_id)
         VALUES ($1, $2, 'department', $3::uuid)",
    )
    .bind(&department.code)
    .bind(department.name.trim())
    .bind(&parent_id)
    .execute(&mut **tx)
    .await?;
    report.created_departments.push(department.code.clone());
    Ok(())
}

/// 把系统切换到另一个归属部门：撤掉原来的部门安装，启用目标部门安装。
/// 只改安装关系与审计，不改任何版本清单快照。
pub async fn switch_department(
    pool: &PgPool,
    key: &str,
    org_code: &str,
    actor: Option<&str>,
) -> Result<String, String> {
    let system: Option<(String, String)> =
        sqlx::query_as("SELECT system_id::text, name FROM oams.systems WHERE system_key = $1")
            .bind(key)
            .fetch_optional(pool)
            .await
            .map_err(|error| error.to_string())?;
    let Some((system_id, name)) = system else {
        return Err(format!("系统 {key} 不存在"));
    };
    let target: Option<(String, String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, name, unit_type
           FROM oams.org_units
          WHERE org_code = $1 AND status = 'active'",
    )
    .bind(org_code)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some((target_id, target_name, unit_type)) = target else {
        return Err(format!("部门 {org_code} 不存在或已停用"));
    };
    if unit_type == "company" {
        return Err("公司级单位不能作为系统的归属部门".to_owned());
    }
    let current: Vec<(String, String)> = sqlx::query_as(
        "SELECT o.org_code, o.name
           FROM oams.system_installations i
           JOIN oams.org_units o USING (org_unit_id)
          WHERE i.system_id = $1::text::uuid AND i.status = 'active'
          ORDER BY o.org_code",
    )
    .bind(&system_id)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    if current.len() == 1 && current[0].0 == org_code {
        return Ok(format!(
            "系统 {name} 的归属部门已经是 {target_name}（{org_code}）"
        ));
    }

    let from_codes: Vec<String> = current.iter().map(|(code, _)| code.clone()).collect();
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    sqlx::query(
        "UPDATE oams.system_installations
            SET status = 'removed', updated_at = now()
          WHERE system_id = $1::text::uuid AND status = 'active'
            AND org_unit_id <> $2::text::uuid",
    )
    .bind(&system_id)
    .bind(&target_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    sqlx::query(
        "INSERT INTO oams.system_installations (system_id, org_unit_id, status)
         VALUES ($1::text::uuid, $2::text::uuid, 'active')
         ON CONFLICT (system_id, org_unit_id) DO UPDATE
            SET status = 'active', updated_at = now()",
    )
    .bind(&system_id)
    .bind(&target_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    sqlx::query(
        "INSERT INTO oams.workforce_audit_events
             (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'system.department_switched', 'system', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(actor.map(str::to_owned))
    .bind(&system_id)
    .bind(format!(
        "把系统 {key} 的归属部门从 {} 切换到 {org_code}",
        if from_codes.is_empty() {
            "未归属".to_owned()
        } else {
            from_codes.join("、")
        }
    ))
    .bind(json!({"from": from_codes, "to": org_code}).to_string())
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(format!(
        "系统 {name} 的归属部门已切换到 {target_name}（{org_code}）"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!({
            "schema_version": "0.1",
            "system": {
                "key": "sampling-tracker",
                "name": "打样追踪",
                "vendor": "设计部",
                "description": "打样进度与核价",
                "version": "1.0.0"
            },
            "owner_departments": ["DESIGN"],
            "departments": [
                { "code": "DESIGN", "name": "设计部", "parent_code": "COMPANY" }
            ],
            "presentation": { "entry": "embedded", "path": "/", "height": 720 },
            "runtime": {
                "kind": "windows_service",
                "command": "app\\server.exe",
                "args": ["--port", "{port}"],
                "port": 18081,
                "health_path": "/health",
                "env": { "APP_ENV": "production" },
                "memory_mb": 512,
                "cpu_percent": 50
            },
            "pages": [
                { "interface_id": "sampling-home", "name": "打样看板", "descriptor": "pages/home.json" }
            ],
            "capabilities": ["entries:read:dept", "entries:write"]
        })
    }

    #[test]
    fn accepts_a_complete_manifest() {
        assert!(validate(&sample()).is_empty());
    }

    #[test]
    fn rejects_unknown_keys() {
        let mut value = sample();
        value["system"]["secret"] = json!("oops");
        assert!(
            validate(&value)
                .iter()
                .any(|p| p.code == "MANIFEST_INVALID")
        );
    }

    #[test]
    fn rejects_bad_key_and_duplicate_department() {
        let mut value = sample();
        value["system"]["key"] = json!("Bad Key");
        value["owner_departments"] = json!(["DESIGN", "DESIGN"]);
        let codes: Vec<_> = validate(&value).into_iter().map(|p| p.code).collect();
        assert!(codes.contains(&"SYSTEM_KEY_INVALID"));
        assert!(codes.contains(&"DEPARTMENT_DUPLICATE"));
    }

    #[test]
    fn rejects_absolute_command_and_bad_port() {
        let mut value = sample();
        value["runtime"]["command"] = json!("C:\\server.exe");
        value["runtime"]["port"] = json!(70000);
        let codes: Vec<_> = validate(&value).into_iter().map(|p| p.code).collect();
        assert!(codes.contains(&"RUNTIME_COMMAND_INVALID"));
        assert!(codes.contains(&"RUNTIME_PORT_INVALID"));
    }

    #[test]
    fn rejects_limits_outside_range_or_non_service_runtime() {
        let mut value = sample();
        value["runtime"]["memory_mb"] = json!(8);
        value["runtime"]["cpu_percent"] = json!(101);
        let codes: Vec<_> = validate(&value).into_iter().map(|p| p.code).collect();
        assert!(codes.contains(&"RUNTIME_MEMORY_LIMIT_INVALID"));
        assert!(codes.contains(&"RUNTIME_CPU_LIMIT_INVALID"));

        let mut value = sample();
        value["runtime"]["kind"] = json!("process");
        let codes: Vec<_> = validate(&value).into_iter().map(|p| p.code).collect();
        assert!(codes.contains(&"RUNTIME_LIMITS_REQUIRE_SERVICE"));
    }

    #[test]
    fn rejects_wildcard_capability_and_bad_page_path() {
        let mut value = sample();
        value["capabilities"] = json!(["*"]);
        value["pages"][0]["descriptor"] = json!("../outside.json");
        let codes: Vec<_> = validate(&value).into_iter().map(|p| p.code).collect();
        assert!(codes.contains(&"CAPABILITY_INVALID"));
        assert!(codes.contains(&"PAGE_DESCRIPTOR_INVALID"));
    }

    #[test]
    fn digest_is_stable_and_content_sensitive() {
        let manifest = Manifest::parse(&sample()).unwrap();
        assert_eq!(
            manifest.digest(),
            Manifest::parse(&sample()).unwrap().digest()
        );
        let mut changed = sample();
        changed["system"]["version"] = json!("1.0.1");
        assert_ne!(
            manifest.digest(),
            Manifest::parse(&changed).unwrap().digest()
        );
    }
}
