//! Changes to one's own sign-in: who may make them, how many, which set-up can be finished, what they end,
//! and that nobody waits for the mail about them.

mod common;

use std::time::{Duration, Instant};

use common::*;
use laravel::db::{self, col};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

/// Somebody has the password, and a session from before its owner set a way up. It is asked for a code
/// before it can take anything away or add anything.
#[laravel::test]
async fn a_session_from_before_a_way_was_set_up_changes_nothing() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut thief = Browser::new(&app);
        thief.sign_in(&ada).await.assert_authenticated_as(&ada);
        let begun = thief.press("start_app", json!({})).await.card();
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let (key, _) = sets_up_an_app(&mut hers).await;
        world.told(1).await;
        app.travel(61.seconds());

        let confirm = also(
            &begun.button("confirm_app", "").unwrap(),
            &[("code", &app_shows(&begun.key(), 0))],
        );
        for (action, values) in [
            ("remove", json!({ "way": "app" })),
            ("new_codes", json!({})),
            ("forget", json!({})),
        ] {
            let mut old = Browser::new(&app);
            // Each of them a session of its own: the first press ends what it was let in for.
            before_it(&ada, async || {
                old.sign_in(&ada).await;
            })
            .await?;
            let answer = old.press_with_password(action, values).await;
            assert_eq!(answer.status, 401, "{action}: {}", answer.answer);
            old.get("/admin").await.assert_redirect_to(CODE);
        }
        let answer = thief.press("confirm_app", confirm).await;
        assert_ne!(answer.status, 200, "{}", answer.answer);
        assert_eq!(rows("otp_methods").await?, 1);
        assert_eq!(rows("otp_backup_codes").await?, 10);
        world.told(0).await;

        // Hers, which proved a code when it set the way up, goes on.
        hers.press("new_codes", json!({})).await.card();
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        next.type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&ada);
        next.press_with_password("remove", json!({ "way": "app" })).await.card();
        assert_eq!(rows("otp_methods").await?, 0);

        Ok(())
    })
    .await
}

/// Posts, pages and files are changes of other packages'. A session from before a way was set up makes none of them without
/// a code, and neither does one of a browser that its owner has had forgotten.
#[laravel::test]
async fn a_session_from_before_makes_no_change_of_another_package() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        settings(&json!({ "remember_days": "30" })).await?;
        let saves = async |browser: &mut Browser<'_>| {
            let request = app.post("/admin/of-a-package").header("accept", "application/json");

            browser.send(request).await.status().as_u16()
        };
        let (mut thief, mut hers) = (Browser::new(&app), Browser::new(&app));
        thief.sign_in(&ada).await.assert_authenticated_as(&ada);
        hers.sign_in(&ada).await;
        assert_eq!((saves(&mut thief).await, saves(&mut hers).await), (200, 200));
        let (key, _) = sets_up_an_app(&mut hers).await;
        assert_eq!((saves(&mut thief).await, saves(&mut hers).await), (401, 200));
        thief.get("/admin").await.assert_redirect_to(CODE);

        // Whoever fears that somebody else is signed in is told what ends that at once.
        let (mut eve, eves) = (Browser::new(&app), account("Eve", "administrator").await?);
        let mut other = Browser::new(&app);
        eve.sign_in(&eves).await;
        other.sign_in(&eves).await;
        other.get("/admin").await.assert_ok();
        let page = eve.page("/admin/profile").await;
        let said = "set a new password too: that signs out every other browser.";
        assert!(page.to_string().contains(said), "{page}");
        let (new, old) = (json!("another-password-1").to_string(), json!(PASSWORD).to_string());
        let request = app.put("/admin/profile").form([
            ("values[name]", "Eve"),
            ("values[email]", eves.email.as_str()),
            ("values[password]", new.as_str()),
            ("values[current_password]", old.as_str()),
            ("seen", page["props"]["seen"].as_str().unwrap()),
        ]);
        eve.send(request).await.assert_redirect_to("/admin/profile");
        eve.get("/admin").await.assert_ok();
        other.get("/admin").await.assert_redirect_to("/admin/login");

        // A browser that isn't asked, in a new session, for as long as she leaves it so.
        app.travel(61.seconds());
        let mut trusted = Browser::new(&app);
        trusted.sign_in(&ada).await;
        trusted
            .post(CODE, &[("way", "app"), ("code", &app_shows(&key, 0)), ("trust", "1")])
            .await
            .assert_authenticated_as(&ada);
        trusted.post("/admin/logout", &[]).await.assert_guest();
        trusted.sign_in(&ada).await.assert_authenticated_as(&ada);
        assert_eq!(saves(&mut trusted).await, 200);
        // Only this one, only for whom it is remembered, and only until its time is over.
        let row = || db::table("otp_browsers");
        assert_eq!(row().count().await?, 1);
        let (as_it_is, over) = (
            row().value::<laravel::time::Timestamp>("expires_at").await?,
            laravel::now().timestamp(),
        );
        let hash: Option<String> = row().value("browser_hash").await?;
        for made in [
            db::values! { browser_hash: "0".repeat(64) },
            db::values! { user_id: eves.id },
            db::values! { expires_at: over },
        ] {
            row().update(made).await?;
            assert_eq!(saves(&mut trusted).await, 401);
            row()
                .update(db::values! { browser_hash: hash.clone(), user_id: ada.id, expires_at: as_it_is })
                .await?;
            trusted.post("/admin/logout", &[]).await.assert_guest();
            trusted.sign_in(&ada).await.assert_authenticated_as(&ada);
            assert_eq!(saves(&mut trusted).await, 200);
        }
        hers.press("forget", json!({})).await.card();
        assert_eq!(saves(&mut trusted).await, 401);
        trusted.get("/admin").await.assert_redirect_to(CODE);

        Ok(())
    })
    .await
}

