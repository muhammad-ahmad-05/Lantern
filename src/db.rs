use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type DbResult<T> = rusqlite::Result<T>;

pub const TOOLS_LOCAL: i64 = 1;
pub const TOOLS_WEB: i64 = 2;

/// An image stored with a tool message (bytes are loaded separately).
#[derive(Clone, Debug)]
pub struct Media {
    pub id: i64,
    pub msg_id: i64,
    pub mime: String,
    pub title: String,
    pub description: String,
    pub credit: String,
    pub page_url: String,
    pub source_url: String,
    pub width: u32,
    pub height: u32,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chat {
    pub id: i64,
    pub title: String,
    pub model: String,
    pub agent_id: Option<i64>,
    pub system_prompt: String,
    pub overflow: String,
    pub num_ctx: i64,
    pub summary: String,
    /// Bit flags: `TOOLS_LOCAL` and `TOOLS_WEB`.
    pub tools: i64,
    pub pinned: bool,
    pub archived: bool,
    pub updated: i64,
    /// Empty when the chat is not in a folder.
    pub folder: String,
    /// Comma-separated, lower case.
    pub tags: String,
}

impl Chat {
    pub fn tag_list(&self) -> Vec<String> {
        split_tags(&self.tags)
    }
}

/// Tidies user-typed tags: trimmed, lower case, no duplicates, no commas.
pub fn split_tags(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in s.split(',') {
        let t = t.trim().trim_start_matches('#').trim().to_lowercase();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Msg {
    pub id: i64,
    pub chat_id: i64,
    pub role: String,
    pub content: String,
    pub thinking: String,
    pub model: String,
    pub tool_calls: String,
    pub tool_name: String,
    pub images: String,
    pub pinned: bool,
    pub excluded: bool,
    pub summarized: bool,
    pub prompt_tokens: i64,
    pub eval_tokens: i64,
    pub eval_ms: i64,
    pub created: i64,
}

#[derive(Clone, Debug)]
pub struct AuditRow {
    pub ts: i64,
    pub chat_id: i64,
    pub tool: String,
    pub args: String,
    pub decision: String,
    pub result_len: i64,
    pub ok: bool,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS chats(
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    model TEXT NOT NULL DEFAULT '',
    agent_id INTEGER,
    system_prompt TEXT NOT NULL DEFAULT '',
    overflow TEXT NOT NULL DEFAULT '',
    num_ctx INTEGER NOT NULL DEFAULT 0,
    summary TEXT NOT NULL DEFAULT '',
    tools INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages(
    id INTEGER PRIMARY KEY,
    chat_id INTEGER NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    thinking TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    tool_calls TEXT NOT NULL DEFAULT '',
    tool_name TEXT NOT NULL DEFAULT '',
    images TEXT NOT NULL DEFAULT '',
    pinned INTEGER NOT NULL DEFAULT 0,
    excluded INTEGER NOT NULL DEFAULT 0,
    summarized INTEGER NOT NULL DEFAULT 0,
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    eval_tokens INTEGER NOT NULL DEFAULT 0,
    eval_ms INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_chat ON messages(chat_id, id);
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(content, content='messages', content_rowid='id');
CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;
CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.id, old.content);
END;
CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE OF content ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.id, old.content);
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;
CREATE TABLE IF NOT EXISTS media(
    id INTEGER PRIMARY KEY,
    chat_id INTEGER NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    msg_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mime TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    credit TEXT NOT NULL DEFAULT '',
    page_url TEXT NOT NULL DEFAULT '',
    source_url TEXT NOT NULL DEFAULT '',
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    bytes BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_media_chat ON media(chat_id, msg_id);
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS presets(model TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS agents(id INTEGER PRIMARY KEY, name TEXT NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS audit(
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    chat_id INTEGER NOT NULL,
    tool TEXT NOT NULL,
    args TEXT NOT NULL,
    decision TEXT NOT NULL,
    result_len INTEGER NOT NULL,
    ok INTEGER NOT NULL
);
"#;

const CHAT_COLS: &str =
    "id, title, model, agent_id, system_prompt, overflow, num_ctx, summary, tools, pinned, archived, updated, folder, tags";
const MSG_COLS: &str = "id, chat_id, role, content, thinking, model, tool_calls, tool_name, images, \
    pinned, excluded, summarized, prompt_tokens, eval_tokens, eval_ms, created";

fn chat_row(r: &Row) -> DbResult<Chat> {
    Ok(Chat {
        id: r.get(0)?,
        title: r.get(1)?,
        model: r.get(2)?,
        agent_id: r.get(3)?,
        system_prompt: r.get(4)?,
        overflow: r.get(5)?,
        num_ctx: r.get(6)?,
        summary: r.get(7)?,
        tools: r.get(8)?,
        pinned: r.get(9)?,
        archived: r.get(10)?,
        updated: r.get(11)?,
        folder: r.get(12)?,
        tags: r.get(13)?,
    })
}

fn msg_row(r: &Row) -> DbResult<Msg> {
    Ok(Msg {
        id: r.get(0)?,
        chat_id: r.get(1)?,
        role: r.get(2)?,
        content: r.get(3)?,
        thinking: r.get(4)?,
        model: r.get(5)?,
        tool_calls: r.get(6)?,
        tool_name: r.get(7)?,
        images: r.get(8)?,
        pinned: r.get(9)?,
        excluded: r.get(10)?,
        summarized: r.get(11)?,
        prompt_tokens: r.get(12)?,
        eval_tokens: r.get(13)?,
        eval_ms: r.get(14)?,
        created: r.get(15)?,
    })
}

/// Turns free text into a safe FTS5 prefix query: `foo bar` -> `"foo"* "bar"*`.
fn fts_query(text: &str) -> String {
    text.split_whitespace()
        .map(|t| t.replace('"', ""))
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> DbResult<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Overwrite deleted content with zeros instead of leaving it in free pages.
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.execute_batch(SCHEMA)?;
        // Columns added after the first release.
        let has = |col: &str| -> DbResult<bool> {
            conn.query_row("SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = ?1", params![col], |r| {
                r.get::<_, i64>(0)
            })
            .map(|n| n > 0)
        };
        for col in ["folder", "tags"] {
            if !has(col)? {
                conn.execute_batch(&format!("ALTER TABLE chats ADD COLUMN {col} TEXT NOT NULL DEFAULT ''"))?;
            }
        }
        // Same for the search index: FTS5 otherwise keeps deleted words until a merge.
        conn.execute(
            "INSERT INTO messages_fts(messages_fts, rank) VALUES ('secure-delete', 1)",
            [],
        )?;
        Ok(Self { conn })
    }

    // ---- chats ----

    pub fn list_chats(&self, search: &str, archived: bool) -> DbResult<Vec<Chat>> {
        let q = fts_query(search);
        if q.is_empty() {
            let mut st = self.conn.prepare(&format!(
                "SELECT {CHAT_COLS} FROM chats WHERE archived = ?1 ORDER BY pinned DESC, updated DESC"
            ))?;
            let rows = st.query_map(params![archived], chat_row)?;
            return rows.collect();
        }
        let like = format!("%{}%", search.trim());
        let mut st = self.conn.prepare(&format!(
            "SELECT {CHAT_COLS} FROM chats WHERE archived = ?1 AND (title LIKE ?2 OR folder LIKE ?2 OR tags LIKE ?2 OR id IN (
                SELECT m.chat_id FROM messages m JOIN messages_fts f ON f.rowid = m.id
                WHERE messages_fts MATCH ?3))
             ORDER BY pinned DESC, updated DESC"
        ))?;
        let rows = st.query_map(params![archived, like, q], chat_row)?;
        rows.collect()
    }

    pub fn get_chat(&self, id: i64) -> DbResult<Option<Chat>> {
        self.conn
            .query_row(
                &format!("SELECT {CHAT_COLS} FROM chats WHERE id = ?1"),
                params![id],
                chat_row,
            )
            .optional()
    }

    pub fn create_chat(&self, c: &Chat) -> DbResult<i64> {
        let t = now();
        self.conn.execute(
            "INSERT INTO chats(title, model, agent_id, system_prompt, overflow, num_ctx, summary, tools, pinned, archived, created, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, 0, 0, ?8, ?8)",
            params![c.title, c.model, c.agent_id, c.system_prompt, c.overflow, c.num_ctx, c.tools, t],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_chat(&self, c: &Chat) -> DbResult<()> {
        self.conn.execute(
            "UPDATE chats SET title=?2, model=?3, agent_id=?4, system_prompt=?5, overflow=?6, num_ctx=?7,
             summary=?8, tools=?9, pinned=?10, archived=?11, folder=?12, tags=?13 WHERE id=?1",
            params![
                c.id,
                c.title,
                c.model,
                c.agent_id,
                c.system_prompt,
                c.overflow,
                c.num_ctx,
                c.summary,
                c.tools,
                c.pinned,
                c.archived,
                c.folder.trim(),
                split_tags(&c.tags).join(",")
            ],
        )?;
        Ok(())
    }

    /// Renames a folder; an empty `new` takes its chats out of folders.
    pub fn rename_folder(&self, old: &str, new: &str) -> DbResult<()> {
        self.conn
            .execute("UPDATE chats SET folder=?2 WHERE folder=?1", params![old, new.trim()])?;
        Ok(())
    }

    pub fn set_summary(&self, chat_id: i64, summary: &str) -> DbResult<()> {
        self.conn
            .execute("UPDATE chats SET summary=?2 WHERE id=?1", params![chat_id, summary])?;
        Ok(())
    }

    /// Deletes the chat, its messages, summary and tool-call log entries, then
    /// scrubs the write-ahead log so no copy of the text stays on disk.
    pub fn delete_chat(&self, id: i64) -> DbResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM audit WHERE chat_id=?1", params![id])?;
        tx.execute("DELETE FROM media WHERE chat_id=?1", params![id])?;
        tx.execute("DELETE FROM messages WHERE chat_id=?1", params![id])?;
        tx.execute("DELETE FROM chats WHERE id=?1", params![id])?;
        tx.commit()?;
        self.scrub()
    }

    /// Copies committed pages into the main file and truncates the WAL to zero
    /// bytes, so old page images holding deleted text are gone.
    pub fn scrub(&self) -> DbResult<()> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
    }

    // ---- messages ----

    pub fn messages(&self, chat_id: i64) -> DbResult<Vec<Msg>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {MSG_COLS} FROM messages WHERE chat_id = ?1 ORDER BY id"
        ))?;
        let rows = st.query_map(params![chat_id], msg_row)?;
        rows.collect()
    }

    pub fn add_msg(&self, m: &Msg) -> DbResult<i64> {
        let t = now();
        self.conn.execute(
            "INSERT INTO messages(chat_id, role, content, thinking, model, tool_calls, tool_name, images,
             pinned, excluded, summarized, prompt_tokens, eval_tokens, eval_ms, created)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 0, 0, ?9, ?10, ?11, ?12)",
            params![
                m.chat_id,
                m.role,
                m.content,
                m.thinking,
                m.model,
                m.tool_calls,
                m.tool_name,
                m.images,
                m.prompt_tokens,
                m.eval_tokens,
                m.eval_ms,
                t
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.conn
            .execute("UPDATE chats SET updated=?2 WHERE id=?1", params![m.chat_id, t])?;
        Ok(id)
    }

    pub fn update_msg_content(&self, id: i64, content: &str) -> DbResult<()> {
        self.conn
            .execute("UPDATE messages SET content=?2 WHERE id=?1", params![id, content])?;
        Ok(())
    }

    pub fn set_msg_pinned(&self, id: i64, v: bool) -> DbResult<()> {
        self.conn
            .execute("UPDATE messages SET pinned=?2 WHERE id=?1", params![id, v])?;
        Ok(())
    }

    pub fn set_msg_excluded(&self, id: i64, v: bool) -> DbResult<()> {
        self.conn
            .execute("UPDATE messages SET excluded=?2 WHERE id=?1", params![id, v])?;
        Ok(())
    }

    pub fn mark_summarized(&self, ids: &[i64]) -> DbResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        for id in ids {
            tx.execute("UPDATE messages SET summarized=1 WHERE id=?1", params![id])?;
        }
        tx.commit()
    }

