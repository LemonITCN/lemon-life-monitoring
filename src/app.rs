//! 后台服务：调度检查、判定故障、发邮件、清理历史、按设置开关 Web 端。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde::Serialize;

use crate::db::{Db, e};
use crate::model::{Monitor, Request};
use crate::util::{Res, VERSION, log, now_ms, random_index, spawn};
use crate::{mail, net, service, update, web};

/// 同时进行的检查数上限，压住内存峰值
const MAX_RUNNING: usize = 8;

/// 一个监控项的运行状态
pub struct Run {
    pub conf: Monitor,
    /// 配置每改一次加一，改之前发出的检查结果作废
    version: u64,
    next: Instant,
    running: bool,
    /// 正在盯着复查的请求：失败后只查它，直到它恢复
    pinned: Option<i64>,
    pub fails: u32,
    first_fail: i64,
    /// 已确认的故障：incidents 表的 id
    pub incident: Option<i64>,
}

impl Run {
    pub fn new(conf: Monitor) -> Run {
        Run { conf, version: 0, next: Instant::now(), running: false, pinned: None, fails: 0, first_fail: 0, incident: None }
    }

    fn reset(&mut self) {
        self.pinned = None;
        self.fails = 0;
        self.incident = None;
    }

    fn pick(&self) -> Option<Request> {
        self.pinned
            .and_then(|id| self.conf.requests.iter().find(|r| r.id == id))
            .or_else(|| self.conf.requests.get(random_index(self.conf.requests.len())))
            .cloned()
    }
}

/// 加锁顺序固定：先 runs 后 db
pub struct App {
    db: Mutex<Db>,
    runs: Mutex<Vec<Run>>,
    wake: Condvar,
    mailing: AtomicBool,
    pub purge: AtomicBool,
    dir: PathBuf,
    /// 是系统服务管理的那份程序，能自己更新
    managed: bool,
    updating: AtomicBool,
    pub update: Mutex<Update>,
}

/// 最近一次查到的情况
#[derive(Default, Clone, Serialize)]
pub struct Update {
    /// 比自己新的版本
    pub latest: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

/// 一次检查：状态码（0 表示没拿到）、失败原因、耗时
pub fn probe(r: &Request, timeout: u32) -> (u16, Option<String>, i64) {
    let t = Instant::now();
    let res = net::status(r, Duration::from_secs(timeout as u64));
    let ms = t.elapsed().as_millis() as i64;
    match res {
        Ok(c) if r.accepts(c) => (c, None, ms),
        Ok(c) => (c, Some(format!("返回 {c}，期望 {}", r.expect)), ms),
        Err(x) => (0, Some(x), ms),
    }
}

fn span(ms: i64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s} 秒"),
        60..3600 => format!("{} 分 {} 秒", s / 60, s % 60),
        3600..86400 => format!("{} 小时 {} 分", s / 3600, s / 60 % 60),
        _ => format!("{} 天 {} 小时", s / 86400, s / 3600 % 24),
    }
}

impl App {
    pub fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn runs(&self) -> MutexGuard<'_, Vec<Run>> {
        self.runs.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn load(db: Db, dir: &Path, managed: bool) -> Res<App> {
        let mut runs: Vec<Run> = db.monitors()?.into_iter().map(Run::new).collect();
        // 重启前没恢复的故障接着盯，不重复发失败邮件，恢复时照常发恢复邮件
        for r in &mut runs {
            let open = db.0.query_row("SELECT id, r, start FROM incidents WHERE m=?1 AND end IS NULL ORDER BY id DESC", [r.conf.id], |x| {
                Ok((x.get::<_, i64>(0)?, x.get::<_, i64>(1)?, x.get::<_, i64>(2)?))
            });
            if let Ok((id, req, start)) = open {
                (r.incident, r.pinned, r.first_fail, r.fails) = (Some(id), Some(req), start, r.conf.threshold);
            }
        }
        Ok(App { db: Mutex::new(db), runs: Mutex::new(runs), wake: Condvar::new(), mailing: AtomicBool::new(false), purge: AtomicBool::new(true), dir: dir.into(), managed, updating: AtomicBool::new(false), update: Mutex::default() })
    }

