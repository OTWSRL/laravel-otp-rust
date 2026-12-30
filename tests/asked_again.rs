//! What a session that typed a code goes on by: until its person has every browser forgotten, is reset, or takes a way
//! away or sets one up anew. Then it is asked for a code again, before it changes anything and at a page within a quarter
//! of an hour. The session that made the change goes on.

mod common;

use common::*;
use laravel::Application;
use laravel::db;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

/// Longer than a page goes by the last answer.
const LATER: i64 = 16;

/// What a package's save is answered in this browser.
async fn saves(app: &Application, browser: &mut Browser<'_>) -> u16 {
    let request = app.post("/admin/of-a-package").header("accept", "application/json");

    browser.send(request).await.status().as_u16()
}

/// Signs `account` in with an app's code, in a browser of its own. A code counts once, so the clock is moved.
async fn with_an_app<'a>(app: &'a Application, account: &Account, key: &str) -> Browser<'a> {
    app.travel(31.seconds());
    let mut browser = Browser::new(app);
    browser.sign_in(account).await.assert_redirect_to(CODE);
    browser
        .type_code("app", &app_shows(key, 0))
        .await
        .assert_authenticated_as(account);

    browser
}

/// The same with a code by email.
async fn with_a_mail<'a>(app: &'a Application, world: &World, account: &Account) -> Browser<'a> {
    app.travel(61.seconds());
    let mut browser = Browser::new(app);
    browser.sign_in(account).await.assert_redirect_to(CODE);
    browser
        .type_code("email", &world.code())
        .await
        .assert_authenticated_as(account);

    browser
}

/// Whoever is asked again types a code by email in `browser` and goes on there.
async fn types_a_mailed_code(app: &Application, world: &World, browser: &mut Browser<'_>) {
    app.travel(61.seconds());
    world.sent();
    browser.send_code("email").await;
    browser.type_code("email", &world.code()).await;
    assert_eq!(saves(app, browser).await, 200, "after the code");
}

/// A set-up asks for the password when it wasn't typed for a quarter of an hour.
async fn types_the_password(browser: &mut Browser<'_>) {
    let typed = browser.post("/admin/confirm", &[("password", PASSWORD)]).await;
    assert!(typed.session("errors").is_none(), "{:?}", typed.session("errors"));
}

/// A browser that typed a code and only reads: nothing says so at once, and within a quarter of an hour the code page
/// comes.
async fn is_asked_at_a_page(app: &Application, browser: &mut Browser<'_>, why: &str) {
    browser.get("/admin/roles").await.assert_ok();
    app.travel(LATER.minutes());
    browser.get("/admin/roles").await.assert_redirect_to(CODE);
    assert_eq!(saves(app, browser).await, 401, "{why}");
}

