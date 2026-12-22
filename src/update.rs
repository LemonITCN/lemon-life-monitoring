//! 自动更新：同时查官网与 GitHub，取较新的版本；清单验签、包核对 SHA-256、新程序试跑后才换上。
//! 换上后由系统的服务管理重新拉起；新版本反复起不来就换回旧的，并且不再装那个版本。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::util::{Res, VERSION, hex, log, unbase64};
use crate::{net, service};

/// 发布签名的公钥。私钥只在 GitHub Secrets 与维护者本机
const PUBLIC_KEY: &str = match option_env!("LIFE_TEST_UPDATE_KEY") {
    Some(k) => k,
    None => include_str!("../signing/update-key.pub"),
};
/// 只在 CI 的更新检查里设：换成本机的假官网，并且不查 GitHub
const TEST_PORTAL: Option<&str> = option_env!("LIFE_TEST_UPDATE_URL");
const PORTAL: &str = match TEST_PORTAL {
    Some(u) => u,
    None => "https://product.lemonit.cn/lemon-life-monitoring/releases/",
};
const GITHUB_LATEST: &str = "https://api.github.com/repos/LemonITCN/lemon-life-monitoring/releases/latest";
const GITHUB_FILES: &str = "https://github.com/LemonITCN/lemon-life-monitoring/releases/download/";
const SUMS: &str = "SHA256SUMS.txt";
/// 新版本要连续运行这么久才算装好
pub const CONFIRM: Duration = Duration::from_secs(60);
const MAX_STARTS: u32 = 3;

type Ver = [u32; 3];

fn parse(v: &str) -> Option<Ver> {
    let mut p = v.split('.').map(|x| x.parse().ok().filter(|_| x.bytes().all(|b| b.is_ascii_digit())));
    let r = [p.next()??, p.next()??, p.next()??];
    p.next().is_none().then_some(r)
}

pub fn newer(a: &str, b: &str) -> bool {
    matches!((parse(a), parse(b)), (Some(a), Some(b)) if a > b)
}

pub struct Found {
    pub version: String,
    /// 放这个版本文件的目录地址，依次尝试
    dirs: Vec<String>,
}

fn json(url: &str) -> Res<Value> {
    let b = net::get(url, Duration::from_secs(20), 2 << 20)?;
    serde_json::from_slice(&b).map_err(|_| "返回的版本信息无效".into())
}

/// 两边都查，取较新的；一样新时先用官网。一边连不上就用另一边
pub fn latest() -> Res<Found> {
    let portal = json(&format!("{PORTAL}current.json")).map(|v| v["version"].as_str().unwrap_or("").to_string());
    let github = match TEST_PORTAL {
        Some(_) => Err(String::new()),
        None => json(GITHUB_LATEST).map(|v| v["tag_name"].as_str().unwrap_or("").trim_start_matches('v').to_string()),
    };
    let ok = |r: &Res<String>| r.as_ref().ok().filter(|v| parse(v).is_some()).cloned();
    let (p, g) = (ok(&portal), ok(&github));
    let version = match (&p, &g) {
        (Some(p), Some(g)) => if newer(g, p) { g } else { p }.clone(),
        (Some(v), None) | (None, Some(v)) => v.clone(),
        _ => return Err(format!("查不到最新版本：{}", portal.err().unwrap_or_else(|| "版本信息无效".into()))),
    };
    let mut dirs = vec![];
    if p.as_ref() == Some(&version) {
        dirs.push(format!("{PORTAL}{version}/"));
    }
    if TEST_PORTAL.is_none() {
        dirs.push(format!("{GITHUB_FILES}v{version}/"));
    }
    Ok(Found { version, dirs })
}

fn package(version: &str) -> String {
    format!("lemon-life-monitoring-{version}-{}.{}", env!("LIFE_PLATFORM"), if cfg!(windows) { "zip" } else { "tar.gz" })
}

fn verify(key: &str, sums: &[u8], sig: &[u8]) -> Res<()> {
    let text = |b| std::str::from_utf8(b).unwrap_or("");
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, unbase64(key))
        .verify(sums, &unbase64(text(sig)))
        .map_err(|_| "发布签名无效，已拒绝更新".into())
}

/// 清单里这个文件的 SHA-256。文件名带版本号，拿旧文件冒充不了新版本
fn sum_of(sums: &[u8], name: &str) -> Res<String> {
    String::from_utf8_lossy(sums)
        .lines()
        .filter_map(|l| l.split_once(char::is_whitespace))
        .find(|(_, n)| n.trim_start().trim_start_matches('*') == name)
        .map(|(h, _)| h.to_ascii_lowercase())
        .ok_or_else(|| "这个版本没有适合本机的安装包".into())
}

