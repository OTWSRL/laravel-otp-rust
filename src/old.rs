//! Rows are removed by their keys, and those that nothing counts any more a few at a time, by whoever comes by.

use laravel::db::{self, AssertSqlSafe, Driver, col};
use laravel::time::Timestamp;
use otwdesign_admin::change_within;

use crate::store::A_CHANGE_TAKES;

/// How many old ones go at a time.
const A_FEW: u64 = 50;

/// Removes a few rows of `table` whose time `at` is `until` or before, whoever's they are. It waits for nobody: one that
/// something holds is left for the next time. MariaDB before 10.6 can't leave one out, and there the others are left too.
pub(crate) async fn sweep(table: &'static str, at: &'static str, until: Timestamp) -> laravel::Result<()> {
    let old = db::table(table).filter(col(at).le(until)).limit(A_FEW);

    // In one change, so that nobody else has them before they are removed.
    change_within(A_CHANGE_TAKES, async move {
        let ids = match old.clone().skip_locked().pluck("id").await {
            Err(error) if is_unknown_to_the_server(&error) => match old.no_wait().pluck("id").await {
                Err(error) if is_held(&error) => return Ok(()),
                ids => ids?,
            },
            ids => ids?,
        };

        remove_those(table, ids, Some((at, until))).await
    })
    .await
}

/// Whether MySQL or MariaDB refused a statement because it has no such words. It did nothing then, and what the
/// transaction had done and holds is left as it is.
pub(crate) fn is_unknown_to_the_server(error: &laravel::Error) -> bool {
    is_errno(error, 1064)
}

/// Whether the server says that a row isn't to be had without waiting. On MySQL and MariaDB the transaction goes on after
/// it, and on PostgreSQL it can only be given up.
pub(crate) fn is_held(error: &laravel::Error) -> bool {
    is_errno(error, 1205)
        || is_errno(error, 3572)
        || server_said(error).is_some_and(|it| it.code.as_deref() == Some("55P03"))
}

fn is_errno(error: &laravel::Error, number: u16) -> bool {
    server_said(error).is_some_and(|it| it.mysql_errno == Some(number))
}

fn server_said(error: &laravel::Error) -> Option<&db::ServerError> {
    error
        .downcast_ref::<db::DatabaseError>()
        .and_then(db::DatabaseError::as_server_error)
}

/// Removes the rows `ids` of `table`, and holds no other.
pub(crate) async fn remove(table: &'static str, ids: Vec<i64>) -> laravel::Result<()> {
    remove_those(table, ids, None).await
}

/// The same, where they are `old` still: one may count anew since it was read.
///
/// They go in the order of their keys. MySQL and MariaDB read the whole of a small table for a statement that names many
/// of its rows in a list. They wait for each row in it that is held then, and hold all of it until the transaction is
/// through. So they are given the keys as a table, and look each of them up.
async fn remove_those(
    table: &'static str,
    mut ids: Vec<i64>,
    old: Option<(&'static str, Timestamp)>,
) -> laravel::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    ids.sort_unstable();
    let connection = db::default_connection()?;
    if !matches!(connection.driver(), Driver::MySql | Driver::MariaDb) {
        let named = db::table(table).filter(col("id").is_in(ids));
        let named = match old {
            Some((at, until)) => named.filter(col(at).le(until)),
            None => named,
        };

        return named.delete().await.map(drop);
    }
    // The names are this package's own, and the values are bound.
    let keys = vec!["select cast(? as unsigned) as id"; ids.len()].join(" union all ");
    let are_old = old.map_or_else(String::new, |(at, _)| format!(" where named.{at} <= ?"));
    let removal = connection.query(AssertSqlSafe(format!(
        "delete named from ({keys}) by_key \
         straight_join {table} named force index (primary) on named.id = by_key.id{are_old}"
    )));
    let removal = ids.into_iter().fold(removal, |removal, id| removal.bind(id));
    let removal = match old {
        Some((_, until)) => removal.bind(until),
        None => removal,
    };

    removal.delete().await.map(drop)
}
