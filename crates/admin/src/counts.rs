//! The count cards of the home page: one statement for all resources that opted in with `count`.
//!
//! PostgreSQL gives the planner estimate (`n_live_tup`, then `reltuples`), SQLite an exact `count(*)`.
//! The number is for the whole table, so it ignores `queryset`, staff scope, row-level security and soft-deleted rows.

use monorm_core::dialect::Dialect;
use monorm_engine::db::Executor;
use serde::Serialize;

use crate::sql::quote;

/// The count of one resource. `count` is `None` when PostgreSQL has no statistics for the table yet.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Count {
    pub count: Option<u64>,
    pub estimate: bool,
}

/// The SQL text for the tables `(resource name, table)`; `None` for no tables. A row is `(resource name, n_live_tup or count, reltuples)` as text.
pub fn statement(dialect: Dialect, tables: &[(&str, &str)]) -> Option<String> {
    if tables.is_empty() {
        return None;
    }
    let literal = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let parts: Vec<String> = tables
        .iter()
        .map(|(name, table)| match dialect {
            Dialect::Postgres => format!(
                "SELECT {}, s.n_live_tup::text, c.reltuples::bigint::text FROM pg_class c LEFT JOIN pg_stat_user_tables s ON s.relid = c.oid WHERE c.oid = to_regclass({})",
                literal(name),
                literal(&quote(table))
            ),
            _ => format!("SELECT {}, count(*), NULL FROM {}", literal(name), quote(table)),
        })
        .collect();
    Some(parts.join(" UNION ALL "))
}

/// The number of a PostgreSQL row: `n_live_tup` when above 0, else `reltuples` unless it is -1 (never analyzed).
fn estimate(live: Option<&str>, reltuples: Option<&str>) -> Option<u64> {
    let live = live.and_then(|v| v.parse::<i64>().ok()).filter(|n| *n > 0);
    let planned = reltuples.and_then(|v| v.parse::<i64>().ok()).filter(|n| *n >= 0);
    live.or(planned).and_then(|n| u64::try_from(n).ok())
}

/// The counts of the resources `(name, table)`, by name. A failed read gives no counts: the home page still loads.
pub async fn read(conn: &dyn Executor, tables: &[(&str, &str)]) -> Vec<(String, Count)> {
    let dialect = conn.dialect();
    let Some(sql) = statement(dialect, tables) else { return Vec::new() };
    let Ok(rows) = conn.query_text(sql).await else { return Vec::new() };
    rows.into_iter()
        .filter_map(|row| {
            let name = row.first()?.clone()?;
            let first = row.get(1).and_then(|v| v.as_deref());
            let count = match dialect {
                Dialect::Postgres => Count { count: estimate(first, row.get(2).and_then(|v| v.as_deref())), estimate: true },
                _ => Count { count: first.and_then(|v| v.parse().ok()), estimate: false },
            };
            Some((name, count))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimate_prefers_live_rows_then_the_planner_then_nothing() {
        assert_eq!(estimate(Some("120"), Some("90")), Some(120));
        assert_eq!(estimate(Some("0"), Some("90")), Some(90));
        assert_eq!(estimate(None, Some("90")), Some(90));
        assert_eq!(estimate(Some("0"), Some("-1")), None);
        assert_eq!(estimate(None, None), None);
        assert_eq!(estimate(Some("0"), Some("0")), Some(0));
    }

    #[test]
    fn the_statement_quotes_each_table_and_joins_them() {
        let sql = statement(Dialect::Sqlite, &[("shop.Book", "shop_book"), ("shop.It's", "it\"s")]).unwrap();
        assert_eq!(sql, "SELECT 'shop.Book', count(*), NULL FROM \"shop_book\" UNION ALL SELECT 'shop.It''s', count(*), NULL FROM \"it\"\"s\"");
        assert!(statement(Dialect::Sqlite, &[]).is_none());
        assert!(statement(Dialect::Postgres, &[("a", "t")]).unwrap().contains("to_regclass('\"t\"')"));
    }
}
