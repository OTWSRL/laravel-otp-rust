//! A run of `migrate` that was cut short, which on MySQL and MariaDB leaves the tables it had made.

mod common;

use common::*;
use laravel::db::{self, AssertSqlSafe, col, values};
use laravel::testing::prelude::*;
use serde_json::json;

async fn forgets_tables(tables: &[&str]) -> laravel::Result<()> {
    for table in tables {
        db::default_connection()?.schema().drop(*table).await?;
    }

    Ok(())
}

/// Does what stands between backquotes in `says` and begins with DROP, each statement as it is printed.
async fn does_as_told(says: &str) -> laravel::Result<()> {
    let told = says.split('`').find(|told| told.starts_with("DROP"));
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

/// Nobody can tell what such a run left from tables of the application's own, so nothing is dropped. Where a run can be cut
/// between two tables the migration says what to do, and done as it is printed it goes through.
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
            // The settings are taken as they are.
            let left = &TABLES[1.min(made)..made];
            if !left.is_empty() {
                let says = migrates(1).await;
                for table in left {
                    assert_eq!(rows(table).await?, 0, "it is there still");
                }
                assert_eq!(says.contains("cut short"), keeps_each_table, "{says}");
                if keeps_each_table {
                    does_as_told(&says).await?;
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
        // Before the row of the settings, too, and the settings that are there stay.
        forgets(1).await?;
        db::table("otp_settings").delete().await?;
        migrates(0).await;
        assert_eq!(rows("otp_settings").await?, 1);
        settings(&json!({ "minutes": "7" })).await?;
        forgets(1).await?;
        migrates(0).await;
        let kept = db::table("otp_settings").value::<String>("choices").await?;
        assert_eq!(kept.as_deref(), Some(r#"{"minutes":"7"}"#));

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
