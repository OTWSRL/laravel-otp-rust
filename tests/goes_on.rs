//! What the application does in a transaction of its own that goes on for a while keeps nobody from signing in. Only a
//! server shows it, with sessions and a database of the test's own.

mod common;

use std::time::Instant;

use common::*;
use futures_util::future::join3;
use laravel::db;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;
use spatie_permission::HasRoles;

const ONE_WRITES: &str = "one connection writes there at a time, so nobody meets a transaction that goes on";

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
        left_out(ONE_WRITES);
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
        left_out(ONE_WRITES);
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
        left_out(ONE_WRITES);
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

/// Two wrong codes at the same moment are both told so, and both count, also where another transaction has just given up the
/// place in the table that both of them write to.
#[laravel::test]
async fn two_wrong_codes_at_the_same_moment_both_count() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_both_count").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let dan = account("Dan", "editor").await?;
        let mut dans = Browser::new(&app);
        dans.sign_in(&dan).await;
        sets_up_an_app(&mut dans).await;
        let mut dans = Browser::new(&app);
        dans.sign_in(&dan).await.assert_redirect_to(CODE);
        dans.type_code("app", "000000").await.assert_guest();
        let browser: Option<String> = db::table("otp_tries").value("browser").await?;
        db::table("otp_tries").delete().await?;

        let mut gives_up = db::begin().await?;
        let count = db::values! { user_id: dan.id, browser: browser, wrong: 1, last_at: laravel::now().timestamp() };
        gives_up
            .scope(async |_| db::table("otp_tries").insert(count).await)
            .await?;
        let wrong = || dans.cookies(app.post(CODE).form([("way", "app"), ("code", "000000")]));
        let gives_up = async {
            while gives_up.scope(async |_| waiting().await).await? < 2 {}

            gives_up.rollback().await
        };
        let (given_up, one, other) = join3(gives_up, wrong().into_future(), wrong().into_future()).await;
        given_up?;
        for told in [one, other] {
            told.assert_redirect_to(CODE).assert_guest();
        }
        assert_eq!(db::table("otp_tries").pluck::<i64>("wrong").await?, [2]);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// How many other transactions wait for the one this is asked in. SQLite doesn't tell: there one waits before its first
/// statement, and is given half a second to come to it.
async fn waiting() -> laravel::Result<i64> {
    let (after, waiting) = match database().0.as_str() {
        "sqlite" => (500, "select 99"),
        "postgres" => (
            10,
            "select count(*) from pg_locks where not granted and pg_backend_pid() = any(pg_blocking_pids(pid))",
        ),
        // The two look again no sooner than a tenth of a second after they were asked last.
        _ => (
            150,
            "select count(*) from information_schema.innodb_trx one join information_schema.processlist theirs \
             on theirs.id = one.trx_mysql_thread_id where one.trx_state = 'LOCK WAIT' and theirs.db = database()",
        ),
    };
    laravel::task::sleep(after.milliseconds()).await;
    let waiting: Option<i64> = db::default_connection()?.query(waiting).scalar().await?;

    Ok(waiting.unwrap_or(0))
}

/// An import writes rows that belong to somebody, in a transaction that goes on. The database holds their account for
/// that, so that it stays; they sign in with a code all the same.
#[laravel::test]
async fn whoever_an_import_names_signs_in_meanwhile() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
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
        left_out(ONE_WRITES);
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
            let those = db::table("otp_people").filter(db::col("user_id").eq(flo.id));
            assert!(
                those.exists().await?,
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
        left_out(ONE_WRITES);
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

/// The same for what is pressed on the card of the Profile screen, "Cancel" and the code that ends a set-up, and for a
/// sign-in that asks for no code and clears what was noted of them.
#[laravel::test]
async fn whoever_is_held_and_presses_a_button_takes_nobodys_connection() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_buttons").await?;
    let app = Own::served_with(&world, &own.url, "5");
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let (gus, hal) = (account("Gus", "editor").await?, account("Hal", "editor").await?);
        let eli = account("Eli", "editor").await?;
        let mut hals = Browser::new(&app);
        hals.sign_in(&hal).await;
        sets_up_email(&mut hals, &world).await;
        // From a time when a role of his had to use a code.
        let noted = db::values! { user_id: eli.id, address: "eli@before.test" };
        db::table("otp_people").insert(noted).await?;
        let mut tabs = Vec::new();
        for _ in 0..6 {
            let mut tab = Browser::new(&app);
            tab.sign_in(&gus).await.assert_redirect_to("/admin");
            tabs.push(tab);
        }
        world.sent();
        let card = tabs[0].press("start", json!({ "way": "email" })).await.card();
        let confirms = also(&card.button("confirm", "email").unwrap(), &[("code", &world.code())]);
        app.travel(2.minutes());

        let mut goes_on = db::begin().await?;
        let goes = [gus.clone(), eli.clone()];
        goes_on
            .scope(async |_| {
                for one in goes {
                    one.delete().await?;
                }

                Ok::<_, laravel::Error>(())
            })
            .await?;
        let pressed = tabs.iter_mut().enumerate().map(|(number, tab)| {
            let confirms = confirms.clone();

            async move {
                match number % 2 {
                    0 => tab.press("confirm", confirms).await.status,
                    _ => tab.press("back", json!({})).await.status,
                }
            }
        });
        let signs_in = async {
            let began = Instant::now();
            let mut browser = Browser::new(&app);
            browser.sign_in(&eli).await.assert_redirect_to("/admin");

            began.elapsed()
        };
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
            let began = Instant::now();
            laravel::task::sleep(3.seconds()).await;
            goes_on.rollback().await?;

            Ok::<_, laravel::Error>((took, began.elapsed()))
        };
        let began = Instant::now();
        let pressed = async {
            let pressed = futures_util::future::join_all(pressed).await;

            (pressed, began.elapsed())
        };
        let ((pressed, waited), signed_in, others) = futures_util::future::join3(pressed, signs_in, another).await;
        let (took, _) = others?;
        assert!(took.iter().all(|took| *took < 2_000), "somebody else waited: {took:?}");
        assert!(waited.as_millis() < 4_500, "they are told late: {waited:?}");
        assert!(signed_in.as_millis() < 2_000, "they wait for nothing: {signed_in:?}");
        assert!(pressed.iter().all(|status| *status == 422), "{pressed:?}");

        // Nothing was used up, and what was begun is there still.
        let codes = tabs[0].press("confirm", confirms).await.card().codes();
        assert_eq!(codes.len(), 10);
        // The next sign-in clears what was noted.
        Browser::new(&app).sign_in(&eli).await.assert_redirect_to("/admin");
        let noted = db::table("otp_people").filter(db::col("user_id").eq(eli.id));
        assert_eq!(noted.value::<Option<String>>("address").await?.flatten(), None);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A set-up that waits for its sender's account is begun, and called off, only for who still may once it is free: one that
