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

/// The application has somebody's account, and in it all there is about them here, in a transaction that goes on. That
/// person types codes in as many tabs as there are connections. Whoever comes meanwhile is served, nothing is said about
/// the codes, and once it is through the right one lets them in.
#[laravel::test]
async fn whoever_is_held_takes_nobodys_connection() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_connections").await?;
    let app = Own::served_with(&world, &own.url, "5");
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let (gus, hal) = (account("Gus", "editor").await?, account("Hal", "editor").await?);
        let mut hals = Browser::new(&app);
        hals.sign_in(&hal).await;
        sets_up_email(&mut hals, &world).await;
        let mut browser = Browser::new(&app);
        browser.sign_in(&gus).await;
        let (key, backups) = sets_up_an_app(&mut browser).await;
        app.travel(2.minutes());
        let mut tabs = Vec::new();
        for _ in 0..4 {
            let mut tab = Browser::new(&app);
            tab.sign_in(&gus).await.assert_redirect_to(CODE);
            tabs.push(tab);
        }
        // There is a count of wrong ones, and a code by email.
        tabs[0].type_code("app", "000000").await;

        let mut goes_on = db::begin().await?;
        let goes = gus.clone();
        goes_on.scope(async |_| goes.delete().await).await?;
        let right = app_shows(&key, 0);
        let codes = [
            ("app", &*right),
            ("app", "000000"),
            ("backup", &backups[0]),
            ("app", &right),
        ];
        let typed = tabs
            .iter_mut()
            .zip(codes)
            .map(|(tab, (way, code))| async move { said(tab.type_code(way, code).await) });
        let another = async {
            let mut took = Vec::new();
            for _ in 0..3 {
                laravel::task::sleep(500.milliseconds()).await;
                let began = Instant::now();
                let mut browser = Browser::new(&app);
                world.sent();
                browser.sign_in(&hal).await.assert_redirect_to(CODE);
                browser
                    .type_code("email", &world.code())
                    .await
                    .assert_redirect_to("/admin");
                took.push(began.elapsed().as_millis());
                app.travel(2.minutes());
            }

            took
        };
        let (said, took) = futures_util::future::join(futures_util::future::join_all(typed), another).await;
        assert!(took.iter().all(|took| *took < 2_000), "somebody else waited: {took:?}");
        assert!(
            said.iter().all(|one| *one == said[0]),
            "one of the codes is told from the others: {said:?}"
        );
        assert!(!said[0].contains("isn't right"), "{said:?}");
        assert_eq!(rows("otp_backup_codes").await?, 20);

        goes_on.rollback().await?;
        app.travel(16.minutes());
        let used = db::table("otp_backup_codes").filter(db::col("used_at").is_not_null());
        assert_eq!(used.count().await?, 0, "it isn't used up");
        let mut tab = Browser::new(&app);
        tab.sign_in(&gus).await.assert_redirect_to(CODE);
        tab.type_code("app", &app_shows(&key, 0))
            .await
            .assert_redirect_to("/admin");

        // Held for a moment, as by a save on the Users screen, they only wait.
        app.travel(2.minutes());
        let mut tab = Browser::new(&app);
        tab.sign_in(&gus).await.assert_redirect_to(CODE);
        let mut in_a_moment = db::begin().await?;
        in_a_moment.scope(async |_| gus.delete().await).await?;
        let code = app_shows(&key, 0);
        let typed = tab.type_code("app", &code);
        let let_go = async {
            laravel::task::sleep(1.seconds()).await;
            in_a_moment.rollback().await
        };
        let (typed, let_go) = futures_util::future::join(typed, let_go).await;
        let_go?;
        typed.assert_redirect_to("/admin");

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// An import writes rows that belong to somebody, in a transaction that goes on. The database holds their account for
/// that, so that it stays; they sign in with a code all the same.
#[laravel::test]
async fn whoever_an_import_names_signs_in_meanwhile() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_import").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "roles": role("editor").await?, "remember_days": "30" })).await?;
        let eli = account("Eli", "editor").await?;
        let key = if database().0 == "postgres" {
            "bigint"
        } else {
            "bigint unsigned"
        };
        db::default_connection()?
            .query(db::AssertSqlSafe(format!(
                "create table orders (account_id {key} not null, foreign key (account_id) references accounts (id))"
            )))
            .statement()
            .await?;
        let mut goes_on = db::begin().await?;
        let order = db::values! { account_id: eli.id };
        goes_on.scope(async |_| db::table("orders").insert(order).await).await?;

        let began = Instant::now();
        world.sent();
        let mut browser = Browser::new(&app);
        browser.sign_in(&eli).await.assert_redirect_to(CODE);
        let typed = [("way", "email"), ("code", &*world.code()), ("trust", "1")];
        browser.post(CODE, &typed).await.assert_redirect_to("/admin");
        assert!(
            began.elapsed().as_millis() < 2_000,
            "they waited for it: {:?}",
            began.elapsed()
        );
        assert_eq!(rows("otp_browsers").await?, 1);
        goes_on.rollback().await?;

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// The application gives somebody another address in a transaction that goes on, and an administrator says that one more
/// role must use a code. Others sign in meanwhile, and once that is through the codes of whoever was changed go to the
/// address they had.
#[laravel::test]
async fn a_role_is_named_while_one_of_its_people_is_changed() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_named").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let (eli, hal) = (account("Eli", "editor").await?, account("Hal", "editor").await?);
        let flo = account("Flo", "author").await?;
        let mut adas = Browser::new(&app);
        adas.sign_in(&ada).await.assert_redirect_to("/admin");
        let mut hals = Browser::new(&app);
        hals.sign_in(&hal).await;
        sets_up_email(&mut hals, &world).await;
        settings(&json!({ "roles": role("editor").await?, "remember_days": "30" })).await?;

        let (eli, had) = (eli.id, eli.email.clone());
        let mut goes_on = db::begin().await?;
        goes_on
            .scope(async |_| {
                let mut eli = Account::query().filter(Account::name.eq("Eli")).first_or_fail().await?;
                update!(eli {
                    email: "eli@elsewhere.test"
                })
                .await
            })
            .await?;
        let names = async {
            let both = format!("{},{}", role("author").await?, role("editor").await?);
            saves(&mut adas, &[("roles", &both)]).await;

            Ok::<_, laravel::Error>(())
        };
        let others = async {
            let mut took = Vec::new();
            for _ in 0..3 {
                laravel::task::sleep(500.milliseconds()).await;
                app.travel(2.minutes());
                let began = Instant::now();
                let mut browser = Browser::new(&app);
                world.sent();
                browser.sign_in(&hal).await.assert_redirect_to(CODE);
                browser
                    .type_code("email", &world.code())
                    .await
                    .assert_redirect_to("/admin");
                took.push(began.elapsed().as_millis());
            }
            // MariaDB before 10.6 can't pass over somebody, and notes nobody until it is through.
            let anybody = db::table("accounts").limit(1).skip_locked();
            let passes_over = db::transaction(async move |_| anybody.pluck::<i64>("id").await)
                .await
                .is_ok();
            let those = db::table("otp_people").filter(db::col("user_id").eq(flo.id));
            assert_eq!(
                those.count().await?,
                u64::from(passes_over),
                "one who is held keeps the others from being noted"
            );
            goes_on.commit().await?;

            Ok::<_, laravel::Error>(took)
        };
        let (named, took) = futures_util::future::join(names, others).await;
        named?;
        let took = took?;
        assert!(took.iter().all(|took| *took < 2_000), "somebody else waited: {took:?}");
        let noted = db::table("otp_people").filter(db::col("user_id").eq(eli));
        for _ in 0..30 {
            if noted
                .clone()
                .value::<Option<String>>("address")
                .await?
                .flatten()
                .as_ref()
                == Some(&had)
            {
                return Ok::<_, laravel::Error>(());
            }
            laravel::task::sleep(100.milliseconds()).await;
        }

        panic!("the address they had isn't noted");
    })
    .await?;

    own.drop(&app).await
}

