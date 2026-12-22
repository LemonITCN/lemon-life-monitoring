//! Web 端：同步的小 HTTP 服务，页面编在程序里。接口只有登录和 `/api/call`。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ring::{digest, pbkdf2};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::{App, probe};
use crate::db::{Db, e};
use crate::mail;
use crate::model::{Mail, Monitor, Request};
use crate::util::{Res, VERSION, hex, now_ms, random, spawn, unhex};

pub const DEFAULT_PORT: u16 = 17340;
const COOKIE: &str = "life_session";
const SESSION_DAYS: i64 = 30;
const ROUNDS: NonZeroU32 = NonZeroU32::new(120_000).unwrap();
const MAX_CONNS: usize = 32;

/// Web 端设置（kv 里的 `web`）。关掉时整条清空，密码不保留
#[derive(Default, Serialize, Deserialize)]
pub struct Conf {
    pub enabled: bool,
    pub port: u16,
    salt: String,
    hash: String,
}

pub fn enable(db: &Db, port: u16, password: &str) -> Res<()> {
    let salt = random::<16>();
    let mut hash = [0u8; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, &salt, password.as_bytes(), &mut hash);
    db.0.execute("DELETE FROM sessions", []).map_err(e)?;
    db.set("web", &Conf { enabled: true, port, salt: hex(&salt), hash: hex(&hash) })
}

/// 关闭：密码和所有登录一起清掉，端口留着下次当默认值
pub fn disable(db: &Db) -> Res<()> {
    let port = db.get::<Conf>("web").map_or(DEFAULT_PORT, |c| c.port);
    db.0.execute("DELETE FROM sessions", []).map_err(e)?;
    db.set("web", &Conf { port, ..Conf::default() })
}

pub struct Server {
    pub port: u16,
    stop: Arc<AtomicBool>,
}

struct Ctx {
    app: Arc<App>,
    /// 各 IP 连续输错次数与最近一次时间
    fails: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    conns: AtomicUsize,
}

impl Server {
    pub fn start(app: Arc<App>, port: u16) -> Res<Server> {
        let l = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|x| match x.kind() {
            std::io::ErrorKind::AddrInUse => format!("端口 {port} 已被别的程序占用"),
            _ => format!("打不开端口 {port}：{x}"),
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let ctx = Arc::new(Ctx { app, fails: Mutex::default(), conns: AtomicUsize::new(0) });
        let ok = spawn("web", move || {
            for s in l.incoming() {
                if flag.load(Relaxed) {
                    return;
                }
                let Ok(s) = s else {
                    std::thread::sleep(Duration::from_millis(50)); // 句柄用完时别空转
                    continue;
                };
                if ctx.conns.fetch_add(1, Relaxed) >= MAX_CONNS {
                    ctx.conns.fetch_sub(1, Relaxed);
                    continue;
                }
                let c = ctx.clone();
                if !spawn("http", move || {
                    let _ = serve_one(&c, s);
                    c.conns.fetch_sub(1, Relaxed);
                }) {
                    ctx.conns.fetch_sub(1, Relaxed);
                }
            }
        });
        if ok { Ok(Server { port, stop }) } else { Err("系统开不了新线程".into()) }
    }

    pub fn stop(self) {
        self.stop.store(true, Relaxed);
        // 自己连一下，让 accept 醒过来看到标志
        let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)), Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct Reply {
    code: u16,
    kind: &'static str,
    gzip: bool,
    cookie: Option<String>,
    body: Vec<u8>,
}

fn js(code: u16, v: Value) -> Reply {
    Reply { code, kind: "application/json; charset=utf-8", gzip: false, cookie: None, body: v.to_string().into_bytes() }
}

fn fail(code: u16, msg: &str) -> Reply {
    js(code, json!({"ok": false, "error": msg}))
}

macro_rules! asset {
    ($f:literal, $t:literal) => {
        Reply { code: 200, kind: $t, gzip: true, cookie: None, body: include_bytes!(concat!(env!("OUT_DIR"), "/", $f, ".gz")).to_vec() }
    };
}

fn serve_one(ctx: &Ctx, s: TcpStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(20)))?;
    let ip = s.peer_addr()?.ip();
    let mut rd = BufReader::with_capacity(4096, &s);
    let mut head = vec![];
    {
        let mut lim = (&mut rd).take(16 * 1024);
        loop {
            let n = lim.read_until(b'\n', &mut head)?;
            if n == 0 {
                return Ok(());
            }
            if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
                break;
            }
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or("").split('?').next().unwrap_or(""));
    let heads: Vec<(&str, &str)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim(), v.trim())).collect();
    let get = |k: &str| heads.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|x| x.1);
    let len = get("content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);

    let r = if len > 1024 * 1024 {
        fail(413, "内容太大")
    } else {
        let mut body = vec![];
        (&mut rd).take(len as u64).read_to_end(&mut body)?;
        route(ctx, ip, method, path, &get, &body)
    };
    let mut h = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'\r\n",
        r.code,
        if r.code == 200 { "OK" } else { "Error" },
        r.kind,
        r.body.len()
    );
    if r.gzip {
        h += "Content-Encoding: gzip\r\n";
    }
    if let Some(c) = r.cookie {
        h += &format!("Set-Cookie: {c}\r\n");
    }
    h += "\r\n";
    let mut w = &s;
    w.write_all(h.as_bytes())?;
    if method != "HEAD" {
        w.write_all(&r.body)?;
    }
    w.flush()
}