/// was begun would take the place of their own.
#[laravel::test]
async fn whoever_lost_their_role_during_the_wait_begins_and_ends_no_set_up() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_begins").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let ada = account("Ada", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await.assert_redirect_to("/admin");
        browser.press("start_app", json!({})).await.card();
        let theirs = db::table("otp_people").filter(db::col("user_id").eq(ada.id));
        let begun = async || theirs.clone().value::<Option<String>>("begun").await;
        let before = begun().await?;
        assert!(matches!(before, Some(Some(_))));

        for (action, values) in [
            ("start_app", json!({})),
            ("send", json!({ "way": "email" })),
            ("back", json!({})),
        ] {
            for loses_it in [true, false] {
                let mut other = db::begin().await?;
                other
                    .scope(async |_| {
                        let account = db::table("accounts").filter(db::col("id").eq(ada.id));
                        account.lock_for_update().value::<i64>("id").await?;
                        if loses_it {
                            ada.remove_role("editor").await?;
                        }

                        Ok::<_, laravel::Error>(())
                    })
                    .await?;
                let ends = async {
                    laravel::task::sleep(400.milliseconds()).await;

                    other.commit().await
                };
                let began = Instant::now();
                let (pressed, ended) = futures_util::future::join(browser.press(action, values.clone()), ends).await;
                ended?;
                assert!(began.elapsed().as_millis() >= 400, "{action} didn't wait");
                if loses_it {
                    assert_eq!(pressed.status, 403, "{action}");
                    assert_eq!(begun().await?, before, "{action}");
                    ada.assign_role("editor").await?;
                } else {
                    pressed.card();
                    assert_ne!(begun().await?, before, "{action}");
                    theirs
                        .clone()
                        .update(db::values! { begun: before.clone().flatten() })
                        .await?;
                }
                app.travel(2.minutes());
            }
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// Somebody types the right code again and again while the application has their account, as the page tells them to. None
/// of it was looked at, so none counts: once it is through the code lets them in.
#[laravel::test]
async fn a_code_that_was_not_looked_at_is_no_try() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_no_try").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let gus = account("Gus", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&gus).await;
        let (key, backups) = sets_up_an_app(&mut browser).await;
        app.travel(2.minutes());
        let mut tabs = Vec::new();
        for _ in 0..5 {
            let mut tab = Browser::new(&app);
            tab.sign_in(&gus).await.assert_redirect_to(CODE);
            tabs.push(tab);
        }

        let mut goes_on = db::begin().await?;
        let goes = gus.clone();
        goes_on.scope(async |_| goes.delete().await).await?;
        let right = app_shows(&key, 0);
        // The wrong one gets the same answer: nobody learns by it which of them is right.
        for codes in [
            [
                ("app", &*right),
                ("app", "000000"),
                ("app", &right),
                ("backup", &backups[0]),
                ("backup", "none"),
            ],
            [
                ("app", &*right),
                ("app", &right),
                ("app", "111111"),
                ("app", &right),
                ("app", &right),
            ],
        ] {
            let typed = tabs
                .iter_mut()
                .zip(codes)
                .map(|(tab, (way, code))| async move { said(tab.type_code(way, code).await) });
            let said = futures_util::future::join_all(typed).await;
            assert!(
                said.iter()
                    .all(|one| *one == said[0] && one.contains("wasn't looked at")),
                "{said:?}"
            );
        }
        goes_on.rollback().await?;

        assert_eq!(rows("otp_tries").await?, 0);
        tabs[0].type_code("app", &right).await.assert_redirect_to("/admin");

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A role is named while the application holds one of its people, and a manager gives that person another address, whose
/// save waits as well. The noting comes after it: their codes go to the address the manager gave them, and not to the
/// one that was read before.
#[laravel::test]
async fn an_address_a_manager_gives_as_a_role_is_named_is_where_codes_go() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_given_and_named").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eli = account("Eli", "editor").await?;
        let (mut names, mut gives) = (Browser::new(&app), Browser::new(&app));
        for browser in [&mut names, &mut gives] {
            browser.sign_in(&ada).await.assert_redirect_to("/admin");
        }
        let path = format!("/admin/users/{}/edit", eli.id);
        let page = gives.page(&path).await;
        let mut form = vec![
            ("values[name]".to_owned(), "Eli".to_owned()),
            ("values[email]".to_owned(), "eli@given.test".to_owned()),
            ("values[password]".to_owned(), String::new()),
        ];
        let holds = page["props"]["values"]["role"].as_str().expect("the role they hold");
        form.push(("values[role]".to_owned(), holds.to_owned()));

        let mut goes_on = db::begin().await?;
        let of = db::table("accounts").filter(db::col("id").eq(eli.id));
        goes_on
            .scope(async |_| of.update(db::values! { name: "Eli" }).await)
            .await?;
        let editor = role("editor").await?;
        let roles = [("roles", &*editor)];
        let named = saves(&mut names, &roles);
        let given = async {
            laravel::task::sleep(1.seconds()).await;
            gives.put(&path, &form).await;
        };
        let lets_go = async {
            laravel::task::sleep(3.seconds()).await;
            goes_on.commit().await
        };
        let (_, (), let_go) = futures_util::future::join3(named, given, lets_go).await;
        let_go?;
        let eli = Account::find_or_fail(eli.id).await?;
        assert_eq!(eli.email, "eli@given.test");
        // The noting tries again every half second.
        laravel::task::sleep(2.seconds()).await;

        world.sent();
        Browser::new(&app).sign_in(&eli).await.assert_redirect_to(CODE);
        let to: Vec<String> = world.sent().into_iter().map(|sent| sent.to).collect();
        assert_eq!(to, ["eli@given.test"]);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// Somebody's address is changed, on a page that asks for no code, while the console resets them. A reset sends their codes
/// to the address their account has, so the one that is new is what the command has to say, and not the one it read
/// before.
#[laravel::test]
async fn a_reset_sees_the_address_that_is_changed_meanwhile() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_reset_meanwhile").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "roles": role("editor").await? })).await?;
        let eli = account("Eli", "editor").await?;
        let id = eli.id;

        let mut goes_on = db::begin().await?;
        goes_on
            .scope(async |_| {
                let mut eli = eli;
                update!(eli {
                    email: "thief@elsewhere.test"
                })
                .await
            })
            .await?;
        let named = format!("otp:reset {id}");
        let resets = app.command(&named);
        let lets_go = async {
            laravel::task::sleep(1.seconds()).await;
            goes_on.commit().await
        };
        let (reset, let_go) = futures_util::future::join(async { resets.await }, lets_go).await;
        let_go?;
        let said = format!("{} {}", reset.output(), reset.error_output());
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            said.contains("go to eli@example.test and not to the account's address, thief@elsewhere.test"),
            "{said}"
        );
        reset.assert_exit_code(1);
        let noted = db::table("otp_people").filter(db::col("user_id").eq(id));
        assert_eq!(
            noted.value::<Option<String>>("address").await?.flatten().as_deref(),
            Some("eli@example.test")
        );

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// The same for what takes a way, the backup codes or the remembered browsers away, and for a manager's reset. The admin
/// waits for the account with a connection and one of the few places for such changes, so these ask whether it is held
/// before that.
#[laravel::test]
async fn whoever_is_held_and_takes_something_away_is_told_so() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_taken_away").await?;
    let app = Own::served_with(&world, &own.url, "5");
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let (ada, hal) = (account("Ada", "administrator").await?, account("Hal", "editor").await?);
        let gus = account("Gus", "editor").await?;
        let mut hals = Browser::new(&app);
        hals.sign_in(&hal).await;
        sets_up_email(&mut hals, &world).await;
        let mut browser = Browser::new(&app);
        browser.sign_in(&gus).await;
        let (_, backups) = sets_up_an_app(&mut browser).await;
        let mut tabs = Vec::new();
        for backup in &backups[..3] {
            let mut tab = Browser::new(&app);
            tab.sign_in(&gus).await.assert_redirect_to(CODE);
            tab.type_code("backup", backup).await.assert_redirect_to("/admin");
            tabs.push(tab);
        }
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await.assert_redirect_to("/admin");
        let reset = format!("/admin/users/{}/sections/two_step/reset", gus.id);

        let mut goes_on = db::begin().await?;
        let of = db::table("accounts").filter(db::col("id").eq(gus.id));
        goes_on
            .scope(async |_| of.update(db::values! { name: "Gus" }).await)
            .await?;
        let took = async |pressed: std::pin::Pin<Box<dyn Future<Output = Pressed> + '_>>| {
            let began = Instant::now();
            let pressed = pressed.await;

            (pressed.status, pressed.answer.to_string(), began.elapsed().as_millis())
        };
        let [first, second, third] = &mut tabs[..] else {
            panic!("three tabs")
        };
        let pressed = futures_util::future::join_all([
            took(Box::pin(first.press_with_password("remove", json!({ "way": "app" })))),
            took(Box::pin(second.press("new_codes", json!({})))),
            took(Box::pin(third.press("forget", json!({})))),
            took(Box::pin(manager.press_at_with_password(&reset, json!({})))),
        ]);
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
        // Longer than whoever presses one of them is told to wait, and than the admin would.
        let lets_go = async {
            laravel::task::sleep(6.seconds()).await;
            goes_on.rollback().await
        };
        let (pressed, others, let_go) = futures_util::future::join3(pressed, another, lets_go).await;
        let_go?;
        assert!(
            others.iter().all(|took| *took < 2_000),
            "somebody else waited: {others:?}"
        );
        for (status, answer, took) in &pressed {
            assert_eq!(*status, 422, "{answer}");
            assert!(
                answer.contains("Nothing was changed: something else is changing this person's account"),
                "{answer}"
            );
            assert!(*took < 4_500, "they are told late: {took}");
        }
        assert_eq!((rows("otp_methods").await?, rows("otp_backup_codes").await?), (2, 20));
        third.press("forget", json!({})).await.card();

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// Somebody is deleted by a plain statement, of which nothing tells this package, while the console resets them: what was
/// left of them goes all the same.
#[laravel::test]
async fn a_reset_of_somebody_who_goes_meanwhile_leaves_nothing_of_them() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_reset_gone").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let gus = account("Gus", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&gus).await;
        sets_up_an_app(&mut browser).await;

        let mut goes_on = db::begin().await?;
        let of = db::table("accounts").filter(db::col("id").eq(gus.id));
        goes_on.scope(async |_| of.delete().await).await?;
        let named = format!("otp:reset {}", gus.id);
        let resets = app.command(&named);
        let lets_go = async {
            laravel::task::sleep(1.seconds()).await;
            goes_on.commit().await
        };
        let (reset, let_go) = futures_util::future::join(async { resets.await }, lets_go).await;
        let_go?;
        let said = format!("{} {}", reset.output(), reset.error_output());
        assert!(said.contains("who is gone, was removed"), "{said}");
        reset.assert_exit_code(0);
        for table in [
            "otp_methods",
            "otp_backup_codes",
            "otp_people",
            "otp_browsers",
            "otp_codes",
        ] {
            assert_eq!(rows(table).await?, 0, "{table}");
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A role is named while the application holds one of its people for longer than that person is tried, on a site with few
/// connections. The settings are saved at once, and others go on saving their profiles.
#[laravel::test]
async fn whoever_is_held_as_a_role_is_named_keeps_no_other_change_waiting() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_named_few").await?;
    let app = Own::served_with(&world, &own.url, "5");
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let (ada, bo) = (
            account("Ada", "administrator").await?,
            account("Bo", "administrator").await?,
        );
        let eli = account("Eli", "editor").await?;
        let (mut names, mut saves_own) = (Browser::new(&app), Browser::new(&app));
        names.sign_in(&ada).await.assert_redirect_to("/admin");
        saves_own.sign_in(&bo).await.assert_redirect_to("/admin");

        let mut goes_on = db::begin().await?;
        let of = db::table("accounts").filter(db::col("id").eq(eli.id));
        goes_on
            .scope(async |_| of.update(db::values! { name: "Eli" }).await)
            .await?;
        let editor = role("editor").await?;
        let began = Instant::now();
        saves(&mut names, &[("roles", &editor)]).await;
        assert!(
            began.elapsed().as_millis() < 2_000,
            "the settings: {:?}",
            began.elapsed()
        );
        for name in ["Bo One", "Bo Two", "Bo Three"] {
            let form = [
                ("values[name]".to_owned(), name.to_owned()),
                ("values[email]".to_owned(), bo.email.clone()),
                ("values[password]".to_owned(), String::new()),
            ];
            let began = Instant::now();
            saves_own.put("/admin/profile", &form).await;
            assert!(began.elapsed().as_millis() < 2_000, "{name}: {:?}", began.elapsed());
            assert_eq!(Account::find_or_fail(bo.id).await?.name, name);
        }
        goes_on.rollback().await?;

        for _ in 0..30 {
            let noted = db::table("otp_people").filter(db::col("user_id").eq(eli.id));
            if noted.value::<Option<String>>("address").await?.flatten() == Some(eli.email.clone()) {
                return Ok::<_, laravel::Error>(());
            }
            laravel::task::sleep(100.milliseconds()).await;
        }

        panic!("Eli isn't noted");
    })
    .await?;

    own.drop(&app).await
}