    pub fn clear_summarized(&self, chat_id: i64) -> DbResult<()> {
        self.conn
            .execute("UPDATE messages SET summarized=0 WHERE chat_id=?1", params![chat_id])?;
        Ok(())
    }

    pub fn delete_msg(&self, id: i64) -> DbResult<()> {
        self.conn.execute("DELETE FROM messages WHERE id=?1", params![id])?;
        self.scrub()
    }

    /// Deletes every message in the chat that comes after `id`.
    pub fn delete_after(&self, chat_id: i64, id: i64) -> DbResult<()> {
        self.conn.execute(
            "DELETE FROM messages WHERE chat_id=?1 AND id>?2",
            params![chat_id, id],
        )?;
        self.scrub()
    }

    // ---- media ----

    pub fn add_media(&self, chat_id: i64, msg_id: i64, m: &crate::tools::NewMedia) -> DbResult<i64> {
        self.conn.execute(
            "INSERT INTO media(chat_id, msg_id, mime, title, description, credit, page_url, source_url, width, height, bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                chat_id,
                msg_id,
                m.mime,
                m.title,
                m.description,
                m.credit,
                m.page_url,
                m.source_url,
                m.width,
                m.height,
                m.bytes
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn media_for_chat(&self, chat_id: i64) -> DbResult<Vec<Media>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, msg_id, mime, title, description, credit, page_url, source_url, width, height
             FROM media WHERE chat_id=?1 ORDER BY id",
        )?;
        let rows = st.query_map(params![chat_id], |r| {
            Ok(Media {
                id: r.get(0)?,
                msg_id: r.get(1)?,
                mime: r.get(2)?,
                title: r.get(3)?,
                description: r.get(4)?,
                credit: r.get(5)?,
                page_url: r.get(6)?,
                source_url: r.get(7)?,
                width: r.get(8)?,
                height: r.get(9)?,
            })
        })?;
        rows.collect()
    }

