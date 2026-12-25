//! A profile's database checked after an unclean stop, and repaired when it is damaged: indexes
//! rebuilt when only they are wrong, else a new file made from every row that can still be read
//! (the damaged one kept beside it), derived tables rebuilt, lost mail fetched again, and what
//! couldn't be saved said by name.
use crate::{Result, TableKind, table_kind};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
pub use inbox_api::mail::Repair;

/// Asks the next open to check the database (written when corruption is seen while running).
pub const CHECK_MARKER: &str = "check-on-open";
/// Written when a repair failed (removed by the next open that works): the profile can't be
/// opened as it is. Holds the failure's kind ("check": still damaged after rebuilding;
/// "sqlite": SQLite says damaged; "io": anything else).
pub const FAILED_MARKER: &str = "repair-failed";
pub fn mark_failed(dir: &Path, e: &crate::Error) {
    // Damage SQLite still reports after rebuilding, or anything else (a file that couldn't be
    // written, opened or renamed: a full disk, permissions).
    let kind = match e {
        crate::Error::Invalid(_) => "check",
        e if e.is_corrupt() => "sqlite",
        _ => "io",
    };
    // Without the marker the next open tries the repair again and fails the same way.
    let _marked = std::fs::write(dir.join(FAILED_MARKER), kind);
}
/// The whole file read by SQLite's quick check on its own read-only connection (the launch
/// check, at most daily): false when it finds damage. A file that can't be opened is the
/// start's business, not this check's (true).
pub fn whole_ok(dir: &Path) -> bool {
    match Connection::open_with_flags(dir.join("inbox.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(db) => quick_ok(&db),
        Err(_) => true,
    }
}
/// When the launch check last read the whole file ("last-check", its time).
pub const LAST_CHECK: &str = "last-check";
/// The last repair of this profile failed, and how ("sqlite", "io", "check").
pub fn failed(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(FAILED_MARKER)).ok().map(|s| s.trim().chars().take(16).collect())
}

