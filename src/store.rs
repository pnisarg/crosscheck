//! SQLite store: threads (consult/review/pr), their messages, findings and review runs.

use std::path::Path;

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

pub struct Store {
    conn: Connection,
}

#[derive(Debug, Clone, Serialize)]
pub struct Thread {
    pub id: String,
    pub kind: String,
    pub created_at: String,
    pub updated_at: String,
    pub cwd: String,
    pub repo: Option<String>,
    pub target: Option<String>,
    pub caller: String,
    pub caller_session: Option<String>,
    pub reviewer: String,
    pub reviewer_model: Option<String>,
    pub reviewer_session: Option<String>,
    pub rounds: u32,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub round: u32,
    pub role: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Finding {
    pub num: u32,
    pub severity: String,
    pub title: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub failure: String,
    pub evidence: String,
    pub fix: String,
    pub citation: Option<String>,
    pub status: String,
    pub status_note: Option<String>,
    pub first_sha: Option<String>,
    pub last_sha: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub base: Option<String>,
    pub head: Option<String>,
    pub mode: String,
    pub summary: String,
    pub created_at: String,
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "create table if not exists threads (
                id text primary key,
                kind text not null,
                created_at text not null,
                updated_at text not null,
                cwd text not null,
                repo text,
                target text,
                caller text not null,
                caller_session text,
                reviewer text not null,
                reviewer_model text,
                reviewer_session text,
                rounds integer not null default 0,
                status text not null default 'open'
            );
            create index if not exists idx_threads_target on threads(kind, repo, target);
            create table if not exists messages (
                id integer primary key autoincrement,
                thread_id text not null,
                round integer not null,
                role text not null,
                content text not null,
                created_at text not null
            );
            create table if not exists findings (
                id integer primary key autoincrement,
                thread_id text not null,
                num integer not null,
                severity text not null,
                title text not null,
                file text,
                line integer,
                failure text not null default '',
                evidence text not null default '',
                fix text not null default '',
                citation text,
                status text not null default 'open',
                status_note text,
                first_sha text,
                last_sha text,
                created_at text not null,
                updated_at text not null,
                unique(thread_id, num)
            );
            create table if not exists runs (
                id integer primary key autoincrement,
                thread_id text not null,
                base text,
                head text,
                mode text not null,
                summary text not null default '',
                created_at text not null
            );",
        )?;
        Ok(Self { conn })
    }

    pub fn new_thread_id(&self, prefix: &str) -> Result<String> {
        for _ in 0..20 {
            let id = format!(
                "{prefix}-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..6]
            );
            if self.thread(&id)?.is_none() {
                return Ok(id);
            }
        }
        bail!("couldn't allocate a thread id")
    }

    pub fn insert_thread(&self, t: &Thread) -> Result<()> {
        self.conn.execute(
            "insert into threads (id, kind, created_at, updated_at, cwd, repo, target, caller,
                caller_session, reviewer, reviewer_model, reviewer_session, rounds, status)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                t.id,
                t.kind,
                t.created_at,
                t.updated_at,
                t.cwd,
                t.repo,
                t.target,
                t.caller,
                t.caller_session,
                t.reviewer,
                t.reviewer_model,
                t.reviewer_session,
                t.rounds,
                t.status
            ],
        )?;
        Ok(())
    }

    pub fn update_thread(&self, t: &Thread) -> Result<()> {
        self.conn.execute(
            "update threads set updated_at = ?2, reviewer = ?3, reviewer_model = ?4, reviewer_session = ?5,
                rounds = ?6, status = ?7 where id = ?1",
            params![t.id, now(), t.reviewer, t.reviewer_model, t.reviewer_session, t.rounds, t.status],
        )?;
        Ok(())
    }

    const THREAD_COLS: &'static str = "id, kind, created_at, updated_at, cwd, repo, target, caller,
        caller_session, reviewer, reviewer_model, reviewer_session, rounds, status";

    fn row_thread(r: &rusqlite::Row) -> rusqlite::Result<Thread> {
        Ok(Thread {
            id: r.get(0)?,
            kind: r.get(1)?,
            created_at: r.get(2)?,
            updated_at: r.get(3)?,
            cwd: r.get(4)?,
            repo: r.get(5)?,
            target: r.get(6)?,
            caller: r.get(7)?,
            caller_session: r.get(8)?,
            reviewer: r.get(9)?,
            reviewer_model: r.get(10)?,
            reviewer_session: r.get(11)?,
            rounds: r.get(12)?,
            status: r.get(13)?,
        })
    }

    /// Exact id, or a unique prefix of one.
    pub fn thread(&self, id: &str) -> Result<Option<Thread>> {
        let sql = format!(
            "select {} from threads where id = ?1 or id like ?2 order by id = ?1 desc limit 2",
            Self::THREAD_COLS
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows: Vec<Thread> = stmt
            .query_map(params![id, format!("{id}%")], Self::row_thread)?
            .collect::<rusqlite::Result<_>>()?;
        match rows.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(one.clone())),
            [first, ..] if first.id == id => Ok(Some(first.clone())),
            _ => bail!("'{id}' matches more than one thread; use more characters"),
        }
    }

    /// Latest review/pr thread for this repo + target (branch or PR url).
    pub fn latest_for_target(
        &self,
        kind: &str,
        repo: &str,
        target: &str,
    ) -> Result<Option<Thread>> {
        let sql = format!(
            "select {} from threads where kind = ?1 and repo = ?2 and target = ?3
             order by created_at desc limit 1",
            Self::THREAD_COLS
        );
        Ok(self
            .conn
            .query_row(&sql, params![kind, repo, target], Self::row_thread)
            .optional()?)
    }

    pub fn recent_threads(&self, limit: u32) -> Result<Vec<Thread>> {
        let sql = format!(
            "select {} from threads order by updated_at desc limit ?1",
            Self::THREAD_COLS
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![limit], Self::row_thread)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn add_message(&self, thread: &str, round: u32, role: &str, content: &str) -> Result<()> {
        self.conn.execute(
            "insert into messages (thread_id, round, role, content, created_at) values (?1, ?2, ?3, ?4, ?5)",
            params![thread, round, role, content, now()],
        )?;
        Ok(())
    }

    pub fn messages(&self, thread: &str) -> Result<Vec<Message>> {
        let mut stmt = self.conn.prepare(
            "select round, role, content, created_at from messages where thread_id = ?1 order by id",
        )?;
        let rows = stmt
            .query_map(params![thread], |r| {
                Ok(Message {
                    round: r.get(0)?,
                    role: r.get(1)?,
                    content: r.get(2)?,
                    created_at: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn add_run(
        &self,
        thread: &str,
        base: Option<&str>,
        head: Option<&str>,
        mode: &str,
        summary: &str,
    ) -> Result<()> {
        self.conn.execute(
            "insert into runs (thread_id, base, head, mode, summary, created_at) values (?1, ?2, ?3, ?4, ?5, ?6)",
            params![thread, base, head, mode, summary, now()],
        )?;
        Ok(())
    }

    pub fn last_run(&self, thread: &str) -> Result<Option<Run>> {
        Ok(self
            .conn
            .query_row(
                "select base, head, mode, summary, created_at from runs where thread_id = ?1 order by id desc limit 1",
                params![thread],
                |r| Ok(Run { base: r.get(0)?, head: r.get(1)?, mode: r.get(2)?, summary: r.get(3)?, created_at: r.get(4)? }),
            )
            .optional()?)
    }

    /// Insert new findings, numbering them after the thread's existing ones.
    pub fn add_findings(&self, thread: &str, items: &mut [Finding]) -> Result<()> {
        // One transaction so concurrent runs on the same thread can't reuse numbers.
        let tx = self.conn.unchecked_transaction()?;
        let next: u32 = tx.query_row(
            "select coalesce(max(num), 0) + 1 from findings where thread_id = ?1",
            params![thread],
            |r| r.get(0),
        )?;
        let ts = now();
        for (i, f) in items.iter_mut().enumerate() {
            f.num = next + i as u32;
            tx.execute(
                "insert into findings (thread_id, num, severity, title, file, line, failure, evidence, fix,
                    citation, status, status_note, first_sha, last_sha, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)",
                params![
                    thread, f.num, f.severity, f.title, f.file, f.line, f.failure, f.evidence, f.fix,
                    f.citation, f.status, f.status_note, f.first_sha, f.last_sha, ts
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_finding_status(
        &self,
        thread: &str,
        num: u32,
        status: &str,
        note: &str,
        sha: Option<&str>,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "update findings set status = ?3, status_note = ?4, last_sha = coalesce(?5, last_sha), updated_at = ?6
             where thread_id = ?1 and num = ?2",
            params![thread, num, status, note, sha, now()],
        )?;
        Ok(n > 0)
    }

    pub fn findings(&self, thread: &str) -> Result<Vec<Finding>> {
        let mut stmt = self.conn.prepare(
            "select num, severity, title, file, line, failure, evidence, fix, citation, status, status_note,
                first_sha, last_sha from findings where thread_id = ?1 order by num",
        )?;
        let rows = stmt
            .query_map(params![thread], |r| {
                Ok(Finding {
                    num: r.get(0)?,
                    severity: r.get(1)?,
                    title: r.get(2)?,
                    file: r.get(3)?,
                    line: r.get(4)?,
                    failure: r.get(5)?,
                    evidence: r.get(6)?,
                    fix: r.get(7)?,
                    citation: r.get(8)?,
                    status: r.get(9)?,
                    status_note: r.get(10)?,
                    first_sha: r.get(11)?,
                    last_sha: r.get(12)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}