/// Whoever is held for longer than the ten seconds they are tried isn't noted, and nobody goes on with it. The next save of
/// the settings does.
#[laravel::test]
async fn whoever_is_held_for_long_as_a_role_is_named_is_given_up() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_named_long").await?;
    let app = Own::served_with(&world, &own.url, "5");
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eli = account("Eli", "editor").await?;
        let mut names = Browser::new(&app);
        names.sign_in(&ada).await.assert_redirect_to("/admin");
        let is_noted = async || {
            let noted = db::table("otp_people").filter(db::col("user_id").eq(eli.id));
            let address = noted.value::<Option<String>>("address").await?.flatten();

            Ok::<_, laravel::Error>(address == Some(eli.email.clone()))
        };

        let mut goes_on = db::begin().await?;
        let of = db::table("accounts").filter(db::col("id").eq(eli.id));
        goes_on
            .scope(async |_| of.update(db::values! { name: "Eli" }).await)
            .await?;
        let editor = role("editor").await?;
        saves(&mut names, &[("roles", &editor)]).await;
        laravel::task::sleep(12.seconds()).await;
        goes_on.rollback().await?;
        laravel::task::sleep(1_500.milliseconds()).await;
        assert!(!is_noted().await?, "somebody goes on with it");

        saves(&mut names, &[("roles", &editor)]).await;
        assert!(is_noted().await?);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// Browsers are to be remembered for a shorter time while the application deletes somebody who had one remembered. That one
