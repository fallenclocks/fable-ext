//! The functions of the SQLite library inside the game, and small safe-to-use wrappers.
//!
//! The game's connections belong to the game's own copy of SQLite, so FableExt's bundled copy
//! must never touch them: the two do not share a memory layout. Everything here goes through
//! the game's functions, at the addresses `sledgehammer_scan::find_sqlite` found.

use core::ffi::{c_char, c_int, c_void, CStr};

use rusqlite::types::Value;
use sledgehammer_scan::SqliteLibrary;

/// `sqlite3 *`.
pub type Db = *mut c_void;
/// `sqlite3_stmt *`.
pub type Stmt = *mut c_void;
/// Callback argument of `sqlite3_exec`, passed through untouched.
pub type ExecCallback = *mut c_void;

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
/// `SQLITE_TRANSIENT`: SQLite makes its own copy of a bound text.
const TRANSIENT: isize = -1;

/// Places of `sqlite3_mutex_enter` and `sqlite3_mutex_leave` in SQLite's list of functions
/// (`sqlite3_api_routines`). New functions are only ever added at its end, so a place is fixed.
const MUTEX_ENTER_SLOT: usize = 131;
const MUTEX_LEAVE_SLOT: usize = 133;

macro_rules! sqlite_api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The SQLite functions the layer calls.
        #[derive(Clone, Copy)]
        pub struct SqliteApi {
            $(pub(super) $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            /// `None` when the library was built without locks.
            pub(super) mutex_enter: Option<unsafe extern "C" fn(*mut c_void)>,
            pub(super) mutex_leave: Option<unsafe extern "C" fn(*mut c_void)>,
        }

        impl SqliteApi {
            /// Reads the functions of `library`, found in a module loaded at `base`.
            ///
            /// # Errors
            /// Names the first function that this version or build of SQLite does not have.
            ///
            /// # Safety
            /// `library` must come from the module that is loaded at `base`, and that module
            /// must stay loaded.
            pub unsafe fn from_library(base: usize, library: &SqliteLibrary) -> Result<Self, String> {
                let lock = |slot: usize| {
                    let entry = (base + library.table.0 as usize) as *const usize;
                    // SAFETY: The list is inside the loaded module, and longer than `slot` in
                    // every version that has `stmt_busy`, which is asked for first.
                    unsafe { entry.add(slot).read_unaligned() }
                };
                let find = |name: &str| match name {
                    "mutex_enter" => Some(lock(MUTEX_ENTER_SLOT)),
                    "mutex_leave" => Some(lock(MUTEX_LEAVE_SLOT)),
                    _ => library.function(name).map(|rva| base + rva.0 as usize),
                };
                // SAFETY: Each address is the start of the named function in the loaded module.
                unsafe { Self::from_lookup(&find) }
                    .map_err(|why| format!("SQLite {}: {why}", library.version_text()))
            }

            /// Takes the address of each function from `find`, by its name without `sqlite3_`.
            ///
            /// # Errors
            /// Names the first function that `find` does not have.
            ///
            /// # Safety
            /// Every address must be the named function of one loaded SQLite library. Only
            /// `mutex_enter` and `mutex_leave` may be missing or 0.
            pub unsafe fn from_lookup(
                find: &dyn Fn(&str) -> Option<usize>,
            ) -> Result<Self, String> {
                let at = |name: &str| find(name).ok_or_else(|| format!("no sqlite3_{name}"));
                $(let $name = at(stringify!($name))?;)*
                let enter = find("mutex_enter").unwrap_or(0);
                let leave = find("mutex_leave").unwrap_or(0);
                // SAFETY: The caller's promise. The C signatures are part of SQLite's stable
                // interface, and a lock at 0 becomes `None`.
                Ok(unsafe {
                    Self {
                        $($name: core::mem::transmute::<usize, unsafe extern "C" fn($($arg),*) $(-> $ret)?>($name),)*
                        mutex_enter: core::mem::transmute::<usize, Option<unsafe extern "C" fn(*mut c_void)>>(enter),
                        mutex_leave: core::mem::transmute::<usize, Option<unsafe extern "C" fn(*mut c_void)>>(leave),
                    }
                })
            }
        }
    };
}

