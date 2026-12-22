//! 装成开机自启的后台服务：Linux 用 systemd，macOS 用 launchd，Windows 用以 SYSTEM 运行的计划任务。
//! 程序会复制一份到固定位置，下载来的那份可以删掉；再装一次就是更新。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::util::{Res, is_admin};

const LINUX_UNIT: &str = "lemon-life-monitoring.service";
const LINUX_PATH: &str = "/etc/systemd/system/lemon-life-monitoring.service";
const MAC_LABEL: &str = "cn.lemonit.life-monitoring";
const MAC_PATH: &str = "/Library/LaunchDaemons/cn.lemonit.life-monitoring.plist";
const WIN_TASK: &str = "LemonLifeMonitoring";

fn run(cmd: &str, args: &[&str]) -> Res<()> {
    let out = Command::new(cmd).args(args).stdin(Stdio::null()).output().map_err(|e| format!("运行 {cmd} 失败：{e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(if out.stderr.is_empty() { &out.stdout } else { &out.stderr }).trim().to_string();
    Err(format!("{cmd} {}：{text}", args.join(" ")))
}

/// 服务用的那份程序
pub fn program() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into())).join("LemonLifeMonitoring\\lemon-life-monitoring.exe")
    } else {
        "/usr/local/bin/lemon-life-monitoring".into()
    }
}

/// 不能装服务的原因
pub fn unsupported() -> Option<&'static str> {
    if cfg!(target_os = "linux") && !Path::new("/run/systemd/system").exists() {
        return Some("这台机器没有用 systemd，请自己把 `lemon-life-monitoring serve` 配成开机运行");
    }
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Some("这个系统不支持装服务，请自己把 `lemon-life-monitoring serve` 配成开机运行");
    }
    None
}

pub fn installed() -> bool {
    if cfg!(windows) {
        run("schtasks", &["/Query", "/TN", WIN_TASK]).is_ok()
    } else {
        Path::new(if cfg!(target_os = "macos") { MAC_PATH } else { LINUX_PATH }).exists()
    }
}

/// 自己是不是由系统服务管理的那份程序：是才能换掉自己再重启
pub fn is_self() -> bool {
    let own = std::env::current_exe().and_then(|p| p.canonicalize());
    own.is_ok_and(|p| program().canonicalize().is_ok_and(|q| p == q)) && is_admin() && installed()
}

/// 退出，由系统重新拉起（这时程序已经换过）。systemd 与 launchd 会自己拉起；计划任务不会马上拉，留一个进程去叫它
pub fn relaunch() -> ! {
    if cfg!(windows) {
        let _ = Command::new(program()).arg("relaunch").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
    std::process::exit(1)
}

/// `relaunch` 命令：等旧进程退出，再叫计划任务运行，直到服务起来
pub fn wait_and_start(dir: &Path) -> Res<()> {
    let mut up = 0;
    for _ in 0..60 {
        std::thread::sleep(Duration::from_secs(2));
        if !crate::app::is_running(dir) {
            up = 0;
            let _ = start();
            continue;
        }
        up += 1;
        if up == 5 {
            return Ok(());
        }
    }
    Err("服务没有起来".into())
}

fn need_admin() -> Res<()> {
    if let Some(x) = unsupported() {
        return Err(x.into());
    }
    if !is_admin() {
        return Err(if cfg!(windows) { "请以管理员身份运行" } else { "需要 root：请用 sudo 运行" }.into());
    }
    Ok(())
}

/// 读出来再写，不带走下载文件的隔离标记；先写临时文件再改名，正在运行的那份不受影响
fn copy_program() -> Res<()> {
    let from = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| format!("找不到程序自己：{e}"))?;
    let to = program();
    if to.canonicalize().is_ok_and(|t| t == from) {
        return Ok(());
    }
    let err = |e: std::io::Error| format!("复制程序到 {} 失败：{e}", to.display());
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d).map_err(err)?;
    }
    let tmp = to.with_extension("new");
    std::fs::write(&tmp, std::fs::read(&from).map_err(err)?).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(err)?;
    }
    // Windows 上刚停掉的程序要过一会儿才放开文件
    for i in 0.. {
        match std::fs::rename(&tmp, &to) {
            Ok(()) => break,
            Err(_) if i < 20 => std::thread::sleep(Duration::from_millis(250)),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(err(e));
            }
        }
    }
    Ok(())
}

