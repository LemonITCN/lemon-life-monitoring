//! 发邮件：SMTP（SSL / STARTTLS / 不加密），纯文本 UTF-8。

use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

use crate::model::Mail;
use crate::net::{self, Stream, describe};
use crate::util::{Res, base64, hex, now_ms, random};

struct Smtp<S: Stream> {
    s: BufReader<S>,
}

impl<S: Stream> Smtp<S> {
    fn new(s: S) -> Self {
        Smtp { s: BufReader::with_capacity(2048, s) }
    }

    fn reply(&mut self) -> Res<(u16, String)> {
        let mut all = String::new();
        loop {
            let mut line = vec![];
            (&mut self.s).take(4096).read_until(b'\n', &mut line).map_err(|e| describe(&e))?;
            let t = String::from_utf8_lossy(&line).trim_end().to_string();
            let code = t.get(..3).and_then(|c| c.parse::<u16>().ok()).ok_or("邮件服务器的回复无效，请检查端口和加密方式")?;
            all.push_str(t.get(4..).unwrap_or(""));
            if t.as_bytes().get(3) != Some(&b'-') {
                return Ok((code, all));
            }
            all.push('\n');
            if all.len() > 64 * 1024 {
                return Err("邮件服务器的回复过长".into());
            }
        }
    }

    fn send(&mut self, data: &str) -> Res<()> {
        let w = self.s.get_mut();
        w.write_all(data.as_bytes()).and_then(|_| w.flush()).map_err(|e| describe(&e))
    }

    /// 发一条命令，回复码不是 want 开头（2 = 2xx、3 = 3xx）就报错
    fn cmd(&mut self, line: &str, want: u16, what: &str) -> Res<String> {
        self.send(&format!("{line}\r\n"))?;
        self.expect(want, what)
    }

    fn expect(&mut self, want: u16, what: &str) -> Res<String> {
        let (code, text) = self.reply()?;
        if code / 100 == want { Ok(text) } else { Err(format!("{what}：{code} {}", text.replace('\n', " "))) }
    }

    fn ehlo(&mut self) -> Res<String> {
        self.cmd("EHLO localhost", 2, "邮件服务器拒绝了连接").map(|t| t.to_ascii_uppercase())
    }

    /// 返回被拒收的地址
    fn deliver(&mut self, caps: &str, m: &Mail, subject: &str, body: &str) -> Res<Vec<String>> {
        if !m.username.is_empty() {
            let auth = caps.lines().find(|l| l.starts_with("AUTH")).unwrap_or("");
            let fail = "登录邮箱失败，请检查账号和密码（多数邮箱要用授权码）";
            if auth.contains("LOGIN") && !auth.contains("PLAIN") {
                self.cmd("AUTH LOGIN", 3, fail)?;
                self.cmd(&base64(m.username.as_bytes()), 3, fail)?;
                self.cmd(&base64(m.password.as_bytes()), 2, fail)?;
            } else {
                self.cmd(&format!("AUTH PLAIN {}", base64(format!("\0{}\0{}", m.username, m.password).as_bytes())), 2, fail)?;
            }
        }
        self.cmd(&format!("MAIL FROM:<{}>", m.sender()), 2, "发件地址被拒绝")?;
        let mut rejected = vec![];
        for t in &m.to {
            if let Err(e) = self.cmd(&format!("RCPT TO:<{t}>"), 2, t) {
                rejected.push(e);
            }
        }
        if rejected.len() == m.to.len() {
            return Err(format!("收件地址都被拒绝：{}", rejected.join("；")));
        }
        self.cmd("DATA", 3, "邮件服务器不接收内容")?;
        self.send(&message(m, subject, body))?;
        self.expect(2, "邮件没有被接收")?;
        let _ = self.send("QUIT\r\n");
        Ok(rejected)
    }
}

/// 整封邮件。正文是 Base64，不会出现单独一个点的行
fn message(m: &Mail, subject: &str, body: &str) -> String {
    let from = m.sender();
    let domain = from.split_once('@').map_or("localhost", |x| x.1);
    let mut s = format!(
        "From: LemonLifeMonitoring <{from}>\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: <{}@{domain}>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n",
        m.to.join(",\r\n "),
        encode_header(subject),
        rfc2822(now_ms() / 1000),
        hex(&random::<12>()),
    );
    let b = base64(body.replace('\n', "\r\n").as_bytes());
    for c in b.as_bytes().chunks(76) {
        s.push_str(std::str::from_utf8(c).unwrap_or(""));
        s.push_str("\r\n");
    }
    s + ".\r\n"
}

/// RFC 2047：每段不超过 75 字节，不切断汉字
fn encode_header(s: &str) -> String {
    let mut parts = vec![String::new()];
    for c in s.chars().filter(|c| !c.is_control()) {
        if parts.last().is_some_and(|p| p.len() + c.len_utf8() > 42) {
            parts.push(String::new());
        }
        if let Some(p) = parts.last_mut() {
            p.push(c);
        }
    }
    parts.iter().map(|p| format!("=?UTF-8?B?{}?=", base64(p.as_bytes()))).collect::<Vec<_>>().join("\r\n ")
}

fn rfc2822(t: i64) -> String {
    let days = t.div_euclid(86400);
    let sec = t.rem_euclid(86400);
    // Howard Hinnant 的 civil_from_days
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (mo <= 2) as i64;
    let w = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][mo as usize - 1];
    format!("{w}, {d:02} {mon} {y} {:02}:{:02}:{:02} +0000", sec / 3600, sec / 60 % 60, sec % 60)
}

/// 发一封，返回被拒收的地址（其余地址已发出）
pub fn send(m: &Mail, subject: &str, body: &str) -> Res<Vec<String>> {
    let tcp = net::connect(&m.host, m.port, Instant::now() + Duration::from_secs(40)).map_err(|e| format!("连不上邮件服务器：{e}"))?;
    match m.security.as_str() {
        "ssl" => {
            let mut c = Smtp::new(net::tls(tcp, &m.host)?);
            c.expect(2, "邮件服务器拒绝了连接")?;
            let caps = c.ehlo()?;
            c.deliver(&caps, m, subject, body)
        }
        "starttls" => {
            let mut c = Smtp::new(tcp);
            c.expect(2, "邮件服务器拒绝了连接")?;
            c.ehlo()?;
            c.cmd("STARTTLS", 2, "邮件服务器不支持 STARTTLS")?;
            // 换 TLS 前缓冲里不该有数据，有就是被人插了明文
            if !c.s.buffer().is_empty() {
                return Err("邮件服务器在加密前多发了数据，已中止".into());
            }
            let mut c = Smtp::new(net::tls(c.s.into_inner(), &m.host)?);
            let caps = c.ehlo()?;
            c.deliver(&caps, m, subject, body)
        }
        _ => {
            let mut c = Smtp::new(tcp);
            c.expect(2, "邮件服务器拒绝了连接")?;
            let caps = c.ehlo()?;
            c.deliver(&caps, m, subject, body)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date() {
        assert_eq!(rfc2822(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(rfc2822(1709210096), "Thu, 29 Feb 2024 12:34:56 +0000");
    }

    #[test]
    fn header() {
        assert_eq!(encode_header("ab"), "=?UTF-8?B?YWI=?=");
        for l in encode_header(&"监控".repeat(40)).split("\r\n ") {
            assert!(l.len() <= 75);
        }
    }
}
