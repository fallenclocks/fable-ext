//! Shows the game changed values in its own database, without changing the database.
//!
//! SQLite looks for a table among a connection's temporary tables first. So just before the
//! game first reads a table that a mod changes, the layer puts a temporary copy of it, with the
//! new values, on the game's connection. The game's own queries then read the copy. The copy
//! lives in memory, keeps every row number, index and rule of the original, and goes away with
//! the connection. The file is never written.
//!
//! A write by the game would land in the copy and be lost. So the layer removes the copy just
//! before such a write runs, and leaves that connection alone from then on.

use core::ffi::{c_char, c_int, c_void};
use std::cell::Cell as Flag;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use fablex_bridge_api::VPath;
use fablex_scene::PatchPlan;
use rusqlite::types::Value;

use super::api::{text, Conn, Db, ExecCallback, Locked, SqliteApi, Stmt};
use super::listing::{self, Database};
use super::plan::{database_plans, Cell, DatabasePlan, Event};

/// Largest table that is copied, in rows. A copy is made while the game waits.
pub const MAX_ROWS: usize = 200_000;
/// Largest amount of table data that is copied for one database.
pub const MAX_BYTES: usize = 64 << 20;
/// How often a database that cannot be changed yet is tried again.
const MAX_ATTEMPTS: u32 = 6;
/// Events kept when nothing reads them.
const MAX_EVENTS: usize = 256;

thread_local! {
    /// Set while the layer itself uses SQLite on this thread.
    static INSIDE: Flag<bool> = const { Flag::new(false) };
}

struct Inside;

impl Inside {
    fn enter() -> Option<Self> {
        INSIDE.with(|f| !f.replace(true)).then_some(Self)
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        INSIDE.with(|f| f.set(false));
    }
}

#[derive(Debug, Default)]
struct Plans {
    generation: u64,
    databases: Vec<DatabasePlan>,
}

impl Plans {
    fn tables(&self) -> impl Iterator<Item = &str> {
        self.databases
            .iter()
            .flat_map(|d| d.tables.iter().map(String::as_str))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Status {
    /// Nothing was copied yet.
    #[default]
    Waiting,
    /// This connection has none of the patched databases open.
    Unrelated,
    /// The copies are in place.
    Copied,
    /// The game writes to a copied table, so the layer stays out.
    Written,
    /// The database cannot be changed.
    Refused,
}

#[derive(Debug, Clone, Default)]
struct Connection {
    generation: u64,
    status: Status,
    /// Tables that have, or had, a copy.
    copies: Vec<String>,
    attempts: u32,
    /// Reads of a patched table to let pass before the next attempt.
    skip: u32,
    told_waiting: bool,
    /// Queries started, counted while listing is on.
    queries: u64,
    /// The databases that were listed, with the version of their tables.
    listed: Vec<(String, i64)>,
}

#[derive(Default)]
struct State {
    plans: Arc<Plans>,
    connections: HashMap<usize, Connection>,
    events: Vec<Event>,
    /// The game's databases by target, and whether they changed since the last look.
    databases: BTreeMap<String, Database>,
    new_databases: bool,
}

/// The layer over the databases of one SQLite library.
pub struct Layer {
    api: SqliteApi,
    // Never held while SQLite runs: a thread can hold a connection's lock and wait for this one.
    state: Mutex<State>,
    lists: AtomicBool,
}

impl std::fmt::Debug for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Layer")
    }
}

