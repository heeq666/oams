//! Windows 服务运行时：把托管系统交给 Windows 服务管理器。
//!
//! OAMS 自己不实现服务控制协议，用 NSSM 作为包装器（OAMS 在 Windows 上本来也是
//! NSSM 服务）。每个系统一个服务 `oams-<key>`，运行账户是虚拟账户
//! `NT SERVICE\oams-<key>`，不需要密码；数据、日志和程序目录的 ACL 只给这个账户。
//!
//! 建服务要管理员权限，所以 Windows 上的 `system deploy` 必须从管理员终端运行。
//! 非 Windows 平台只编译和测试命令构造与状态解析，不执行任何服务命令。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// 一次部署交给服务管理器的全部信息。字段与 `system_deployments` 一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    pub name: String,
    pub display_name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub log_path: PathBuf,
    pub data_dir: PathBuf,
    pub release_dir: PathBuf,
    pub env_path: PathBuf,
    pub account: String,
}

/// 一条要执行的命令。构造是纯函数，方便在非 Windows 上测试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    StartPending,
    StopPending,
    Running,
    ContinuePending,
    PausePending,
    Paused,
    Unknown,
}

impl ServiceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "已停止",
            Self::StartPending => "正在启动",
            Self::StopPending => "正在停止",
            Self::Running => "运行中",
            Self::ContinuePending => "正在恢复",
            Self::PausePending => "正在暂停",
            Self::Paused => "已暂停",
            Self::Unknown => "未知",
        }
    }
}

/// 服务名：`oams-<系统 key>`。key 已校验，这里再兜一层，只留字母数字和连字符。
pub fn service_name(key: &str) -> String {
    let mut name = String::from("oams-");
    for ch in key.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            name.push(ch.to_ascii_lowercase());
        }
    }
    name
}

/// 虚拟服务账户：由 Windows 自动提供，不需要密码，也不需要建本地用户。
pub fn account_for(service: &str) -> String {
    format!("NT SERVICE\\{service}")
}

/// NSSM 的位置：显式配置优先，否则交给 PATH。
pub fn nssm() -> String {
    if let Ok(value) = std::env::var("OAMS_NSSM") {
        let value = value.trim();
        if !value.is_empty() {
            return value.to_owned();
        }
    }
    "nssm.exe".to_owned()
}

/// 按 Windows 命令行规则给一个参数加引号（NSSM 的 AppParameters 是一个字符串）。
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
                out.push('\\');
            }
            '"' => {
                out.push_str(&"\\".repeat(backslashes + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes));
    out.push('"');
    out
}

/// NSSM 的配置命令：参数、目录、环境、日志、账户、自启和崩溃重启。
pub fn configure_steps(nssm: &str, spec: &ServiceSpec) -> Vec<Step> {
    fn set(steps: &mut Vec<Step>, nssm: &str, name: &str, key: &str, value: &str) {
        steps.push(Step {
            program: nssm.to_owned(),
            args: vec![
                "set".to_owned(),
                name.to_owned(),
                key.to_owned(),
                value.to_owned(),
            ],
        });
    }
    let mut steps = Vec::new();
    let name = spec.name.as_str();
    // 升级会换发布目录，服务的可执行文件路径也必须跟着更新。
    set(
        &mut steps,
        nssm,
        name,
        "Application",
        &spec.command.to_string_lossy(),
    );
    // 参数和环境每次都整体重设：升级到一个没有参数或变量的版本时，旧的不能残留。
    if spec.args.is_empty() {
        steps.push(Step {
            program: nssm.to_owned(),
            args: vec![
                "set".to_owned(),
                name.to_owned(),
                "AppParameters".to_owned(),
            ],
        });
    } else {
        let parameters = spec
            .args
            .iter()
            .map(|arg| quote_arg(arg))
            .collect::<Vec<_>>()
            .join(" ");
        set(&mut steps, nssm, name, "AppParameters", &parameters);
    }
    set(
        &mut steps,
        nssm,
        name,
        "AppDirectory",
        &spec.cwd.to_string_lossy(),
    );
    let mut env_args = vec![
        "set".to_owned(),
        spec.name.clone(),
        "AppEnvironmentExtra".to_owned(),
    ];
    env_args.extend(spec.env.iter().map(|(key, value)| format!("{key}={value}")));
    steps.push(Step {
        program: nssm.to_owned(),
        args: env_args,
    });
    let log = spec.log_path.to_string_lossy().into_owned();
    set(&mut steps, nssm, name, "AppStdout", &log);
    set(&mut steps, nssm, name, "AppStderr", &log);
    set(&mut steps, nssm, name, "AppRotateFiles", "1");
    set(&mut steps, nssm, name, "AppRotateOnline", "1");
    set(&mut steps, nssm, name, "AppRotateBytes", "10485760");
    set(&mut steps, nssm, name, "ObjectName", &spec.account);
    set(&mut steps, nssm, name, "Start", "SERVICE_AUTO_START");
    // AppExit 是多值设置：nssm set <服务> AppExit <退出码> <动作>。
    steps.push(Step {
        program: nssm.to_owned(),
        args: vec![
            "set".to_owned(),
            name.to_owned(),
            "AppExit".to_owned(),
            "Default".to_owned(),
            "Restart".to_owned(),
        ],
    });
    set(&mut steps, nssm, name, "AppThrottle", "1500");
    set(&mut steps, nssm, name, "Description", &spec.display_name);
    steps
}