/// Each change that takes trust away, made in one browser while two others typed a code.
#[laravel::test]
async fn every_other_session_is_asked_again() -> laravel::Result<()> {
    for change in ["forget", "remove the app", "remove email", "a new address"] {
        let world = World::default();
        let app = with(&world).create();
        app.scope(async || {
            let ada = account("Ada", "administrator").await?;
            settings(&json!({ "remember_days": "30" })).await?;
            let mut hers = Browser::new(&app);
            hers.sign_in(&ada).await;
            let (key, _) = sets_up_an_app(&mut hers).await;
            app.travel(61.seconds());
            sets_up_email(&mut hers, &world).await;
            // One that isn't asked at its next sign-in, by its owner's word.
            app.travel(31.seconds());
            let mut trusted = Browser::new(&app);
            trusted.sign_in(&ada).await;
            let code = app_shows(&key, 0);
            let form = [("way", "app"), ("code", code.as_str()), ("trust", "1")];
            trusted.post(CODE, &form).await.assert_authenticated_as(&ada);
            let mut writes = with_an_app(&app, &ada, &key).await;
            let mut reads = with_an_app(&app, &ada, &key).await;
            for browser in [&mut hers, &mut trusted, &mut writes] {
                assert_eq!(saves(&app, browser).await, 200, "{change}");
            }
            let methods = rows("otp_methods").await?;

            let said = match change {
                "forget" => hers.press("forget", json!({})).await.said(),
                "remove the app" => {
                    let answer = hers.press_with_password("remove", json!({ "way": "app" })).await;
                    answer.said()
                }
                "remove email" => {
                    let answer = hers.press_with_password("remove", json!({ "way": "email" })).await;
                    answer.said()
                }
                _ => {
                    let moved = hers.post("/own-profile", &[("email", "ada@new.test")]).await;
                    moved.assert_see("Changed.");
                    app.travel(61.seconds());
                    world.sent();
                    let card = hers.press("start", json!({ "way": "email" })).await.card();
                    let values = also(&card.button("confirm", "email").unwrap(), &[("code", &world.code())]);
                    hers.press("confirm", values).await.said()
                }
            };
            assert!(said.contains("asked"), "{change}: {said}");
            let gone = u64::from(change.starts_with("remove"));
            assert_eq!(rows("otp_methods").await?, methods - gone, "{change}");
            assert_eq!(rows("otp_browsers").await?, 0, "{change}");

            assert_eq!(saves(&app, &mut hers).await, 200, "{change}: the one that made it");
            assert_eq!(saves(&app, &mut writes).await, 401, "{change}");
            writes.get("/admin/roles").await.assert_redirect_to(CODE);
            // The box that was ticked there is no answer either.
            assert_eq!(saves(&app, &mut trusted).await, 401, "{change}: the remembered one");
            is_asked_at_a_page(&app, &mut reads, change).await;
            hers.get("/admin/roles").await.assert_ok();
            assert_eq!(saves(&app, &mut hers).await, 200, "{change}: later");

            // They go on where they are once a code was typed there.
            if change == "remove the app" {
                types_a_mailed_code(&app, &world, &mut writes).await;
            } else {
                for browser in [&mut writes, &mut reads] {
                    app.travel(31.seconds());
                    browser.type_code("app", &app_shows(&key, 0)).await;
                    assert_eq!(saves(&app, browser).await, 200, "{change}: after a code");
                }
            }

            Ok::<_, laravel::Error>(())
        })
        .await?;
    }

    Ok(())
}

/// The last way taken away, or all of them by a manager: there is nothing to ask for, so nobody is stopped. Whoever sets one
/// up later is asked in every other session.
#[laravel::test]
async fn with_nothing_left_to_ask_for_every_session_goes_on() -> laravel::Result<()> {
    for by_a_manager in [false, true] {
        let world = World::default();
        let app = with(&world).create();
        app.scope(async || {
            let (ada, ben) = (
                account("Ada", "administrator").await?,
                account("Ben", "administrator").await?,
            );
            let mut hers = Browser::new(&app);
            hers.sign_in(&ada).await;
            let (key, _) = sets_up_an_app(&mut hers).await;
            let mut writes = with_an_app(&app, &ada, &key).await;
            let mut reads = with_an_app(&app, &ada, &key).await;
            // The manager typed a code of his own, which somebody else's reset has nothing to do with.
            let mut first = Browser::new(&app);
            first.sign_in(&ben).await;
            let (his, _) = sets_up_an_app(&mut first).await;
            let mut manager = with_an_app(&app, &ben, &his).await;

            if by_a_manager {
                let reset = format!("/admin/users/{}/sections/two_step/reset", ada.id);
                manager.press_at_with_password(&reset, json!({})).await.card();
            } else {
                hers.press_with_password("remove", json!({ "way": "app" })).await.card();
            }
            assert_eq!(rows("otp_methods").await?, 1);
            for browser in [&mut hers, &mut writes, &mut manager] {
                assert_eq!(saves(&app, browser).await, 200, "{by_a_manager}");
            }
            app.travel(LATER.minutes());
            for browser in [&mut hers, &mut writes, &mut reads, &mut manager] {
                browser.get("/admin/roles").await.assert_ok();
                assert_eq!(saves(&app, browser).await, 200, "{by_a_manager}: later");
            }

            types_the_password(&mut hers).await;
            let (key, _) = sets_up_an_app(&mut hers).await;
            assert_eq!(saves(&app, &mut hers).await, 200);
            assert_eq!(saves(&app, &mut writes).await, 401, "{by_a_manager}");
            is_asked_at_a_page(&app, &mut reads, "a way again").await;
            app.travel(31.seconds());
            reads.type_code("app", &app_shows(&key, 0)).await;
            assert_eq!(saves(&app, &mut reads).await, 200);
            assert_eq!(saves(&app, &mut manager).await, 200);

            Ok::<_, laravel::Error>(())
        })
        .await?;
    }

    Ok(())
}