impl Layer {
    /// A layer with nothing to change yet. `api.step`, `exec` and the two `close` functions must
    /// be the originals, not the hooks that call this layer.
    #[must_use]
    pub fn new(api: SqliteApi) -> Self {
        Self {
            api,
            state: Mutex::default(),
            lists: AtomicBool::new(false),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Replaces what the mods want changed. Each connection follows at its next query. An empty
    /// set gives the game its own values back.
    pub fn set_plans(&self, plans: &BTreeMap<VPath, PatchPlan>) {
        let (databases, events) = database_plans(plans);
        let mut state = self.state();
        state.plans = Arc::new(Plans {
            generation: state.plans.generation + 1,
            databases,
        });
        push_events(&mut state, events);
    }

    /// Switches on or off that the names of the game's tables and columns are noted. Off forgets
    /// what was noted, so that a later start lists everything again.
    pub fn set_listing(&self, on: bool) {
        self.lists.store(on, Ordering::Relaxed);
        if !on {
            let mut state = self.state();
            state.databases.clear();
            state.new_databases = false;
            for known in state.connections.values_mut() {
                known.queries = 0;
                known.listed.clear();
            }
        }
    }

    /// Every database noted so far, and whether one is new since the last call.
    pub fn databases(&self) -> (bool, Vec<Database>) {
        let mut state = self.state();
        let new = std::mem::take(&mut state.new_databases);
        (new, state.databases.values().cloned().collect())
    }

    /// Notes the tables of `db`, which the game is about to read, so it is open and unlocked.
    /// Looks at the 1st, 2nd, 4th, 8th, … query, because a game can add tables later.
    ///
    /// # Safety
    /// `db` must be an open connection of this library.
    unsafe fn list(&self, db: Db) {
        let known = {
            let mut state = self.state();
            let known = state.connections.entry(db as usize).or_default();
            known.queries += 1;
            if !known.queries.is_power_of_two() {
                return;
            }
            known.listed.clone()
        };
        let Some(_inside) = Inside::enter() else {
            return;
        };
        // SAFETY: `db` is open, and stays locked until the end of this function.
        let (_locked, conn) = unsafe { (Locked::new(&self.api, db), Conn::new(&self.api, db)) };
        // The game's own query reports what is wrong with the database, if anything.
        let Ok(Some((listed, found))) = listing::read(conn, &known) else {
            return;
        };
        let mut state = self.state();
        if let Some(known) = state.connections.get_mut(&(db as usize)) {
            known.listed = listed;
        }
        for database in found {
            let old = state.databases.get(&database.target);
            // An empty database in memory must not hide one with tables.
            if old != Some(&database) && !(old.is_some() && database.tables.is_empty()) {
                state.databases.insert(database.target.clone(), database);
                state.new_databases = true;
            }
        }
    }

    /// Takes what there is to log.
    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut self.state().events)
    }

    /// The game is about to call `sqlite3_step(stmt)`.
    ///
    /// # Safety
    /// `stmt` must be what the game passes: null, or a live statement of this library.
    pub unsafe fn before_step(&self, stmt: Stmt) {
        if stmt.is_null() || INSIDE.with(Flag::get) {
            return;
        }
        // SAFETY: `stmt` is live. A running statement only moves to its next row.
        let db = unsafe {
            if (self.api.stmt_busy)(stmt) != 0 {
                return;
            }
            (self.api.db_handle)(stmt)
        };
        // SAFETY: `stmt` is live, and so is its connection `db`.
        unsafe {
            let writes = (self.api.stmt_readonly)(stmt) == 0;
            // Only before a query: an encrypted database must get its key before it is read.
            if self.lists.load(Ordering::Relaxed)
                && !db.is_null()
                && text((self.api.sql)(stmt)).is_some_and(is_query)
            {
                self.list(db);
            }
            self.before(db, writes, || text((self.api.sql)(stmt)));
        }
    }

    /// The game is about to call `sqlite3_exec(db, sql, …)`. SQLite may run the statements
    /// inside without the exported `sqlite3_step`.
    ///
    /// # Safety
    /// `db` and `sql` must be what the game passes.
    pub unsafe fn before_exec(&self, db: Db, sql: *const c_char) {
        if INSIDE.with(Flag::get) {
            return;
        }
        // SAFETY: `sql` is null or a C text of the caller; `db` is its open connection.
        unsafe {
            let sql = text(sql);
            self.before(db, sql.is_some_and(may_write), || sql);
        }
    }