fn token_hash(t: &str) -> String {
    hex(digest::digest(&digest::SHA256, t.as_bytes()).as_ref())
}

fn route<'a>(ctx: &Ctx, ip: IpAddr, method: &str, path: &str, get: &dyn Fn(&str) -> Option<&'a str>, body: &[u8]) -> Reply {
    let token = get("cookie").unwrap_or("").split(';').filter_map(|c| c.trim().split_once('=')).find(|c| c.0 == COOKIE).map(|c| token_hash(c.1));
    let authed = token.as_ref().is_some_and(|h| {
        ctx.app.db().0.query_row("SELECT 1 FROM sessions WHERE h=?1 AND exp>?2", params![h, now_ms()], |_| Ok(())).is_ok()
    });
    match (method, path) {
        ("GET" | "HEAD", "/") => return asset!("index.html", "text/html; charset=utf-8"),
        ("GET", "/app.js") => return asset!("app.js", "text/javascript; charset=utf-8"),
        ("GET", "/style.css") => return asset!("style.css", "text/css; charset=utf-8"),
        ("GET", "/icon.svg") => return asset!("icon.svg", "image/svg+xml"),
        ("GET", "/api/session") => return js(200, json!({"ok": true, "result": {"authenticated": authed}})),
        ("POST", _) => {}
        _ => return fail(404, "没有这个页面"),
    }
    // 别的网站发起的请求带不上自定义头，Origin 也对不上
    let same = get("origin").is_none_or(|o| o.split_once("://").map(|x| x.1) == get("host"));
    if get("x-life") != Some("1") || !same {
        return fail(403, "请求来源不对");
    }
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    match path {
        "/api/login" => login(ctx, ip, v["password"].as_str().unwrap_or("")),
        "/api/logout" => {
            if let Some(h) = token {
                let _ = ctx.app.db().0.execute("DELETE FROM sessions WHERE h=?1", [h]);
            }
            js(200, json!({"ok": true, "result": {}}))
        }
        "/api/call" if !authed => fail(401, "请先登录"),
        "/api/call" => match call(&ctx.app, v["method"].as_str().unwrap_or(""), &v["params"]) {
            Ok(r) => js(200, json!({"ok": true, "result": r})),
            Err(x) => fail(200, &x),
        },
        _ => fail(404, "没有这个接口"),
    }
}