/// Runs `signs_in` as if `account` had set nothing up: the session is one from before.
async fn before_it(account: &Account, signs_in: impl AsyncFnOnce()) -> laravel::Result<()> {
    let of = async |from: i64, to: i64| {
        for table in ["otp_methods", "otp_backup_codes"] {
            db::table(table)
                .filter(col("user_id").eq(from))
                .update(db::values! { user_id: to })
                .await?;
        }

        Ok::<_, laravel::Error>(())
    };
    of(account.id, 1_000).await?;
    signs_in().await;

    of(1_000, account.id).await
}

/// "Every browser is asked for a code at its next sign-in" is said of those as well that Remember Me signs in again:
/// after "Forget them", a manager's reset, a shorter time in the settings and a first way.
#[laravel::test]
async fn whatever_asks_everybody_again_ends_remember_me_too() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "administrator").await?;
        settings(&json!({ "remember_days": "30", "roles": role("administrator").await? })).await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ben).await;
        manager
            .type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ben);
        sets_up_an_app(&mut manager).await;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        browser
            .type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);
        let (key, _) = sets_up_an_app(&mut browser).await;

        let remembers = async |key: Option<&str>| {
            app.travel(61.seconds());
            world.sent();
            let mut trusted = Browser::new(&app);
            let form = [("email", ada.email.as_str()), ("password", PASSWORD), ("remember", "1")];
            trusted.post("/admin/login", &form).await.assert_redirect_to(CODE);
            let (way, code) = match key {
                Some(key) => ("app", app_shows(key, 0)),
                None => ("email", world.code()),
            };
            trusted.type_code(way, &code).await.assert_authenticated_as(&ada);
            trusted.get("/admin").await.assert_ok();
            let passes = [
                (
                    "remember_web",
                    trusted.holds("remember_web").expect("the framework's cookie"),
                ),
                (
                    "admin_passed",
                    trusted.holds("admin_passed").expect("the admin's beside it"),
                ),
            ];
            comes_back(&app, &passes).await.assert_ok();

            passes
        };

        let passes = remembers(Some(&key)).await;
        browser.press("forget", json!({})).await;
        comes_back(&app, &passes).await.assert_redirect_to(CODE);

        let passes = remembers(Some(&key)).await;
        saves(&mut manager, &[("remember_days", "7")])
            .await
            .assert_redirect_to(SETTINGS);
        comes_back(&app, &passes).await.assert_redirect_to(CODE);

        // Somebody who set nothing up and gets their codes by email has a pass too, and no mark of their own yet:
        // a manager's reset ends it.
        let cyd = account("Cyd", "administrator").await?;
        app.travel(61.seconds());
        world.sent();
        let mut his = Browser::new(&app);
        let form = [("email", cyd.email.as_str()), ("password", PASSWORD), ("remember", "1")];
        his.post("/admin/login", &form).await.assert_redirect_to(CODE);
        his.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&cyd);
        his.get("/admin").await.assert_ok();
        let of_his = ["remember_web", "admin_passed"].map(|name| (name, his.holds(name).expect(name)));
        comes_back(&app, &of_his).await.assert_ok();
        let reset = format!("/admin/users/{}/sections/two_step/reset", cyd.id);
        manager.press_at_with_password(&reset, json!({})).await.card();
        comes_back(&app, &of_his).await.assert_redirect_to(CODE);

        // The same number of days again asks nobody.
        let passes = remembers(Some(&key)).await;
        saves(&mut manager, &[("remember_days", "7")])
            .await
            .assert_redirect_to(SETTINGS);
        comes_back(&app, &passes).await.assert_ok();

        let reset = format!("/admin/users/{}/sections/two_step/reset", ada.id);
        manager.press_at_with_password(&reset, json!({})).await.card();
        comes_back(&app, &passes).await.assert_redirect_to(CODE);

        // A first way after codes by email.
        let passes = remembers(None).await;
        let mut hers = Browser::new(&app);
        app.travel(61.seconds());
        world.sent();
        hers.sign_in(&ada).await;
        hers.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);
        let (key, _) = sets_up_an_app(&mut hers).await;
        comes_back(&app, &passes).await.assert_redirect_to(CODE);

        // And the last one taken away.
        let passes = remembers(Some(&key)).await;
        hers.press_with_password("remove", json!({ "way": "app" })).await.card();
        comes_back(&app, &passes).await.assert_redirect_to(CODE);

        Ok(())
    })
    .await
}