/// can't be taken away yet, so nothing is saved, and whoever does it is told at once. Others are sent codes meanwhile: the
/// save doesn't keep the settings' row while it waits. Once the deletion is through, the save is made.
#[laravel::test]
async fn browsers_of_somebody_who_is_held_keep_no_sign_in_waiting() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_shorter").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "remember_days": "30" })).await?;
        let (ada, ben, hal) = (
            account("Ada", "administrator").await?,
            account("Ben", "editor").await?,
            account("Hal", "editor").await?,
        );
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await.assert_redirect_to("/admin");
        let mut hals = Browser::new(&app);
        hals.sign_in(&hal).await;
        sets_up_email(&mut hals, &world).await;
        let later = laravel::now().timestamp() + (20 * 24).hours();
        for (who, browser) in [(&ben, "a"), (&hal, "b")] {
            db::table("otp_browsers")
                .insert(db::values! { user_id: who.id, browser_hash: browser.repeat(64), expires_at: later })
                .await?;
        }

        let mut goes_on = db::begin().await?;
        let goes = ben.clone();
        goes_on.scope(async |_| goes.delete().await).await?;
        app.travel(61.seconds());
        world.sent();
        let began = Instant::now();
        let shorter = async {
            let refused = saves(&mut manager, &[("remember_days", "7")]).await;
            refused.assert_redirect_to(SETTINGS);
            let took = began.elapsed();
            manager
                .get(SETTINGS)
                .await
                .assert_see("Nothing was saved: something else is changing somebody who has a remembered browser");

            took
        };
        let sent = async {
            laravel::task::sleep(100.milliseconds()).await;
            let began = Instant::now();
            Browser::new(&app).sign_in(&hal).await.assert_redirect_to(CODE);
            assert_eq!(world.code().len(), 6);

            began.elapsed()
        };
        let (saved, sent) = futures_util::future::join(shorter, sent).await;
        assert!(
            saved.as_millis() < 2_000 && sent.as_millis() < 2_000,
            "the settings took {saved:?}, a code {sent:?}"
        );
        assert_eq!(stored().await?["remember_days"], "30");
        assert_eq!(rows("otp_browsers").await?, 2);

        goes_on.rollback().await?;
        saves(&mut manager, &[("remember_days", "7")])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["remember_days"], "7");
        assert_eq!(rows("otp_browsers").await?, 0);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// Somebody is deleted in a transaction that goes on, who was sent codes and typed wrong ones long ago. Whoever is sent a