    /// The game is about to close `db`. Its address can belong to another connection as soon as
    /// it is closed, so what is known about it goes first. Pass the result to [`Self::not_closed`]
    /// when closing failed.
    pub fn before_close(&self, db: Db) -> Forgotten {
        Forgotten(self.state().connections.remove(&(db as usize)))
    }

    /// `db` stays open after all, because the game still has statements on it.
    pub fn not_closed(&self, db: Db, known: Forgotten) {
        if let Some(known) = known.0 {
            self.state().connections.insert(db as usize, known);
        }
    }

    fn known(&self, db: Db) -> (Arc<Plans>, Connection) {
        let state = self.state();
        let known = state.connections.get(&(db as usize));
        (Arc::clone(&state.plans), known.cloned().unwrap_or_default())
    }

    fn remember(&self, db: Db, connection: Connection, events: Vec<Event>) {
        let mut state = self.state();
        state.connections.insert(db as usize, connection);
        push_events(&mut state, events);
    }

    /// # Safety
    /// `db` must be null or an open connection of this library.
    unsafe fn before<'s>(&self, db: Db, writes: bool, sql: impl FnOnce() -> Option<&'s str>) {
        if db.is_null() {
            return;
        }
        let (plans, known) = self.known(db);
        if known.copies.is_empty() && plans.databases.is_empty() {
            return;
        }
        let current = known.generation == plans.generation;
        let sql = sql();
        let attaches = sql.is_some_and(changes_databases)
            && (known.status != Status::Waiting || known.skip > 0);
        let settled = matches!(known.status, Status::Copied | Status::Refused);
        if current && settled && !writes && !attaches {
            return;
        }
        let on_copy = touches(sql, writes, known.copies.iter().map(String::as_str));
        // Looking a table up in the list of tables is not reading it.
        let on_patched =
            sql.is_some_and(|s| !lists_tables(s)) && touches(sql, writes, plans.tables());
        let hides_write = writes && on_copy;
        let advances = on_patched && known.status == Status::Waiting;
        let outdated = !current && (on_copy || on_patched);
        if !(attaches || hides_write || advances || outdated) {
            return;
        }
        let Some(_inside) = Inside::enter() else {
            return;
        };
        // SAFETY: `db` is open, and stays locked until the end of this function.
        let (_locked, conn) = unsafe { (Locked::new(&self.api, db), Conn::new(&self.api, db)) };
        // Another thread may have been here while this one waited for the lock.
        let (plans, known) = self.known(db);
        let mut now = known;
        let mut events = Vec::new();
        if attaches {
            // The list of databases changes, so look again afterwards.
            if remove_copies(conn, &now.copies).is_ok() {
                now = Connection::default();
            }
        } else if hides_write {
            make_way(conn, &mut now, &mut events);
        } else {
            if now.generation != plans.generation {
                if !now.copies.is_empty() {
                    if !conn.autocommit() || conn.busy() || now.status == Status::Written {
                        return;
                    }
                    if remove_copies(conn, &now.copies).is_err() {
                        return;
                    }
                    if plans.databases.is_empty() {
                        events.push(Event::info(
                            "The game reads its own database values again".to_owned(),
                        ));
                    }
                }
                now = Connection {
                    generation: plans.generation,
                    ..Connection::default()
                };
            }
            // The game's own write goes to the original. There is no copy it could miss.
            if on_patched && !writes && now.status == Status::Waiting {
                advance(conn, &plans, &mut now, sql.unwrap_or(""), &mut events);
            }
        }
        self.remember(db, now, events);
    }

    /// The hook on `sqlite3_step`.
    ///
    /// # Safety
    /// See [`Self::before_step`].
    pub unsafe fn step(&self, stmt: Stmt) -> c_int {
        // SAFETY: The caller's promise.
        guarded(|| unsafe { self.before_step(stmt) });
        // SAFETY: The original function with the game's own argument.
        unsafe { (self.api.step)(stmt) }
    }

    /// The hook on `sqlite3_exec`.
    ///
    /// # Safety
    /// Takes exactly what the game passed.
    pub unsafe fn exec(
        &self,
        db: Db,
        sql: *const c_char,
        callback: ExecCallback,
        argument: *mut c_void,
        message: *mut *mut c_char,
    ) -> c_int {
        // SAFETY: The caller's promise.
        guarded(|| unsafe { self.before_exec(db, sql) });
        // SAFETY: The original function with the game's own arguments.
        unsafe { (self.api.exec)(db, sql, callback, argument, message) }
    }

    /// The hook on `sqlite3_close` and, with `v2`, `sqlite3_close_v2`.
    ///
    /// # Safety
    /// `db` must be what the game passed.
    pub unsafe fn close(&self, db: Db, v2: bool) -> c_int {
        let mut known = Forgotten(None);
        guarded(|| known = self.before_close(db));
        // SAFETY: The original function with the game's own argument.
        let rc = unsafe {
            if v2 {
                (self.api.close_v2)(db)
            } else {
                (self.api.close)(db)
            }
        };
        if rc != 0 {
            guarded(|| self.not_closed(db, known));
        }
        rc
    }
}

