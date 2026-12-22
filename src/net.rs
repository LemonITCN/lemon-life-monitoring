//! 出站连接：DNS、TCP、TLS，以及只读状态码的 HTTP/1.1 请求。整个过程共用一个截止时间。

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{CertificateError, ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::model::Request;
use crate::util::{Res, VERSION, spawn};

/// 每次读写前按剩余时间设超时，慢慢滴数据的服务器也拖不过截止时间
pub struct Timed {
    tcp: TcpStream,
    end: Instant,
}

impl Timed {
    fn left(&self) -> io::Result<Option<Duration>> {
        match self.end.checked_duration_since(Instant::now()) {
            Some(d) if !d.is_zero() => Ok(Some(d)),
            _ => Err(io::ErrorKind::TimedOut.into()),
        }
    }
}

impl Read for Timed {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(self.left()?)?;
        self.tcp.read(b)
    }
}

impl Write for Timed {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.tcp.set_write_timeout(self.left()?)?;
        self.tcp.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

pub fn describe(e: &io::Error) -> String {
    use io::ErrorKind::*;
    if let Some(t) = e.get_ref().and_then(|r| r.downcast_ref::<rustls::Error>()) {
        return describe_tls(t);
    }
    match e.kind() {
        TimedOut | WouldBlock => "超时".into(),
        ConnectionRefused => "连接被拒绝".into(),
        ConnectionReset | ConnectionAborted | BrokenPipe => "连接被对方断开".into(),
        UnexpectedEof => "对方提前关闭了连接".into(),
        HostUnreachable | NetworkUnreachable => "网络不可达".into(),
        _ => format!("网络错误：{e}"),
    }
}

fn describe_tls(e: &rustls::Error) -> String {
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => "证书已过期".into(),
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => "证书还没到生效时间".into(),
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => "证书和域名对不上".into(),
            // 自签证书会落到 Other（CaUsedAsEndEntity）
            CertificateError::UnknownIssuer | CertificateError::Other(_) => "证书不受信任（自签或不是受信任的机构签发的）".into(),
            CertificateError::Revoked => "证书已被吊销".into(),
            _ => "证书无效".into(),
        },
        _ => format!("TLS 握手失败：{e}"),
    }
}

/// 系统的域名解析没有超时参数，放到单独线程里等
fn resolve(host: &str, port: u16, end: Instant) -> Res<Vec<SocketAddr>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let (tx, rx) = mpsc::channel();
    let h = host.to_string();
    if !spawn("dns", move || {
        let _ = tx.send((h.as_str(), port).to_socket_addrs().map(|a| a.collect::<Vec<_>>()));
    }) {
        return Err("系统开不了新线程".into());
    }
    match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        Ok(Ok(v)) if !v.is_empty() => Ok(v),
        Err(mpsc::RecvTimeoutError::Timeout) => Err("域名解析超时".into()),
        _ => Err(format!("域名 {host} 解析失败")),
    }
}

pub fn connect(host: &str, port: u16, end: Instant) -> Res<Timed> {
    let addrs = resolve(host, port, end)?;
    let mut last = "超时".to_string();
    for (i, a) in addrs.iter().enumerate() {
        let left = end.saturating_duration_since(Instant::now());
        // 有多个地址时给后面的留时间
        let t = left / (addrs.len() - i) as u32;
        if t.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(a, t) {
            Ok(tcp) => {
                let _ = tcp.set_nodelay(true);
                return Ok(Timed { tcp, end });
            }
            Err(e) => last = describe(&e),
        }
    }
    Err(if last == "超时" { "连接超时".into() } else { last })
}

pub fn tls(tcp: Timed, host: &str) -> Res<StreamOwned<ClientConnection, Timed>> {
    static CONF: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let conf = CONF.get_or_init(|| {
        let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        // ring 没有后量子算法所以被标了弃用，但比另一套加密库小得多，这里只求小
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let mut c = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .expect("ring 支持默认的 TLS 版本")
            .with_root_certificates(roots).with_no_client_auth();
        c.resumption = rustls::client::Resumption::disabled();
        Arc::new(c)
    });
    let name = ServerName::try_from(host.to_string()).map_err(|_| "域名无效".to_string())?;
    let conn = ClientConnection::new(conf.clone(), name).map_err(|e| describe_tls(&e))?;
    let mut s = StreamOwned::new(conn, tcp);
    while s.conn.is_handshaking() {
        s.conn.complete_io(&mut s.sock).map_err(|e| describe(&e))?;
    }
    Ok(s)
}

pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
    /// Host 请求头
    pub authority: String,
}

