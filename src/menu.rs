//! 交互菜单（终端里不带参数运行）。直接读写数据库，后台服务两秒内跟着生效。

use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::db::{Db, e};
use crate::util::{Res, VERSION, data_dir, data_dir_overridden, is_admin, lan_ip};
use crate::{app, service, update, web};

fn read_line(prompt: &str) -> Option<String> {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    match std::io::stdin().lock().read_line(&mut s) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(s.trim_end_matches(['\r', '\n']).to_string()),
    }
}

/// 开关终端回显，返回是否成功
#[cfg(unix)]
fn echo(on: bool) -> bool {
    std::process::Command::new("stty").arg(if on { "echo" } else { "-echo" }).status().is_ok_and(|s| s.success())
}

#[cfg(windows)]
fn echo(on: bool) -> bool {
    use std::os::windows::io::AsRawHandle;
    unsafe extern "system" {
        fn GetConsoleMode(h: *mut std::ffi::c_void, m: *mut u32) -> i32;
        fn SetConsoleMode(h: *mut std::ffi::c_void, m: u32) -> i32;
    }
    const ENABLE_ECHO_INPUT: u32 = 4;
    let h = std::io::stdin().as_raw_handle();
    let mut m = 0;
    // 句柄来自标准输入，进程存活期间一直有效
    unsafe { GetConsoleMode(h, &mut m) != 0 && SetConsoleMode(h, if on { m | ENABLE_ECHO_INPUT } else { m & !ENABLE_ECHO_INPUT }) != 0 }
}

fn read_secret(prompt: &str) -> Option<String> {
    let off = std::io::stdin().is_terminal() && echo(false);
    let r = read_line(prompt);
    if off {
        echo(true);
        println!();
    }
    r
}

fn confirm(prompt: &str) -> bool {
    matches!(read_line(&format!("{prompt}（y/N）")).as_deref().map(str::trim), Some("y" | "Y" | "yes"))
}

fn pause() -> bool {
    read_line("\n按回车返回菜单").is_some()
}