/// What [`Layer::before_close`] knew about a connection.
#[derive(Debug)]
pub struct Forgotten(Option<Connection>);

/// A mistake in the layer must not reach the game: it then simply reads its own values.
fn guarded(work: impl FnOnce()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
}

fn push_events(state: &mut State, events: Vec<Event>) {
    let room = MAX_EVENTS.saturating_sub(state.events.len());
    state.events.extend(events.into_iter().take(room));
}

/// Removes the copies, so a write of the game reaches the original.
fn make_way(conn: Conn<'_>, now: &mut Connection, events: &mut Vec<Event>) {
    // A rollback by the game can bring removed copies back, so this looks every time.
    let removed = remove_copies(conn, &now.copies);
    if now.status != Status::Written {
        let tables = now.copies.join(", ");
        events.push(match &removed {
            Ok(()) => Event::unchanged(
                format!(
                    "The game writes to a database table that mods change ({tables}). It has \
                     its own values back, so nothing it writes is lost"
                ),
                Vec::new(),
            ),
            Err(why) => Event::unchanged(
                format!(
                    "The game writes to a database table that mods change ({tables}), and the \
                     changed copy could not be removed: {why}. What it writes there is lost \
                     when the game closes"
                ),
                Vec::new(),
            ),
        });
    }
    now.status = Status::Written;
}

/// Makes the copies if this is a good moment.
fn advance(
    conn: Conn<'_>,
    plans: &Plans,
    now: &mut Connection,
    sql: &str,
    events: &mut Vec<Event>,
) {
    if now.skip > 0 {
        now.skip -= 1;
        return;
    }
    // Inside a transaction the game could roll the copies back, and a query part way through
    // its rows keeps SQLite from adding a table.
    if !conn.autocommit() || conn.busy() {
        if !now.told_waiting {
            now.told_waiting = true;
            events.push(Event::info(
                "The game reads a database table that mods change, inside a transaction or while \
                 another query runs. The changes follow at the next free moment"
                    .to_owned(),
            ));
        }
        return;
    }
    let mut waiting = false;
    let found = match databases_for(conn, &plans.databases, &mut waiting) {
        Ok(found) => found,
        Err(why) => return retry(now, &plans.databases, &why, events),
    };
    if found.is_empty() {
        if !waiting {
            now.status = Status::Unrelated;
        }
        return;
    }
    for (schema, plan) in found {
        let started = Instant::now();
        match copy_tables(conn, &schema, plan, sql) {
            Ok(done) => {
                events.extend(done.events);
                if done.copies.is_empty() {
                    continue;
                }
                events.push(Event::info(format!(
                    "Changed {} values in {} for the game, in {} ms. The file itself is unchanged",
                    done.cells,
                    plan.target,
                    started.elapsed().as_millis()
                )));
                now.copies.extend(done.copies);
            }
            Err(why) => retry(now, std::slice::from_ref(plan), &why, events),
        }
    }
    if !now.copies.is_empty() {
        now.status = Status::Copied;
    } else if now.attempts == 0 {
        now.status = Status::Refused; // Nothing in the plans fits, and the events say why.
    }
}