/// What "Forget them" answers, and the section on Edit User says: whoever is signed in stays so, though a session that typed
/// a code is asked for a new one, and a new password signs out every browser but the one it is set in.
#[laravel::test]
async fn a_new_password_signs_out_at_once() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "administrator").await?;
        settings(&json!({ "remember_days": "30" })).await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ben).await;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let (key, _) = sets_up_an_app(&mut hers).await;
        // A code counts once.
        app.travel(61.seconds());
        let mut elsewhere = Browser::new(&app);
        elsewhere.sign_in(&ada).await;
        let code = app_shows(&key, 0);
        let form = [("way", "app"), ("code", code.as_str()), ("trust", "1")];
        elsewhere.post(CODE, &form).await.assert_authenticated_as(&ada);

        let said = hers.press("forget", json!({})).await.said();
        assert!(
            said.contains("One that is signed in now is asked before it changes anything"),
            "{said}"
        );
        // It still reads.
        elsewhere.get("/admin/users").await.assert_ok();
        let edit = format!("/admin/users/{}/edit", ada.id);
        let card = manager.section(&edit).await;
        let words = card.0.to_string();
        assert!(
            words.contains("they stay signed in") && words.contains("a new password too"),
            "{words}"
        );
        let reset = format!("/admin/users/{}/sections/two_step/reset", ada.id);
        manager.press_at_with_password(&reset, json!({})).await.card();
        elsewhere.get("/admin/users").await.assert_ok();

        let [new, old] = ["another-password-9", PASSWORD].map(|typed| serde_json::to_string(typed).unwrap());
        let form = [
            ("values[name]", "Ada"),
            ("values[email]", ada.email.as_str()),
            ("values[password]", new.as_str()),
            ("values[current_password]", old.as_str()),
        ];
        let saved = hers.send(app.put("/admin/profile").form(form)).await;
        saved.assert_redirect_to("/admin/profile");
        assert!(saved.session("errors").is_none(), "{:?}", saved.session("errors"));
        hers.get("/admin/users").await.assert_ok();
        elsewhere.get("/admin/users").await.assert_redirect_to("/admin/login");

        Ok(())
    })
    .await
}