/// 从包里取出程序。包里只有一个文件：zip 或 tar.gz
fn unpack(pack: &[u8]) -> Res<Vec<u8>> {
    use std::io::Read;
    const MAX: u64 = 64 << 20;
    let bad = || "安装包内容不对".to_string();
    let num = |at: usize, n: usize| pack.get(at..at + n).map(|b| b.iter().rev().fold(0usize, |a, x| a << 8 | *x as usize));
    let mut out = vec![];
    if pack.starts_with(b"PK\x03\x04") {
        let (method, size, name, extra) = (num(8, 2), num(18, 4), num(26, 2), num(28, 2));
        let start = 30 + name.ok_or_else(bad)? + extra.ok_or_else(bad)?;
        let body = pack.get(start..).ok_or_else(bad)?;
        match method {
            Some(8) => flate2::read::DeflateDecoder::new(body).take(MAX).read_to_end(&mut out).map(|_| ()).map_err(|_| bad())?,
            Some(0) => out = body.get(..size.ok_or_else(bad)?).ok_or_else(bad)?.to_vec(),
            _ => return Err(bad()),
        }
    } else {
        flate2::read::GzDecoder::new(pack).take(MAX).read_to_end(&mut out).map_err(|_| bad())?;
        // Mac 的 tar 会在程序前面放扩展头，逐项往后找到程序本身
        let mut at = 0;
        loop {
            let h = out.get(at..at + 512).filter(|h| h[0] != 0).ok_or_else(bad)?;
            let size = usize::from_str_radix(String::from_utf8_lossy(&h[124..135]).trim_matches(['\0', ' ']), 8).map_err(|_| bad())?;
            let found = h.starts_with(b"lemon-life-monitoring\0") && matches!(h[156], 0 | b'0');
            at += 512;
            if found {
                out = out.get(at..at + size).ok_or_else(bad)?.to_vec();
                break;
            }
            at += size.next_multiple_of(512);
        }
    }
    if out.is_empty() { Err(bad()) } else { Ok(out) }
}

fn fetch(dir: &str, version: &str) -> Res<Vec<u8>> {
    let small = |n: &str| net::get(&format!("{dir}{n}"), Duration::from_secs(30), 256 << 10);
    let sums = small(SUMS)?;
    verify(PUBLIC_KEY, &sums, &small(&format!("{SUMS}.sig"))?)?;
    let name = package(version);
    let want = sum_of(&sums, &name)?;
    let pack = net::get(&format!("{dir}{name}"), Duration::from_secs(900), 32 << 20)?;
    if hex(ring::digest::digest(&ring::digest::SHA256, &pack).as_ref()) != want {
        return Err("安装包校验不通过".into());
    }
    unpack(&pack)
}

/// 同目录下的旁边文件：Windows 上要能运行，所以保留 .exe
fn beside(exe: &Path, tag: &str) -> PathBuf {
    exe.with_file_name(format!("lemon-life-monitoring.{tag}{}", std::env::consts::EXE_SUFFIX))
}

/// 下载、核对、试跑，然后换掉 exe；换下来的旧程序留在旁边
pub fn install(f: &Found, exe: &Path) -> Res<()> {
    let mut data = Err("没有可用的下载地址".to_string());
    for d in &f.dirs {
        data = fetch(d, &f.version);
        if data.is_ok() {
            break;
        }
    }
    let data = data?;
    let (new, old) = (beside(exe, "update"), beside(exe, "old"));
    let err = |e: std::io::Error| format!("写不进 {}：{e}", exe.display());
    let r = (|| {
        let mut file = std::fs::File::create(&new).map_err(err)?;
        std::io::Write::write_all(&mut file, &data).and_then(|_| file.sync_all()).map_err(err)?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).map_err(err)?;
        }
        // 架构不对、文件坏了、缺系统函数，都在这里挡下
        let out = std::process::Command::new(&new).arg("version").stdin(std::process::Stdio::null()).output();
        if !out.is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == f.version) {
            return Err("新版本在这台机器上运行不了".to_string());
        }
        let _ = std::fs::remove_file(&old);
        if cfg!(windows) {
            // 运行中的程序不能覆盖，但能改名
            std::fs::rename(exe, &old).map_err(err)?;
            std::fs::rename(&new, exe).map_err(|e| {
                let _ = std::fs::rename(&old, exe);
                err(e)
            })
        } else {
            std::fs::copy(exe, &old).map_err(err)?;
            std::fs::rename(&new, exe).map_err(err)
        }
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    r
}

/// 没装服务时换掉正在运行的这份程序
pub fn install_self(f: &Found) -> Res<()> {
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| format!("找不到程序自己：{e}"))?;
    install(f, &exe)?;
    let _ = std::fs::remove_file(beside(&exe, "old")); // Windows 上还在运行，删不掉就留着，下次更新时清
    Ok(())
}

/// 数据目录里的 update.json：正在试运行的版本，以及装过但起不来的版本
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Trial {
    to: String,
    starts: u32,
    bad: String,
}

fn trial_file(dir: &Path) -> PathBuf {
    dir.join("update.json")
}

