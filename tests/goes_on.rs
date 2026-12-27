//! What the application does in a transaction of its own that goes on for a while keeps nobody from signing in. Only a
//! server shows it, with sessions and a database of the test's own.

mod common;

use std::time::Instant;

use common::*;
use laravel::db;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

const TABLES: [&str; 6] = [
    "otp_people",
    "otp_methods",
    "otp_backup_codes",
    "otp_browsers",
    "otp_codes",
    "otp_tries",
];

/// The application deletes people in a transaction that goes on. Others are sent codes meanwhile, type them, wrong ones
/// too, have a browser remembered and set a way up. And what is written about those who are deleted after that
/// transaction first looked at the database is gone once it is through.
///
/// On every server the settings' row was held by the deletion until then, and whoever writes anything waits for that. MySQL
/// and MariaDB lock the place where somebody's rows are looked for as well, and others' may belong there.
#[laravel::test]
async fn people_deleted_in_a_long_transaction_keep_nobody_from_signing_in() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_goes_on").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "remember_days": "30" })).await?;
        let (ben, eli) = (account("Ben", "editor").await?, account("Eli", "editor").await?);
        let (cy, dan, fay) = (
            account("Cy", "editor").await?,
            account("Dan", "editor").await?,
            account("Fay", "editor").await?,
        );
        for who in [&ben, &cy] {
            let mut browser = Browser::new(&app);
            browser.sign_in(who).await;
            assert_eq!(sets_up_email(&mut browser, &world).await.len(), 10);
        }
        let mut dans = Browser::new(&app);
        dans.sign_in(&dan).await;
        let (key, _) = sets_up_an_app(&mut dans).await;
        app.travel(2.minutes());

        let gone = [ben.id, eli.id];
        let mut goes_on = db::begin().await?;
        goes_on.scope(async |_| Account::query().count().await).await?;
        world.sent();
        let mut bens = Browser::new(&app);
        bens.sign_in(&ben).await.assert_redirect_to(CODE);
        assert_eq!(world.code().len(), 6);
        goes_on
            .scope(async |_| {
                ben.delete().await?;
                eli.delete().await
            })
            .await?;

        let mut took = Vec::new();
        let mut began = Instant::now();
        let mut and = |what: &'static str| {
            took.push((what, began.elapsed().as_millis()));
            began = Instant::now();
        };
        world.sent();
        let mut cys = Browser::new(&app);
        cys.sign_in(&cy).await.assert_redirect_to(CODE);
        and("Cy is sent a code");
        cys.type_code("email", "000000").await;
        and("Cy types a wrong one");
        cys.post(CODE, &[("way", "email"), ("code", &world.code()), ("trust", "1")])
            .await
            .assert_redirect_to("/admin");
        and("Cy types the right one, in a browser to be remembered");
        let mut dans = Browser::new(&app);
        dans.sign_in(&dan).await;
        dans.type_code("app", "000000").await;
        and("Dan types a wrong one");
        dans.type_code("app", &app_shows(&key, 0))
            .await
            .assert_redirect_to("/admin");
        and("Dan types the right one");
        let mut fays = Browser::new(&app);
        fays.sign_in(&fay).await;
        assert_eq!(sets_up_email(&mut fays, &world).await.len(), 10);
        and("Fay sets email up");
        assert!(took.iter().all(|(_, took)| *took < 2_000), "somebody waited: {took:?}");

        assert_eq!(rows("otp_browsers").await?, 1);

        goes_on.commit().await?;
        let mut left = Vec::new();
        for _ in 0..50 {
            left.clear();
            for table in TABLES {
                let theirs = db::table(table).filter(db::col("user_id").is_in(gone));
                if theirs.count().await? > 0 {
                    left.push(table);
                }
            }
            if left.is_empty() {
                return Ok::<_, laravel::Error>(());
            }
            laravel::task::sleep(100.milliseconds()).await;
        }

        panic!("what is left of those who are gone: {left:?}");
    })
    .await?;

    own.drop(&app).await
}

/// Somebody is deleted, or given another address, in such a transaction, and signs in meanwhile. Whatever is written about
/// them waits for it, and nobody else does.
#[laravel::test]
async fn whoever_is_deleted_or_changed_meanwhile_waits_alone() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_waits_alone").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let gus = account("Gus", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&gus).await;
        let (key, _) = sets_up_an_app(&mut browser).await;
        app.travel(2.minutes());
        settings(&json!({ "roles": role("editor").await?, "remember_days": "30" })).await?;
        let (ben, eli) = (account("Ben", "editor").await?, account("Eli", "editor").await?);

        for (who, is_deleted, way) in [(ben, true, "email"), (eli, false, "email"), (gus, false, "app")] {
            let name = who.name.clone();
            let other = account(&format!("{name}s-friend"), "editor").await?;
            let (mut types, mut asks) = (Browser::new(&app), Browser::new(&app));
            for browser in [&mut types, &mut asks] {
                browser.sign_in(&who).await.assert_redirect_to(CODE);
            }
            // The right one is kept with the browser it was typed in.
            let code = match way {
                "app" => app_shows(&key, 0),
                _ => "000000".to_owned(),
            };

            let mut goes_on = db::begin().await?;
            goes_on
                .scope(async |_| {
                    if is_deleted {
                        return who.delete().await;
                    }
                    let mut who = who;
                    update!(who {
                        email: format!("{}@elsewhere.test", who.id)
                    })
                    .await
                })
                .await?;
            let typed = [("way", way), ("code", &code), ("trust", "1")];
            let types = types.post(CODE, &typed);
            let asks = asks.send_code("email");
            let another = async {
                laravel::task::sleep(500.milliseconds()).await;
                let began = Instant::now();
                let mut browser = Browser::new(&app);
                browser.sign_in(&other).await.assert_redirect_to(CODE);
                browser.type_code("email", "000000").await;

                began.elapsed()
            };
            let (_, _, took) = futures_util::future::join3(types, asks, another).await;
            assert!(took.as_millis() < 2_000, "somebody else waited for {name}: {took:?}");
            let about = db::table("otp_codes").filter(db::col("user_id").eq(other.id));
            assert_eq!(about.count().await?, 1, "{name}");
            goes_on.rollback().await?;
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}