/// 目录 ACL：数据与日志可改，程序目录只读执行，环境文件只读。
pub fn acl_steps(spec: &ServiceSpec) -> Vec<Step> {
    let grant = |path: &Path, rights: &str| Step {
        program: "icacls".to_owned(),
        args: vec![
            path.to_string_lossy().into_owned(),
            "/grant".to_owned(),
            format!("{}:{}", spec.account, rights),
            "/T".to_owned(),
            "/Q".to_owned(),
        ],
    };
    let mut steps = vec![
        grant(&spec.data_dir, "(OI)(CI)M"),
        grant(&spec.release_dir, "(OI)(CI)RX"),
        grant(
            spec.log_path.parent().unwrap_or(&spec.data_dir),
            "(OI)(CI)M",
        ),
    ];
    steps.push(Step {
        program: "icacls".to_owned(),
        args: vec![
            spec.env_path.to_string_lossy().into_owned(),
            "/grant".to_owned(),
            format!("{}:R", spec.account),
            "/Q".to_owned(),
        ],
    });
    steps
}

/// 解析 `sc query` 的输出。字段名随系统语言变化，所以只认冒号后的状态数字。
pub fn parse_state(stdout: &str) -> ServiceState {
    for line in stdout.lines() {
        let Some((_, value)) = line.split_once(':') else {
            continue;
        };
        let number = value.split_whitespace().next().unwrap_or("");
        let state = match number {
            "1" => ServiceState::Stopped,
            "2" => ServiceState::StartPending,
            "3" => ServiceState::StopPending,
            "4" => ServiceState::Running,
            "5" => ServiceState::ContinuePending,
            "6" => ServiceState::PausePending,
            "7" => ServiceState::Paused,
            _ => continue,
        };
        return state;
    }
    ServiceState::Unknown
}

/// 安装或更新服务，并设好 ACL。已存在时只更新配置，不重复安装。
pub fn install(spec: &ServiceSpec) -> Result<(), String> {
    ensure_windows()?;
    let nssm = nssm();
    if state(&spec.name)?.is_none() {
        run(&Step {
            program: nssm.clone(),
            args: vec![
                "install".to_owned(),
                spec.name.clone(),
                spec.command.to_string_lossy().into_owned(),
            ],
        })?;
    }
    for step in configure_steps(&nssm, spec) {
        run(&step)?;
    }
    for step in acl_steps(spec) {
        run(&step)?;
    }
    Ok(())
}