/// Where a role must use a code there is always something to ask for: the codes go by email after a reset, and after a first
/// way of one's own they come from that one.
#[laravel::test]
async fn where_a_role_must_use_a_code_a_reset_asks_for_one_by_email() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let (ada, eve) = (account("Ada", "administrator").await?, account("Eve", "editor").await?);
        settings(&json!({ "roles": role("editor").await? })).await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await;
        let mut first = with_a_mail(&app, &world, &eve).await;
        let mut second = with_a_mail(&app, &world, &eve).await;
        assert_eq!(
            (saves(&app, &mut first).await, saves(&app, &mut second).await),
            (200, 200)
        );

        // Her first own way: the code by email that let the other one in is no longer how she signs in.
        let (key, _) = sets_up_an_app(&mut first).await;
        assert_eq!(
            (saves(&app, &mut first).await, saves(&app, &mut second).await),
            (200, 401)
        );
        app.travel(31.seconds());
        second.type_code("app", &app_shows(&key, 0)).await;
        assert_eq!(saves(&app, &mut second).await, 200);

        let edit = format!("/admin/users/{}/edit", eve.id);
        let words = manager.section(&edit).await.0.to_string();
        assert!(words.contains("type a code there once more"), "{words}");
        assert!(words.contains("a new password too"), "{words}");
        let reset = format!("/admin/users/{}/sections/two_step/reset", eve.id);
        manager.press_at_with_password(&reset, json!({})).await.card();
        world.told(2).await;
        assert_eq!(
            (saves(&app, &mut first).await, saves(&app, &mut second).await),
            (401, 401)
        );
        types_a_mailed_code(&app, &world, &mut second).await;

        Ok(())
    })
    .await
}

/// What gives somebody something, or is about the next sign-in alone, stops nobody.
#[laravel::test]
async fn what_takes_nothing_away_asks_nobody() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let (ada, ben) = (
            account("Ada", "administrator").await?,
            account("Ben", "administrator").await?,
        );
        settings(&json!({ "remember_days": "30" })).await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let (key, _) = sets_up_an_app(&mut hers).await;
        let mut other = with_an_app(&app, &ada, &key).await;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ben).await;
        let goes_on = async |other: &mut Browser<'_>, after: &str| {
            assert_eq!(saves(&app, other).await, 200, "{after}");
            app.travel(LATER.minutes());
            other.get("/admin/roles").await.assert_ok();
            assert_eq!(saves(&app, other).await, 200, "{after}, later");
        };

        hers.press("new_codes", json!({})).await.card();
        goes_on(&mut other, "new backup codes").await;
        types_the_password(&mut hers).await;
        sets_up_email(&mut hers, &world).await;
        goes_on(&mut other, "a second way").await;
        types_the_password(&mut manager).await;
        common::saves(&mut manager, &[("remember_days", "7")])
            .await
            .assert_redirect_to(SETTINGS);
        goes_on(&mut other, "fewer days to remember a browser").await;
        hers.post("/admin/logout", &[]).await.assert_guest();
        goes_on(&mut other, "signed out elsewhere").await;

        Ok(())
    })
    .await
}

/// Somebody who gets their codes by email, as their role must, has no mark of their own: settings that are saved leave
/// them alone, and nothing of theirs is over until something is taken away.
#[laravel::test]
async fn somebody_without_a_mark_of_their_own_goes_on() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let (ada, eve) = (account("Ada", "administrator").await?, account("Eve", "editor").await?);
        settings(&json!({ "roles": role("editor").await?, "remember_days": "30" })).await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await;
        let mut hers = with_a_mail(&app, &world, &eve).await;
        let mark = || db::table("otp_people").filter(db::col("mark").is_not_null()).count();
        assert_eq!(mark().await?, 0);
        for days in ["7", "3"] {
            let changes = [("remember_days", days)];
            types_the_password(&mut manager).await;
            common::saves(&mut manager, &changes).await.assert_redirect_to(SETTINGS);
            assert_eq!(saves(&app, &mut hers).await, 200, "{days}");
            app.travel(LATER.minutes());
            hers.get("/admin/roles").await;
            assert_eq!(saves(&app, &mut hers).await, 200, "{days}, later");
        }
        let reset = format!("/admin/users/{}/sections/two_step/reset", eve.id);
        assert_eq!(rows("otp_browsers").await?, 0);
        // Nothing of hers to reset is shown, and the address does it all the same.
        manager.press_at_with_password(&reset, json!({})).await;
        assert_eq!(mark().await?, 1);
        assert_eq!(saves(&app, &mut hers).await, 401);

        Ok(())
    })
    .await
}