/// The result of reading a profile without changing it.
#[derive(Clone, Debug, Default)]
pub struct Health {
    /// What SQLite's integrity check said (at most 20 lines; "ok" when nothing is wrong).
    pub integrity: Vec<String>,
    /// Tables a full read fails on, with their kind.
    pub unreadable: Vec<(String, Option<TableKind>)>,
    pub foreign_key_violations: usize,
}
impl Health {
    pub fn ok(&self) -> bool {
        self.integrity == ["ok"] && self.unreadable.is_empty() && self.foreign_key_violations == 0
    }
}
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
fn quote(n: &str) -> String {
    format!("\"{}\"", n.replace('"', "\"\""))
}
/// Plain tables (not virtual, not SQLite's or an FTS table's own) with their CREATE statement.
fn tables(db: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let virt: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND sql LIKE 'CREATE VIRTUAL%'")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(db
        .prepare("SELECT name,sql FROM sqlite_master WHERE type='table' AND sql IS NOT NULL AND name NOT LIKE 'sqlite_%' AND sql NOT LIKE 'CREATE VIRTUAL%' ORDER BY rowid")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|(n, _)| !virt.iter().any(|v| n.starts_with(&format!("{v}_"))))
        .collect())
}
/// Read every row of a table; Err at the first that can't be read.
fn scan(db: &Connection, t: &str) -> rusqlite::Result<u64> {
    let mut s = db.prepare(&format!("SELECT * FROM {}", quote(t)))?;
    let cols = s.column_count();
    let mut rows = s.query([])?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        for i in 0..cols {
            let _ = r.get_ref(i)?;
        }
        n += 1;
    }
    Ok(n)
}
/// A full check without the owner lock and without writing: SQLite's integrity check, every
/// table read whole, and the foreign keys.
pub fn health(dir: &Path) -> Result<Health> {
    let db = Connection::open_with_flags(dir.join("inbox.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut h = Health { integrity: match db.prepare("PRAGMA integrity_check(20)").and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()) {
        Ok(v) => v,
        Err(e) => vec![e.to_string()],
    }, ..Default::default() };
    match tables(&db) {
        Ok(ts) => {
            for (t, _) in ts {
                if scan(&db, &t).is_err() {
                    h.unreadable.push((t.clone(), table_kind(&t)));
                }
            }
        }
        Err(_) => h.unreadable.push(("sqlite_master".into(), None)),
    }
    h.foreign_key_violations = db.prepare("PRAGMA foreign_key_check").and_then(|mut s| Ok(s.query_map([], |_| Ok(()))?.count())).unwrap_or(usize::MAX);
    Ok(h)
}
/// Whether this open should check the database: the last run stopped without its orderly
/// checkpoint (the write-ahead log isn't empty), or corruption was seen while running.
pub fn check_due(dir: &Path) -> bool {
    dir.join("inbox.sqlite-wal").metadata().is_ok_and(|m| m.len() > 0) || dir.join(CHECK_MARKER).exists()
}
/// SQLite's quick check on an open connection: true when it says "ok".
pub fn quick_ok(db: &Connection) -> bool {
    db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0)).is_ok_and(|v| v == "ok")
}
/// Copy one table's readable rows from d.<t> into main.<t>: in rowid ranges, halving a range
/// that can't be read until single rows; WITHOUT ROWID tables in key order, past what fails
/// when the key allows. Returns (rows copied, complete).
fn copy(db: &Connection, t: &str) -> (u64, bool) {
    let q = quote(t);
    // Always with a WHERE: without one SQLite's transfer optimization copies records byte for
    // byte, damaged ones included; with it every row is decoded (and checked) on the way.
    if db.execute(&format!("INSERT INTO main.{q} SELECT * FROM d.{q} WHERE coalesce(1,0)"), []).is_ok() {
        let n: u64 = db.query_row(&format!("SELECT count(*) FROM main.{q}"), [], |r| r.get(0)).unwrap_or(0);
        return (n, true);
    }
    // WITHOUT ROWID tables have no rowid to range over.
    let rowid = db.prepare(&format!("SELECT rowid FROM d.{q} LIMIT 0")).is_ok();
    if rowid {
        let lo = db.query_row(&format!("SELECT min(rowid) FROM d.{q}"), [], |r| r.get::<_, Option<i64>>(0)).ok().flatten().unwrap_or(i64::MIN);
        let hi = db.query_row(&format!("SELECT max(rowid) FROM d.{q}"), [], |r| r.get::<_, Option<i64>>(0)).ok().flatten().unwrap_or(i64::MAX);
        let (mut n, mut whole, mut tries) = (0u64, true, 0u32);
        let mut todo = vec![(lo, hi)];
        while let Some((a, b)) = todo.pop() {
            tries += 1;
            if tries > 400_000 {
                whole = false;
                break;
            }
            match db.execute(&format!("INSERT INTO main.{q} SELECT * FROM d.{q} WHERE rowid BETWEEN ?1 AND ?2"), [a, b]) {
                Ok(k) => n += k as u64,
                Err(_) if a == b => whole = false,
                Err(_) => {
                    let mid = ((a as i128 + b as i128).div_euclid(2)) as i64;
                    todo.push((mid + 1, b));
                    todo.push((a, mid));
                }
            }
        }
        return (n, whole);
    }
    // WITHOUT ROWID: in key order, resuming after the last key read.
    let keys: Vec<String> = db.prepare(&format!("SELECT name FROM pragma_table_info('{}') WHERE pk>0 ORDER BY pk", t.replace('\'', "''"))).and_then(|mut s| s.query_map([], |r| r.get(0))?.collect()).unwrap_or_default();
    if keys.is_empty() {
        return (0, false);
    }
    let cols = keys.iter().map(|k| quote(k)).collect::<Vec<_>>().join(",");
    let marks = (1..=keys.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
    let mut last: Option<Vec<rusqlite::types::Value>> = None;
    let mut n = 0u64;
    loop {
        let sql = match &last {
            None => format!("SELECT {cols} FROM d.{q} ORDER BY {cols}"),
            Some(_) => format!("SELECT {cols} FROM d.{q} WHERE ({cols})>({marks}) ORDER BY {cols}"),
        };
        let Ok(mut s) = db.prepare(&sql) else { return (n, false) };
        let params: Vec<&dyn rusqlite::ToSql> = last.as_ref().map(|v| v.iter().map(|x| x as &dyn rusqlite::ToSql).collect()).unwrap_or_default();
        let Ok(mut rows) = s.query(params.as_slice()) else { return (n, false) };
        let mut moved = false;
        loop {
            match rows.next() {
                Ok(Some(r)) => {
                    let key: Vec<rusqlite::types::Value> = (0..keys.len()).filter_map(|i| r.get(i).ok()).collect();
                    let w = keys.iter().enumerate().map(|(i, k)| format!("{}=?{}", quote(k), i + 1)).collect::<Vec<_>>().join(" AND ");
                    let kp: Vec<&dyn rusqlite::ToSql> = key.iter().map(|x| x as &dyn rusqlite::ToSql).collect();
                    if let Ok(k) = db.execute(&format!("INSERT OR IGNORE INTO main.{q} SELECT * FROM d.{q} WHERE {w}"), kp.as_slice()) {
                        n += k as u64;
                    }
                    last = Some(key);
                    moved = true;
                }
                Ok(None) => return (n, true),
                Err(_) => break,
            }
        }
        if !moved {
            return (n, false);
        }
        // Past the failure: the next key after the last one read (a damaged page between
        // them is skipped when the tree above it can still be read).
    }
}
/// The tables SQLite's integrity check names as damaged ("Tree N": the table whose root page is
/// N); a damaged index counts as its table only when nothing else is wrong. A page can be lost
/// without any read failing, so this, not a failed copy, says which tables lost rows.
fn damaged_tables(db: &Connection) -> Vec<String> {
    let lines: Vec<String> = db.prepare("PRAGMA integrity_check(500)").and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0))?.collect()).unwrap_or_default();
    let mut roots = std::collections::BTreeSet::new();
    for l in &lines {
        let mut rest = l.as_str();
        while let Some(i) = rest.find("Tree ") {
            rest = &rest[i + 5..];
            let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(v) = n.parse::<i64>() {
                roots.insert(v);
            }
        }
    }
    let mut out = vec![];
    for r in roots {
        if let Ok((kind, tbl)) = db.query_row("SELECT type,tbl_name FROM sqlite_master WHERE rootpage=?1", [r], |x| Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?)))
            && kind == "table" && !out.contains(&tbl) {
                out.push(tbl);
            }
    }
    out
}
/// Delete rows whose parent row is gone, by each foreign key's own columns (WITHOUT ROWID tables
/// have no rowid for foreign_key_check to name). Returns the parent tables that lost rows.
fn drop_orphans(db: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut parents = vec![];
    for _ in 0..6 {
        let found: Vec<(String, String, i64)> = db.prepare("PRAGMA foreign_key_check")?.query_map([], |r| Ok((r.get(0)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        if found.is_empty() {
            break;
        }
        let mut groups: Vec<(String, String, i64)> = found;
        groups.sort();
        groups.dedup();
        for (child, parent, fk) in groups {
            if !parents.contains(&parent) {
                parents.push(parent.clone());
            }
            let cols: Vec<(String, Option<String>)> = db.prepare(&format!(r#"SELECT "from","to" FROM pragma_foreign_key_list('{}') WHERE id=?1 ORDER BY seq"#, child.replace('\'', "''")))?.query_map([fk], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            let to: Vec<String> = if cols.iter().all(|(_, t)| t.is_some()) {
                cols.iter().map(|(_, t)| t.clone().unwrap_or_default()).collect()
            } else {
                db.prepare(&format!("SELECT name FROM pragma_table_info('{}') WHERE pk>0 ORDER BY pk", parent.replace('\'', "''")))?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            if to.len() != cols.len() || cols.is_empty() {
                continue;
            }
            let set = cols.iter().map(|(f, _)| format!("c.{} IS NOT NULL", quote(f))).collect::<Vec<_>>().join(" AND ");
            let on = cols.iter().zip(&to).map(|((f, _), t)| format!("p.{}=c.{}", quote(t), quote(f))).collect::<Vec<_>>().join(" AND ");
            db.execute(&format!("DELETE FROM {ch} AS c WHERE {set} AND NOT EXISTS(SELECT 1 FROM {pa} AS p WHERE {on})", ch = quote(&child), pa = quote(&parent)), [])?;
        }
    }
    Ok(parents)
}
/// SQLite's quick check of one table and its indexes, on its own read-only connection (a
/// writer goes on meanwhile). False: damaged.
pub fn check_table(dir: &Path, table: &str) -> Result<bool> {
    let db = Connection::open_with_flags(dir.join("inbox.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(match db.query_row(&format!("PRAGMA quick_check({})", quote(table)), [], |r| r.get::<_, String>(0)) {
        Ok(v) => v == "ok",
        Err(rusqlite::Error::SqliteFailure(e, _)) if matches!(e.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => false,
        Err(e) => return Err(e.into()),
    })
}
impl crate::Store {
    /// The tables a scrub reads, in order.
    pub fn scrub_tables(&self) -> Result<Vec<String>> {
        Ok(tables(&self.db)?.into_iter().map(|(n, _)| n).collect())
    }
}
/// Repair a damaged profile database. The caller holds the owner lock and has no connection
/// open on it.
pub fn repair(dir: &Path) -> Result<Repair> {
    let path = dir.join("inbox.sqlite");
    let at_ms = now_ms();
    // 1. Indexes only: every table reads whole, so the indexes are rebuilt from them.
    {
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let readable = tables(&db).map(|ts| ts.iter().all(|(t, _)| scan(&db, t).is_ok())).unwrap_or(false);
        if readable && db.execute_batch("REINDEX").is_ok() && quick_ok(&db) {
            // Best effort: a file left behind is harmless and swept later.
            let _gone = std::fs::remove_file(dir.join(CHECK_MARKER));
            return Ok(Repair { at_ms, kind: "indexes".into(), ..Default::default() });
        }
    }
    // 2. A new file from every row that can be read.
    let tmp = dir.join("inbox.sqlite.rebuild");
    for p in [tmp.clone(), dir.join("inbox.sqlite.rebuild-wal"), dir.join("inbox.sqlite.rebuild-journal")] {
        // Best effort: a file left behind is harmless and swept later.
        let _gone = std::fs::remove_file(p);
    }
    let mut report = Repair { at_ms, kind: "rebuilt".into(), ..Default::default() };
    {
        let old = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i32 = old.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap_or(0);
        let schema: Vec<(String, String, String)> = old
            .prepare("SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY rowid")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let plain = tables(&old)?;
        let damaged = damaged_tables(&old);
        drop(old);
        let db = Connection::open(&tmp)?;
        // The new file is a scratch copy until it is renamed in: no journal or syncs while it
        // is filled (one statement per copy, so a failed one can't undo the others).
        db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA journal_mode=MEMORY; PRAGMA synchronous=OFF")?;
        // Tables (and virtual tables, which make their own shadow tables) first.
        for (kind, name, sql) in &schema {
            if kind == "table" && (sql.starts_with("CREATE VIRTUAL") || plain.iter().any(|(n, _)| n == name)) {
                db.execute_batch(sql)?;
            }
        }
        db.execute("ATTACH DATABASE ?1 AS d", [path.to_string_lossy()])?;
        let mut partial_derived = vec![];
        for (t, _) in &plain {
            let (n, whole) = copy(&db, t);
            // An FTS index's own tables are rebuilt with it.
            if !whole || damaged.contains(t) {
                let kind = table_kind(t);
                match kind {
                    Some(TableKind::Mail) => report.resync = true,
                    Some(TableKind::Derived) | Some(TableKind::State) => {}
                    // Unknown tables are treated as precious.
                    _ => report.precious_lost = true,
                }
                // A derived table read in part is emptied: it is rebuilt whole below.
                if kind == Some(TableKind::Derived) {
                    partial_derived.push(t.clone());
                }
                report.tables.push((t.clone(), kind.map_or("unknown", |k| k.name()).to_owned(), n));
            }
        }
        db.execute_batch("DETACH DATABASE d")?;
        for t in &partial_derived {
            db.execute(&format!("DELETE FROM {}", quote(t)), [])?;
            // Which texts are only a beginning isn't known any more: the ones long enough to be are
            // fetched again, and marked again as they come.
            if t == "part_cut" && plain.iter().any(|(n, _)| n == "parts") {
                db.execute("UPDATE parts SET original=NULL,readable=NULL WHERE mime LIKE 'text/%' AND size>8*1024*1024", [])?;
            }
        }
        // Indexes and triggers after the rows (triggers would otherwise fire on the copy).
        for (kind, _, sql) in &schema {
            if kind == "index" || kind == "trigger" || kind == "view" {
                db.execute_batch(sql)?;
            }
        }
        // Derived data is made again from the mail: search, people, list rows.
        let has = |t: &str| db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1)", [t], |r| r.get::<_, bool>(0)).unwrap_or(false);
        if has("search_index") {
            db.execute_batch("DELETE FROM search_index")?;
        }
        if has("people_version") {
            db.execute_batch("DELETE FROM people_version")?;
        }
        if has("projection_schema") {
            db.execute_batch("UPDATE projection_schema SET v=1")?;
        }
        // Every list row is made again from the conversations: the tallies with them, or a
        // tally read whole beside a slot table emptied would count each row twice.
        for t in ["scope_slot", "scope_tally", "slot_change"] {
            if has(t) {
                db.execute(&format!("DELETE FROM {}", quote(t)), [])?;
            }
        }
        if has("entry_tally") && has("mail_signals") {
            db.execute_batch("DELETE FROM entry_tally; INSERT INTO entry_tally SELECT a,count(*),(SELECT count(*) FROM mail_signals s WHERE s.a=e.a) FROM entries e GROUP BY a;")?;
        }
        // The search index's own tables, when damaged: rebuilt whole (search_index above).
        for t in &damaged {
            if !plain.iter().any(|(n, _)| n == t) && !report.tables.iter().any(|(n, _, _)| n == t) {
                report.tables.push((t.clone(), table_kind(t).map_or("unknown", |k| k.name()).to_owned(), 0));
            }
        }
        // A message whose parts were lost would read as empty and a sync would skip it (it is
        // here): it goes, and the resync fetches it whole.
        if report.tables.iter().any(|(n, _, _)| n == "parts") && has("entries") {
            db.execute_batch("DELETE FROM entries WHERE NOT EXISTS(SELECT 1 FROM parts p WHERE p.a=entries.a AND p.entry=entries.id)")?;
            report.resync = true;
        }
        // An account whose own settings row was lost (its Google or IMAP configuration) can't
        // be used or signed in to again: it goes with its mail (the orphans below), said as
        // precious, and is added again.
        if has("accounts") {
            let mut gone = 0;
            if has("google_accounts") {
                gone += db.execute("DELETE FROM accounts WHERE kind='google' AND id NOT IN (SELECT a FROM google_accounts)", [])?;
            }
            if has("imap_accounts") {
                gone += db.execute("DELETE FROM accounts WHERE kind='imap' AND id NOT IN (SELECT a FROM imap_accounts)", [])?;
            }
            if gone > 0 {
                report.precious_lost = true;
                if !report.tables.iter().any(|(n, _, _)| n == "accounts") {
                    let n: u64 = db.query_row("SELECT count(*) FROM accounts", [], |r| r.get(0)).unwrap_or(0);
                    report.tables.push(("accounts".into(), "precious".into(), n));
                }
            }
        }
        // Rows whose parent was lost go with it (a lost message's parts, recipients...); a
        // parent with orphans lost rows even if every read of it worked.
        for p in drop_orphans(&db)? {
            let kind = table_kind(&p);
            match kind {
                Some(TableKind::Mail) => report.resync = true,
                Some(TableKind::Derived) | Some(TableKind::State) => {}
                _ => report.precious_lost = true,
            }
            if !report.tables.iter().any(|(n, _, _)| *n == p) {
                let n: u64 = db.query_row(&format!("SELECT count(*) FROM {}", quote(&p)), [], |r| r.get(0)).unwrap_or(0);
                report.tables.push((p.clone(), kind.map_or("unknown", |k| k.name()).to_owned(), n));
            }
        }
        // Lost mail comes back from the server: every account lists its mail again.
        if report.resync && has("checkpoints") {
            db.execute_batch("DELETE FROM checkpoints")?;
        }
        db.pragma_update(None, "user_version", version)?;
        db.execute_batch("PRAGMA synchronous=FULL")?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        if !quick_ok(&db) {
            return Err(crate::Error::Invalid("profileUnrepairable"));
        }
        db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    }
    // 3. The damaged file is kept; the new one takes its place.
    let kept = format!("inbox.sqlite.damaged-{at_ms}");
    #[cfg(windows)]
    inbox_platform::atomic_replace(&path, &dir.join(&kept))?;
    #[cfg(not(windows))]
    std::fs::rename(&path, dir.join(&kept))?;
    for ext in ["-wal", "-shm"] {
        // Best effort: a file not set aside stays where it was, still damaged, still kept.
        let _moved = std::fs::rename(dir.join(format!("inbox.sqlite{ext}")), dir.join(format!("{kept}{ext}")));
    }
    #[cfg(windows)]
    inbox_platform::atomic_replace(&tmp, &path)?;
    #[cfg(not(windows))]
    std::fs::rename(&tmp, &path)?;
    for ext in ["-wal", "-shm"] {
        // Best effort: a file left behind is harmless and swept later.
        let _gone = std::fs::remove_file(dir.join(format!("inbox.sqlite.rebuild{ext}")));
    }
    // Best effort: a file left behind is harmless and swept later.
    let _gone = std::fs::remove_file(dir.join(CHECK_MARKER));
    report.kept = Some(kept);
    Ok(report)
}
