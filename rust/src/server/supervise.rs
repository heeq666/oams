//! 运行时监督进程：给托管系统套一个 Job Object，让内存与 CPU 限额真正生效。
//!
//! Windows 的 Job 限额只在有进程一直持有 Job 句柄时有效；命令行设完就退出等于没设。
//! 所以服务管理器启动的是这个监督进程：它先建 Job 并设限额，再启动真正的系统进程、
//! 把进程放进 Job，然后一直等到子进程结束并转交退出码。
//!
//! Job 带 `KILL_ON_JOB_CLOSE`：监督进程被服务管理器结束（停止服务、崩溃重启、强杀）
//! 时句柄关闭，子进程树随之结束，不会留下孤儿进程。
//!
//! 用法（一般由 OAMS Runner 生成，不手写）：
//!
//! ```text
//! oams-server supervise [--memory-mb N] [--cpu-percent P] -- <程序> [参数...]
//! ```

use std::path::PathBuf;
use std::process::{Command, ExitStatus};

/// 内存与 CPU 上限。`None` 表示这一项不限制。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    pub memory_mb: Option<u64>,
    pub cpu_percent: Option<u8>,
}

impl Limits {
    pub fn any(&self) -> bool {
        self.memory_mb.is_some() || self.cpu_percent.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub limits: Limits,
    pub cwd: Option<PathBuf>,
    pub program: String,
    pub args: Vec<String>,
}

/// 解析监督进程的参数。`--` 之后全部原样交给子进程，不再解释。
pub fn parse(words: &[String]) -> Result<Invocation, String> {
    let mut limits = Limits::default();
    let mut cwd = None;
    let mut index = 0;
    while index < words.len() {
        match words[index].as_str() {
            "--" => {
                let rest = &words[index + 1..];
                let (program, args) = rest.split_first().ok_or("-- 之后要写要运行的程序")?;
                return Ok(Invocation {
                    limits,
                    cwd,
                    program: program.clone(),
                    args: args.to_vec(),
                });
            }
            "--memory-mb" => {
                index += 1;
                let value = words.get(index).ok_or("--memory-mb 需要一个数字")?;
                limits.memory_mb = Some(value.parse().map_err(|_| "--memory-mb 需要一个数字")?);
            }
            "--cpu-percent" => {
                index += 1;
                let value = words.get(index).ok_or("--cpu-percent 需要一个数字")?;
                let percent: u8 = value.parse().map_err(|_| "--cpu-percent 需要一个数字")?;
                if !(1..=100).contains(&percent) {
                    return Err("--cpu-percent 取 1 到 100".to_owned());
                }
                limits.cpu_percent = Some(percent);
            }
            "--cwd" => {
                index += 1;
                cwd = Some(PathBuf::from(words.get(index).ok_or("--cwd 需要一个目录")?));
            }
            other => return Err(format!("未知选项 {other}")),
        }
        index += 1;
    }
    Err("缺少 --：要运行的程序写在 -- 之后".to_owned())
}

/// Runner 生成的服务参数：监督选项在前，原程序和参数原样跟在 `--` 后面。
pub fn command_args(limits: Limits, program: &std::path::Path, args: &[String]) -> Vec<String> {
    let mut out = vec!["supervise".to_owned()];
    if let Some(memory) = limits.memory_mb {
        out.push("--memory-mb".to_owned());
        out.push(memory.to_string());
    }
    if let Some(cpu) = limits.cpu_percent {
        out.push("--cpu-percent".to_owned());
        out.push(cpu.to_string());
    }
    out.push("--".to_owned());
    out.push(program.to_string_lossy().into_owned());
    out.extend(args.iter().cloned());
    out
}

/// 命令行入口：返回进程退出码，不做别的事，也不碰数据库。
pub fn run_cli(words: &[String]) -> i32 {
    let invocation = match parse(words) {
        Ok(invocation) => invocation,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    match run(&invocation) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// 跑一次监督：建 Job、起子进程、放进 Job、等它结束。
pub fn run(invocation: &Invocation) -> Result<i32, String> {
    let job = job::Job::create(invocation.limits)?;
    let mut command = Command::new(&invocation.program);
    command.args(&invocation.args);
    if let Some(cwd) = &invocation.cwd {
        command.current_dir(cwd);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("启动 {} 失败：{error}", invocation.program))?;
    if let Some(job) = &job
        && let Err(error) = job.assign(&child)
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let status = child
        .wait()
        .map_err(|error| format!("等待子进程失败：{error}"))?;
    Ok(exit_code(status))
}

fn exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        128 + status.signal().unwrap_or(0)
    }
    #[cfg(not(unix))]
    {
        1
    }
}

#[cfg(windows)]
mod job {
    use super::Limits;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
        JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectCpuRateControlInformation,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    pub struct Job(HANDLE);