/// While the site has it switched off nobody is asked for anything, and the database isn't either.
#[laravel::test]
async fn switched_off_asks_nobody() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).with_env("OTP_DISABLED", "true").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let (mut other, _) = (Browser::new(&app), sets_up_an_app(&mut hers).await);
        other.sign_in(&ada).await.assert_authenticated_as(&ada);
        db::table("otp_people")
            .update(db::values! { mark: "another-mark" })
            .await?;
        let queries = Queries::listen();
        for browser in [&mut hers, &mut other] {
            assert_eq!(saves(&app, browser).await, 200);
        }
        app.travel(LATER.minutes());
        for browser in [&mut hers, &mut other] {
            browser.get("/admin/roles").await.assert_ok();
            assert_eq!(saves(&app, browser).await, 200);
        }
        let asked = queries.take();
        assert!(!asked.iter().any(|sql| sql.contains("otp_")), "{asked:#?}");

        Ok(())
    })
    .await
}

/// Nothing says so in the memory of one copy of the site: what one of them wrote, the next one reads.
#[laravel::test]
async fn every_copy_of_the_site_asks() -> laravel::Result<()> {
    let world = World::default();
    let own = Own::new(&world, "otp_asked_again").await?;
    let [one, two] = &Own::copies(&world, &own.url);
    one.command("migrate --force").await.assert_exit_code(0);
    let (ada, mut here) = one
        .scope(async || {
            let ada = account("Ada", "administrator").await?;
            let mut here = Browser::new(one);
            here.sign_in(&ada).await;

            Ok::<_, laravel::Error>((ada, here))
        })
        .await?;
    let (key, _) = one.scope(async || sets_up_an_app(&mut here).await).await;
    let mut there = two.scope(async || with_an_app(two, &ada, &key).await).await;
    assert_eq!(two.scope(async || saves(two, &mut there).await).await, 200);
    one.scope(async || {
        here.press_with_password("remove", json!({ "way": "app" })).await.card();
        one.travel(61.seconds());
        sets_up_an_app(&mut here).await;
    })
    .await;
    assert_eq!(two.scope(async || saves(two, &mut there).await).await, 401);
    // PostgreSQL takes no database away that somebody is connected to.
    one.scope(async || db::manager().shutdown().await).await;
    own.drop(two).await
}

/// What the wish costs: no statement at a save, whoever saves, and one at a page in a quarter of an hour for whoever typed a
/// code.
#[laravel::test]
async fn it_costs_one_statement_at_one_page_in_a_quarter_of_an_hour() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let (ada, ben) = (
            account("Ada", "administrator").await?,
            account("Ben", "administrator").await?,
        );
        let queries = Queries::listen();
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let (key, _) = sets_up_an_app(&mut hers).await;
        let mut typed = with_an_app(&app, &ada, &key).await;
        let mut without = Browser::new(&app);
        without.sign_in(&ben).await;
        for browser in [&mut typed, &mut without] {
            browser.page("/admin/roles").await;
        }
        // What the admin asks behind the answer of a sign-in.
        laravel::task::sleep(200.milliseconds()).await;

        let mut counts = Vec::new();
        for browser in [&mut typed, &mut without] {
            queries.take();
            assert_eq!(saves(&app, browser).await, 200);
            let at_a_save = queries.take();
            assert!(
                at_a_save.iter().filter(|sql| sql.contains("otp_")).count() <= 1,
                "{at_a_save:#?}"
            );
            browser.page("/admin/roles").await;
            let at_a_page = queries.take();
            assert!(!at_a_page.iter().any(|sql| sql.contains("otp_")), "{at_a_page:#?}");
            counts.push((at_a_save.len(), at_a_page.len()));
        }
        assert_eq!(counts[0], counts[1]);
        app.travel(LATER.minutes());
        queries.take();
        for (page, more) in [("the first page", 1), ("the next", 0)] {
            typed.page("/admin/roles").await;
            assert_eq!(queries.take().len(), counts[0].1 + more, "{page}");
        }

        Ok(())
    })
    .await
}

/// Every statement run since the last look.
#[derive(Clone, Default)]
struct Queries(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl Queries {
    fn listen() -> Self {
        let queries = Self::default();
        let seen = queries.clone();
        db::listen(move |query| seen.0.lock().unwrap().push(query.sql.clone()));

        queries
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}