fn login(ctx: &Ctx, ip: IpAddr, password: &str) -> Reply {
    const LOCK: Duration = Duration::from_secs(300);
    {
        // 先记一次失败再验证，并发猜也绕不过；验证通过再清掉
        let mut f = ctx.fails.lock().unwrap_or_else(|p| p.into_inner());
        f.retain(|_, x| x.1.elapsed() < LOCK);
        let x = f.entry(ip).or_insert((0, Instant::now()));
        if x.0 >= 5 {
            return fail(429, "输错次数太多，请 5 分钟后再试");
        }
        *x = (x.0 + 1, Instant::now());
    }
    let conf: Conf = ctx.app.db().get("web").unwrap_or_default();
    let ok = conf.enabled && pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, &unhex(&conf.salt), password.as_bytes(), &unhex(&conf.hash)).is_ok();
    if !ok {
        return fail(200, "密码不对");
    }
    ctx.fails.lock().unwrap_or_else(|p| p.into_inner()).remove(&ip);
    let token = hex(&random::<32>());
    if let Err(x) = ctx.app.db().0.execute("INSERT INTO sessions VALUES(?1,?2)", params![token_hash(&token), now_ms() + SESSION_DAYS * 86_400_000]) {
        return fail(500, &e(x));
    }
    let mut r = js(200, json!({"ok": true, "result": {}}));
    r.cookie = Some(format!("{COOKIE}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict", SESSION_DAYS * 86400));
    r
}

fn arg<T: serde::de::DeserializeOwned>(v: &Value) -> Res<T> {
    T::deserialize(v).map_err(|x| format!("参数无效：{x}"))
}

/// 网页提交的邮件配置。没填密码表示沿用原来的
fn mail_from(app: &App, v: &Value) -> Res<Mail> {
    let mut m: Mail = arg(v)?;
    if m.password.is_empty() && !m.username.is_empty() {
        m.password = app.db().mail().password;
    }
    m.check()?;
    Ok(m)
}

fn call(app: &Arc<App>, method: &str, p: &Value) -> Res<Value> {
    match method {
        "state" => state(app),
        "history" => history(app, arg(&p["id"])?, arg(&p["hours"])?),
        "monitor.save" => app.save(arg::<Monitor>(&p["monitor"])?).map(|id| json!({"id": id})),
        "monitor.delete" => app.delete(arg(&p["id"])?).map(|_| json!({})),
        "monitor.test" => {
            let mut r: Request = arg(&p["request"])?;
            r.check()?;
            let (code, err, ms) = probe(&r, arg::<u32>(&p["timeout"])?.clamp(1, 120));
            Ok(json!({"code": code, "error": err, "ms": ms}))
        }
        "mail.get" => {
            let mut m = app.db().mail();
            let has = !m.password.is_empty();
            m.password.clear();
            Ok(json!({"mail": m, "hasPassword": has}))
        }
        "mail.save" => {
            let m = mail_from(app, &p["mail"])?;
            let db = app.db();
            db.set("mail", &m)?;
            db.set("mail_error", &Value::Null)?;
            // 之前没发出去的马上再试
            db.0.execute("UPDATE outbox SET next=0", []).map_err(e)?;
            Ok(json!({}))
        }
        "mail.test" => {
            let m = mail_from(app, &p["mail"])?;
            let rejected = mail::send(&m, "测试邮件", "收到这封邮件，说明 LemonLifeMonitoring 的邮件通知已经配好。\n")?;
            Ok(json!({"rejected": rejected}))
        }
        "settings.update" => {
            app.db().set("auto_update", &arg::<bool>(&p["auto"])?)?;
            Ok(json!({}))
        }
        "update.check" => Ok(json!({"started": app.check_update(true, false)})),
        "update.install" => Ok(json!({"started": app.check_update(true, true)})),
        "settings.save" => {
            let days: i64 = arg(&p["retention"])?;
            if !(0..=36500).contains(&days) {
                return Err("保留时长无效".into());
            }
            app.db().set("retention", &days)?;
            app.purge.store(true, Relaxed);
            Ok(json!({}))
        }
        _ => Err("没有这个方法".into()),
    }
}

