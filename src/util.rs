//! 小工具：时间、随机数、Base64、数据目录、权限。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::rand::SecureRandom;

pub const VERSION: &str = match option_env!("LIFE_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

pub type Res<T> = Result<T, String>;

/// 毫秒时间戳
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut b).expect("系统随机数不可用");
    b
}

/// 0..n 的随机数（n 很小，取模偏差可忽略）
pub fn random_index(n: usize) -> usize {
    (u64::from_le_bytes(random::<8>()) % n.max(1) as u64) as usize
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Vec<u8> {
    s.as_bytes().chunks(2).filter_map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    s
}

/// 解码 Base64，跳过不认识的字符
pub fn unbase64(s: &str) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (vec![], 0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// 开线程。栈开小一点，常驻内存只算真正用到的页
pub fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new().name(name.into()).stack_size(512 * 1024).spawn(f).is_ok()
}

#[cfg(unix)]
pub fn is_admin() -> bool {
    unsafe extern "C" {
        safe fn geteuid() -> u32;
    }
    geteuid() == 0
}

#[cfg(windows)]
pub fn is_admin() -> bool {
    #[link(name = "shell32")]
    unsafe extern "system" {
        safe fn IsUserAnAdmin() -> i32;
    }
    IsUserAnAdmin() != 0
}

pub fn data_dir_overridden() -> bool {
    std::env::var_os("LEMON_LIFE_DATA").is_some()
}

/// 数据目录：管理员用系统目录（后台服务用的就是它），普通用户用自己的目录
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("LEMON_LIFE_DATA") {
        return d.into();
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()));
    if cfg!(windows) {
        let base = |k: &str, d: &str| PathBuf::from(std::env::var_os(k).unwrap_or_else(|| d.into()));
        return if is_admin() { base("ProgramData", "C:\\ProgramData") } else { base("LOCALAPPDATA", ".") }.join("LemonLifeMonitoring");
    }
    match (cfg!(target_os = "macos"), is_admin()) {
        (true, true) => "/Library/Application Support/LemonLifeMonitoring".into(),
        (true, false) => home.join("Library/Application Support/LemonLifeMonitoring"),
        (false, true) => "/var/lib/lemon-life-monitoring".into(),
        (false, false) => home.join(".local/share/lemon-life-monitoring"),
    }
}

/// 建数据目录，只让自己（Windows 上是系统与管理员）能读：里面有邮箱密码
pub fn prepare_dir(dir: &Path) -> Res<()> {
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("建不了数据目录 {}：{e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| format!("设置数据目录权限失败：{e}"))?;
    }
    #[cfg(windows)]
    if is_admin() && !data_dir_overridden() {
        let ok = std::process::Command::new("icacls")
            .arg(dir)
            .args(["/inheritance:r", "/grant", "*S-1-5-18:(OI)(CI)F", "/grant", "*S-1-5-32-544:(OI)(CI)F"])
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = std::fs::remove_dir(dir);
            return Err("设置数据目录权限失败".into());
        }
    }
    Ok(())
}

/// 浏览器能打开的地址。连 UDP 只查路由，不发包
pub fn lan_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("223.5.5.5:53").and_then(|_| s.local_addr()))
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

/// 日志走标准错误，由 systemd / launchd 收
pub fn log(msg: &str) {
    eprintln!("{msg}");
}