fn trial(dir: &Path) -> Trial {
    std::fs::read(trial_file(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(dir: &Path, t: &Trial) -> Res<()> {
    std::fs::write(trial_file(dir), serde_json::to_vec(t).unwrap_or_default()).map_err(|e| format!("写更新记录失败：{e}"))
}

/// 起不来的版本号，没有就是空
pub fn bad(dir: &Path) -> String {
    trial(dir).bad
}

/// 换服务用的程序并记下试运行。换好后要重启服务才生效
pub fn install_service(f: &Found, dir: &Path) -> Res<()> {
    install(f, &service::program())?;
    save(dir, &Trial { to: f.version.clone(), ..trial(dir) })
}

/// 服务启动时先调：试运行的版本起了太多次还没站稳，就换回旧程序。返回 true 表示已换回，要马上重启
pub fn on_start(dir: &Path) -> bool {
    let mut t = trial(dir);
    if t.to.is_empty() {
        return false;
    }
    if t.to != VERSION {
        // 被手动换成了别的版本，这次试运行作废
        t.to.clear();
        t.starts = 0;
        let _ = save(dir, &t);
        return false;
    }
    t.starts += 1;
    if t.starts <= MAX_STARTS {
        let _ = save(dir, &t);
        return false;
    }
    let exe = service::program();
    let old = beside(&exe, "old");
    let back = if cfg!(windows) {
        let aside = beside(&exe, "bad");
        let _ = std::fs::remove_file(&aside);
        std::fs::rename(&exe, &aside).and_then(|_| std::fs::rename(&old, &exe).inspect_err(|_| {
            let _ = std::fs::rename(&aside, &exe);
        }))
    } else {
        std::fs::rename(&old, &exe)
    };
    log(&match &back {
        Ok(_) => format!("{VERSION} 反复起不来，已换回旧版本"),
        Err(e) => format!("{VERSION} 反复起不来，旧版本也换不回来：{e}"),
    });
    let _ = save(dir, &Trial { bad: VERSION.into(), ..Trial::default() });
    back.is_ok()
}

/// 运行够久了：确认新版本，删掉旧程序
pub fn confirm(dir: &Path) {
    let mut t = trial(dir);
    if t.to == VERSION {
        t.to.clear();
        t.starts = 0;
        let _ = save(dir, &t);
        log(&format!("已更新到 {VERSION}"));
    }
    if t.to.is_empty() {
        for tag in ["old", "bad"] {
            let _ = std::fs::remove_file(beside(&service::program(), tag));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("0.1.10", "0.1.9") && newer("1.0.0", "0.9.9"));
        assert!(!newer("0.1.9", "0.1.9") && !newer("0.1.8", "0.1.9"));
        for x in ["", "1.2", "1.2.3.4", "v1.2.3", "1.2.x", "1.2.+3", "../1"] {
            assert!(parse(x).is_none(), "{x}");
        }
    }

    #[test]
    fn signature() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let k = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let b64 = crate::util::base64;
        let (key, sums) = (b64(k.public_key().as_ref()), b"ab  a.zip\ncd *b.zip\n");
        let sig = b64(k.sign(sums).as_ref()) + "\n";
        verify(&key, sums, sig.as_bytes()).unwrap();
        assert!(verify(&key, b"ab  a.zip\nce *b.zip\n", sig.as_bytes()).is_err());
        assert!(verify(&key, sums, b"").is_err());
        assert!(verify(PUBLIC_KEY, sums, sig.as_bytes()).is_err());
        assert_eq!(unbase64(PUBLIC_KEY).len(), 32);
        assert_eq!(sum_of(sums, "b.zip").unwrap(), "cd");
        assert!(sum_of(sums, "c.zip").is_err());
    }

    #[test]
    fn unpacking() {
        use std::io::Write;
        let data: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
        let head = |name: &str, kind: u8, size: usize| {
            let mut h = vec![0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
            h[156] = kind;
            h
        };
        let mut tar = head("PaxHeader/lemon-life-monitoring", b'x', 600);
        tar.resize(512 + 1024, b'p');
        tar.extend(head("lemon-life-monitoring", b'0', data.len()));
        tar.extend(&data);
        tar.resize(tar.len().next_multiple_of(512) + 1024, 0);
        let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        z.write_all(&tar).unwrap();
        let gz = z.finish().unwrap();
        assert_eq!(unpack(&gz).unwrap(), data);
        assert!(unpack(&gz[..gz.len() / 2]).is_err());

        let mut d = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::fast());
        d.write_all(&data).unwrap();
        let body = d.finish().unwrap();
        let mut zip = b"PK\x03\x04\x14\0\0\0\x08\0\0\0\0\0\0\0\0\0".to_vec();
        zip.extend((body.len() as u32).to_le_bytes());
        zip.extend((data.len() as u32).to_le_bytes());
        zip.extend([5, 0, 2, 0]);
        zip.extend(b"a.exe..");
        zip.extend(body);
        zip.extend(b"PK\x01\x02tail");
        assert_eq!(unpack(&zip).unwrap(), data);
        assert!(unpack(b"").is_err() && unpack(b"PK\x03\x04").is_err());
    }
}