impl Url {
    pub fn parse(s: &str) -> Res<Url> {
        let bad = || "网址无效，请以 http:// 或 https:// 开头".to_string();
        let (scheme, rest) = s.split_once("://").ok_or_else(bad)?;
        let https = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return Err(bad()),
        };
        let rest = rest.split('#').next().unwrap_or("");
        let cut = rest.find(['/', '?']).unwrap_or(rest.len());
        let (auth, path) = rest.split_at(cut);
        if auth.contains('@') {
            return Err("网址里不能带账号密码，请改用 Authorization 请求头".into());
        }
        let (host, port) = if let Some(v6) = auth.strip_prefix('[') {
            let (h, p) = v6.split_once(']').ok_or_else(bad)?;
            h.parse::<std::net::Ipv6Addr>().map_err(|_| bad())?;
            (h, if p.is_empty() { None } else { Some(p.strip_prefix(':').ok_or_else(bad)?) })
        } else {
            match auth.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (auth, None),
            }
        };
        if !host.is_ascii() {
            return Err("中文域名请填 xn-- 开头的形式".into());
        }
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b)) {
            return Err(bad());
        }
        let port = match port {
            Some(p) => p.parse().ok().filter(|p| *p != 0).ok_or_else(|| "网址里的端口无效".to_string())?,
            None if https => 443,
            None => 80,
        };
        let mut p = String::with_capacity(path.len() + 1);
        if !path.starts_with('/') {
            p.push('/');
        }
        for b in path.bytes() {
            if b.is_ascii_graphic() { p.push(b as char) } else { p.push_str(&format!("%{b:02X}")) }
        }
        Ok(Url { https, host: host.into(), port, path: p, authority: auth.into() })
    }
}

/// 发一次请求，只读到状态码。不跟随跳转：301 就是 301
pub fn status(r: &Request, timeout: Duration) -> Res<u16> {
    let end = Instant::now() + timeout;
    let u = Url::parse(&r.url)?;
    let tcp = connect(&u.host, u.port, end)?;
    let mut s: Box<dyn Stream> = if u.https { Box::new(tls(tcp, &u.host)?) } else { Box::new(tcp) };

    let mut q = format!("{} {} HTTP/1.1\r\n", r.method, u.path);
    let ua = format!("LemonLifeMonitoring/{VERSION}");
    let custom = |k: &str| r.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(k));
    for (k, v) in [("Host", u.authority.as_str()), ("User-Agent", ua.as_str()), ("Accept", "*/*")] {
        if !custom(k) {
            q += &format!("{k}: {v}\r\n");
        }
    }
    for (k, v) in &r.headers {
        // 这三个由程序自己定，否则请求可能残缺或连接不关
        if !["content-length", "transfer-encoding", "connection"].contains(&k.to_ascii_lowercase().as_str()) {
            q += &format!("{k}: {v}\r\n");
        }
    }
    if !r.body.is_empty() || matches!(r.method.as_str(), "POST" | "PUT" | "PATCH") {
        q += &format!("Content-Length: {}\r\n", r.body.len());
    }
    q += "Connection: close\r\n\r\n";
    q += &r.body;
    s.write_all(q.as_bytes()).and_then(|_| s.flush()).map_err(|e| describe(&e))?;

    let mut rd = BufReader::with_capacity(2048, s).take(64 * 1024);
    let mut line = vec![];
    loop {
        line.clear();
        rd.read_until(b'\n', &mut line).map_err(|e| describe(&e))?;
        if line.is_empty() {
            return Err("对方没有回复就关闭了连接".into());
        }
        let text = String::from_utf8_lossy(&line);
        let code = text
            .strip_prefix("HTTP/1.")
            .and_then(|t| t.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .ok_or_else(|| "对方回复的不是 HTTP".to_string())?;
        if code >= 200 || code == 101 {
            return Ok(code);
        }
        // 1xx 是过渡回复，跳过它的头，等正式回复
        loop {
            line.clear();
            rd.read_until(b'\n', &mut line).map_err(|e| describe(&e))?;
            if line.is_empty() {
                return Err(describe(&io::ErrorKind::UnexpectedEof.into()));
            }
            if line == b"\r\n" || line == b"\n" {
                break;
            }
        }
    }
}

