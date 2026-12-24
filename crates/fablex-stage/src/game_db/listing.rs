//! `[database] list_tables`: the names a mod author needs to patch the game's databases.
//!
//! Only names, types and table sizes are noted, never a value from a row. That works for a
//! database that is encrypted on disk as well, because the game has opened it by then.

use rusqlite::types::Value;
use serde::Serialize;

use super::api::Conn;
use super::layer::{quoted, table_sql, Table};

/// One database the game has open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Database {
    /// What a patch gives as its `target`: the path in the game's folder, or the file's name.
    pub target: String,
    pub tables: Vec<ListedTable>,
}

/// A table of the game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedTable {
    pub name: String,
    /// The highest row number, which is close to the number of rows in most tables.
    pub last_row: Option<i64>,
    /// Why a patch cannot change this table, if so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cannot_patch: Option<String>,
    pub columns: Vec<ListedColumn>,
}

/// A column with its declared type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub declared: String,
}

type Versions = Vec<(String, i64)>;

/// The databases of a connection, or `None` when they are still as in `known`.
pub(super) fn read(
    conn: Conn<'_>,
    known: &[(String, i64)],
) -> Result<Option<(Versions, Vec<Database>)>, String> {
    let mut versions = Vec::new();
    let mut files = Vec::new();
    for row in conn.rows("PRAGMA database_list", &[])? {
        let (Some(Value::Text(schema)), file) = (row.get(1), row.get(2)) else {
            continue;
        };
        if schema == "temp" {
            continue;
        }
        let version = conn.rows(&format!("PRAGMA {}.schema_version", quoted(schema)), &[])?;
        let Some([Value::Integer(version)]) = version.first().map(Vec::as_slice) else {
            continue;
        };
        let file = match file {
            Some(Value::Text(file)) => file.as_str(),
            _ => "",
        };
        versions.push((format!("{schema}|{file}"), *version));
        files.push((schema.clone(), file.to_owned()));
    }
    if versions == known {
        return Ok(None);
    }
    let mut found = Vec::new();
    for (schema, file) in files {
        found.push(Database {
            target: target_of(&file),
            tables: tables(conn, &schema)?,
        });
    }
    Ok(Some((versions, found)))
}

fn tables(conn: Conn<'_>, schema: &str) -> Result<Vec<ListedTable>, String> {
    let at = quoted(schema);
    let names = conn.rows(
        &format!(
            "SELECT name FROM {at}.sqlite_master WHERE type = 'table' AND name NOT LIKE \
             'sqlite!_%' ESCAPE '!' ORDER BY name"
        ),
        &[],
    )?;
    let mut tables = Vec::new();
    for row in names {
        let [Value::Text(name)] = row.as_slice() else {
            continue;
        };
        let table = quoted(name);
        // A virtual table can run code of the game, so it is named and left alone.
        let plain = table_sql(conn, schema, name)?.starts_with("CREATE TABLE ");
        let columns = if plain {
            conn.rows(&format!("PRAGMA {at}.table_info({table})"), &[])?
        } else {
            Vec::new()
        };
        let cannot_patch = Table::read(conn, schema, name).err();
        let last_row = if cannot_patch.is_none() {
            conn.rows(&format!("SELECT max(rowid) FROM {at}.{table}"), &[])?
        } else {
            Vec::new()
        };
        tables.push(ListedTable {
            name: name.clone(),
            last_row: match last_row.first().map(Vec::as_slice) {
                Some([Value::Integer(last)]) => Some(*last),
                _ => None,
            },
            cannot_patch,
            columns: columns
                .into_iter()
                .filter_map(|column| match (column.get(1), column.get(2)) {
                    (Some(Value::Text(name)), Some(Value::Text(declared))) => Some(ListedColumn {
                        name: name.clone(),
                        declared: declared.clone(),
                    }),
                    _ => None,
                })
                .collect(),
        });
    }
    Ok(tables)
}

/// The path in the game's folder, or only the name for a file elsewhere: a full path can hold
/// the player's name.
fn target_of(file: &str) -> String {
    if file.is_empty() {
        return "(in memory)".to_owned();
    }
    let file = file.replace('\\', "/");
    let exe = std::env::current_exe().unwrap_or_default();
    let folder = exe.parent().unwrap_or(&exe).to_string_lossy();
    let folder = folder.replace('\\', "/");
    let inside = file
        .get(..folder.len())
        .filter(|start| start.eq_ignore_ascii_case(&folder))
        .and_then(|_| file[folder.len()..].strip_prefix('/'));
    inside
        .or_else(|| file.rsplit('/').next())
        .unwrap_or(&file)
        .to_owned()
}