/// Lets some reads pass and then tries again: the file may be locked, or not filled yet.
fn retry(now: &mut Connection, plans: &[DatabasePlan], why: &str, events: &mut Vec<Event>) {
    now.attempts += 1;
    now.skip = 1 << now.attempts;
    if now.attempts == 1 || now.attempts == MAX_ATTEMPTS {
        for plan in plans {
            let more = if now.attempts == 1 {
                ". Trying again later"
            } else {
                ""
            };
            events.push(Event::unchanged(
                format!("'{}' cannot be changed: {why}{more}", plan.target),
                plan.mods.clone(),
            ));
        }
    }
    if now.attempts >= MAX_ATTEMPTS {
        now.status = Status::Refused;
    }
}

/// The plans for the databases `conn` has open, each with the name of its database there.
/// `waiting` is set when a database without a file does not have the tables yet.
fn databases_for<'p>(
    conn: Conn<'_>,
    plans: &'p [DatabasePlan],
    waiting: &mut bool,
) -> Result<Vec<(String, &'p DatabasePlan)>, String> {
    let mut open = Vec::new();
    for row in conn.rows("PRAGMA database_list", &[])? {
        if let [_, Value::Text(name), file] = row.as_slice() {
            let file = match file {
                Value::Text(file) => file.as_str(),
                _ => "",
            };
            if name != "temp" {
                open.push((name.clone(), file.to_owned()));
            }
        }
    }
    let mut found = Vec::new();
    for plan in plans {
        if let Some((name, _)) = open.iter().find(|(_, file)| plan.is_for(file)) {
            found.push((name.clone(), plan));
            continue;
        }
        // A game can load the file into memory first. Then only the tables tell.
        for (name, _) in open.iter().filter(|(_, file)| file.is_empty()) {
            let mut all = true;
            for table in &plan.tables {
                all &= !table_sql(conn, name, table)?.is_empty();
            }
            if all {
                found.push((name.clone(), plan));
                break;
            }
            *waiting = true;
        }
    }
    Ok(found)
}

struct Copies {
    copies: Vec<String>,
    cells: usize,
    events: Vec<Event>,
}

/// Copies every table of `plan` with the new values, or changes nothing at all.
fn copy_tables(
    conn: Conn<'_>,
    schema: &str,
    plan: &DatabasePlan,
    sql: &str,
) -> Result<Copies, String> {
    // Changing this setting deletes temporary tables, so not when the game has its own.
    if conn
        .rows("SELECT 1 FROM sqlite_temp_master LIMIT 1", &[])?
        .is_empty()
    {
        conn.run("PRAGMA temp_store = MEMORY")?;
    }
    conn.run("BEGIN")?;
    let done = copy_in_transaction(conn, schema, plan, sql)
        .and_then(|done| conn.run("COMMIT").map(|_| done));
    if done.is_err() {
        let _ = conn.run("ROLLBACK");
    }
    done
}

fn copy_in_transaction(
    conn: Conn<'_>,
    schema: &str,
    plan: &DatabasePlan,
    sql: &str,
) -> Result<Copies, String> {
    let mirror = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
    mirror
        .execute_batch("PRAGMA ignore_check_constraints = ON; PRAGMA foreign_keys = OFF; BEGIN")
        .map_err(|e| e.to_string())?;
    let mut room = MAX_BYTES;
    let mut tables = Vec::new();
    for table in &plan.tables {
        if !conn
            .rows(
                "SELECT 1 FROM sqlite_temp_master WHERE name = ?1 COLLATE NOCASE",
                &[Value::Text(table.clone())],
            )?
            .is_empty()
        {
            return Err(format!(
                "the game has a temporary table '{table}' of its own"
            ));
        }
        let table = Table::read(conn, schema, table)?;
        table.fill_mirror(conn, schema, &mirror, &mut room)?;
        tables.push(table);
    }
    let (cells, mut events) = plan.compile(&mirror);
    drop(mirror);
    let mut copies = Vec::new();
    for table in &tables {
        let mine: Vec<&Cell> = cells.iter().filter(|c| c.table == table.name).collect();
        if mine.is_empty() {
            continue;
        }
        table.copy(conn, schema, &mine)?;
        events.extend(table.blind_spots(conn, schema, &plan.mods, sql)?);
        copies.push(table.name.clone());
    }
    Ok(Copies {
        copies,
        cells: cells.len(),
        events,
    })
}

