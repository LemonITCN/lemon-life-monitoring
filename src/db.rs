//! 单个 SQLite 文件：配置、检查历史、故障、待发邮件、登录会话。
//! 菜单程序和后台服务各开一个连接；服务靠 `PRAGMA data_version` 发现菜单改了设置。

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::model::{Mail, Monitor};
use crate::util::{Res, now_ms, prepare_dir};

pub struct Db(pub Connection);

pub fn e(err: rusqlite::Error) -> String {
    format!("数据库出错：{err}")
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY, v TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS monitors(id INTEGER PRIMARY KEY AUTOINCREMENT, conf TEXT NOT NULL);
-- t 毫秒；r 请求 id；code 0 表示没拿到状态码
CREATE TABLE IF NOT EXISTS checks(m INTEGER, t INTEGER, r INTEGER, ok INTEGER, code INTEGER, ms INTEGER, err TEXT, PRIMARY KEY(m, t)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS incidents(id INTEGER PRIMARY KEY, m INTEGER, r INTEGER, req TEXT, start INTEGER, end INTEGER, err TEXT);
CREATE INDEX IF NOT EXISTS incidents_m ON incidents(m, start);
CREATE TABLE IF NOT EXISTS outbox(id INTEGER PRIMARY KEY, subject TEXT, body TEXT, created INTEGER, next INTEGER, tries INTEGER);
CREATE TABLE IF NOT EXISTS sessions(h TEXT PRIMARY KEY, exp INTEGER) WITHOUT ROWID;
";

#[cfg(test)]
pub const SCHEMA_FOR_TEST: &str = SCHEMA;

impl Db {
    pub fn open(dir: &Path) -> Res<Db> {
        prepare_dir(dir)?;
        let path = dir.join("data.db");
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path);
        }
        let c = Connection::open(&path).map_err(e)?;
        c.busy_timeout(std::time::Duration::from_secs(10)).map_err(e)?;
        c.execute_batch(
            "PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-256;
             PRAGMA wal_autocheckpoint=100; PRAGMA journal_size_limit=1048576;",
        )
        .map_err(e)?;
        c.execute_batch(SCHEMA).map_err(e)?;
        Ok(Db(c))
    }

    pub fn get<T: DeserializeOwned>(&self, k: &str) -> Option<T> {
        let s: String = self.0.query_row("SELECT v FROM kv WHERE k=?1", [k], |r| r.get(0)).optional().ok()??;
        serde_json::from_str(&s).ok()
    }

    pub fn set<T: Serialize>(&self, k: &str, v: &T) -> Res<()> {
        let s = serde_json::to_string(v).map_err(|x| x.to_string())?;
        self.0.execute("INSERT INTO kv VALUES(?1,?2) ON CONFLICT(k) DO UPDATE SET v=excluded.v WHERE v<>excluded.v", [k, &s]).map_err(e)?;
        Ok(())
    }

    pub fn data_version(&self) -> i64 {
        self.0.query_row("PRAGMA data_version", [], |r| r.get(0)).unwrap_or(0)
    }

    pub fn mail(&self) -> Mail {
        self.get("mail").unwrap_or_default()
    }

    /// 历史保留天数，0 表示一直保留
    pub fn retention(&self) -> i64 {
        self.get("retention").unwrap_or(180)
    }

    pub fn auto_update(&self) -> bool {
        self.get("auto_update").unwrap_or(true)
    }

    pub fn local_time(&self, t: i64) -> String {
        self.0.query_row("SELECT strftime('%Y-%m-%d %H:%M:%S', ?1/1000, 'unixepoch', 'localtime')", [t], |r| r.get(0)).unwrap_or_default()
    }

    pub fn monitors(&self) -> Res<Vec<Monitor>> {
        let mut st = self.0.prepare("SELECT id, conf FROM monitors ORDER BY id").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(e)?;
        let mut v = vec![];
        for r in rows {
            let (id, conf) = r.map_err(e)?;
            let mut m: Monitor = serde_json::from_str(&conf).map_err(|x| format!("监控项 {id} 的配置损坏：{x}"))?;
            m.id = id;
            v.push(m);
        }
        Ok(v)
    }

    /// id 为 0 时新建，写回 id
    pub fn save_monitor(&self, m: &mut Monitor) -> Res<()> {
        let conf = serde_json::to_string(m).map_err(|x| x.to_string())?;
        if m.id == 0 {
            self.0.execute("INSERT INTO monitors(conf) VALUES(?1)", [conf]).map_err(e)?;
            m.id = self.0.last_insert_rowid();
        } else if self.0.execute("UPDATE monitors SET conf=?2 WHERE id=?1", params![m.id, conf]).map_err(e)? == 0 {
            return Err("这个监控项已经被删掉了".into());
        }
        Ok(())
    }

    pub fn delete_monitor(&self, id: i64) -> Res<()> {
        for t in ["monitors WHERE id", "checks WHERE m", "incidents WHERE m"] {
            self.0.execute(&format!("DELETE FROM {t}=?1"), [id]).map_err(e)?;
        }
        Ok(())
    }

    pub fn queue_mail(&self, subject: &str, body: &str) -> Res<()> {
        self.0
            .execute("INSERT INTO outbox(subject,body,created,next,tries) VALUES(?1,?2,?3,0,0)", params![subject, body, now_ms()])
            .map(|_| ())
            .map_err(e)
    }
}