/// 启动服务并等它进入运行状态。
pub fn start(name: &str) -> Result<(), String> {
    ensure_windows()?;
    match state(name)? {
        None => return Err(format!("服务 {name} 不存在，先 system deploy")),
        Some(ServiceState::Running) => return Ok(()),
        _ => {}
    }
    let output = Command::new("sc.exe")
        .args(["start", name])
        .output()
        .map_err(|error| format!("启动服务 {name} 失败：{error}"))?;
    // 1056：服务已经在运行。
    if !output.status.success() && output.status.code() != Some(1056) {
        return Err(command_error("sc start", &output));
    }
    wait_for(name, ServiceState::Running, Duration::from_secs(25))
}

/// 停止服务并等它真正停下。
pub fn stop(name: &str) -> Result<(), String> {
    ensure_windows()?;
    match state(name)? {
        None | Some(ServiceState::Stopped) => return Ok(()),
        _ => {}
    }
    let output = Command::new("sc.exe")
        .args(["stop", name])
        .output()
        .map_err(|error| format!("停止服务 {name} 失败：{error}"))?;
    // 1062：服务本来就没在运行。
    if !output.status.success() && output.status.code() != Some(1062) {
        return Err(command_error("sc stop", &output));
    }
    if wait_for(name, ServiceState::Stopped, Duration::from_secs(12)).is_ok() {
        return Ok(());
    }
    // 应用不响应停止请求：结束服务进程树，再等一次。托管系统可能是任意程序，
    // 不能让它把整个停止流程挂住。
    if let Some(pid) = service_pid(name)? {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output();
    }
    wait_for(name, ServiceState::Stopped, Duration::from_secs(10))
}

/// 服务进程的 PID（`sc queryex` 里的 PID 行）；没在运行就是 `None`。
fn service_pid(name: &str) -> Result<Option<u32>, String> {
    let output = Command::new("sc.exe")
        .args(["queryex", name])
        .output()
        .map_err(|error| format!("查询服务 {name} 的进程失败：{error}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("PID") {
            return Ok(value.trim().parse().ok().filter(|pid| *pid != 0));
        }
    }
    Ok(None)
}

