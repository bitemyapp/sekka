//! Looking into the memory and its backups, and changing a table's rows one
//! at a time: what the window needs so a person can read what's remembered,
//! put it right, and see what a backup holds before going back to it.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::{ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OpenFlags, params_from_iter};

use crate::memory::{MemoryError, Note, Project, StateEntry};
use crate::memory_sql::{self, CustomTable, quote_ident};

/// The most bytes of cells read for one look at a table.
const MAX_LOOK_BYTES: usize = 8 * 1024 * 1024;
/// The most words a search of a table goes by.
const MAX_WORDS: usize = 8;

/// All a memory holds, now or in a backup.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryContents {
    /// Oldest first.
    pub notes: Vec<Note>,
    pub states: Vec<StateEntry>,
    pub projects: Vec<Project>,
    pub tables: Vec<TableContents>,
}

/// A table Tasuke made, and a figure that's the same for the same contents
/// (only within one run of the program: it isn't for keeping).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableContents {
    pub table: CustomTable,
    pub digest: u64,
}

/// One value in a table.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    fn read(v: ValueRef<'_>) -> Cell {
        match v {
            ValueRef::Null => Cell::Null,
            ValueRef::Integer(i) => Cell::Integer(i),
            ValueRef::Real(f) => Cell::Real(f),
            ValueRef::Text(t) => Cell::Text(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Cell::Blob(b.to_vec()),
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Cell::Text(t) => t.len(),
            Cell::Blob(b) => b.len(),
            _ => 8,
        }
    }
}

impl ToSql for Cell {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(match self {
            Cell::Null => ValueRef::Null,
            Cell::Integer(i) => ValueRef::Integer(*i),
            Cell::Real(f) => ValueRef::Real(*f),
            Cell::Text(t) => ValueRef::Text(t.as_bytes()),
            Cell::Blob(b) => ValueRef::Blob(b),
        }))
    }
}

/// A row of a table, as many cells as the table has columns.
#[derive(Clone, Debug, PartialEq)]
pub struct TableRow {
    /// SQLite's own number for the row; none in a view or a table without.
    pub id: Option<i64>,
    pub cells: Vec<Cell>,
}

/// Which rows of a table to read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableLook {
    pub table: String,
    /// Only rows having each of these words somewhere.
    pub find: String,
    /// A column to go by, and whether ascending.
    pub sort: Option<(String, bool)>,
    pub limit: usize,
}

/// What a [`TableLook`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct TableRows {
    pub table: CustomTable,
    pub rows: Vec<TableRow>,
    /// How many rows there are with the words searched for; `rows` may be
    /// only the first of them.
    pub found: u64,
    /// Whether its rows can be changed one at a time.
    pub editable: bool,
    /// The column that is the row's own number, if there's one: which row it
    /// is goes by it, so it isn't for changing.
    pub number: Option<usize>,
}

/// Where the backup called `filename` is, if that's the name of one.
pub(crate) fn backup_path(backup_dir: &Path, filename: &str) -> Result<PathBuf, MemoryError> {
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
        || !filename.ends_with(".db")
    {
        return Err(MemoryError::Corrupt(format!("invalid snapshot filename {filename:?}")));
    }
    let path = backup_dir.join(filename);
    if path.is_file() { Ok(path) } else { Err(MemoryError::Corrupt(format!("snapshot {filename:?} not found"))) }
}

/// The memory at `path`, to read only.
pub(crate) fn open_live(path: &Path) -> Result<Connection, MemoryError> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(Duration::from_secs(2))?;
    memory_sql::harden_connection(&conn, true)?;
    Ok(conn)
}

/// A backup, to read only. `immutable` because a backup never changes once
/// it's made, and says it's in WAL mode as the memory is: opened plainly,
/// SQLite would leave `-wal` and `-shm` files beside it.
pub(crate) fn open_backup(path: &Path) -> Result<Connection, MemoryError> {
    let mut uri = String::from("file:");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri.push_str("?immutable=1");
    let flags =
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(uri, flags)?;
    memory_sql::harden_connection(&conn, true)?;
    Ok(conn)
}

