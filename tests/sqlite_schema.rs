//! Golden DDL accountability snapshot and structural invariants for `Library::export_sqlite`.

#![cfg(feature = "sqlite")]

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

use musicdb::{Library, SQLITE_SCHEMA_VERSION};
use rusqlite::Connection;

struct MasterObject {
    name: String,
    sql: String,
}

struct TableColumn {
    cid: i64,
    name: String,
    not_null: i64,
    pk: i64,
}

fn query_master_objects(conn: &Connection, sql: &str) -> Vec<MasterObject> {
    let mut stmt = conn.prepare(sql).expect("prepare sqlite_master query");
    stmt.query_map([], |row| {
        Ok(MasterObject {
            name: row.get(0)?,
            sql: row.get(1)?,
        })
    })
    .expect("query sqlite_master")
    .collect::<Result<Vec<_>, _>>()
    .expect("collect sqlite_master")
}

fn query_table_info(conn: &Connection, name: &str) -> Vec<TableColumn> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info(\"{name}\")"))
        .expect("prepare PRAGMA table_info");
    stmt.query_map([], |row| {
        Ok(TableColumn {
            cid: row.get(0)?,
            name: row.get(1)?,
            not_null: row.get(3)?,
            pk: row.get(5)?,
        })
    })
    .expect("query PRAGMA table_info")
    .collect::<Result<Vec<_>, _>>()
    .expect("collect PRAGMA table_info")
}

fn assert_structural_invariants(
    conn: &Connection,
    tables: &[MasterObject],
    views: &[MasterObject],
) {
    assert!(!tables.is_empty(), "exported database must contain tables");
    assert!(!views.is_empty(), "exported database must contain views");

    for table in tables {
        let has_strict_table_option = table.sql.rsplit_once(')').is_some_and(|(_, tail)| {
            tail.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|tok| tok.eq_ignore_ascii_case("STRICT"))
        });
        assert!(
            !has_strict_table_option,
            "table `{}` must stay portable across SQLite < 3.37.0 (no STRICT table option)",
            table.name
        );

        let cols = query_table_info(conn, &table.name);
        let pk_cols: Vec<&TableColumn> = cols.iter().filter(|c| c.pk > 0).collect();
        if let [pk] = pk_cols.as_slice()
            && pk.name == "persistent_id"
        {
            assert_eq!(
                (pk.pk, pk.not_null),
                (1, 1),
                "table `{}` single-column `persistent_id` PRIMARY KEY must also be NOT NULL",
                table.name
            );
        }
    }

    for view in views {
        let cols = query_table_info(conn, &view.name);
        assert!(
            !cols.is_empty(),
            "view `{}` must expose at least one column",
            view.name
        );
        let mut seen = HashSet::with_capacity(cols.len());
        for col in &cols {
            assert!(
                seen.insert(col.name.as_str()),
                "duplicate column `{}` in view `{}` (check SELECT * joins)",
                col.name,
                view.name
            );
        }
    }
}

fn render_schema_snapshot(
    conn: &Connection,
    user_version: i32,
    tables: &[MasterObject],
    indexes: &[MasterObject],
    views: &[MasterObject],
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- Canonical SQLite DDL exported by `musicdb::Library::export_sqlite`."
    );
    let _ = writeln!(out, "-- Checked read-only by `tests/sqlite_schema.rs`.");
    let _ = writeln!(
        out,
        "-- Review any diff intentionally: confirm it matches your anticipated change,"
    );
    let _ = writeln!(
        out,
        "-- and bump `SQLITE_SCHEMA_VERSION` when introducing a breaking DDL change."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "PRAGMA user_version = {user_version};");
    let _ = writeln!(out);
    let _ = writeln!(out, "-- Tables");
    for table in tables {
        let _ = writeln!(out);
        let _ = writeln!(out, "{};", table.sql.trim());
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "-- Indexes");
    let _ = writeln!(out);
    for idx in indexes {
        let _ = writeln!(out, "{};", idx.sql.trim());
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "-- Views");
    for view in views {
        let _ = writeln!(out);
        let _ = writeln!(out, "{};", view.sql.trim());
    }
    for view in views {
        let cols = query_table_info(conn, &view.name);
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "-- View columns: {} ({} columns)",
            view.name,
            cols.len()
        );
        for col in &cols {
            let _ = writeln!(out, "--   {}: {}", col.cid, col.name);
        }
    }
    out
}

fn first_diff_context(expected: &str, actual: &str) -> String {
    let exp_lines: Vec<&str> = expected.lines().collect();
    let act_lines: Vec<&str> = actual.lines().collect();
    let max = exp_lines.len().max(act_lines.len());
    for i in 0..max {
        let e = exp_lines.get(i).copied();
        let a = act_lines.get(i).copied();
        if e != a {
            return format!(
                "first mismatch at line {}:\n  expected: {}\n  actual  : {}",
                i + 1,
                e.unwrap_or("<EOF>"),
                a.unwrap_or("<EOF>")
            );
        }
    }
    "trailing newline difference".to_owned()
}

#[test]
fn sqlite_schema_matches_golden_ddl_and_invariants() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let db_path = dir.path().join("schema.sqlite");
    Library::default()
        .export_sqlite(&db_path)
        .expect("export default Library to SQLite");

    let conn = Connection::open(&db_path).expect("open exported SQLite database");
    let user_version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("query PRAGMA user_version");
    assert_eq!(user_version, SQLITE_SCHEMA_VERSION);

    let tables = query_master_objects(
        &conn,
        "SELECT name, sql FROM sqlite_master
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
         ORDER BY rowid",
    );
    let indexes = query_master_objects(
        &conn,
        "SELECT name, sql FROM sqlite_master
         WHERE type = 'index' AND sql IS NOT NULL
         ORDER BY rowid",
    );
    let views = query_master_objects(
        &conn,
        "SELECT name, sql FROM sqlite_master
         WHERE type = 'view'
         ORDER BY rowid",
    );

    assert_structural_invariants(&conn, &tables, &views);

    let actual = render_schema_snapshot(&conn, user_version, &tables, &indexes, &views);
    let golden_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/sqlite-schema.sql");
    let expected_raw = std::fs::read_to_string(&golden_path).unwrap_or_else(|err| {
        panic!(
            "failed to read golden DDL snapshot {}: {err}\n\
             Rendered DDL from Library::default():\n{actual}",
            golden_path.display()
        )
    });
    let expected = expected_raw.replace("\r\n", "\n");

    if expected != actual {
        let diff = first_diff_context(&expected, &actual);
        panic!(
            "SQLite DDL snapshot mismatch against {}\n\
             {diff}\n\
             \n\
             Review this diff intentionally:\n\
             1. Confirm every changed table, column, index, or view matches the exact change you anticipated.\n\
             2. If the diff is breaking for existing SQLite consumers, bump `SQLITE_SCHEMA_VERSION`.\n\
             3. Update `docs/sqlite-schema.sql` intentionally once the DDL is verified.",
            golden_path.display()
        );
    }
}