pub fn install() -> Res<()> {
    need_admin()?;
    if installed() {
        let _ = stop();
    }
    copy_program()?;
    let exe = program();
    let exe = exe.display();
    let write = |p: &str, s: String| std::fs::write(p, s).map_err(|e| format!("写 {p} 失败：{e}"));
    if cfg!(target_os = "linux") {
        write(
            LINUX_PATH,
            format!(
                "[Unit]\nDescription=LemonLifeMonitoring\nAfter=network-online.target\nWants=network-online.target\n\n\
                 [Service]\nExecStart={exe} serve\nRestart=always\nRestartSec=3\n\n[Install]\nWantedBy=multi-user.target\n"
            ),
        )?;
        run("systemctl", &["daemon-reload"])?;
        run("systemctl", &["enable", LINUX_UNIT])?;
    } else if cfg!(target_os = "macos") {
        write(
            MAC_PATH,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\"><dict>\n<key>Label</key><string>{MAC_LABEL}</string>\n\
                 <key>ProgramArguments</key><array><string>{exe}</string><string>serve</string></array>\n\
                 <key>RunAtLoad</key><true/>\n<key>KeepAlive</key><true/>\n</dict></plist>\n"
            ),
        )?;
    } else {
        // 用 XML 建任务：命令行参数去不掉「运行 3 天就停」和「用电池时不运行」这两条默认限制
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\
             <Triggers><BootTrigger><Enabled>true</Enabled></BootTrigger></Triggers>\
             <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\
             <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
             <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\
             <RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure></Settings>\
             <Actions Context=\"Author\"><Exec><Command>{exe}</Command><Arguments>serve</Arguments></Exec></Actions></Task>"
        );
        let mut b = vec![0xFF, 0xFE];
        b.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        let f = program().with_file_name("task.xml");
        std::fs::write(&f, b).map_err(|e| format!("写任务文件失败：{e}"))?;
        let r = run("schtasks", &["/Create", "/F", "/TN", WIN_TASK, "/XML", &f.to_string_lossy()]);
        let _ = std::fs::remove_file(&f);
        r?;
    }
    start()
}

pub fn start() -> Res<()> {
    need_admin()?;
    if cfg!(target_os = "linux") {
        run("systemctl", &["restart", LINUX_UNIT])
    } else if cfg!(target_os = "macos") {
        // 刚 bootout 完马上 bootstrap 可能报 5，等一下再试
        let mut r = Ok(());
        for _ in 0..10 {
            r = run("launchctl", &["bootstrap", "system", MAC_PATH]);
            if r.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        r
    } else {
        run("schtasks", &["/Run", "/TN", WIN_TASK])
    }
}

fn stop() -> Res<()> {
    if cfg!(target_os = "linux") {
        run("systemctl", &["stop", LINUX_UNIT])
    } else if cfg!(target_os = "macos") {
        run("launchctl", &["bootout", &format!("system/{MAC_LABEL}")])
    } else {
        run("schtasks", &["/End", "/TN", WIN_TASK])
    }
}

pub fn restart() -> Res<()> {
    need_admin()?;
    let _ = stop();
    start()
}

pub fn uninstall() -> Res<()> {
    need_admin()?;
    if !installed() {
        return Err("还没有装服务".into());
    }
    let _ = stop();
    let rm = |p: &str| std::fs::remove_file(p).map_err(|e| format!("删除 {p} 失败：{e}"));
    if cfg!(target_os = "linux") {
        let _ = run("systemctl", &["disable", LINUX_UNIT]);
        rm(LINUX_PATH)?;
        run("systemctl", &["daemon-reload"])
    } else if cfg!(target_os = "macos") {
        rm(MAC_PATH)
    } else {
        run("schtasks", &["/Delete", "/F", "/TN", WIN_TASK])
    }
}
