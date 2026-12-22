//! 配置的数据结构与校验。

use serde::{Deserialize, Serialize};

use crate::net;
use crate::util::Res;

/// 一个监控项：里面一到多个请求，每次检查随机挑一个发
#[derive(Clone, Serialize, Deserialize)]
pub struct Monitor {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    /// 检查间隔（秒）
    pub interval: u32,
    /// 单次请求超时（秒）
    pub timeout: u32,
    /// 连续失败几次才算故障
    pub threshold: u32,
    pub requests: Vec<Request>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Request {
    /// 监控项内唯一，用来在编辑后认出「正在复查的那个请求」
    #[serde(default)]
    pub id: i64,
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: String,
    /// 算成功的状态码，如 `200`、`200-299,304`
    pub expect: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Mail {
    pub host: String,
    pub port: u16,
    /// ssl / starttls / none
    pub security: String,
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// 发件地址，空着就用账号
    #[serde(default)]
    pub from: String,
    pub to: Vec<String>,
}

fn has_ctl(s: &str) -> bool {
    s.chars().any(|c| c.is_control())
}

impl Request {
    pub fn check(&mut self) -> Res<()> {
        self.method = self.method.trim().to_ascii_uppercase();
        if !matches!(self.method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS") {
            return Err("不支持这个请求方法".into());
        }
        self.url = self.url.trim().to_string();
        net::Url::parse(&self.url)?;
        self.headers.retain(|(k, _)| !k.trim().is_empty());
        for (k, v) in &mut self.headers {
            *k = k.trim().to_string();
            *v = v.trim().to_string();
            if !k.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)) {
                return Err(format!("请求头名称「{k}」无效"));
            }
            if has_ctl(v) {
                return Err(format!("请求头「{k}」的值里有换行等无效字符"));
            }
        }
        if self.body.len() > 256 * 1024 {
            return Err("请求体不能超过 256 KB".into());
        }
        parse_expect(&self.expect)?;
        Ok(())
    }

    pub fn accepts(&self, code: u16) -> bool {
        parse_expect(&self.expect).is_ok_and(|v| v.iter().any(|(a, b)| (*a..=*b).contains(&code)))
    }
}

fn parse_expect(s: &str) -> Res<Vec<(u16, u16)>> {
    let bad = || "成功状态码请写成 200 或 200-299,304 这样".to_string();
    let one = |s: &str| s.trim().parse::<u16>().ok().filter(|n| (100..=599).contains(n)).ok_or_else(bad);
    let mut v = vec![];
    for p in s.split([',', '，']).filter(|p| !p.trim().is_empty()) {
        let (a, b) = p.split_once('-').unwrap_or((p, p));
        let (a, b) = (one(a)?, one(b)?);
        if a > b {
            return Err(bad());
        }
        v.push((a, b));
    }
    if v.is_empty() { Err(bad()) } else { Ok(v) }
}

impl Monitor {
    pub fn check(&mut self) -> Res<()> {
        self.name = self.name.trim().to_string();
        if self.name.is_empty() || self.name.chars().count() > 60 || has_ctl(&self.name) {
            return Err("名称请填 1～60 个字".into());
        }
        if !(5..=86400).contains(&self.interval) {
            return Err("检查间隔请填 5～86400 秒".into());
        }
        if !(1..=120).contains(&self.timeout) {
            return Err("超时请填 1～120 秒".into());
        }
        if !(1..=100).contains(&self.threshold) {
            return Err("连续失败次数请填 1～100".into());
        }
        if self.requests.is_empty() || self.requests.len() > 50 {
            return Err("请求数量请保持在 1～50 个".into());
        }
        let many = self.requests.len() > 1;
        for (i, r) in self.requests.iter_mut().enumerate() {
            r.check().map_err(|e| if many { format!("第 {} 个请求：{e}", i + 1) } else { e })?;
        }
        let mut next = self.requests.iter().map(|r| r.id).max().unwrap_or(0).max(0) + 1;
        let mut seen = vec![];
        for r in &mut self.requests {
            if r.id <= 0 || seen.contains(&r.id) {
                r.id = next;
                next += 1;
            }
            seen.push(r.id);
        }
        Ok(())
    }
}

fn is_address(s: &str) -> bool {
    s.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.') && !b.contains('@'))
        && s.bytes().all(|b| b.is_ascii_graphic() && !b"<>,;\"()[]\\:".contains(&b))
}

impl Mail {
    pub fn sender(&self) -> &str {
        if self.from.is_empty() { &self.username } else { &self.from }
    }

    pub fn ready(&self) -> bool {
        !self.host.is_empty() && !self.to.is_empty()
    }

    pub fn check(&mut self) -> Res<()> {
        for s in [&mut self.host, &mut self.username, &mut self.from] {
            *s = s.trim().to_string();
        }
        if self.host.is_empty() || !self.host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)) {
            return Err("SMTP 服务器地址无效".into());
        }
        if self.port == 0 {
            return Err("SMTP 端口无效".into());
        }
        if !matches!(self.security.as_str(), "ssl" | "starttls" | "none") {
            return Err("加密方式无效".into());
        }
        if has_ctl(&self.username) || has_ctl(&self.password) {
            return Err("账号或密码里有换行等无效字符".into());
        }
        if !is_address(self.sender()) {
            return Err(if self.from.is_empty() { "账号不是邮箱地址，请另填发件地址" } else { "发件地址无效" }.into());
        }
        let mut to: Vec<String> = vec![];
        for t in self.to.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            if !is_address(t) {
                return Err(format!("收件地址「{t}」无效"));
            }
            if !to.iter().any(|x| x == t) {
                to.push(t.into());
            }
        }
        if to.is_empty() || to.len() > 50 {
            return Err("收件地址请填 1～50 个".into());
        }
        self.to = to;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expect() {
        let r = |e: &str| Request { id: 1, method: "GET".into(), url: "http://a".into(), headers: vec![], body: String::new(), expect: e.into() };
        assert!(r("200").accepts(200) && !r("200").accepts(201));
        assert!(r("200-299, 304").accepts(204) && r("200-299，304").accepts(304) && !r("200-299").accepts(304));
        for bad in ["", "abc", "299-200", "99", "600"] {
            assert!(parse_expect(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn address() {
        assert!(is_address("a.b+c@x.cn"));
        for bad in ["a", "a@b", "@x.cn", "a@x.cn>\r\nRCPT", "a@@x.cn", "a b@x.cn"] {
            assert!(!is_address(bad), "{bad}");
        }
    }
}
