//! The statements a change of structure runs, as the database receives them. On SQLite, the schema builder of Laravel
//! Rust rebuilds a table from its definition as it is when the change runs, so its statements are only known once
//! they ran: they are read from the queries the connection reports.

use std::cell::RefCell;

use laravel::db;

tokio::task_local! {
    static RECORDED: RefCell<Vec<String>>;
}

/// Report the statements of the changes recorded by [`record`]. Called once, when the application boots.
pub fn listen() {
    db::listen(|query| {
        if query.read || is_bookkeeping(&query.sql) {
            return;
        }

        let _ = RECORDED.try_with(|recorded| recorded.borrow_mut().push(query.sql.clone()));
    });
}

/// Run the change, and give what it returned with the statements it ran, in their order.
pub async fn record<T>(change: impl Future<Output = T>) -> (T, Vec<String>) {
    RECORDED
        .scope(RefCell::new(Vec::new()), async {
            let output = change.await;
            let recorded = RECORDED.with(RefCell::take);

            (output, recorded)
        })
        .await
}

/// The statements that only frame the change: its transaction, and the switches of the checks of foreign keys.
fn is_bookkeeping(sql: &str) -> bool {
    let lower = sql.trim_start().to_lowercase();

    [
        "begin",
        "commit",
        "rollback",
        "savepoint",
        "release",
        "start transaction",
    ]
    .iter()
    .any(|keyword| lower.starts_with(keyword))
        || lower.starts_with("pragma foreign_keys")
        || lower.starts_with("pragma defer_foreign_keys")
        || lower.starts_with("set constraints")
        || lower.starts_with("set foreign_key_checks")
        || lower.starts_with("set session foreign_key_checks")
        || lower.starts_with("select ")
        || lower.starts_with("pragma foreign_key_check")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_of_a_change_is_not_one_of_its_statements() {
        assert!(is_bookkeeping("BEGIN"));
        assert!(is_bookkeeping("savepoint _sqlx_savepoint_1"));
        assert!(is_bookkeeping("pragma foreign_keys = off"));
        assert!(is_bookkeeping("select count(*) from sqlite_master"));
        assert!(!is_bookkeeping("alter table \"users\" add column \"age\" integer"));
        assert!(!is_bookkeeping("pragma legacy_alter_table = on"));
    }
}