    pub fn media_bytes(&self, id: i64) -> DbResult<Vec<u8>> {
        self.conn.query_row("SELECT bytes FROM media WHERE id=?1", params![id], |r| r.get(0))
    }

    // ---- settings, presets, agents ----

    pub fn get_setting(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key=?1", params![key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> DbResult<()> {
        self.conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn presets(&self) -> DbResult<Vec<(String, String)>> {
        let mut st = self.conn.prepare("SELECT model, json FROM presets")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    pub fn set_preset(&self, model: &str, json: &str) -> DbResult<()> {
        self.conn.execute(
            "INSERT INTO presets(model, json) VALUES (?1, ?2)
             ON CONFLICT(model) DO UPDATE SET json=excluded.json",
            params![model, json],
        )?;
        Ok(())
    }

    pub fn agents(&self) -> DbResult<Vec<(i64, String)>> {
        let mut st = self.conn.prepare("SELECT id, json FROM agents ORDER BY name")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    pub fn save_agent(&self, id: i64, name: &str, json: &str) -> DbResult<i64> {
        if id > 0 {
            self.conn.execute(
                "UPDATE agents SET name=?2, json=?3 WHERE id=?1",
                params![id, name, json],
            )?;
            Ok(id)
        } else {
            self.conn
                .execute("INSERT INTO agents(name, json) VALUES (?1, ?2)", params![name, json])?;
            Ok(self.conn.last_insert_rowid())
        }
    }

    pub fn delete_agent(&self, id: i64) -> DbResult<()> {
        self.conn.execute("DELETE FROM agents WHERE id=?1", params![id])?;
        self.conn
            .execute("UPDATE chats SET agent_id=NULL WHERE agent_id=?1", params![id])?;
        Ok(())
    }

    // ---- audit ----

    pub fn add_audit(
        &self,
        chat_id: i64,
        tool: &str,
        args: &str,
        decision: &str,
        result_len: usize,
        ok: bool,
    ) -> DbResult<()> {
        self.conn.execute(
            "INSERT INTO audit(ts, chat_id, tool, args, decision, result_len, ok) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![now(), chat_id, tool, args, decision, result_len as i64, ok],
        )?;
        Ok(())
    }

    pub fn audit(&self, limit: usize) -> DbResult<Vec<AuditRow>> {
        let mut st = self.conn.prepare(
            "SELECT ts, chat_id, tool, args, decision, result_len, ok FROM audit ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = st.query_map(params![limit as i64], |r| {
            Ok(AuditRow {
                ts: r.get(0)?,
                chat_id: r.get(1)?,
                tool: r.get(2)?,
                args: r.get(3)?,
                decision: r.get(4)?,
                result_len: r.get(5)?,
                ok: r.get(6)?,
            })
        })?;
        rows.collect()
    }

    pub fn clear_audit(&self) -> DbResult<()> {
        self.conn.execute("DELETE FROM audit", [])?;
        self.scrub()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Searches the raw database files (main + WAL) for a byte string.
    fn on_disk(path: &Path, needle: &str) -> Vec<String> {
        let mut hits = Vec::new();
        for suffix in ["", "-wal", "-shm"] {
            let p = PathBuf::from(format!("{}{suffix}", path.display()));
            if let Ok(bytes) = std::fs::read(&p) {
                if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                    hits.push(p.display().to_string());
                }
            }
        }
        hits
    }

    #[test]
    fn deleted_chat_leaves_no_trace_on_disk() {
        let path = std::env::temp_dir().join(format!("lantern-erase-{}.db", std::process::id()));
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{s}", path.display()));
        }
        let marker = "zebracorn7731";
        {
            let db = Db::open(&path).unwrap();
            let keep = db.create_chat(&Chat { title: "keep me".into(), ..Default::default() }).unwrap();
            db.add_msg(&Msg { chat_id: keep, role: "user".into(), content: "ordinary text".into(), ..Default::default() }).unwrap();
            let id = db.create_chat(&Chat { title: format!("title {marker}"), ..Default::default() }).unwrap();
            db.add_msg(&Msg { chat_id: id, role: "user".into(), content: format!("secret {marker} words"), ..Default::default() }).unwrap();
            db.add_msg(&Msg { chat_id: id, role: "assistant".into(), content: format!("reply {marker}"), thinking: format!("thought {marker}"), ..Default::default() }).unwrap();
            db.set_summary(id, &format!("summary {marker}")).unwrap();
            db.add_audit(id, "read_file", &format!("{{\"path\":\"{marker}.txt\"}}"), "auto", 10, true).unwrap();
            let tool_msg = db.add_msg(&Msg { chat_id: id, role: "tool".into(), content: "found".into(), ..Default::default() }).unwrap();
            let pic = crate::tools::NewMedia {
                mime: "image/jpeg".into(),
                title: format!("pic {marker}"),
                source_url: format!("https://example.org/{marker}.jpg"),
                bytes: format!("pixels-{marker}-pixels").into_bytes(),
                ..Default::default()
            };
            db.add_media(id, tool_msg, &pic).unwrap();
            assert_eq!(db.media_for_chat(id).unwrap().len(), 1);
            db.delete_chat(id).unwrap();
            assert!(db.list_chats(marker, false).unwrap().is_empty(), "search must not find it");
            assert_eq!(db.list_chats("", false).unwrap().len(), 1);
        }
        let hits = on_disk(&path, marker);
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{s}", path.display()));
        }
        assert!(hits.is_empty(), "deleted chat text still on disk in: {hits:?}");
    }

