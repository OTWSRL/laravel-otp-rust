//! A run of `migrate` that was cut short, which on MySQL and MariaDB leaves the tables it had made.

mod common;

use common::*;
use laravel::db::{self, col, values};
use laravel::testing::prelude::*;
use serde_json::json;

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

#[laravel::test]
async fn a_migration_that_was_cut_short_is_made_good_by_the_next_run() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_tables").await?;
    let app = Own::app(&world, &own.url);
    let migrates = async |code: u8| {
        app.command("migrate --force").await.assert_exit_code(code);
    };
    migrates(0).await;
    app.scope(async || {
        let forgets = async |made: usize| {
            for table in &TABLES[made..] {
                db::default_connection()?.schema().drop(*table).await?;
            }
            let noted = db::table("migrations").filter(col("migration").eq("2026_12_25_000000_create_otp_tables"));

            noted.delete().await
        };
        for made in 0..=TABLES.len() {
            assert_eq!(forgets(made).await?, 1);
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
        forgets(TABLES.len()).await?;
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