/// One of the game's tables.
pub(super) struct Table {
    name: String,
    /// `CREATE TABLE` without those two words.
    definition: String,
    /// Columns that hold data, in quotes. Computed ones fill themselves.
    columns: String,
}

impl Table {
    pub(super) fn read(conn: Conn<'_>, schema: &str, name: &str) -> Result<Self, String> {
        let sql = table_sql(conn, schema, name)?;
        let Some(definition) = sql.strip_prefix("CREATE TABLE ") else {
            return Err(if sql.is_empty() {
                format!("it has no table '{name}'")
            } else {
                format!("'{name}' is not a plain table")
            });
        };
        let (at, table) = (quoted(schema), quoted(name));
        // The copy cannot be linked to the tables the original is linked to, and SQLite would
        // then reject the game's next write to it.
        if conn.rows("PRAGMA foreign_keys", &[])? == [[Value::Integer(1)]]
            && !conn
                .rows(&format!("PRAGMA {at}.foreign_key_list({table})"), &[])?
                .is_empty()
        {
            return Err(format!(
                "'{name}' is linked to other tables, and the game has SQLite check that"
            ));
        }
        // SQLite before 3.26 does not know `table_xinfo`, nor computed columns.
        let mut info = conn.rows(&format!("PRAGMA {at}.table_xinfo({table})"), &[])?;
        if info.is_empty() {
            info = conn.rows(&format!("PRAGMA {at}.table_info({table})"), &[])?;
        }
        let mut columns = Vec::new();
        for column in &info {
            let Some(Value::Text(column_name)) = column.get(1) else {
                return Err(format!("the columns of '{name}' cannot be read"));
            };
            if ["rowid", "oid", "_rowid_"].contains(&column_name.to_lowercase().as_str()) {
                return Err(format!("'{name}' has a column named '{column_name}'"));
            }
            if matches!(column.get(6), None | Some(Value::Integer(0))) {
                columns.push(quoted(column_name));
            }
        }
        // Fails for a table without row numbers, which cannot be addressed.
        conn.prepare(&format!("SELECT rowid FROM {at}.{table}"))
            .map_err(|why| format!("'{name}' has no row numbers ({why})"))?;
        Ok(Self {
            name: name.to_owned(),
            definition: definition.to_owned(),
            columns: columns.join(", "),
        })
    }

    /// Copies the rows into FableExt's own SQLite, where the patches are worked out.
    fn fill_mirror(
        &self,
        conn: Conn<'_>,
        schema: &str,
        mirror: &rusqlite::Connection,
        room: &mut usize,
    ) -> Result<(), String> {
        let name = &self.name;
        let not_readable = |e: rusqlite::Error| format!("'{name}' cannot be worked with ({e})");
        mirror
            .execute_batch(&format!("CREATE TABLE {}", self.definition))
            .map_err(not_readable)?;
        let (table, columns) = (quoted(name), &self.columns);
        let query = conn.prepare(&format!(
            "SELECT rowid, {columns} FROM {}.{table}",
            quoted(schema)
        ))?;
        let mut insert = None;
        let mut rows = 0;
        while query.next()? {
            let row = query.row();
            rows += 1;
            let bytes: usize = row
                .iter()
                .map(|v| match v {
                    Value::Text(v) => v.len() + 8,
                    Value::Blob(v) => v.len() + 8,
                    _ => 8,
                })
                .sum();
            if rows > MAX_ROWS || bytes > *room {
                return Err(format!(
                    "'{name}' is too large to copy while the game runs (the limits are {MAX_ROWS} \
                     rows and {} MB)",
                    MAX_BYTES >> 20
                ));
            }
            *room -= bytes;
            let insert = match &mut insert {
                Some(insert) => insert,
                none => {
                    let places = vec!["?"; row.len()].join(", ");
                    none.insert(
                        mirror
                            .prepare(&format!(
                                "INSERT INTO {table} (rowid, {columns}) VALUES ({places})"
                            ))
                            .map_err(not_readable)?,
                    )
                }
            };
            insert
                .execute(rusqlite::params_from_iter(row))
                .map_err(not_readable)?;
        }
        Ok(())
    }