fn state(app: &App) -> Res<Value> {
    let runs = app.runs();
    let db = app.db();
    let now = now_ms();
    let mut list = vec![];
    for r in runs.iter() {
        let mut st = db.0.prepare("SELECT t,ok,code,ms,err FROM checks WHERE m=?1 ORDER BY t DESC LIMIT 40").map_err(e)?;
        let recent: Vec<Value> = st
            .query_map([r.conf.id], |x| {
                Ok(json!([x.get::<_, i64>(0)?, x.get::<_, bool>(1)?, x.get::<_, i64>(2)?, x.get::<_, i64>(3)?, x.get::<_, Option<String>>(4)?]))
            })
            .and_then(|x| x.collect())
            .map_err(e)?;
        let (n, ok): (i64, i64) = db
            .0
            .prepare("SELECT count(*), ifnull(sum(ok),0) FROM checks WHERE m=?1 AND t>=?2")
            .and_then(|mut s| s.query_row(params![r.conf.id, now - 86_400_000], |x| Ok((x.get(0)?, x.get(1)?))))
            .map_err(e)?;
        let since: Option<i64> = match r.incident {
            Some(i) => db.0.query_row("SELECT start FROM incidents WHERE id=?1", [i], |x| x.get(0)).ok(),
            None => None,
        };
        let status = match () {
            _ if !r.conf.enabled => "paused",
            _ if r.incident.is_some() => "down",
            _ if r.fails > 0 => "checking",
            _ if recent.is_empty() => "pending",
            _ => "up",
        };
        list.push(json!({"conf": r.conf, "status": status, "fails": r.fails, "since": since, "recent": recent, "day": [n, ok]}));
    }
    let size: i64 = db.0.query_row("SELECT page_count*page_size FROM pragma_page_count, pragma_page_size", [], |r| r.get(0)).unwrap_or(0);
    Ok(json!({
        "version": VERSION, "now": now, "monitors": list, "retention": db.retention(), "dbSize": size,
        "mailReady": db.mail().ready(), "mailError": db.get::<Option<String>>("mail_error").flatten(),
        "update": app.update_state(), "autoUpdate": db.auto_update(), "canUpdate": app.managed(),
    }))
}

/// 一段时间的统计：分成 90 格，外加故障列表
fn history(app: &App, id: i64, hours: i64) -> Res<Value> {
    if !(1..=24 * 3660).contains(&hours) {
        return Err("时间范围无效".into());
    }
    let to = now_ms();
    let from = to - hours * 3_600_000;
    let step = hours * 3_600_000 / 90;
    let db = app.db();
    let mut s = db
        .0
        .prepare("SELECT (t-?2)/?3, count(*), sum(ok), avg(CASE WHEN ok THEN ms END) FROM checks WHERE m=?1 AND t>=?2 AND t<=?4 GROUP BY 1")
        .map_err(e)?;
    let buckets: Vec<Value> = s
        .query_map(params![id, from, step, to], |r| {
            Ok(json!([r.get::<_, i64>(0)?.min(89), r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<f64>>(3)?.map(|v| v.round() as i64)]))
        })
        .and_then(|x| x.collect())
        .map_err(e)?;
    let mut s = db.0.prepare("SELECT req,start,end,err FROM incidents WHERE m=?1 AND (end IS NULL OR end>=?2) ORDER BY start DESC LIMIT 100").map_err(e)?;
    let incidents: Vec<Value> = s
        .query_map(params![id, from], |r| {
            Ok(json!({"req": r.get::<_, String>(0)?, "start": r.get::<_, i64>(1)?, "end": r.get::<_, Option<i64>>(2)?, "err": r.get::<_, String>(3)?}))
        })
        .and_then(|x| x.collect())
        .map_err(e)?;
    Ok(json!({"from": from, "step": step, "buckets": buckets, "incidents": incidents}))
}