/// All that's in the memory `conn` is open on, from any version of Tasuke.
pub(crate) fn contents(conn: &Connection) -> Result<MemoryContents, MemoryError> {
    Ok(MemoryContents {
        notes: crate::memory::read_notes(conn)?,
        states: crate::memory::read_states(conn)?,
        projects: crate::memory::read_projects(conn)?,
        tables: tables(conn)?,
    })
}

/// The tables Tasuke made, with a figure for what's in each.
pub(crate) fn tables(conn: &Connection) -> Result<Vec<TableContents>, MemoryError> {
    let list = memory_sql::list_custom_tables(conn)?;
    Ok(list
        .into_iter()
        .map(|table| {
            let digest = digest(conn, &table).unwrap_or(table.row_count);
            TableContents { table, digest }
        })
        .collect())
}

fn digest(conn: &Connection, table: &CustomTable) -> Result<u64, MemoryError> {
    let mut h = DefaultHasher::new();
    // What a view shows follows from the tables; what it is, is its words.
    if table.kind == "view" {
        let sql: String =
            conn.query_row("SELECT COALESCE(sql, '') FROM sqlite_master WHERE name = ?1", [&table.name], |r| r.get(0))?;
        sql.hash(&mut h);
        return Ok(h.finish());
    }
    memory_sql::install_timeout_handler(conn, memory_sql::SQL_TIMEOUT)?;
    let read: Result<u64, MemoryError> = (|| {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {}", quote_ident(&table.name)))?;
        stmt.column_names().hash(&mut h);
        let columns = stmt.column_count();
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            for i in 0..columns {
                match r.get_ref(i)? {
                    ValueRef::Null => 0u8.hash(&mut h),
                    ValueRef::Integer(v) => (1u8, v).hash(&mut h),
                    ValueRef::Real(v) => (2u8, v.to_bits()).hash(&mut h),
                    ValueRef::Text(v) => (3u8, v).hash(&mut h),
                    ValueRef::Blob(v) => (4u8, v).hash(&mut h),
                }
            }
        }
        Ok(h.finish())
    })();
    memory_sql::clear_progress_handler(conn);
    read
}

/// The table called `name`, if it's one Tasuke made.
fn custom_table(conn: &Connection, name: &str) -> Result<CustomTable, MemoryError> {
    memory_sql::list_custom_tables(conn)?
        .into_iter()
        .find(|t| t.name == name)
        .ok_or(MemoryError::NotThere("the table"))
}

/// What `table` calls SQLite's number for a row: a column of its own may
/// have taken the usual name, and some tables have no number at all.
fn row_id(conn: &Connection, table: &CustomTable) -> Option<&'static str> {
    if table.kind != "table" {
        return None;
    }
    let name = ["rowid", "_rowid_", "oid"]
        .into_iter()
        .find(|n| !table.columns.iter().any(|c| c.eq_ignore_ascii_case(n)))?;
    conn.prepare(&format!("SELECT {name} FROM {}", quote_ident(&table.name))).is_ok().then_some(name)
}

/// Which column is SQLite's number for the row under another name: the only
/// one in the primary key, and declared an INTEGER.
fn own_number(conn: &Connection, table: &CustomTable) -> Result<Option<usize>, MemoryError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({})", quote_ident(&table.name)))?;
    let columns = stmt.query_map([], |r| Ok((r.get::<_, String>(2)?, r.get::<_, i64>(5)?)))?;
    let columns = columns.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut keys = columns.iter().enumerate().filter(|(_, (_, key))| *key > 0);
    Ok(match (keys.next(), keys.next()) {
        (Some((i, (kind, _))), None) if kind.eq_ignore_ascii_case("INTEGER") => Some(i),
        _ => None,
    })
}