    /// Makes the temporary copy with its new values and its indexes.
    fn copy(&self, conn: Conn<'_>, schema: &str, cells: &[&Cell]) -> Result<(), String> {
        let (at, table, columns) = (quoted(schema), quoted(&self.name), &self.columns);
        conn.run(&format!("CREATE TEMP TABLE {}", self.definition))?;
        conn.run(&format!(
            "INSERT INTO temp.{table} (rowid, {columns}) SELECT rowid, {columns} FROM {at}.{table}"
        ))?;
        for cell in cells {
            let column = quoted(&cell.column);
            let values = [cell.value.clone(), Value::Integer(cell.rowid)];
            let changed = conn
                .prepare(&format!(
                    "UPDATE OR ABORT temp.{table} SET {column} = ?1 WHERE rowid = ?2"
                ))?
                .run(&values)?;
            // The column can turn a value into another type, or be the row number itself.
            let kept = conn.rows(
                &format!(
                    "SELECT 1 FROM temp.{table} WHERE rowid = ?2 AND typeof({column}) = typeof(?1) \
                     AND {column} COLLATE BINARY IS ?1"
                ),
                &values,
            )?;
            if changed != 1 || kept.len() != 1 {
                return Err(format!(
                    "'{}.{}' does not take the new value",
                    self.name, cell.column
                ));
            }
        }
        // After the values, so each index is built once.
        for row in conn.rows(
            &format!(
                "SELECT sql FROM {at}.sqlite_master WHERE type = 'index' AND sql IS NOT NULL AND \
                 tbl_name = ?1 COLLATE NOCASE"
            ),
            &[Value::Text(self.name.clone())],
        )? {
            let [Value::Text(sql)] = row.as_slice() else {
                continue;
            };
            let temporary = ["CREATE INDEX ", "CREATE UNIQUE INDEX "]
                .iter()
                .find_map(|start| Some(format!("{start}temp.{}", sql.strip_prefix(start)?)))
                .ok_or_else(|| format!("an index of '{}' cannot be copied", self.name))?;
            conn.run(&temporary)?;
        }
        Ok(())
    }

    /// Ways to read the table that still give the game's own values.
    fn blind_spots(
        &self,
        conn: Conn<'_>,
        schema: &str,
        mods: &[String],
        sql: &str,
    ) -> Result<Vec<Event>, String> {
        let mut events = Vec::new();
        let mut views = Vec::new();
        for row in conn.rows(
            &format!(
                "SELECT name, sql FROM {}.sqlite_master WHERE type = 'view'",
                quoted(schema)
            ),
            &[],
        )? {
            if let [Value::Text(view), Value::Text(sql)] = row.as_slice() {
                if mentions(sql, &self.name) {
                    views.push(view.clone());
                }
            }
        }
        if !views.is_empty() {
            events.push(Event::unchanged(
                format!(
                    "The game's database also reads '{}' through {}, which keeps the game's own \
                     values",
                    self.name,
                    views.join(", ")
                ),
                mods.to_vec(),
            ));
        }
        if names_database(sql, schema, &self.name) {
            events.push(Event::unchanged(
                format!(
                    "The game asks for '{schema}.{}' by its full name, which keeps the game's own \
                     values",
                    self.name
                ),
                mods.to_vec(),
            ));
        }
        Ok(events)
    }
}