    /// 调度循环，不返回
    fn schedule(self: &Arc<Self>) -> ! {
        let mut runs = self.runs();
        loop {
            let now = Instant::now();
            let mut busy = runs.iter().filter(|r| r.running).count();
            let mut wait = Duration::from_secs(3600);
            for r in runs.iter_mut().filter(|r| r.conf.enabled && !r.running) {
                if r.next > now {
                    wait = wait.min(r.next - now);
                    continue;
                }
                if busy >= MAX_RUNNING {
                    break; // 有检查做完会唤醒这里
                }
                let Some(req) = r.pick() else { continue };
                r.next = now + Duration::from_secs(r.conf.interval as u64);
                wait = wait.min(r.next - now);
                let (app, id, version, timeout) = (self.clone(), r.conf.id, r.version, r.conf.timeout);
                r.running = spawn("check", move || {
                    let t = now_ms();
                    let (code, err, ms) = probe(&req, timeout);
                    app.finish(id, version, &req, t, code, err, ms);
                });
                busy += r.running as usize;
            }
            runs = self.wake.wait_timeout(runs, wait).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(&self, id: i64, version: u64, req: &Request, t: i64, code: u16, err: Option<String>, ms: i64) {
        let mut runs = self.runs();
        self.wake.notify_all();
        let Some(r) = runs.iter_mut().find(|r| r.conf.id == id) else { return };
        r.running = false;
        if r.version != version || !r.conf.enabled {
            return;
        }
        let db = self.db();
        if let Err(x) = self.judge(&db, r, req, t, code, err, ms) {
            log(&x);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn judge(&self, db: &Db, r: &mut Run, req: &Request, t: i64, code: u16, err: Option<String>, ms: i64) -> Res<()> {
        db.0.prepare("INSERT OR REPLACE INTO checks VALUES(?1,?2,?3,?4,?5,?6,?7)")
            .and_then(|mut s| s.execute(params![r.conf.id, t, req.id, err.is_none(), code, ms, err]))
            .map_err(e)?;
        let target = format!("{} {}", req.method, req.url);
        let name = r.conf.name.clone();
        let Some(err) = err else {
            let (incident, start) = (r.incident, r.first_fail);
            r.reset();
            if let Some(i) = incident {
                db.0.execute("UPDATE incidents SET end=?2 WHERE id=?1", params![i, t]).map_err(e)?;
                log(&format!("[恢复] {name}"));
                if db.mail().ready() {
                    let body = format!(
                        "监控项：{name}\n请求：{target}\n状态：已恢复正常（返回 {code}，耗时 {ms} 毫秒）\n\n故障开始：{}\n恢复时间：{}\n持续时长：{}\n",
                        db.local_time(start),
                        db.local_time(t),
                        span(t - start)
                    );
                    db.queue_mail(&format!("[恢复] {name}"), &body)?;
                }
            }
            return Ok(());
        };
        if r.fails == 0 {
            r.first_fail = t;
        }
        r.fails = r.fails.saturating_add(1);
        r.pinned = Some(req.id);
        if r.incident.is_none() && r.fails >= r.conf.threshold {
            db.0.execute("INSERT INTO incidents(m,r,req,start,err) VALUES(?1,?2,?3,?4,?5)", params![r.conf.id, req.id, target, r.first_fail, err]).map_err(e)?;
            r.incident = Some(db.0.last_insert_rowid());
            log(&format!("[异常] {name}：{err}"));
            if db.mail().ready() {
                let body = format!(
                    "监控项：{name}\n请求：{target}\n原因：{err}\n\n首次失败：{}\n连续失败：{} 次\n\n恢复正常后会再发一封邮件。\n",
                    db.local_time(r.first_fail),
                    r.fails
                );
                db.queue_mail(&format!("[异常] {name}"), &body)?;
            }
        }
        Ok(())
    }

    /// 新建或修改监控项，马上检查一次
    pub fn save(&self, mut m: Monitor) -> Res<i64> {
        m.check()?;
        let mut runs = self.runs();
        let db = self.db();
        db.save_monitor(&mut m)?;
        let id = m.id;
        match runs.iter_mut().find(|r| r.conf.id == id) {
            None => runs.push(Run::new(m)),
            Some(r) => {
                r.version += 1;
                r.next = Instant::now();
                // 停用了，或正在盯的请求被删了：故障就此了结，不发邮件
                if !m.enabled || r.pinned.is_some_and(|p| !m.requests.iter().any(|q| q.id == p)) {
                    db.0.execute("UPDATE incidents SET end=?2 WHERE m=?1 AND end IS NULL", params![id, now_ms()]).map_err(e)?;
                    r.reset();
                }
                r.conf = m;
            }
        }
        self.wake.notify_all();
        Ok(id)
    }

    pub fn delete(&self, id: i64) -> Res<()> {
        let mut runs = self.runs();
        self.db().delete_monitor(id)?;
        runs.retain(|r| r.conf.id != id);
        Ok(())
    }

    /// 把到点的待发邮件发掉；发不出去就隔一阵再试，最多试一天
    fn send_due(&self) {
        loop {
            let (cfg, row) = {
                let db = self.db();
                let row = db.0.query_row("SELECT id,subject,body,created,tries FROM outbox WHERE next<=?1 ORDER BY id LIMIT 1", [now_ms()], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?))
                });
                (db.mail(), row)
            };
            let Ok((id, subject, body, created, tries)) = row else { return };
            let res = mail::send(&cfg, &subject, &body);
            let db = self.db();
            let done = match &res {
                Ok(_) => true,
                Err(x) => {
                    log(&format!("邮件「{subject}」没发出去：{x}"));
                    now_ms() - created > 86_400_000
                }
            };
            let note = match res {
                Ok(bad) if bad.is_empty() => None,
                Ok(bad) => Some(format!("部分收件地址被拒绝：{}", bad.join("；"))),
                Err(x) => Some(x),
            };
            let _ = db.set("mail_error", &note);
            let r = if done {
                db.0.execute("DELETE FROM outbox WHERE id=?1", [id])
            } else {
                let min = [1, 2, 5, 15, 30, 60][tries.clamp(0, 5) as usize];
                db.0.execute("UPDATE outbox SET next=?2, tries=tries+1 WHERE id=?1", params![id, now_ms() + min * 60_000])
            };
            if let Err(x) = r {
                log(&e(x));
                return; // 库写不进去就别循环重发
            }
        }
    }

    fn purge_old(&self) {
        let ids: Vec<i64> = self.runs().iter().map(|r| r.conf.id).collect();
        let days = self.db().retention();
        let now = now_ms();
        let _ = self.db().0.execute("DELETE FROM sessions WHERE exp<?1", [now]);
        if days > 0 {
            let cut = now - days * 86_400_000;
            for id in ids {
                // 一次删一批，中间放开锁，不耽误检查
                while let Ok(1..) = self.db().0.execute(
                    "DELETE FROM checks WHERE m=?1 AND t<=(SELECT max(t) FROM (SELECT t FROM checks WHERE m=?1 AND t<?2 ORDER BY t LIMIT 5000))",
                    params![id, cut],
                ) {}
            }
            let _ = self.db().0.execute("DELETE FROM incidents WHERE end IS NOT NULL AND end<?1", [cut]);
        }
        let _ = self.db().0.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);");
    }