/// The rows a look asks for.
pub(crate) fn rows(conn: &Connection, look: &TableLook) -> Result<TableRows, MemoryError> {
    let table = custom_table(conn, &look.table)?;
    let name = quote_ident(&table.name);
    let columns: Vec<String> = table.columns.iter().map(|c| quote_ident(c)).collect();
    let id = row_id(conn, &table);
    let words: Vec<String> = look
        .find
        .split_whitespace()
        .take(MAX_WORDS)
        .map(|w| format!("%{}%", w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")))
        .collect();
    let filter = if words.is_empty() || columns.is_empty() {
        String::new()
    } else {
        let all = format!("concat_ws(char(31), {})", columns.join(", "));
        let each: Vec<String> = (1..=words.len()).map(|i| format!("{all} LIKE ?{i} ESCAPE '\\'")).collect();
        format!(" WHERE {}", each.join(" AND "))
    };
    let words = if filter.is_empty() { Vec::new() } else { words };
    let order = match &look.sort {
        Some((c, ascending)) if table.columns.contains(c) => {
            format!(" ORDER BY {} {}", quote_ident(c), if *ascending { "ASC" } else { "DESC" })
        }
        _ => String::new(),
    };
    memory_sql::install_timeout_handler(conn, memory_sql::SQL_TIMEOUT)?;
    let read: Result<(Vec<TableRow>, u64), MemoryError> = (|| {
        let found: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM {name}{filter}"), params_from_iter(&words), |r| r.get(0))?;
        let picked = std::iter::once(id.unwrap_or("NULL").to_owned()).chain(columns.iter().cloned());
        let sql = format!(
            "SELECT {} FROM {name}{filter}{order} LIMIT {}",
            picked.collect::<Vec<_>>().join(", "),
            look.limit.max(1)
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut got = stmt.query(params_from_iter(&words))?;
        let (mut rows, mut bytes) = (Vec::new(), 0);
        while let Some(r) = got.next()? {
            let cells: Vec<Cell> =
                (1..=columns.len()).map(|i| r.get_ref(i).map(Cell::read)).collect::<rusqlite::Result<_>>()?;
            bytes += cells.iter().map(Cell::bytes).sum::<usize>();
            rows.push(TableRow { id: r.get(0)?, cells });
            if bytes > MAX_LOOK_BYTES {
                break;
            }
        }
        Ok((rows, found.max(0) as u64))
    })();
    memory_sql::clear_progress_handler(conn);
    let (rows, found) = read?;
    let number = if id.is_some() { own_number(conn, &table)? } else { None };
    Ok(TableRows { table, rows, found, editable: id.is_some(), number })
}

/// The table and its name for a row's number, for changing one row.
fn editable(conn: &Connection, name: &str) -> Result<(CustomTable, &'static str), MemoryError> {
    if memory_sql::is_protected_table(name) {
        return Err(MemoryError::NotThere("the table"));
    }
    memory_sql::harden_connection(conn, false)?;
    let table = custom_table(conn, name)?;
    let id = row_id(conn, &table).ok_or(MemoryError::NotThere("a row to change in it"))?;
    Ok((table, id))
}

/// Change some columns of one row.
pub(crate) fn edit_row(
    conn: &mut Connection,
    name: &str,
    row: i64,
    changes: &[(String, Cell)],
) -> Result<(), MemoryError> {
    let (table, id) = editable(conn, name)?;
    if changes.is_empty() {
        return Ok(());
    }
    if changes.iter().any(|(c, _)| !table.columns.contains(c)) {
        return Err(MemoryError::NotThere("the column"));
    }
    let set: Vec<String> =
        changes.iter().enumerate().map(|(i, (c, _))| format!("{} = ?{}", quote_ident(c), i + 1)).collect();
    let sql = format!("UPDATE {} SET {} WHERE {id} = ?{}", quote_ident(name), set.join(", "), changes.len() + 1);
    let number = Cell::Integer(row);
    let tx = conn.transaction()?;
    let n = tx.execute(&sql, params_from_iter(changes.iter().map(|(_, v)| v).chain([&number])))?;
    if n == 0 {
        return Err(MemoryError::NotThere("the row"));
    }
    memory_sql::record_audit(&tx, "edit_row", &format!("{sql} [{row}]"), n as i64, None)?;
    Ok(tx.commit()?)
}

/// Delete one row, and give it back so it can be put back.
pub(crate) fn delete_row(conn: &mut Connection, name: &str, row: i64) -> Result<TableRow, MemoryError> {
    let (table, id) = editable(conn, name)?;
    let columns: Vec<String> = table.columns.iter().map(|c| quote_ident(c)).collect();
    let tx = conn.transaction()?;
    let cells = tx
        .query_row(
            &format!("SELECT {} FROM {} WHERE {id} = ?1", columns.join(", "), quote_ident(name)),
            [row],
            |r| (0..columns.len()).map(|i| r.get_ref(i).map(Cell::read)).collect::<rusqlite::Result<Vec<_>>>(),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => MemoryError::NotThere("the row"),
            e => e.into(),
        })?;
    let sql = format!("DELETE FROM {} WHERE {id} = ?1", quote_ident(name));
    let n = tx.execute(&sql, [row])?;
    memory_sql::record_audit(&tx, "delete_row", &format!("{sql} [{row}]"), n as i64, None)?;
    tx.commit()?;
    Ok(TableRow { id: Some(row), cells })
}

/// Put back a row [`delete_row`] gave, under its number.
pub(crate) fn put_row_back(conn: &mut Connection, name: &str, row: &TableRow) -> Result<(), MemoryError> {
    let (table, id) = editable(conn, name)?;
    let number = row.id.ok_or(MemoryError::NotThere("the row"))?;
    if row.cells.len() != table.columns.len() {
        return Err(MemoryError::NotThere("the column"));
    }
    let number = Cell::Integer(number);
    let columns = std::iter::once(id.to_owned()).chain(table.columns.iter().map(|c| quote_ident(c)));
    let places: Vec<String> = (1..=table.columns.len() + 1).map(|i| format!("?{i}")).collect();
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        quote_ident(name),
        columns.collect::<Vec<_>>().join(", "),
        places.join(", ")
    );
    let tx = conn.transaction()?;
    tx.execute(&sql, params_from_iter(std::iter::once(&number).chain(&row.cells)))?;
    memory_sql::record_audit(&tx, "put_row_back", &sql, 1, None)?;
    Ok(tx.commit()?)
}

/// Put the table called `name` as it is in the backup `then`, with its indexes, where
/// the one here is, or where there's none.
pub(crate) fn bring_back_table(conn: &mut Connection, then: &Connection, name: &str) -> Result<(), MemoryError> {
    let table = custom_table(then, name)?;
    let made: String =
        then.query_row("SELECT sql FROM sqlite_master WHERE name = ?1 AND type IN ('table', 'view')", [name], |r| {
            r.get(0)
        })?;
    let indexes: Vec<String> = then
        .prepare("SELECT sql FROM sqlite_master WHERE tbl_name = ?1 AND type = 'index' AND sql IS NOT NULL")?
        .query_map([name], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let id = if table.kind == "fts5" { Some("rowid") } else { row_id(then, &table) };
    let columns: Vec<String> =
        id.map(str::to_owned).into_iter().chain(table.columns.iter().map(|c| quote_ident(c))).collect();

    memory_sql::harden_connection(conn, false)?;
    // Taking the table here away mustn't take the rows that refer to it in
    // others: it's about to be back.
    conn.pragma_update(None, "foreign_keys", false)?;
    let done: Result<(), MemoryError> = (|| {
        let tx = conn.transaction()?;
        if let Ok(here) = custom_table(&tx, name) {
            let kind = if here.kind == "view" { "VIEW" } else { "TABLE" };
            tx.execute(&format!("DROP {kind} {}", quote_ident(name)), [])?;
        }
        tx.execute(&made, [])?;
        if table.kind != "view" {
            let places: Vec<String> = (1..=columns.len()).map(|i| format!("?{i}")).collect();
            let (quoted, columns_) = (quote_ident(name), columns.join(", "));
            let mut put = tx.prepare(&format!("INSERT INTO {quoted} ({columns_}) VALUES ({})", places.join(", ")))?;
            let mut read = then.prepare(&format!("SELECT {columns_} FROM {quoted}"))?;
            let mut rows = read.query([])?;
            while let Some(r) = rows.next()? {
                let cells: Vec<Cell> =
                    (0..columns.len()).map(|i| r.get_ref(i).map(Cell::read)).collect::<rusqlite::Result<_>>()?;
                put.execute(params_from_iter(&cells))?;
            }
        }
        for index in &indexes {
            tx.execute(index, [])?;
        }
        memory_sql::record_audit(&tx, "bring_back_table", name, table.row_count as i64, None)?;
        Ok(tx.commit()?)
    })();
    conn.pragma_update(None, "foreign_keys", true)?;
    done
}