/// The text that created a table, or an empty one when there is no such table.
pub(super) fn table_sql(conn: Conn<'_>, schema: &str, table: &str) -> Result<String, String> {
    let rows = conn.rows(
        &format!(
            "SELECT sql FROM {}.sqlite_master WHERE type = 'table' AND name = ?1",
            quoted(schema)
        ),
        &[Value::Text(table.to_owned())],
    )?;
    Ok(
        match rows.into_iter().next().and_then(|r| r.into_iter().next()) {
            Some(Value::Text(sql)) => sql,
            _ => String::new(),
        },
    )
}

fn remove_copies(conn: Conn<'_>, tables: &[String]) -> Result<(), String> {
    for table in tables {
        conn.run(&format!("DROP TABLE IF EXISTS temp.{}", quoted(table)))?;
    }
    Ok(())
}

pub(super) fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// Where `name` stands as a whole word in `sql`, in any case.
fn find_name(sql: &str, name: &str) -> Option<usize> {
    let (sql, name) = (sql.as_bytes(), name.as_bytes());
    if name.is_empty() {
        return None;
    }
    sql.windows(name.len()).enumerate().find_map(|(at, word)| {
        let ends = |b: Option<&u8>| b.is_none_or(|b| !is_name_byte(*b));
        (word.eq_ignore_ascii_case(name)
            && ends(at.checked_sub(1).and_then(|i| sql.get(i)))
            && ends(sql.get(at + name.len())))
        .then_some(at)
    })
}

/// `true` when a statement uses one of `tables`. One without a text cannot be read, so it counts
/// when it can do harm.
fn touches<'t>(sql: Option<&str>, writes: bool, mut tables: impl Iterator<Item = &'t str>) -> bool {
    sql.map_or(writes, |sql| tables.any(|t| mentions(sql, t)))
}

fn mentions(sql: &str, name: &str) -> bool {
    find_name(sql, name).is_some()
}

/// `true` when `sql` asks for `schema.table`.
fn names_database(sql: &str, schema: &str, table: &str) -> bool {
    let Some(at) = find_name(sql, table) else {
        return false;
    };
    let quotes = ['"', '\'', '`', '[', ']'];
    let before = sql[..at].trim_end().trim_end_matches(quotes).trim_end();
    before.strip_suffix('.').is_some_and(|before| {
        let before = before.trim_end().trim_end_matches(quotes);
        before.len() >= schema.len()
            && before.is_char_boundary(before.len() - schema.len())
            && before[before.len() - schema.len()..].eq_ignore_ascii_case(schema)
    })
}

/// `true` when a text handed to `sqlite3_exec` may change rows or tables.
fn may_write(sql: &str) -> bool {
    [
        "INSERT", "UPDATE", "DELETE", "REPLACE", "DROP", "ALTER", "CREATE", "ATTACH", "DETACH",
    ]
    .iter()
    .any(|word| mentions(sql, word))
}

/// `true` for a statement that reads rows.
fn is_query(sql: &str) -> bool {
    let sql = sql.trim_start().as_bytes();
    let starts = |w: &[u8]| {
        sql.get(..w.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(w))
    };
    starts(b"SELECT") || starts(b"WITH")
}

/// `true` for a statement that opens or closes a database on the connection.
fn changes_databases(sql: &str) -> bool {
    let word = sql.trim_start().as_bytes().get(..6);
    word.is_some_and(|w| w.eq_ignore_ascii_case(b"ATTACH") || w.eq_ignore_ascii_case(b"DETACH"))
}

/// `true` for a statement that reads SQLite's own list of tables.
fn lists_tables(sql: &str) -> bool {
    mentions(sql, "sqlite_master") || mentions(sql, "sqlite_schema")
}