/// The browser opens the admin days later: its session is gone and these cookies are left.
async fn comes_back(app: &laravel::Application, passes: &[(&'static str, String)]) -> laravel::testing::TestResponse {
    let mut request = app.get("/admin");
    for (name, value) in passes {
        request = request.cookie(name, value);
    }

    request.await
}

/// Of the set-ups somebody began, the last can be finished, once, and not after it was called off, or
/// after a way was taken away or a manager's reset.
#[laravel::test]
async fn only_the_set_up_that_was_begun_last_is_finished() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "administrator").await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ben).await;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let finish = |card: &Card| {
            also(
                &card.button("confirm_app", "").unwrap(),
                &[("code", &app_shows(&card.key(), 0))],
            )
        };

        let card = browser.press("start_app", json!({})).await.card();
        browser.press("back", json!({})).await.card();
        assert!(
            browser
                .press("confirm_app", finish(&card))
                .await
                .refused()
                .contains("Start again.")
        );

        // Beside a way that works, one is begun; the first is taken away meanwhile.
        sets_up_email(&mut browser, &world).await;
        let card = browser.press("start_app", json!({})).await.card();
        browser
            .press_with_password("remove", json!({ "way": "email" }))
            .await
            .card();
        assert!(
            browser
                .press("confirm_app", finish(&card))
                .await
                .refused()
                .contains("Start again.")
        );

        // A manager's reset.
        let card = browser.press("start_app", json!({})).await.card();
        let reset = format!("/admin/users/{}/sections/two_step/reset", ada.id);
        manager.press_at_with_password(&reset, json!({})).await.card();
        assert!(
            browser
                .press("confirm_app", finish(&card))
                .await
                .refused()
                .contains("Start again.")
        );

        // Set up, taken away, and the same form sent again.
        let card = browser.press("start_app", json!({})).await.card();
        browser.press("confirm_app", finish(&card)).await.card();
        browser
            .press_with_password("remove", json!({ "way": "app" }))
            .await
            .card();
        app.travel(30.seconds());
        assert!(
            browser
                .press("confirm_app", finish(&card))
                .await
                .refused()
                .contains("Start again.")
        );
        assert_eq!(rows("otp_methods").await?, 0);

        // Somebody else's.
        let card = browser.press("start_app", json!({})).await.card();
        assert!(
            manager
                .press("confirm_app", finish(&card))
                .await
                .refused()
                .contains("Start again.")
        );

        Ok(())
    })
    .await
}

/// Each change is mailed to its owner, so there are ten an hour: the eleventh isn't made. A flood of them
/// would bury the one that matters, and the inbox.
#[laravel::test]
async fn somebody_changes_their_sign_in_ten_times_an_hour() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        for _ in 0..9 {
            browser.press("new_codes", json!({})).await.card();
        }
        world.told(10).await;
        let hashes = async || {
            db::table("otp_backup_codes")
                .order_by(col("id").asc())
                .pluck::<String>("code_hash")
                .await
        };
        let before = hashes().await?;
        for (action, values) in [("new_codes", json!({})), ("remove", json!({ "way": "app" }))] {
            let refused = browser.press_with_password(action, values).await.refused();
            assert!(refused.contains("ten times within an hour"), "{action}: {refused}");
        }
        assert_eq!(hashes().await?, before);
        assert_eq!(rows("otp_methods").await?, 1);
        world.told(0).await;

        // Hers alone: a manager can still reset her, and an hour later she goes on.
        let mut manager = Browser::new(&app);
        manager.sign_in(&ben).await;
        app.travel(61.minutes());
        let mut later = Browser::new(&app);
        before_it(&ada, async || {
            later.sign_in(&ada).await;
        })
        .await?;
        later.get("/admin").await;
        let reset = format!("/admin/users/{}/sections/two_step/reset", ada.id);
        manager.press_at_with_password(&reset, json!({})).await.card();
        assert_eq!(rows("otp_methods").await?, 0);
        world.told(1).await;
        sets_up_an_app(&mut later).await;

        Ok(())
    })
    .await
}

/// A mail service that never answers holds nobody's change, and no change of anybody else's.
#[laravel::test]
async fn nobody_waits_for_the_mail_about_a_change() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "editor").await?;
        let (mut hers, mut his) = (Browser::new(&app), Browser::new(&app));
        hers.sign_in(&ada).await;
        his.sign_in(&ben).await;
        sets_up_an_app(&mut hers).await;
        world.told(1).await;
        world.state().mail = Mood::Hangs;
        let began = Instant::now();
        hers.press("new_codes", json!({})).await.card();
        hers.press_with_password("remove", json!({ "way": "app" })).await.card();
        sets_up_an_app(&mut his).await;
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        assert_eq!(rows("otp_methods").await?, 1);

        Ok(())
    })
    .await
}
