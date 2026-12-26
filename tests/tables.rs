//! A run of `migrate` that was cut short, which on MySQL and MariaDB leaves the tables it had made.

mod common;

use common::*;
use laravel::db::{self, AssertSqlSafe, col, values};
use laravel::testing::prelude::*;

async fn forgets_tables(tables: &[&str]) -> laravel::Result<()> {
    for table in tables {
        db::default_connection()?.schema().drop(*table).await?;
    }

    Ok(())
}

/// Does what stands between backquotes in `says` and begins with one of `words`, each statement as it is printed.
async fn does_as_told(says: &str, words: &[&str]) -> laravel::Result<()> {
    let told = says
        .split('`')
        .find(|told| words.iter().any(|word| told.starts_with(word)));
    for statement in told.expect(says).split_inclusive(';') {
        db::default_connection()?
            .query(AssertSqlSafe(statement.trim().to_owned()))
            .unprepared()
            .await?;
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

/// Nobody can tell what such a run left from tables of the application's own, so nothing is dropped. Where a run can
/// be cut between two tables the migration says what to do, and done as it is printed it goes through.
#[laravel::test]
async fn a_migration_that_was_cut_short_goes_through_once_somebody_did_as_it_says() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_tables").await?;
    let app = Own::app(&world, &own.url);
    let keeps_each_table = ["mysql", "mariadb"].contains(&database().0.as_str());
    let migrates = async |code: u8| {
        let ran = app.command("migrate --force").await;
        ran.assert_exit_code(code);

        ran.error_output().to_owned()
    };
    migrates(0).await;
    app.scope(async || {
        let forgets = async |made: usize| {
            forgets_tables(&TABLES[made..]).await?;
            let noted = db::table("migrations").filter(col("migration").eq("2026_12_25_000000_create_otp_tables"));

            noted.delete().await
        };
        for made in 0..=TABLES.len() {
            assert_eq!(forgets(made).await?, 1);
            // The row of the settings is written once all of them are made.
            if made > 0 {
                db::table("otp_settings").delete().await?;
            }
            let left = &TABLES[..made];
            if !left.is_empty() {
                let says = migrates(1).await;
                for table in left {
                    assert_eq!(rows(table).await?, 0, "it is there still");
                }
                assert_eq!(says.contains("cut short"), keeps_each_table, "{says}");
                if keeps_each_table {
                    does_as_told(&says, &["DROP"]).await?;
                } else {
                    forgets_tables(left).await?;
                }
            }
            migrates(0).await;
            for table in TABLES {
                assert_eq!(
                    rows(table).await?,
                    u64::from(table == "otp_settings"),
                    "{table} after {made}"
                );
            }
        }
        // After that row, too: nobody can tell it from the application's own, so the table is out of the way first.
        forgets(TABLES.len()).await?;
        let mut tries = 0;
        while app.command("migrate --force").await.exit_code() != 0 {
            tries += 1;
            assert!(tries < 3, "it goes through once somebody did as it says");
            does_as_told(&migrates(1).await, &["DROP", "RENAME", "BEGIN", "ALTER"]).await?;
            if !keeps_each_table {
                forgets_tables(&TABLES[1..]).await?;
            }
        }
        assert_eq!((rows("otp_settings").await?, rows("otp_settings_own").await?), (1, 1));

        // Nobody's rows are dropped for it.
        db::table("otp_tries")
            .insert(values! { user_id: 1, browser: "", wrong: 3, last_at: laravel::now() })
            .await?;
        forgets(TABLES.len()).await?;
        migrates(1).await;
        assert_eq!(rows("otp_tries").await?, 1);
        assert_eq!(rows("otp_people").await?, 0);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A table of the application's own that has the name of the settings: it isn't taken for the package's, with rows or
/// without, not even where its columns have the same names, and is as it was. The application has it still, by another name, once somebody did as the migration says.
#[laravel::test]
async fn a_table_of_the_applications_own_is_not_taken_for_the_settings() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_tables_own").await?;
    let app = Own::app(&world, &own.url);
    app.scope(async || {
        for rows_of_its_own in [0, 1] {
            app.command("migrate:fresh --force").await.assert_exit_code(0);
            forgets_tables(&["otp_settings_own"]).await.ok();
            forgets_tables(&TABLES).await?;
            let noted = db::table("migrations").filter(col("migration").eq("2026_12_25_000000_create_otp_tables"));
            assert_eq!(noted.delete().await?, 1);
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
            let ran = app.command("migrate --force").await;
            ran.assert_exit_code(1);
            let says = ran.error_output();
            assert!(says.contains("(otp_settings)"), "{says}");
            let own = db::table("otp_settings").filter(col("key").eq("ours")).count().await?;
            assert_eq!(own, rows_of_its_own, "it is as it was");

            let told = says
                .split("for itself")
                .nth(1)
                .expect(says)
                .split('`')
                .nth(1)
                .expect(says);
            for statement in told.split_inclusive(';') {
                db::default_connection()?
                    .query(AssertSqlSafe(statement.trim().to_owned()))
                    .unprepared()
                    .await?;
            }
            app.command("migrate --force").await.assert_exit_code(0);
            assert_eq!(rows("otp_settings").await?, 1);
            let own = db::table("otp_settings_own")
                .filter(col("key").eq("ours"))
                .count()
                .await?;
            assert_eq!(own, rows_of_its_own);
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}