sqlite_api! {
    stmt_busy: fn(Stmt) -> c_int;
    step: fn(Stmt) -> c_int;
    exec: fn(Db, *const c_char, ExecCallback, *mut c_void, *mut *mut c_char) -> c_int;
    close: fn(Db) -> c_int;
    close_v2: fn(Db) -> c_int;
    prepare_v2: fn(Db, *const c_char, c_int, *mut Stmt, *mut *const c_char) -> c_int;
    finalize: fn(Stmt) -> c_int;
    reset: fn(Stmt) -> c_int;
    errmsg: fn(Db) -> *const c_char;
    changes: fn(Db) -> c_int;
    get_autocommit: fn(Db) -> c_int;
    db_mutex: fn(Db) -> *mut c_void;
    db_handle: fn(Stmt) -> Db;
    next_stmt: fn(Db, Stmt) -> Stmt;
    sql: fn(Stmt) -> *const c_char;
    stmt_readonly: fn(Stmt) -> c_int;
    column_count: fn(Stmt) -> c_int;
    column_type: fn(Stmt, c_int) -> c_int;
    column_int64: fn(Stmt, c_int) -> i64;
    column_double: fn(Stmt, c_int) -> f64;
    column_text: fn(Stmt, c_int) -> *const u8;
    column_blob: fn(Stmt, c_int) -> *const c_void;
    column_bytes: fn(Stmt, c_int) -> c_int;
    bind_int64: fn(Stmt, c_int, i64) -> c_int;
    bind_double: fn(Stmt, c_int, f64) -> c_int;
    bind_text: fn(Stmt, c_int, *const c_char, c_int, isize) -> c_int;
    bind_null: fn(Stmt, c_int) -> c_int;
}

impl std::fmt::Debug for SqliteApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SqliteApi")
    }
}

/// Borrows a C text as UTF-8, or `None` when it is null or something else.
///
/// # Safety
/// `text` must be null or end with a zero byte, and must not change during `'a`.
pub(super) unsafe fn text<'a>(text: *const c_char) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    // SAFETY: The caller's promise.
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

/// Holds a connection's own lock, so no other thread can use it in between.
pub(super) struct Locked<'a> {
    api: &'a SqliteApi,
    mutex: *mut c_void,
}

impl<'a> Locked<'a> {
    /// # Safety
    /// `db` must be an open connection of `api`'s library.
    pub(super) unsafe fn new(api: &'a SqliteApi, db: Db) -> Self {
        // SAFETY: The caller's promise. The lock is null when SQLite leaves locking to the game,
        // which then uses each connection from one thread at a time.
        let mut mutex = unsafe { (api.db_mutex)(db) };
        match (api.mutex_enter, api.mutex_leave) {
            // SAFETY: `mutex` is the connection's live lock. It may be entered again by a thread
            // that already holds it, as `sqlite3_exec` does while it steps.
            (Some(enter), Some(_)) if !mutex.is_null() => unsafe { enter(mutex) },
            _ => mutex = core::ptr::null_mut(),
        }
        Self { api, mutex }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        if let (false, Some(leave)) = (self.mutex.is_null(), self.api.mutex_leave) {
            // SAFETY: Entered in `new` by this thread.
            unsafe { leave(self.mutex) };
        }
    }
}

/// One of the game's connections, locked by the caller.
#[derive(Clone, Copy)]
pub(super) struct Conn<'a> {
    api: &'a SqliteApi,
    db: Db,
}

impl<'a> Conn<'a> {
    /// # Safety
    /// `db` must stay open, and locked with [`Locked`], as long as the result is used.
    pub(super) unsafe fn new(api: &'a SqliteApi, db: Db) -> Self {
        Self { api, db }
    }

    fn error(&self) -> String {
        // SAFETY: `db` is open; the text is copied before the next call on it.
        unsafe { text((self.api.errmsg)(self.db)) }
            .unwrap_or("unknown SQLite error")
            .to_owned()
    }

    /// `true` outside a transaction.
    pub(super) fn autocommit(&self) -> bool {
        // SAFETY: `db` is open.
        unsafe { (self.api.get_autocommit)(self.db) != 0 }
    }

    /// `true` while a query of the game is part way through its rows.
    pub(super) fn busy(&self) -> bool {
        let mut stmt = core::ptr::null_mut();
        loop {
            // SAFETY: `db` is open, and `stmt` is null or one of its statements.
            stmt = unsafe { (self.api.next_stmt)(self.db, stmt) };
            if stmt.is_null() {
                return false;
            }
            // SAFETY: `stmt` is a live statement of this connection.
            if unsafe { (self.api.stmt_busy)(stmt) } != 0 {
                return true;
            }
        }
    }