/// code or types a wrong one next clears a few of the old ones away, and waits for none of these.
#[laravel::test]
async fn what_is_old_of_somebody_who_is_held_keeps_nobody_waiting() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_old_held").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let (ben, cy) = (account("Ben", "editor").await?, account("Cy", "editor").await?);
        for who in [&ben, &cy] {
            let mut browser = Browser::new(&app);
            browser.sign_in(who).await;
            sets_up_email(&mut browser, &world).await;
            Browser::new(&app).sign_in(who).await;
            browser.sign_in(who).await;
        }
        app.travel(2.minutes());
        let mut bens = Browser::new(&app);
        bens.sign_in(&ben).await.assert_redirect_to(CODE);
        bens.type_code("email", "000000").await;
        app.travel((40 * 24).hours());

        let mut goes_on = db::begin().await?;
        goes_on.scope(async |_| ben.delete().await).await?;
        let mut cys = Browser::new(&app);
        for (sends, types) in [("sent a code", "types a wrong one"), ("again", "again")] {
            let began = Instant::now();
            cys.sign_in(&cy).await.assert_redirect_to(CODE);
            assert!(began.elapsed().as_millis() < 2_000, "{sends}: {:?}", began.elapsed());
            let began = Instant::now();
            cys.type_code("email", "000000").await;
            assert!(began.elapsed().as_millis() < 2_000, "{types}: {:?}", began.elapsed());
            app.travel(2.minutes());
        }
        goes_on.rollback().await?;

        // They go with the next code.
        cys.sign_in(&cy).await.assert_redirect_to(CODE);
        let old = db::table("otp_codes").filter(db::col("created_at").le(laravel::now().timestamp() - 24.hours()));
        assert_eq!(old.count().await?, 0);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A version of the application that adds a column to its users is put beside one that is running, which goes on. PostgreSQL