    impl Job {
        /// 没有限额就不建 Job，返回 `None`。
        pub fn create(limits: Limits) -> Result<Option<Self>, String> {
            if !limits.any() {
                return Ok(None);
            }
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(format!("创建 Job 失败：{}", last_error()));
                }
                let job = Job(handle);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if let Some(memory) = limits.memory_mb {
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
                    info.JobMemoryLimit = memory as usize * 1024 * 1024;
                }
                if SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) == 0
                {
                    return Err(format!("设置 Job 内存限额失败：{}", last_error()));
                }
                if let Some(percent) = limits.cpu_percent {
                    let mut rate: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = std::mem::zeroed();
                    rate.ControlFlags =
                        JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
                    // CpuRate 是百分之一的百分比：50% 写成 5000。
                    rate.Anonymous.CpuRate = u32::from(percent) * 100;
                    if SetInformationJobObject(
                        handle,
                        JobObjectCpuRateControlInformation,
                        &rate as *const _ as *const _,
                        std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                    ) == 0
                    {
                        return Err(format!("设置 Job CPU 限额失败：{}", last_error()));
                    }
                }
                Ok(Some(job))
            }
        }

        pub fn assign(&self, child: &std::process::Child) -> Result<(), String> {
            let process = child.as_raw_handle() as HANDLE;
            let ok = unsafe { AssignProcessToJobObject(self.0, process) };
            if ok == 0 {
                return Err(format!("把进程放进 Job 失败：{}", last_error()));
            }
            Ok(())
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn last_error() -> String {
        std::io::Error::last_os_error().to_string()
    }
}

#[cfg(not(windows))]
mod job {
    use super::Limits;

    /// 非 Windows 没有 Job Object：限额不支持，按普通进程运行。
    pub struct Job;

    impl Job {
        pub fn create(limits: Limits) -> Result<Option<Self>, String> {
            if limits.any() {
                eprintln!("内存/CPU 限额只在 Windows 上生效，这里按普通进程运行");
            }
            Ok(None)
        }

        pub fn assign(&self, _child: &std::process::Child) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn parses_limits_and_passes_the_rest_through() {
        let invocation = parse(&words(&[
            "--memory-mb",
            "512",
            "--cpu-percent",
            "50",
            "--",
            "app.exe",
            "--port",
            "18100",
        ]))
        .unwrap();
        assert_eq!(
            invocation,
            Invocation {
                limits: Limits {
                    memory_mb: Some(512),
                    cpu_percent: Some(50)
                },
                cwd: None,
                program: "app.exe".to_owned(),
                args: vec!["--port".to_owned(), "18100".to_owned()],
            }
        );
    }

    #[test]
    fn rejects_bad_limits_and_missing_program() {
        assert!(parse(&words(&["--cpu-percent", "0", "--", "app.exe"])).is_err());
        assert!(parse(&words(&["--memory-mb", "many", "--", "app.exe"])).is_err());
        assert!(parse(&words(&["--memory-mb", "512"])).is_err());
        assert!(parse(&words(&["--"])).is_err());
        assert!(parse(&words(&["--nope", "x", "--", "app.exe"])).is_err());
    }

    #[test]
    fn command_args_round_trip_through_parse() {
        let args = command_args(
            Limits {
                memory_mb: Some(256),
                cpu_percent: Some(25),
            },
            std::path::Path::new(r"D:\oams\releases\1.0.0\app\server.exe"),
            &["--port".to_owned(), "18100".to_owned()],
        );
        let invocation = parse(&args[1..]).unwrap();
        assert_eq!(invocation.limits.memory_mb, Some(256));
        assert_eq!(invocation.limits.cpu_percent, Some(25));
        assert_eq!(invocation.program, r"D:\oams\releases\1.0.0\app\server.exe");
        assert_eq!(invocation.args, ["--port", "18100"]);
    }

    fn exit_invocation(code: i32) -> Invocation {
        #[cfg(windows)]
        {
            Invocation {
                limits: Limits::default(),
                cwd: None,
                program: "cmd.exe".to_owned(),
                args: vec!["/c".to_owned(), format!("exit {code}")],
            }
        }
        #[cfg(not(windows))]
        {
            Invocation {
                limits: Limits::default(),
                cwd: None,
                program: "sh".to_owned(),
                args: vec!["-c".to_owned(), format!("exit {code}")],
            }
        }
    }

    #[test]
    fn propagates_the_child_exit_code() {
        assert_eq!(run(&exit_invocation(7)).unwrap(), 7);
        assert_eq!(run(&exit_invocation(0)).unwrap(), 0);
    }

    #[test]
    fn missing_program_is_an_error_not_a_panic() {
        let invocation = Invocation {
            limits: Limits::default(),
            cwd: None,
            program: "definitely-not-a-real-program-oams".to_owned(),
            args: Vec::new(),
        };
        assert!(run(&invocation).is_err());
    }
}