fn choose(items: &[(&'static str, &str)]) -> Option<&'static str> {
    println!();
    for (i, (_, t)) in items.iter().enumerate() {
        println!("  {}. {t}", i + 1);
    }
    println!("  0. 退出");
    loop {
        match read_line("选择：")?.trim().parse::<usize>() {
            Ok(0) => return None,
            Ok(n) if n <= items.len() => return Some(items[n - 1].0),
            _ => continue,
        }
    }
}

fn wait_running(dir: &Path) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if app::is_running(dir) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

/// Windows 双击打开时没有管理员权限：换成管理员身份重开一个窗口
#[cfg(windows)]
fn elevate() -> Res<()> {
    let exe = std::env::current_exe().map_err(|x| x.to_string())?;
    let cmd = format!("Start-Process -Verb RunAs -FilePath '{}'", exe.display().to_string().replace('\'', "''"));
    match std::process::Command::new("powershell").args(["-NoProfile", "-Command", &cmd]).status() {
        Ok(s) if s.success() => Ok(()),
        _ => Err("需要管理员权限：请右键程序，选「以管理员身份运行」".into()),
    }
}

#[cfg(not(windows))]
fn elevate() -> Res<()> {
    Err("请用 sudo 打开菜单（后台服务以 root 运行）".into())
}

pub fn run() -> Res<()> {
    let dir = data_dir();
    // 普通用户自己前台跑着 serve 时，也能用菜单管它
    if !is_admin() && !data_dir_overridden() && !app::is_running(&dir) {
        return elevate();
    }
    loop {
        // 每轮重新打开：停在菜单里不占着库
        let db = Db::open(&dir)?;
        let running = app::is_running(&dir);
        let installed = service::installed();
        let web = db.get::<web::Conf>("web").unwrap_or_default();
        let monitors = db.monitors()?;
        let on = monitors.iter().filter(|m| m.enabled).count();
        let down: i64 = db.0.query_row("SELECT count(DISTINCT m) FROM incidents WHERE end IS NULL", [], |r| r.get(0)).map_err(e)?;
        let old = db.get::<String>("daemon_version").filter(|v| running && installed && v != VERSION);
        let current = old.clone().unwrap_or_else(|| VERSION.into());

        println!("\nLemonLifeMonitoring {VERSION}");
        println!(
            "  后台服务：{}",
            match (running, installed) {
                (true, _) => "运行中",
                (false, true) => "已安装，没有运行",
                (false, false) => "未安装（装好后开机自动运行，检查和 Web 端都靠它）",
            }
        );
        if let Some(v) = &old {
            println!("  服务版本：{v}，和这个程序不一样");
        }
        println!("  监控项：{} 个在检查{}", on, if down > 0 { format!("，{down} 个异常") } else { String::new() });
        println!("  Web 端：{}", if web.enabled { format!("http://{}:{}", lan_ip(), web.port) } else { "未开启".into() });
        if web.enabled && running && let Some(x) = db.get::<Option<String>>("web_error").flatten() {
            println!("  Web 端没能打开：{x}");
        }

        // 服务会自己更新，常比手上这份程序新，那时不提换回去
        let update = old.filter(|v| !update::newer(v, VERSION)).map(|_| format!("把服务换成这个版本（{VERSION}）"));
        let mut items: Vec<(&'static str, &str)> = vec![];
        if !installed && !running {
            match service::unsupported() {
                None => items.push(("install", "装成开机自启的服务")),
                Some(x) => println!("  {x}"),
            }
        }
        if installed && !running {
            items.push(("start", "启动服务"));
        }
        if let Some(t) = &update {
            items.push(("install", t));
        }
        if web.enabled {
            items.push(("web-off", "关闭 Web 端"));
        } else {
            items.push(("web-on", "开启 Web 端（浏览器管理，需设登录密码）"));
        }
        items.push(("status", "查看监控状态"));
        items.push(("update", "检查更新"));
        if installed {
            if running {
                items.push(("restart", "重启服务"));
            }
            items.push(("uninstall", "卸载服务"));
        }
        let Some(k) = choose(&items) else { return Ok(()) };
        println!();
        let r: Res<String> = match k {
            "install" | "start" | "restart" => match k {
                "install" => service::install(),
                "start" => service::start(),
                _ => service::restart(),
            }
            .and_then(|_| if wait_running(&dir) { Ok("服务已在运行".into()) } else { Err("服务没有正常运行".into()) }),
            "uninstall" => {
                if !confirm("卸载服务？检查会停掉，配置和历史保留") {
                    continue;
                }
                service::uninstall().map(|_| "已卸载服务".into())
            }
            "web-off" => {
                if !confirm("关闭 Web 端？登录密码会一起清掉，下次开启要重新设") {
                    continue;
                }
                web::disable(&db).map(|_| "已关闭 Web 端".into())
            }
            "web-on" => enable_web(&db, web.port, running),
            "update" => match check_update(&dir, &current, installed) {
                Ok(true) => {
                    println!("已更新，重新运行程序即可。");
                    return Ok(());
                }
                Ok(false) => continue,
                Err(x) => Err(x),
            },
            _ => show_status(&db),
        };
        match r {
            Ok(m) if m.is_empty() => {}
            Ok(m) => println!("{m}。"),
            Err(x) => println!("没有成功：{x}"),
        }
        drop(db);
        if !pause() {
            return Ok(());
        }
    }
}

/// 返回是否换了程序
fn check_update(dir: &Path, current: &str, installed: bool) -> Res<bool> {
    let f = update::latest()?;
    if !update::newer(&f.version, current) {
        println!("已是最新版本 {current}。");
        return Ok(false);
    }
    if !confirm(&format!("更新到 {}？", f.version)) {
        return Ok(false);
    }
    println!("正在下载…");
    if !installed {
        return update::install_self(&f).map(|_| true);
    }
    update::install_service(&f, dir)?;
    service::restart()?;
    if wait_running(dir) { Ok(true) } else { Err("服务没有正常运行".into()) }
}

fn enable_web(db: &Db, last: u16, running: bool) -> Res<String> {
    let cur = if last == 0 { web::DEFAULT_PORT } else { last };
    let cancel = || "已取消".to_string();
    let port = read_line(&format!("端口（直接回车用 {cur}）：")).ok_or_else(cancel)?;
    let port = match port.trim() {
        "" => cur,
        s => s.parse::<u16>().ok().filter(|p| *p > 0).ok_or("端口请填 1～65535")?,
    };
    let pw = loop {
        let a = read_secret("设置登录密码（至少 6 位）：").ok_or_else(cancel)?;
        if a.chars().count() < 6 {
            println!("密码至少 6 位");
            continue;
        }
        if read_secret("再输一遍：").ok_or_else(cancel)? == a {
            break a;
        }
        println!("两次输入不一样，重新设置");
    };
    web::enable(db, port, &pw)?;
    let url = format!("http://{}:{port}", lan_ip());
    if !running {
        return Ok(format!("已设好，后台服务运行后打开 {url}"));
    }
    std::thread::sleep(Duration::from_millis(2600)); // 服务每 2 秒看一次设置
    match db.get::<Option<String>>("web_error").flatten() {
        Some(x) => Err(x),
        None => Ok(format!("已开启 Web 端，浏览器打开 {url}")),
    }
}

fn show_status(db: &Db) -> Res<String> {
    let list = db.monitors()?;
    if list.is_empty() {
        println!("还没有监控项，请在 Web 端添加。");
    }
    for m in list {
        let last = db.0.query_row("SELECT t,ok,code,ms,err FROM checks WHERE m=?1 ORDER BY t DESC LIMIT 1", [m.id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<String>>(4)?))
        });
        let text = match last {
            _ if !m.enabled => "已停用".into(),
            Ok((t, true, code, ms, _)) => format!("正常  {code}  {ms} 毫秒  {}", db.local_time(t)),
            Ok((t, _, _, _, err)) => format!("失败  {}  {}", err.unwrap_or_default(), db.local_time(t)),
            Err(_) => "还没有检查过".into(),
        };
        println!("  {}：{text}", m.name);
    }
    Ok(String::new())
}