/// 下载一个文件到内存，跟随跳转。只走 HTTPS（本机地址除外），超过 max 字节就放弃
pub fn get(url: &str, timeout: Duration, max: usize) -> Res<Vec<u8>> {
    let end = Instant::now() + timeout;
    let mut url = url.to_string();
    for _ in 0..6 {
        let u = Url::parse(&url)?;
        if !u.https && u.host != "127.0.0.1" {
            return Err("下载地址不是 HTTPS".into());
        }
        let tcp = connect(&u.host, u.port, end)?;
        let mut s: Box<dyn Stream> = if u.https { Box::new(tls(tcp, &u.host)?) } else { Box::new(tcp) };
        let q = format!("GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: LemonLifeMonitoring/{VERSION}\r\nAccept: */*\r\nConnection: close\r\n\r\n", u.path, u.authority);
        s.write_all(q.as_bytes()).and_then(|_| s.flush()).map_err(|e| describe(&e))?;
        let mut rd = BufReader::with_capacity(16 * 1024, s);
        let (code, heads) = head(&mut rd)?;
        let h = |k: &str| heads.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|x| x.1.as_str());
        match code {
            200 => return body(&mut rd, h("content-length"), h("transfer-encoding").is_some_and(|t| t.eq_ignore_ascii_case("chunked")), max),
            301 | 302 | 303 | 307 | 308 => {
                let to = h("location").ok_or("跳转没有目标地址")?;
                url = if to.starts_with('/') { format!("{}://{}{to}", if u.https { "https" } else { "http" }, u.authority) } else { to.into() };
            }
            _ => return Err(format!("服务器返回 {code}")),
        }
    }
    Err("跳转次数太多".into())
}

fn head(rd: &mut impl BufRead) -> Res<(u16, Vec<(String, String)>)> {
    let mut lim = rd.take(64 * 1024);
    let mut text = vec![];
    while !text.ends_with(b"\r\n\r\n") {
        if lim.read_until(b'\n', &mut text).map_err(|e| describe(&e))? == 0 {
            return Err("对方回复的不是 HTTP".into());
        }
    }
    let text = String::from_utf8_lossy(&text);
    let mut lines = text.lines();
    let code = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|c| c.parse().ok()).ok_or("对方回复的不是 HTTP")?;
    Ok((code, lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect()))
}

fn body(rd: &mut impl BufRead, len: Option<&str>, chunked: bool, max: usize) -> Res<Vec<u8>> {
    let (big, cut) = (|| "文件太大".to_string(), || "下载中断".to_string());
    let mut out = vec![];
    let mut take = |rd: &mut dyn BufRead, n: usize| {
        if out.len() + n > max {
            return Err(big());
        }
        let got = rd.take(n as u64).read_to_end(&mut out).map_err(|e| describe(&e))?;
        if got == n { Ok(()) } else { Err(cut()) }
    };
    if chunked {
        loop {
            let mut line = String::new();
            rd.take(1024).read_line(&mut line).map_err(|e| describe(&e))?;
            let n = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| cut())?;
            if n == 0 {
                return Ok(out);
            }
            take(rd, n)?;
            rd.take(2).read_exact(&mut [0; 2]).map_err(|e| describe(&e))?;
        }
    }
    let n = len.and_then(|l| l.parse().ok()).ok_or("服务器没有给出文件大小")?;
    take(rd, n)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_body() {
        let c = b"5\r\nhello\r\n3;x=1\r\n me\r\n0\r\n\r\n";
        assert_eq!(body(&mut &c[..], None, true, 100).unwrap(), b"hello me");
        assert!(body(&mut &c[..], None, true, 6).is_err(), "超过上限");
        assert!(body(&mut &c[..9], None, true, 100).is_err(), "断在半路");
        assert_eq!(body(&mut &b"abc"[..], Some("3"), false, 3).unwrap(), b"abc");
        assert!(body(&mut &b"abc"[..], Some("4"), false, 9).is_err());
        let (code, h) = head(&mut &b"HTTP/1.1 302 Found\r\nLocation: https://x/a:b\r\n\r\nzz"[..]).unwrap();
        assert!(code == 302 && h[0].1 == "https://x/a:b");
    }

    #[test]
    fn url() {
        let u = Url::parse("https://a.cn:8443/x y?q=中#f").unwrap();
        assert!(u.https && u.port == 8443 && u.host == "a.cn" && u.authority == "a.cn:8443");
        assert_eq!(u.path, "/x%20y?q=%E4%B8%AD");
        assert_eq!(Url::parse("http://a.cn?x=1").unwrap().path, "/?x=1");
        let v6 = Url::parse("http://[::1]:80/").unwrap();
        assert!(v6.host == "::1" && v6.authority == "[::1]:80");
        for bad in ["a.cn", "ftp://a", "http://", "http://u:p@a.cn", "http://a:0", "http://a b/", "http://中文.cn", "http://[zz]/"] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
    }
}
