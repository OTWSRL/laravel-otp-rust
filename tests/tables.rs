//! Tables that are there before the migration that makes them has run: what a run of `migrate` left that was cut short,
//! on MySQL and MariaDB, or the application's own.

mod common;

use std::sync::{Arc, Mutex, PoisonError};

use common::*;
use laravel::db::{self, AssertSqlSafe, col, values};
use laravel::testing::prelude::*;

async fn runs(statement: String) -> laravel::Result<()> {
    db::default_connection()?
        .query(AssertSqlSafe(statement))
        .unprepared()
        .await
        .map(drop)
}

async fn drops(tables: &[&str]) -> laravel::Result<()> {
    for table in tables {
        runs(format!("DROP TABLE IF EXISTS {table}")).await?;
    }

    Ok(())
}

/// The names that `says` tells of behind `words`, up to the end of that sentence.
fn named<'a>(says: &'a str, words: &str) -> Vec<&'a str> {
    let Some((_, told)) = says.split_once(words) else {
        return Vec::new();
    };
    let told = told.split_once("`.").map_or(told, |(told, _)| told);

    told.split('`').skip(1).step_by(2).collect()
}

/// Gives the application's table `otp_settings` another name, and its indexes, as the migration `says` to, in the words
/// that the database has for it.
async fn gives_way(says: &str) -> laravel::Result<()> {
    assert!(
        says.contains("has a table, a view or a sequence of that name for itself"),
        "{says}"
    );
    let indexes = named(says, "They are ");
    let is_sqlite = database().0 == "sqlite";
    if is_sqlite {
        for index in &indexes {
            runs(format!("DROP INDEX {index}")).await?;
        }
    }
    runs("ALTER TABLE otp_settings RENAME TO our_settings".to_owned()).await?;
    if !is_sqlite {
        for index in &indexes {
            runs(format!("ALTER INDEX {index} RENAME TO our_{index}")).await?;
        }
    }

    Ok(())
}

/// In the order they are made.
const TABLES: [&str; 7] = [
    "otp_settings",
    "otp_people",
    "otp_tries",
    "otp_methods",
    "otp_backup_codes",
    "otp_codes",
    "otp_browsers",
];

/// Makes it a database where that run is not known to have been, with the first `made` of its tables.
async fn forgets(made: usize) -> laravel::Result<()> {
    drops(&TABLES[made..]).await?;
    let noted = db::table("migrations").filter(col("migration").eq("2026_12_25_000000_create_otp_tables"));
    assert_eq!(noted.delete().await?, 1);

    Ok(())
}

/// Runs `migrate`, which ends with `code`, and hands on what it says.
async fn migrates(app: &Application, code: u8) -> String {
    let ran = app.command("migrate --force").await;
    ran.assert_exit_code(code);

    ran.error_output().to_owned()
}

/// Nobody can tell what such a run left from tables of the application's own, so nothing is dropped. Where a run can
/// be cut between two tables the migration says which they are, and goes through once somebody dropped those.
#[laravel::test]
async fn a_migration_that_was_cut_short_goes_through_once_somebody_did_as_it_says() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_tables").await?;
    let app = Own::app(&world, &own.url);
    let keeps_each_table = ["mysql", "mariadb"].contains(&database().0.as_str());
    migrates(&app, 0).await;
    app.scope(async || {
        for made in 0..=TABLES.len() {
            forgets(made).await?;
            // The row of the settings is written once all of them are made.
            if made > 0 {
                db::table("otp_settings").delete().await?;
            }
            let left = &TABLES[..made];
            if !left.is_empty() {
                let says = migrates(&app, 1).await;
                for table in left {
                    assert_eq!(rows(table).await?, 0, "it is there still");
                }
                assert_eq!(says.contains("cut short"), keeps_each_table, "{says}");
                if keeps_each_table {
                    drops(&named(&says, "drop them, in this order: ")).await?;
                } else {
                    drops(left).await?;
                }
            }
            migrates(&app, 0).await;
            for table in TABLES {
                assert_eq!(
                    rows(table).await?,
                    u64::from(table == "otp_settings"),
                    "{table} after {made}"
                );
            }
        }

        // Cut after that row, too: nobody can tell it from the application's own, so no table is one to drop.
        forgets(TABLES.len()).await?;
        let says = migrates(&app, 1).await;
        assert!(!says.contains("cut short"), "{says}");
        gives_way(&says).await?;
        let says = migrates(&app, 1).await;
        assert_eq!(says.contains("cut short"), keeps_each_table, "{says}");
        drops(&TABLES).await?;
        migrates(&app, 0).await;
        assert_eq!((rows("otp_settings").await?, rows("our_settings").await?), (1, 1));

        // Nobody's rows are dropped for it.
        db::table("otp_tries")
            .insert(values! { user_id: 1, browser: "", wrong: 3, last_at: laravel::now() })
            .await?;
        forgets(TABLES.len()).await?;
        migrates(&app, 1).await;
        assert_eq!(rows("otp_tries").await?, 1);
        assert_eq!(rows("otp_people").await?, 0);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A row in the settings says that all of the tables are there, so it is written behind the last of them.
#[laravel::test]
async fn the_row_of_the_settings_is_written_last() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_tables_order").await?;
    let app = Own::app(&world, &own.url);
    app.scope(async || {
        let ran = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ran);
        db::listen(move |query| {
            let mut ran = seen.lock().unwrap_or_else(PoisonError::into_inner);
            ran.push(query.sql.to_lowercase());
        });
        migrates(&app, 0).await;
        let ran = ran.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let last = |of: &dyn Fn(&str) -> bool| ran.iter().rposition(|sql| of(sql));
        let made = last(&|sql| sql.starts_with("create") && sql.contains("otp_"));
        let changed = last(&|sql| sql.starts_with("alter") && sql.contains("otp_"));
        let row = last(&|sql| sql.starts_with("insert into otp_settings"));
        assert!(made.is_some() && row.is_some(), "{ran:#?}");
        assert!(row > made.max(changed), "{ran:#?}");

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A table of the application's own that has the name of the settings: it isn't taken for the package's, with rows or
/// without, not even where its columns have the same names, and is as it was. The application has it still, by another
/// name, once somebody did as the migration says.
#[laravel::test]
async fn a_table_of_the_applications_own_is_not_taken_for_the_settings() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_tables_own").await?;
    let app = Own::app(&world, &own.url);
    app.scope(async || {
        for rows_of_its_own in [0, 1] {
            app.command("migrate:fresh --force").await.assert_exit_code(0);
            forgets(0).await?;
            db::default_connection()?
                .schema()
                .create("otp_settings", |table| {
                    table.id();
                    table.string("key").unique();
                    table.string("choices").nullable();
                    table.string("mark").nullable();
                })
                .await?;
            for _ in 0..rows_of_its_own {
                db::table("otp_settings").insert(values! { key: "ours" }).await?;
            }
            let says = migrates(&app, 1).await;
            assert!(says.contains("(otp_settings)"), "{says}");
            let own = db::table("otp_settings").filter(col("key").eq("ours")).count().await?;
            assert_eq!(own, rows_of_its_own, "it is as it was");

            gives_way(&says).await?;
            migrates(&app, 0).await;
            assert_eq!(rows("otp_settings").await?, 1);
            let own = db::table("our_settings").filter(col("key").eq("ours")).count().await?;
            assert_eq!(own, rows_of_its_own);
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}