    pub(super) fn prepare(&self, sql: &str) -> Result<Query<'a>, String> {
        let len = c_int::try_from(sql.len()).map_err(|_| "statement too long".to_owned())?;
        let mut stmt = core::ptr::null_mut();
        // SAFETY: `sql` is valid for `len` bytes and `stmt` is writable.
        let rc = unsafe {
            (self.api.prepare_v2)(
                self.db,
                sql.as_ptr().cast(),
                len,
                &mut stmt,
                core::ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return Err(self.error());
        }
        Ok(Query { conn: *self, stmt })
    }

    /// Runs one statement that needs no values, and returns how many rows it changed.
    pub(super) fn run(&self, sql: &str) -> Result<usize, String> {
        self.prepare(sql)?.run(&[])
    }

    /// Every row of a query, with texts and numbers as they are stored.
    pub(super) fn rows(&self, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, String> {
        let query = self.prepare(sql)?;
        query.bind(values)?;
        let mut rows = Vec::new();
        while query.next()? {
            rows.push(query.row());
        }
        Ok(rows)
    }
}

/// A statement of FableExt's own on one of the game's connections.
pub(super) struct Query<'a> {
    conn: Conn<'a>,
    stmt: Stmt,
}

impl Query<'_> {
    pub(super) fn bind(&self, values: &[Value]) -> Result<(), String> {
        let api = self.conn.api;
        for (i, value) in values.iter().enumerate() {
            let at = i as c_int + 1;
            // SAFETY: `stmt` is live and not running; SQLite copies the text (`TRANSIENT`).
            let rc = unsafe {
                match value {
                    Value::Integer(v) => (api.bind_int64)(self.stmt, at, *v),
                    Value::Real(v) => (api.bind_double)(self.stmt, at, *v),
                    Value::Text(v) => (api.bind_text)(
                        self.stmt,
                        at,
                        v.as_ptr().cast(),
                        c_int::try_from(v.len()).map_err(|_| "text too long".to_owned())?,
                        TRANSIENT,
                    ),
                    Value::Null | Value::Blob(_) => (api.bind_null)(self.stmt, at),
                }
            };
            if rc != SQLITE_OK {
                return Err(self.conn.error());
            }
        }
        Ok(())
    }

    /// Moves to the next row; `false` at the end.
    pub(super) fn next(&self) -> Result<bool, String> {
        // SAFETY: `stmt` is live. `step` is the original function, not the layer's hook.
        match unsafe { (self.conn.api.step)(self.stmt) } {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            _ => Err(self.conn.error()),
        }
    }

    /// Runs a statement that returns no rows, and returns how many rows it changed.
    pub(super) fn run(&self, values: &[Value]) -> Result<usize, String> {
        self.bind(values)?;
        while self.next()? {}
        // SAFETY: `stmt` and `db` are live.
        unsafe {
            (self.conn.api.reset)(self.stmt);
            Ok(usize::try_from((self.conn.api.changes)(self.conn.db)).unwrap_or(0))
        }
    }

    /// The current row.
    pub(super) fn row(&self) -> Vec<Value> {
        // SAFETY: `stmt` is live.
        let count = unsafe { (self.conn.api.column_count)(self.stmt) };
        (0..count).map(|i| self.value(i)).collect()
    }

    fn value(&self, i: c_int) -> Value {
        let api = self.conn.api;
        // SAFETY: `stmt` stands on a row and `i` is one of its columns. A text or blob pointer
        // is valid for `column_bytes` bytes until the next call, and is copied here. The size is
        // asked for after the pointer, as SQLite requires.
        unsafe {
            let bytes = |start: *const u8| {
                let len = usize::try_from((api.column_bytes)(self.stmt, i)).unwrap_or(0);
                if start.is_null() || len == 0 {
                    Vec::new()
                } else {
                    core::slice::from_raw_parts(start, len).to_vec()
                }
            };
            match (api.column_type)(self.stmt, i) {
                1 => Value::Integer((api.column_int64)(self.stmt, i)),
                2 => Value::Real((api.column_double)(self.stmt, i)),
                3 => {
                    let raw = bytes((api.column_text)(self.stmt, i));
                    // A text that is not UTF-8 keeps its bytes, and cannot be patched.
                    String::from_utf8(raw).map_or_else(|e| Value::Blob(e.into_bytes()), Value::Text)
                }
                4 => Value::Blob(bytes((api.column_blob)(self.stmt, i).cast())),
                _ => Value::Null,
            }
        }
    }
}

impl Drop for Query<'_> {
    fn drop(&mut self) {
        // SAFETY: Prepared by `Conn::prepare` and finalized once.
        unsafe { (self.conn.api.finalize)(self.stmt) };
    }
}