    /// Regenerate and edit-and-resend drop later messages; their images must go too.
    #[test]
    fn folders_and_tags_survive_an_old_database() {
        let path = std::env::temp_dir().join(format!("lantern-folders-{}.db", std::process::id()));
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{s}", path.display()));
        }
        {
            // A database from before folders existed.
            let old = Connection::open(&path).unwrap();
            old.execute_batch(SCHEMA).unwrap();
            old.execute("INSERT INTO chats(title, created, updated) VALUES ('old chat', 1, 1)", []).unwrap();
        }
        {
            let db = Db::open(&path).unwrap();
            let mut c = db.list_chats("", false).unwrap().remove(0);
            assert_eq!((c.title.as_str(), c.folder.as_str(), c.tags.as_str()), ("old chat", "", ""));
            c.folder = " Work ".into();
            c.tags = "Rust, #ideas,rust, ,".into();
            db.update_chat(&c).unwrap();
            let c = db.get_chat(c.id).unwrap().unwrap();
            assert_eq!(c.folder, "Work");
            assert_eq!(c.tag_list(), vec!["rust", "ideas"]);
            assert_eq!(db.list_chats("ideas", false).unwrap().len(), 1);
            assert_eq!(db.list_chats("work", false).unwrap().len(), 1);
        }
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{s}", path.display()));
        }
    }

    #[test]
    fn regenerating_erases_the_old_reply_and_its_images() {
        let path = std::env::temp_dir().join(format!("lantern-regen-{}.db", std::process::id()));
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{s}", path.display()));
        }
        let marker = "quokkaflux9182";
        {
            let db = Db::open(&path).unwrap();
            let id = db.create_chat(&Chat { title: "pics".into(), ..Default::default() }).unwrap();
            let user = db.add_msg(&Msg { chat_id: id, role: "user".into(), content: "show me pictures".into(), ..Default::default() }).unwrap();
            let tool = db.add_msg(&Msg { chat_id: id, role: "tool".into(), content: format!("found {marker}"), ..Default::default() }).unwrap();
            let pic = crate::tools::NewMedia { mime: "image/png".into(), title: format!("pic {marker}"), bytes: format!("px-{marker}").into_bytes(), ..Default::default() };
            db.add_media(id, tool, &pic).unwrap();
            db.delete_after(id, user).unwrap();
            assert_eq!(db.messages(id).unwrap().len(), 1);
            assert!(db.media_for_chat(id).unwrap().is_empty(), "images of dropped messages must be deleted");
        }
        let hits = on_disk(&path, marker);
        assert!(hits.is_empty(), "old reply still on disk in: {hits:?}");
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{s}", path.display()));
        }
    }
}