/// refuses a statement that asked for every column there was, once on each connection that has prepared it.
#[laravel::test]
async fn a_column_that_is_added_to_the_users_stops_nobody() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_grows").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        let (ada, ben) = (account("Ada", "administrator").await?, account("Ben", "editor").await?);
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await.assert_redirect_to("/admin");
        let mut bens = Browser::new(&app);
        bens.sign_in(&ben).await.assert_redirect_to("/admin");
        for grows in [false, true] {
            if grows {
                let more = db::default_connection()?.query("alter table accounts add column more int null");
                more.statement().await?;
            }
            sets_up_email(&mut bens, &world).await;
            world.sent();
            let mut another = Browser::new(&app);
            another.sign_in(&ben).await.assert_redirect_to(CODE);
            another
                .type_code("email", &world.code())
                .await
                .assert_redirect_to("/admin");
            let reset = format!("/admin/users/{}/sections/two_step/reset", ben.id);
            let reset = manager.press_at_with_password(&reset, json!({})).await;
            assert_eq!(
                reset.said(),
                "Two-step sign-in was reset for Ben.",
                "a column more: {grows}"
            );
            let named = format!("otp:reset {}", ben.email);
            app.command(&named).await.assert_exit_code(0);
            app.travel(2.minutes());
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// The fields of Edit User as they are, with these in the place of its own.
async fn edited(browser: &mut Browser<'_>, person: &Account, (field, value): (&str, &str)) -> Vec<(String, String)> {
    let page = browser.page(&format!("/admin/users/{}/edit", person.id)).await;
    let holds = page["props"]["values"]["role"].as_str().expect("the role they hold");

    [
        ("name", &*person.name),
        ("email", &*person.email),
        ("password", ""),
        ("role", holds),
    ]
    .map(|(name, there)| {
        let value = if name == field { value } else { there };

        (format!("values[{name}]"), value.to_owned())
    })
    .to_vec()
}

/// A code is sent to somebody on a server that takes three seconds to write it down, and a manager gives them a new
/// password meanwhile. On PostgreSQL that is there at once: what a sign-in writes holds the account against its deletion and
/// nothing else. The other servers have one lock for all of it.
#[laravel::test]
async fn a_new_password_waits_for_no_code_that_is_written_down() -> laravel::Result<()> {
    if database().0 != "postgres" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_beside_a_code").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "roles": role("editor").await? })).await?;
        let ada = account("Ada", "administrator").await?;
        let eli = account("Eli", "editor").await?;
        let mut adas = Browser::new(&app);
        adas.sign_in(&ada).await.assert_redirect_to("/admin");
        // As the page sends a password: in quotes, as JSON.
        let form = edited(&mut adas, &eli, ("password", "\"a-new-password-1\"")).await;
        for sql in [
            "create function takes_long() returns trigger language plpgsql as $$ begin perform pg_sleep(3); return new; \
             end $$",
            "create trigger slow after insert on otp_codes for each row execute procedure takes_long()",
        ] {
            db::default_connection()?.query(sql).unprepared().await?;
        }

        let mut elis = Browser::new(&app);
        let signs_in = async {
            let status = elis.sign_in(&eli).await.status().as_u16();

            (status, Instant::now())
        };
        let gives = async {
            laravel::task::sleep(1.seconds()).await;
            adas.put(&format!("/admin/users/{}/edit", eli.id), &form).await;

            Ok::<_, laravel::Error>((Instant::now(), Account::find_or_fail(eli.id).await?.password))
        };
        let ((signed_in, sent_at), given) = futures_util::future::join(signs_in, gives).await;
        let (given_at, password) = given?;
        assert!(laravel::hash::check("a-new-password-1", &password).await, "{}", said(adas.last()));
        assert!(given_at < sent_at, "the new password waited for the code");
        assert_eq!(signed_in, 302);

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// Somebody with half a sign-in presses "Send a code" in an even rhythm, while somebody else has the settings' row. A
/// manager gives them a new password, another address, or deletes them, and waits for none of it: a press that can only be
/// refused begins no change, so it waits for that row as little as anybody waits for it.
#[laravel::test]
async fn whoever_presses_again_and_again_stays_in_nobodys_way() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_rhythm").await?;
    let app = Own::served_with(&world, &own.url, "40");
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        const EVERY: i64 = 100;
        const BEFORE: usize = 10;
        const PRESSES: i64 = 12;
        settings(&json!({ "roles": role("editor").await? })).await?;
        let ada = account("Ada", "administrator").await?;
        let mut adas = Browser::new(&app);
        adas.sign_in(&ada).await.assert_redirect_to("/admin");

        for (name, change) in [("Eli", "password"), ("Eve", "email"), ("Fay", "deletion")] {
            let person = account(name, "editor").await?;
            let mut theirs = Browser::new(&app);
            // This one sends a code, so each press within the minute is refused.
            theirs.sign_in(&person).await.assert_redirect_to(CODE);
            let value = match change {
                "password" => "\"a-new-password-1\"".to_owned(),
                _ => format!("{}@given.test", name.to_lowercase()),
            };
            let form = edited(&mut adas, &person, (change, &value)).await;
            let presses = (0..PRESSES).map(|nth| {
                let press = theirs.cookies(app.post(format!("{CODE}/send")).form(vec![("way", "email")]));

                async move {
                    laravel::task::sleep((nth * EVERY).milliseconds()).await;

                    (press.await, Instant::now())
                }
            });
            let mut has_the_row = db::begin().await?;
            let row = db::table("otp_settings").lock_for_update();
            has_the_row.scope(async |_| row.value::<i64>("id").await).await?;
            let lets_go = async {
                laravel::task::sleep(4.seconds()).await;
                let until = Instant::now();

                has_the_row.commit().await.map(|()| until)
            };
            let began = Instant::now();
            let makes = async {
                laravel::task::sleep((BEFORE as i64 * EVERY).milliseconds()).await;
                if change == "deletion" {
                    let ids = person.id.to_string();
                    adas.post("/admin/users/bulk", &[("action", "delete"), ("ids[]", &ids)])
                        .await;
                } else {
                    adas.put(&format!("/admin/users/{}/edit", person.id), &form).await;
                }
            };
            // The answer to a deletion may wait for what is cleared away behind it. When it is made is what counts.
            let is_seen = async {
                while began.elapsed().as_secs() < 10 {
                    let there = Account::find(person.id).await?;
                    if there.is_none_or(|there| there.password != person.password || there.email != person.email) {
                        break;
                    }
                    laravel::task::sleep(20.milliseconds()).await;
                }

                Ok::<_, laravel::Error>(began.elapsed().as_millis() - 1_000)
            };
            let presses = futures_util::future::join_all(presses);
            let all = futures_util::future::join4(presses, lets_go, makes, is_seen);
            let (pressed, let_go, (), took) = all.await;
            let (until, took) = (let_go?, took?);
            let there = Account::find(person.id).await?;
            let is_made = match (&there, change) {
                (Some(there), "password") => laravel::hash::check("a-new-password-1", &there.password).await,
                (Some(there), "email") => there.email == value,
                (there, _) => there.is_none(),
            };
            assert!(is_made, "{change}: not made after {took} ms: {:?}", said(adas.last()));
            assert!(took < 2_000, "{change}: it waited for {took} ms");
            let failed = pressed.iter().filter(|(answer, _)| answer.status().as_u16() >= 500);
            assert_eq!(failed.count(), 0, "{change}: a press failed");
            // One that comes after the change may be sent a code: none went to the new address yet.
            let waited = pressed[..BEFORE].iter().filter(|(_, at)| *at >= until);
            assert_eq!(waited.count(), 0, "{change}: a press waited for the settings' row");
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A minute after the last code "Send a code" is pressed in two tabs at the same moment. Both find that one may go out, and
/// one does.
#[laravel::test]
async fn of_two_presses_at_one_moment_one_sends_a_code() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_two_presses").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "roles": role("editor").await? })).await?;
        let eli = account("Eli", "editor").await?;
        let (mut one, mut other) = (Browser::new(&app), Browser::new(&app));
        for tab in [&mut one, &mut other] {
            tab.sign_in(&eli).await.assert_redirect_to(CODE);
        }
        app.travel(61.seconds());
        world.sent();
        // The settings' row is somebody else's until both have read what was sent.
        let mut signs_in = db::begin().await?;
        let turn = db::table("otp_settings").lock_for_update();
        signs_in.scope(async |_| turn.value::<i64>("id").await).await?;
        let lets_go = async {
            laravel::task::sleep(1.seconds()).await;
            let until = Instant::now();

            signs_in.commit().await.map(|()| until)
        };
        let presses =
            futures_util::future::join(async { (said(one.send_code("email").await), Instant::now()) }, async {
                (said(other.send_code("email").await), Instant::now())
            });
        let (((one, one_at), (other, other_at)), let_go) = futures_util::future::join(presses, lets_go).await;
        let until = let_go?;
        assert!(
            one_at.min(other_at) >= until,
            "one of them was refused before the other sent any"
        );
        assert_eq!(world.sent().len(), 1, "{one:?}, {other:?}");
        let refused = [&one, &other].into_iter().filter(|said| said.contains("Wait a minute"));
        assert_eq!(refused.count(), 1, "{one:?}, {other:?}");

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// A browser is remembered, or a code is sent, on a server that takes a second to write it down. Meanwhile "Forget them" is
/// pressed, or a manager resets the person. That comes after it and takes it away: nothing of it is left.
///
/// That is the settings' row's doing on PostgreSQL alone, so only a run there says that everybody takes it. On MySQL and
/// MariaDB a removal waits for a row that is being written in any case.
#[laravel::test]
async fn what_is_written_down_as_it_is_taken_away_goes_too() -> laravel::Result<()> {
    if database().0 == "sqlite" {
        left_out(ONE_WRITES);
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_taken_as_written").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "roles": role("editor").await?, "remember_days": "30" })).await?;
        let ada = account("Ada", "administrator").await?;
        let mut adas = Browser::new(&app);
        adas.sign_in(&ada).await.assert_redirect_to("/admin");
        if database().0 == "postgres" {
            let slow = "create function takes_long() returns trigger language plpgsql as $$ begin perform pg_sleep(1); return \
                        new; end $$";
            db::default_connection()?.query(slow).unprepared().await?;
        }
        let takes_long = async |table: &str| {
            let does = if database().0 == "postgres" {
                "execute procedure takes_long()"
            } else {
                "begin do sleep(1); end"
            };
            let trigger = format!("create trigger slow_{table} after insert on {table} for each row {does}");

            db::default_connection()?.query(db::AssertSqlSafe(trigger)).unprepared().await
        };
        takes_long("otp_browsers").await?;

        for (name, table, by_a_reset) in [
            ("Eli", "otp_browsers", false),
            ("Eve", "otp_browsers", true),
            ("Fay", "otp_codes", true),
        ] {
            let person = account(name, "editor").await?;
            let (mut one, mut other) = (Browser::new(&app), Browser::new(&app));
            one.sign_in(&person).await.assert_redirect_to(CODE);
            one.type_code("email", &world.code()).await.assert_redirect_to("/admin");
            app.travel(2.minutes());
            let code = if table == "otp_codes" {
                takes_long(table).await?;

                None
            } else {
                other.sign_in(&person).await.assert_redirect_to(CODE);

                Some(world.code())
            };
            let writes = async {
                if let Some(code) = &code {
                    let typed = [("way", "email"), ("code", code), ("trust", "1")];
                    other.post(CODE, &typed).await.assert_redirect_to("/admin");
                } else {
                    other.sign_in(&person).await;
                }

                Instant::now()
            };
            let takes_away = async {
                laravel::task::sleep(500.milliseconds()).await;
                let began = Instant::now();
                if by_a_reset {
                    let reset = format!("/admin/users/{}/sections/two_step/reset", person.id);
                    adas.press_at_with_password(&reset, json!({})).await.card();
                } else {
                    one.press("forget", json!({})).await.card();
                }

                began
            };
            let (written, began) = futures_util::future::join(writes, takes_away).await;
            assert!(began < written, "{name}: it was written before");
            let left = db::table(table).filter(db::col("user_id").eq(person.id));
            assert_eq!(left.count().await?, 0, "{name}: something is left in {table}");
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}

/// Two codes work, and a wrong one is being counted at them, at one after the other by their ids. What ends or removes
/// them all comes in between, and waits until that is through. The one with the lower id was written later here, so the
/// table and its index have them the other way round: were they taken as they are found, each would wait for the other.
#[laravel::test]
async fn whoever_takes_all_codes_of_somebody_waits_for_one_that_is_counted() -> laravel::Result<()> {
    if database().0 != "postgres" {
        return Ok(());
    }
    let world = World::default();
    let own = Own::new(&world, "otp_in_order").await?;
    let app = Own::served(&world, &own.url);
    app.command("migrate --force").await.assert_exit_code(0);
    app.scope(async || {
        settings(&json!({ "roles": role("editor").await? })).await?;
        let ada = account("Ada", "administrator").await?;
        let mut adas = Browser::new(&app);
        adas.sign_in(&ada).await.assert_redirect_to("/admin");
        for by_a_reset in [true, false] {
            let eli = account(if by_a_reset { "Eli" } else { "Eve" }, "editor").await?;
            let mut elis = Browser::new(&app);
            elis.sign_in(&eli).await.assert_redirect_to(CODE);
            app.travel(2.minutes());
            elis.send_code("email").await;
            let theirs = || db::table("otp_codes").filter(db::col("user_id").eq(eli.id));
            let ids: Vec<i64> = theirs().order_by("id").pluck("id").await?;
            let &[first, last] = &*ids else {
                panic!("two codes: {ids:?}")
            };
            theirs()
                .filter(db::col("id").eq(last))
                .update(db::values! { id: -first })
                .await?;
            let counted = |id: i64| theirs().filter(db::col("id").eq(id)).increment("tries", 1);

            let mut counts = db::begin().await?;
            assert_eq!(counts.scope(async |_| counted(-first).await).await?, 1);
            let path = format!("/admin/users/{}/edit", eli.id);
            let page = adas.page(&path).await;
            let holds = page["props"]["values"]["role"].as_str().expect("the role they hold");
            let form = [
                ("values[name]", "Eli"),
                ("values[email]", "given@example.test"),
                ("values[password]", ""),
                ("values[role]", holds),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()));
            let takes_all = async {
                if by_a_reset {
                    let reset = format!("/admin/users/{}/sections/two_step/reset", eli.id);
                    adas.press_at_with_password(&reset, json!({})).await.card();
                } else {
                    adas.put(&path, &form).await;
                    assert_eq!(Account::find_or_fail(eli.id).await?.email, "given@example.test");
                }

                Ok::<_, laravel::Error>(())
            };
            let goes_on = async {
                laravel::task::sleep(1.seconds()).await;
                let next =
                    laravel::task::timeout(500.milliseconds(), counts.scope(async |_| counted(first).await)).await;
                assert_eq!(next.expect("it waits for whoever takes them all")?, 1);
                assert!(!theirs().filter(db::col("used_at").is_not_null()).exists().await?);
                counts.commit().await
            };
            let (taken, went_on) = futures_util::future::join(takes_all, goes_on).await;
            went_on?;
            taken?;
            let work = theirs().filter(db::col("used_at").is_null());
            assert_eq!(work.count().await?, 0, "a code still works");
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

    own.drop(&app).await
}