/// 停止并删除服务；数据目录和发布目录不动。
pub fn uninstall(name: &str) -> Result<(), String> {
    ensure_windows()?;
    if state(name)?.is_none() {
        return Ok(());
    }
    stop(name)?;
    let output = Command::new("sc.exe")
        .args(["delete", name])
        .output()
        .map_err(|error| format!("删除服务 {name} 失败：{error}"))?;
    if !output.status.success() {
        return Err(command_error("sc delete", &output));
    }
    // 删除是异步的：等 SCM 真正把服务移掉。
    for _ in 0..20 {
        if state(name)?.is_none() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(format!("服务 {name} 已请求删除，但还没从服务管理器消失"))
}

/// 服务状态；服务没安装时返回 `None`。
pub fn state(name: &str) -> Result<Option<ServiceState>, String> {
    let output = Command::new("sc.exe")
        .args(["query", name])
        .output()
        .map_err(|error| format!("查询服务 {name} 失败：{error}"))?;
    if !output.status.success() {
        // 1060：指定的服务并未安装。
        if output.status.code() == Some(1060) {
            return Ok(None);
        }
        return Err(command_error("sc query", &output));
    }
    Ok(Some(parse_state(&String::from_utf8_lossy(&output.stdout))))
}

fn wait_for(name: &str, wanted: ServiceState, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        match state(name)? {
            Some(current) if current == wanted => return Ok(()),
            Some(ServiceState::Stopped) if wanted != ServiceState::Stopped => {
                return Err(format!("服务 {name} 没起来，现在是已停止"));
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "服务 {name} 在 {} 秒内没有到{}",
                timeout.as_secs(),
                wanted.as_str()
            ));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn ensure_windows() -> Result<(), String> {
    if cfg!(windows) {
        Ok(())
    } else {
        Err("Windows 服务运行时只能在 Windows 上使用".to_owned())
    }
}

fn run(step: &Step) -> Result<(), String> {
    let output = Command::new(&step.program)
        .args(&step.args)
        .output()
        .map_err(|error| format!("执行 {} 失败：{error}", step.program))?;
    if !output.status.success() {
        return Err(command_error(&step.program, &output));
    }
    Ok(())
}

fn command_error(what: &str, output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = [stdout.trim(), stderr.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match output.status.code() {
        Some(code) => format!("{what} 失败（退出码 {code}）：{detail}"),
        None => format!("{what} 失败：{detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ServiceSpec {
        ServiceSpec {
            name: service_name("sampling-tracker"),
            display_name: "OAMS 系统 sampling-tracker".to_owned(),
            command: PathBuf::from(
                r"D:\oams\systems\sampling-tracker\releases\1.0.0\app\server.exe",
            ),
            args: vec![
                "--port".to_owned(),
                "18100".to_owned(),
                "--data".to_owned(),
                r"D:\oams data".to_owned(),
            ],
            cwd: PathBuf::from(r"D:\oams\systems\sampling-tracker\releases\1.0.0"),
            env: BTreeMap::from([
                ("PORT".to_owned(), "18100".to_owned()),
                ("APP_ENV".to_owned(), "production".to_owned()),
            ]),
            log_path: PathBuf::from(r"D:\oams\systems\sampling-tracker\logs\server.log"),
            data_dir: PathBuf::from(r"D:\oams\systems\sampling-tracker\data"),
            release_dir: PathBuf::from(r"D:\oams\systems\sampling-tracker\releases\1.0.0"),
            env_path: PathBuf::from(r"D:\oams\systems\sampling-tracker\data\env"),
            account: account_for("oams-sampling-tracker"),
        }
    }

    #[test]
    fn service_name_is_stable_and_safe() {
        assert_eq!(service_name("sampling-tracker"), "oams-sampling-tracker");
        assert_eq!(service_name("A_b c"), "oams-abc");
        assert_eq!(
            account_for("oams-sampling-tracker"),
            r"NT SERVICE\oams-sampling-tracker"
        );
    }

    #[test]
    fn quote_arg_follows_windows_rules() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg("two words"), "\"two words\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn parse_state_reads_english_and_chinese_output() {
        let running = "SERVICE_NAME: oams-demo\n        TYPE               : 10  WIN32_OWN_PROCESS\n        STATE              : 4  RUNNING\n                                (STOPPABLE, NOT_PAUSABLE)\n        WIN32_EXIT_CODE    : 0  (0x0)\n        PID                : 4242\n";
        assert_eq!(parse_state(running), ServiceState::Running);
        let stopped = "SERVICE_NAME: oams-demo\n        状态               : 1  已停止\n        WIN32_EXIT_CODE    : 1066  (0x42a)\n        PID                : 0\n";
        assert_eq!(parse_state(stopped), ServiceState::Stopped);
        assert_eq!(parse_state("no state here"), ServiceState::Unknown);
    }

    #[test]
    fn configure_steps_set_one_environment_block() {
        let spec = spec();
        let steps = configure_steps("nssm.exe", &spec);
        let programs = steps
            .iter()
            .map(|step| step.program.as_str())
            .collect::<Vec<_>>();
        assert!(programs.iter().all(|program| *program == "nssm.exe"));
        let env = steps
            .iter()
            .find(|step| step.args.get(2).map(String::as_str) == Some("AppEnvironmentExtra"))
            .expect("环境步骤");
        assert_eq!(env.args[3..], ["APP_ENV=production", "PORT=18100"]);
        let parameters = steps
            .iter()
            .find(|step| step.args.get(2).map(String::as_str) == Some("AppParameters"))
            .expect("参数步骤");
        assert_eq!(parameters.args[3], r#"--port 18100 --data "D:\oams data""#);
        let application = steps
            .iter()
            .find(|step| step.args.get(2).map(String::as_str) == Some("Application"))
            .expect("程序路径步骤");
        assert_eq!(
            application.args[3],
            r"D:\oams\systems\sampling-tracker\releases\1.0.0\app\server.exe"
        );
        let account = steps
            .iter()
            .find(|step| step.args.get(2).map(String::as_str) == Some("ObjectName"))
            .expect("账户步骤");
        assert_eq!(account.args[3], r"NT SERVICE\oams-sampling-tracker");
        let start = steps
            .iter()
            .find(|step| step.args.get(2).map(String::as_str) == Some("Start"))
            .expect("自启步骤");
        assert_eq!(start.args[3], "SERVICE_AUTO_START");
    }

    #[test]
    fn configure_steps_reset_parameters_and_environment() {
        let mut spec = spec();
        spec.args.clear();
        spec.env.clear();
        let steps = configure_steps("nssm.exe", &spec);
        let reset = |key: &str| {
            steps.iter().any(|step| {
                step.args.iter().map(String::as_str).collect::<Vec<_>>()
                    == ["set", "oams-sampling-tracker", key]
            })
        };
        assert!(reset("AppParameters"), "没有参数时要显式清空");
        assert!(reset("AppEnvironmentExtra"), "没有环境变量时要显式清空");
    }

    #[test]
    fn acl_steps_grant_only_the_service_account() {
        let spec = spec();
        let steps = acl_steps(&spec);
        let data = &steps[0];
        assert_eq!(data.program, "icacls");
        assert_eq!(data.args[2], r"NT SERVICE\oams-sampling-tracker:(OI)(CI)M");
        assert_eq!(
            steps[1].args[2],
            r"NT SERVICE\oams-sampling-tracker:(OI)(CI)RX"
        );
        assert_eq!(steps[3].args[2], r"NT SERVICE\oams-sampling-tracker:R");
    }

    /// 真实的 Windows 服务往返：安装、启动、查询、停止、卸载。
    /// 会短时间创建一个名为 `oams-selftest-<pid>` 的服务，结束时删除。
    #[cfg(windows)]
    #[test]
    #[ignore = "需要管理员权限、NSSM 和 Windows 服务管理器"]
    fn windows_service_roundtrip() {
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = Command::new("sc.exe").args(["stop", &self.0]).output();
                if let Ok(Some(pid)) = service_pid(&self.0) {
                    let _ = Command::new("taskkill")
                        .args(["/PID", &pid.to_string(), "/T", "/F"])
                        .output();
                }
                let _ = Command::new(nssm())
                    .args(["remove", &self.0, "confirm"])
                    .output();
                let _ = Command::new("sc.exe").args(["delete", &self.0]).output();
                let _ = std::fs::remove_dir_all(std::env::temp_dir().join(&self.0));
            }
        }

        let name = format!("oams-selftest-{}", std::process::id());
        let _cleanup = Cleanup(name.clone());
        let root = std::env::temp_dir().join(&name);
        let release = root.join("release");
        let data = root.join("data");
        let logs = root.join("logs");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&logs).unwrap();
        let env_path = data.join("env");
        std::fs::write(&env_path, "PORT=1\n").unwrap();
        let spec = ServiceSpec {
            name: name.clone(),
            display_name: "OAMS 自检服务".to_owned(),
            command: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            args: vec!["/c".to_owned(), "ping -n 120 127.0.0.1 > nul".to_owned()],
            cwd: release.clone(),
            env: BTreeMap::new(),
            log_path: logs.join("server.log"),
            data_dir: data,
            release_dir: release,
            env_path,
            account: account_for(&name),
        };
        install(&spec).expect("安装服务");
        assert_eq!(state(&name).unwrap(), Some(ServiceState::Stopped));
        start(&name).expect("启动服务");
        assert_eq!(state(&name).unwrap(), Some(ServiceState::Running));
        stop(&name).expect("停止服务");
        assert_eq!(state(&name).unwrap(), Some(ServiceState::Stopped));
        uninstall(&name).expect("卸载服务");
        assert_eq!(state(&name).unwrap(), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn service_commands_are_refused_outside_windows() {
        if cfg!(windows) {
            return;
        }
        assert!(install(&spec()).unwrap_err().contains("只能在 Windows"));
        assert!(start("oams-demo").unwrap_err().contains("只能在 Windows"));
        assert!(stop("oams-demo").unwrap_err().contains("只能在 Windows"));
    }
}