/// Somebody is deleted just as their address is noted, on a server that takes a second to write the note down. The deletion
/// comes after it and takes it away: nothing is left of them.
#[laravel::test]
async fn nobody_is_noted_who_is_deleted_as_a_role_is_named() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_noted_and_gone").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eli = account("Eli", "editor").await?;
        let mut adas = Browser::new(&app);
        adas.sign_in(&ada).await.assert_redirect_to("/admin");
        let trigger = "create trigger takes_long before insert on otp_people for each row";
        let made = if database().0 == "postgres" {
            vec![
                "create function takes_long() returns trigger language plpgsql as $$ begin perform pg_sleep(1); return \
                 new; end $$"
                    .to_owned(),
                format!("{trigger} execute procedure takes_long()"),
            ]
        } else {
            vec![format!("{trigger} begin do sleep(1); end")]
        };
        for sql in made {
            db::default_connection()?
                .query(db::AssertSqlSafe(sql))
                .unprepared()
                .await?;
        }

        let id = eli.id;
        let editor = role("editor").await?;
        let names = [("roles", &*editor)];
        let named = saves(&mut adas, &names);
        let goes = async {
            laravel::task::sleep(500.milliseconds()).await;
            eli.delete().await
        };
        let (_, gone) = futures_util::future::join(named, goes).await;
        gone?;
        laravel::task::sleep(2.seconds()).await;
        let left = db::table("otp_people").filter(db::col("user_id").eq(id));
        assert_eq!(left.count().await?, 0, "a note is left of somebody who is gone");

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}