    pub fn update_state(&self) -> Update {
        self.update.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn managed(&self) -> bool {
        self.managed
    }

    /// 查新版本；install 为真时有就装上并重启。同一时间只做一次，返回是否开始了
    pub fn check_update(self: &Arc<Self>, manual: bool, install: bool) -> bool {
        if self.updating.swap(true, Relaxed) {
            return false;
        }
        let set = |app: &App, f: &dyn Fn(&mut Update)| f(&mut app.update.lock().unwrap_or_else(|p| p.into_inner()));
        set(self, &|u| (u.busy, u.error) = (true, None));
        let app = self.clone();
        let ok = spawn("update", move || {
            let r = app.do_update(manual, install);
            if let Err(x) = &r {
                log(&format!("更新没有成功：{x}"));
            }
            // 后台自动查不到不打扰，手动点的才报
            set(&app, &|u| (u.busy, u.error) = (false, r.clone().err().filter(|_| manual || u.latest.is_some())));
            app.updating.store(false, Relaxed);
        });
        if !ok {
            set(self, &|u| u.busy = false);
            self.updating.store(false, Relaxed);
        }
        ok
    }

    fn do_update(&self, manual: bool, install: bool) -> Res<()> {
        let f = update::latest()?;
        let new = update::newer(&f.version, VERSION);
        self.update.lock().unwrap_or_else(|p| p.into_inner()).latest = new.then(|| f.version.clone());
        if !new || !install || !self.managed {
            return Ok(());
        }
        if f.version == update::bad(&self.dir) {
            return if manual { Err(format!("{} 装过一次但起不来，等下一个版本", f.version)) } else { Ok(()) };
        }
        update::install_service(&f, &self.dir)?;
        log(&format!("已换上 {}，正在重启", f.version));
        // 等正在发的邮件发完，免得重启后重发一遍
        for _ in 0..120 {
            if !self.mailing.swap(true, Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let _db = self.db(); // 等手上的写入做完
        service::relaunch()
    }

    /// 每 2 秒一轮的杂事，不返回
    fn housekeep(self: &Arc<Self>) -> ! {
        let mut server: Option<web::Server> = None;
        let mut seen = None;
        let mut purged = Instant::now();
        let born = Instant::now();
        let mut confirmed = false;
        // 启动几分钟后第一次查，之后每小时；带点随机，免得大家同时来
        let mut check_at = born + Duration::from_secs(180 + random_index(600) as u64);
        loop {
            if !confirmed && born.elapsed() > update::CONFIRM {
                confirmed = true;
                if self.managed {
                    update::confirm(&self.dir);
                }
            }
            if Instant::now() >= check_at {
                check_at = Instant::now() + Duration::from_secs(3300 + random_index(600) as u64);
                if self.db().auto_update() {
                    self.check_update(false, true);
                }
            }
            let v = self.db().data_version();
            // 端口被占等原因没开成时，每轮重试
            let want = self.db().get::<web::Conf>("web").unwrap_or_default();
            if seen != Some(v) || (want.enabled && server.is_none()) {
                seen = Some(v);
                if server.as_ref().map(|s| s.port) != want.enabled.then_some(want.port) {
                    if let Some(s) = server.take() {
                        s.stop();
                    }
                    let mut error = None;
                    if want.enabled {
                        match web::Server::start(self.clone(), want.port) {
                            Ok(s) => server = Some(s),
                            Err(x) => error = Some(x),
                        }
                    }
                    let _ = self.db().set("web_error", &error);
                }
            }
            let due = self.db().0.query_row("SELECT EXISTS(SELECT 1 FROM outbox WHERE next<=?1)", [now_ms()], |r| r.get(0)).unwrap_or(false);
            if due && !self.mailing.swap(true, Relaxed) {
                let app = self.clone();
                if !spawn("mail", move || {
                    app.send_due();
                    app.mailing.store(false, Relaxed);
                }) {
                    self.mailing.store(false, Relaxed);
                }
            }
            if self.purge.swap(false, Relaxed) || purged.elapsed() > Duration::from_secs(3600) {
                purged = Instant::now();
                self.purge_old();
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

fn lock_file(dir: &Path) -> Res<std::fs::File> {
    crate::util::prepare_dir(dir)?;
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("run.lock")).map_err(|x| format!("打不开锁文件：{x}"))
}

/// 服务是否在运行：服务一直占着锁文件，进程没了锁自动放开
pub fn is_running(dir: &Path) -> bool {
    dir.join("run.lock").exists() && lock_file(dir).is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

pub fn serve(dir: &Path) -> Res<()> {
    let lock = lock_file(dir)?;
    // 菜单查状态时会短暂占一下锁，多试几次
    let mut got = false;
    for _ in 0..10 {
        got = lock.try_lock().is_ok();
        if got {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if !got {
        return Err("已经有一个在运行了".into());
    }
    let managed = service::is_self();
    if managed && update::on_start(dir) {
        drop(lock);
        service::relaunch();
    }
    let db = Db::open(dir)?;
    db.set("daemon_version", &VERSION)?;
    let app = Arc::new(App::load(db, dir, managed)?);
    log(&format!("LemonLifeMonitoring {VERSION} 已启动，数据目录 {}", dir.display()));
    let a = app.clone();
    if !spawn("housekeep", move || a.housekeep()) {
        return Err("系统开不了新线程".into());
    }
    app.schedule()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::SCHEMA_FOR_TEST).unwrap();
        let db = Db(c);
        db.set("mail", &serde_json::json!({"host":"h","port":25,"security":"none","username":"a@b.cn","to":["c@d.cn"]})).unwrap();
        App::load(db, Path::new(""), false).unwrap()
    }

    fn req(id: i64) -> Request {
        Request { id, method: "GET".into(), url: format!("http://x/{id}"), headers: vec![], body: String::new(), expect: "200".into() }
    }

    fn mails(a: &App) -> Vec<String> {
        let db = a.db();
        let mut s = db.0.prepare("SELECT subject FROM outbox ORDER BY id").unwrap();
        s.query_map([], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect()
    }

    #[test]
    fn fail_pin_recover() {
        let a = app();
        let id = a.save(Monitor { id: 0, name: "甲".into(), enabled: true, interval: 60, timeout: 5, threshold: 2, requests: vec![req(1), req(2), req(3)] }).unwrap();
        let step = |r: i64, t: i64, err: Option<&str>| {
            let v = a.runs()[0].version;
            a.finish(id, v, &req(r), t, if err.is_some() { 500 } else { 200 }, err.map(Into::into), 5);
        };
        step(2, 1000, Some("坏"));
        assert!(mails(&a).is_empty(), "没到次数不发");
        for _ in 0..50 {
            assert_eq!(a.runs()[0].pick().unwrap().id, 2, "失败后只查同一个请求");
        }
        step(2, 2000, Some("坏"));
        step(2, 3000, Some("坏"));
        assert_eq!(mails(&a), ["[异常] 甲"], "故障期间只发一封");
        // 模拟重启：故障状态接得上
        let runs = App::load(Db(std::mem::replace(&mut a.db().0, rusqlite::Connection::open_in_memory().unwrap())), Path::new(""), false).unwrap();
        assert!(runs.runs()[0].incident.is_some() && runs.runs()[0].pinned == Some(2));
        runs.finish(id, 0, &req(2), 4000, 200, None, 5);
        assert_eq!(mails(&runs), ["[异常] 甲", "[恢复] 甲"]);
        assert!(runs.runs()[0].pinned.is_none());
        // 停用后了结故障，不再发
        runs.finish(id, 0, &req(1), 5000, 500, Some("坏".into()), 5);
        runs.finish(id, 0, &req(1), 6000, 500, Some("坏".into()), 5);
        let mut m = runs.runs()[0].conf.clone();
        m.enabled = false;
        runs.save(m).unwrap();
        let open: i64 = runs.db().0.query_row("SELECT count(*) FROM incidents WHERE end IS NULL", [], |r| r.get(0)).unwrap();
        assert_eq!((open, mails(&runs).len()), (0, 3));
    }

    #[test]
    fn purge() {
        let a = app();
        let id = a.save(Monitor { id: 0, name: "甲".into(), enabled: true, interval: 60, timeout: 5, threshold: 2, requests: vec![req(1)] }).unwrap();
        a.db().set("retention", &30).unwrap();
        let now = now_ms();
        for i in 0..12000 {
            a.db().0.execute("INSERT INTO checks VALUES(?1,?2,1,1,200,5,NULL)", params![id, now - 31 * 86_400_000 - i]).unwrap();
        }
        a.db().0.execute("INSERT INTO checks VALUES(?1,?2,1,1,200,5,NULL)", params![id, now - 29 * 86_400_000]).unwrap();
        a.purge_old();
        let n: i64 = a.db().0.query_row("SELECT count(*) FROM checks", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }
}
