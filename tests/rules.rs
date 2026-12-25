//! The settings screen, and what it decides at a sign-in: roles that must use a code, ways that
//! are off, browsers that are remembered.

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::time::ToSpan;
use serde_json::{Value, json};
use spatie_permission::HasRoles;

async fn stored() -> laravel::Result<Value> {
    let choices: String = db::table("otp_settings").value("choices").await?.expect("the settings");

    Ok(serde_json::from_str(&choices)?)
}

#[laravel::test]
async fn the_screen_offers_the_defaults_and_keeps_what_is_chosen() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let page = browser.page(SETTINGS).await;
        assert_eq!(page["props"]["title"], "Two-step sign-in");
        assert_eq!(
            page["props"]["options"]["values"],
            json!({
                "roles": "", "way_app": "1", "way_pager": "1", "way_email": "1",
                "code_minutes": "10", "remember_days": "0", "setup_limit": "100",
            })
        );
        saves(
            &mut browser,
            &[("remember_days", "30"), ("way_pager", ""), ("setup_limit", "20")],
        )
        .await
        .assert_redirect_to(SETTINGS);
        let kept = stored().await?;
        assert_eq!(
            (&kept["remember_days"], &kept["way_pager"], &kept["setup_limit"]),
            (&json!("30"), &json!(""), &json!("20"))
        );
        let page = browser.page(SETTINGS).await;
        assert_eq!(page["props"]["options"]["values"]["remember_days"], "30");
        // A way that is off is offered to nobody.
        let card = browser.section("/admin/profile").await;
        assert!(card.row("Pager").is_none() && card.row("Email").is_some());
        assert!(
            browser
                .press("start", json!({ "way": "pager" }))
                .await
                .refused()
                .contains("isn't available")
        );

        for (key, value) in [
            ("remember_days", "365"),
            ("code_minutes", "60"),
            ("setup_limit", "0"),
            ("setup_limit", "9999"),
            ("setup_limit", "ten"),
        ] {
            let answer = said(saves(&mut browser, &[(key, value)]).await);
            assert!(answer.contains(key), "{key} {value}: {answer}");
        }
        assert_eq!(stored().await?, kept);

        Ok(())
    })
    .await
}

/// The screen is for whoever manages users and holds its capability.
#[laravel::test]
async fn who_must_use_a_code_is_for_whoever_manages_users() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let eve = account("Eve", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&eve).await;
        assert_eq!(browser.get(SETTINGS).await.status().as_u16(), 403);
        eve.give_permission_to("manage_two_step").await?;
        assert_eq!(
            browser.get(SETTINGS).await.status().as_u16(),
            403,
            "the capability alone opens nothing"
        );
        let form = [
            ("seen".to_owned(), String::new()),
            ("values[roles]".to_owned(), String::new()),
        ];
        assert_eq!(browser.put(SETTINGS, &form).await.status().as_u16(), 403);
        assert_eq!(stored().await?, json!({}));

        Ok(())
    })
    .await
}

#[laravel::test]
async fn a_role_that_must_use_a_code_gets_it_by_email_until_a_way_is_set_up() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let art = account("Art", "author").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let mut hers = Browser::new(&app);
        hers.sign_in(&eve).await.assert_authenticated_as(&eve);
        saves(&mut browser, &[("roles", &role("editor").await?)])
            .await
            .assert_redirect_to(SETTINGS);
        world.sent();

        // Everyone else signs in as before.
        Browser::new(&app).sign_in(&art).await.assert_authenticated_as(&art);
        Browser::new(&app).sign_in(&ada).await.assert_authenticated_as(&ada);
        let mut next = Browser::new(&app);
        next.sign_in(&eve).await.assert_redirect_to(CODE).assert_guest();
        assert_eq!(next.ways().await, ["email"], "and no backup codes: she has none");
        let sent = world.sent();
        assert_eq!(sent[0].to, "eve@example.test");
        next.type_code("email", &sent[0].code())
            .await
            .assert_authenticated_as(&eve);
        let card = next.section("/admin/profile").await;
        assert!(
            card.text()
                .contains("Until you set up a way of your own, codes are emailed to you.")
        );

        // A way of her own takes email's place.
        let (key, _) = sets_up_an_app(&mut next).await;

        // The session that was open is asked within a quarter of an hour.
        hers.get("/admin").await.assert_ok();
        app.travel(16.minutes());
        hers.get("/admin").await.assert_redirect_to(CODE);

        let mut later = Browser::new(&app);
        later.sign_in(&eve).await;
        assert_eq!(later.ways().await, ["app", "backup"]);
        later
            .type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&eve);
        // Without it she is back at email, not at the password alone.
        later
            .press_with_password("remove", json!({ "way": "app" }))
            .await
            .card();
        app.travel(61.seconds());
        world.sent();
        let mut after = Browser::new(&app);
        after.sign_in(&eve).await.assert_redirect_to(CODE);
        assert_eq!(after.ways().await, ["email"]);

        Ok(())
    })
    .await
}

/// Turning it on can't lock everyone out: whoever does has a way that works themselves, and where
/// no mail can be sent nobody waits for one.
#[laravel::test]
async fn whoever_names_their_own_role_has_a_way_of_their_own_first() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let administrators = role("administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let refused = said(saves(&mut browser, &[("roles", &administrators)]).await);
        assert!(refused.contains("Set one up on your Profile first"), "{refused}");
        assert_eq!(stored().await?, json!({}));

        let (_, _) = sets_up_an_app(&mut browser).await;
        // An app that these very settings turn off is no way to get in.
        let refused = said(saves(&mut browser, &[("roles", &administrators), ("way_app", "")]).await);
        assert!(refused.contains("Set one up on your Profile first"), "{refused}");
        // Email has to stay on for whoever has nothing yet.
        let refused = said(saves(&mut browser, &[("roles", &administrators), ("way_email", "")]).await);
        assert!(refused.contains("Leave Email on"), "{refused}");
        assert_eq!(stored().await?, json!({}));
        saves(&mut browser, &[("roles", &administrators)])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["roles"], json!(administrators));

        // A manager who isn't named needs none.
        let max = account("Max", "").await?;
        max.give_permission_to("access_admin").await?;
        Ok(())
    })
    .await
}

#[laravel::test]
async fn where_no_mail_can_be_sent_the_password_is_enough_and_the_log_says_so() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).with_env("MAIL_MAILER", "log").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": format!("{},{}", role("administrator").await?, role("editor").await?) })).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await.assert_authenticated_as(&ada);
        let card = browser.section("/admin/profile").await;
        assert!(
            card.text()
                .contains("Your role must sign in with a code. Set up a way to get one.")
        );
        let hers = browser.section(&format!("/admin/users/{}/edit", eve.id)).await;
        assert!(hers.text().contains("this site can't email them one"), "{hers:?}");
        let page = browser.page(SETTINGS).await.to_string();
        assert!(page.contains("This site can't send anything this way yet"));

        // With a way of her own she is asked for it, mail or none.
        let (key, _) = sets_up_an_app(&mut browser).await;
        app.travel(30.seconds());
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        next.type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn a_browser_is_remembered_for_as_long_as_the_settings_say() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (_, codes) = sets_up_an_app(&mut browser).await;
        let mut plain = Browser::new(&app);
        plain.sign_in(&ada).await;
        let page = plain.page(CODE).await;
        assert!(page["props"]["options"]["days"].as_u64().unwrap_or_default() == 0);
        // Ticked by hand where it isn't offered.
        plain
            .post(CODE, &[("way", "backup"), ("code", &codes[0]), ("trust", "1")])
            .await
            .assert_authenticated_as(&ada);
        assert_eq!(rows("otp_browsers").await?, 0);

        settings(&json!({ "remember_days": "30" })).await?;
        let mut trusted = Browser::new(&app);
        trusted.sign_in(&ada).await;
        assert_eq!(trusted.page(CODE).await["props"]["options"]["days"], 30);
        trusted
            .post(CODE, &[("way", "backup"), ("code", &codes[1]), ("trust", "1")])
            .await
            .assert_authenticated_as(&ada);
        let kept: Vec<String> = db::table("otp_browsers").pluck("browser_hash").await?;
        assert_eq!((kept.len(), kept[0].len()), (1, 64));
        assert_ne!(trusted.holds("admin_browser").as_deref(), Some(kept[0].as_str()));

        trusted.post("/admin/logout", &[]).await;
        trusted.sign_in(&ada).await.assert_authenticated_as(&ada);
        // It stands in for the code and for nothing else, and only in that browser.
        Browser::new(&app).sign_in(&ada).await.assert_redirect_to(CODE);
        let card = trusted.section("/admin/profile").await;
        assert_eq!(
            card.row("Remembered browsers").unwrap(),
            "1 browser doesn't ask you for a code."
        );

        // Somebody else in that browser is asked for their own.
        let ben = account("Ben", "editor").await?;
        let mut his = Browser::new(&app);
        his.sign_in(&ben).await;
        sets_up_an_app(&mut his).await;
        trusted.post("/admin/logout", &[]).await;
        trusted.sign_in(&ben).await.assert_redirect_to(CODE);

        // While no browser may be remembered, none is, whatever is stored.
        settings(&json!({ "remember_days": "0" })).await?;
        trusted.post("/admin/logout", &[]).await;
        trusted.sign_in(&ada).await.assert_redirect_to(CODE);
        settings(&json!({ "remember_days": "30" })).await?;

        // Fewer days: a browser that was remembered for longer is asked again.
        browser.post("/admin/logout", &[]).await;
        browser.sign_in(&ada).await;
        browser
            .type_code("backup", &codes[2])
            .await
            .assert_authenticated_as(&ada);
        saves(&mut browser, &[("remember_days", "7")])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(rows("otp_browsers").await?, 0);

        // And after its days are over.
        let mut week = Browser::new(&app);
        week.sign_in(&ada).await;
        week.post(CODE, &[("way", "backup"), ("code", &codes[3]), ("trust", "1")])
            .await
            .assert_authenticated_as(&ada);
        app.travel(165.hours());
        week.post("/admin/logout", &[]).await;
        week.sign_in(&ada).await.assert_authenticated_as(&ada);
        app.travel(4.hours());
        week.post("/admin/logout", &[]).await;
        week.sign_in(&ada).await.assert_redirect_to(CODE);

        // One press forgets every one of them.
        week.post(CODE, &[("way", "backup"), ("code", &codes[4]), ("trust", "1")])
            .await
            .assert_authenticated_as(&ada);
        assert_eq!(
            week.press("forget", json!({})).await.said(),
            "Every browser is asked for a code again."
        );
        week.post("/admin/logout", &[]).await;
        week.sign_in(&ada).await.assert_redirect_to(CODE);

        Ok(())
    })
    .await
}

/// Settings nobody can read are no settings that ask for nothing: whoever signs in isn't let in.
#[laravel::test]
async fn settings_that_can_t_be_read_let_nobody_in() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        for broken in [Some("{"), Some("{\"remember_days\":\"366\"}"), None] {
            match broken {
                Some(choices) => {
                    db::table("otp_settings")
                        .update(db::values! { choices: choices })
                        .await?;
                }
                None => {
                    db::table("otp_settings").delete().await?;
                }
            }
            let mut browser = Browser::new(&app);
            browser.sign_in(&ada).await.assert_guest();
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;
    // The way back in is the environment, and the screen mends what is broken.
    let app = with(&world).with_env("OTP_DISABLED", "true").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        db::table("otp_settings").update(db::values! { choices: "{" }).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await.assert_authenticated_as(&ada);
        saves(&mut browser, &[]).await.assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["code_minutes"], "10");

        Ok(())
    })
    .await
}

/// The settings count as they are when a browser is remembered, not as they were when the box was
/// offered.
#[laravel::test]
async fn a_browser_is_remembered_for_no_longer_than_the_settings_say_by_then() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        settings(&json!({ "remember_days": "30" })).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_a_pager(&mut browser, &world, "5550101").await;
        for (days, remembered) in [("7", 1), ("0", 0)] {
            db::table("otp_browsers").delete().await?;
            settings(&json!({ "remember_days": "30" })).await?;
            app.travel(61.seconds());
            world.sent();
            let mut next = Browser::new(&app);
            next.sign_in(&ada).await;
            let code = world.code();
            world.state().meanwhile = Some(json!({ "remember_days": days }));
            next.post(CODE, &[("way", "pager"), ("code", &code), ("trust", "1")])
                .await
                .assert_authenticated_as(&ada);
            assert!(
                world.state().meanwhile.is_none(),
                "it was asked after the settings were read"
            );
            assert_eq!(rows("otp_browsers").await?, remembered, "{days}");
            let longer = db::table("otp_browsers")
                .filter(db::col("expires_at").gt(laravel::now().timestamp() + (7 * 24 + 1).hours()))
                .count()
                .await?;
            assert_eq!(longer, 0, "{days}");
        }

        Ok(())
    })
    .await
}

/// Whoever saves this screen takes everybody's codes away with one press, so it asks for what a person is
/// asked who removes one way of their own. And the log says who did it.
#[laravel::test]
async fn turning_ways_off_takes_the_password_each_time() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        // The password was typed a moment ago.
        browser.sign_in(&ada).await;
        for wrong in ["", "not it"] {
            let refused = said(saves_with(&mut browser, &[("way_app", "")], wrong).await);
            assert!(refused.contains("password"), "{refused}");
            assert_eq!(stored().await?, json!({}), "{wrong}");
        }
        saves(&mut browser, &[("way_app", "")])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["way_app"], "");

        Ok(())
    })
    .await
}

/// Whoever saves the screen isn't the first who can't get in after it, whatever roles are named.
#[laravel::test]
async fn nobody_turns_off_every_way_they_have_themselves() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        let refused = said(saves(&mut browser, &[("way_app", "")]).await);
        assert!(
            refused.contains("turns off every way you set up for yourself"),
            "{refused}"
        );
        assert_eq!(stored().await?, json!({}));
        // With another one she may.
        sets_up_email(&mut browser, &world).await;
        saves(&mut browser, &[("way_app", "")])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["way_app"], "");

        Ok(())
    })
    .await
}

/// One that is set up and doesn't work is no other one: a channel that is out of order, or whose package is gone.
#[laravel::test]
async fn nobody_turns_off_the_last_way_of_theirs_that_works() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        sets_up_a_pager(&mut browser, &world, "5551234").await;
        let refused_to = async |browser: &mut Browser<'_>, why: &str| {
            let refused = said(saves(browser, &[("way_app", "")]).await);
            assert!(
                refused.contains("turns off every way you set up for yourself"),
                "{why}: {refused}"
            );
            assert_eq!(stored().await?, json!({}), "{why}");

            Ok::<_, laravel::Error>(())
        };
        for ready in [Some(false), None] {
            world.state().pager_ready = ready;
            refused_to(&mut browser, &format!("{ready:?}")).await?;
        }
        world.state().pager_ready = Some(true);
        let pager = || db::table("otp_methods").filter(col("method").is_in(["pager", "gone"]));
        pager().update(db::values! { method: "gone" }).await?;
        refused_to(&mut browser, "its package is gone").await?;
        pager().update(db::values! { method: "pager" }).await?;
        saves(&mut browser, &[("way_app", "")])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["way_app"], "");
        // What was off before takes nothing away, so everything else can be changed.
        world.state().pager_ready = Some(false);
        saves(&mut browser, &[("remember_days", "7")])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["remember_days"], "7");

        Ok(())
    })
    .await
}

/// The last way of somebody whose role must use a code: it goes only where they would get one all the
/// same. Else the one who made the rule could be the first whom it keeps out, and the last who could take
/// it back.
#[laravel::test]
async fn the_last_way_of_somebody_whose_role_needs_a_code_stays_until_a_code_came_by_email() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        saves(&mut browser, &[("roles", &role("administrator").await?)])
            .await
            .assert_redirect_to(SETTINGS);
        // Mail says it is ready, and nobody ever saw one arrive.
        let remove = json!({ "way": "app" });
        let refused = browser.press_with_password("remove", remove.clone()).await.refused();
        assert!(refused.contains("this is your last way to get one"), "{refused}");
        assert_eq!(rows("otp_methods").await?, 1);

        // One that arrived shows that she'd get the next.
        sets_up_email(&mut browser, &world).await;
        browser
            .press_with_password("remove", json!({ "way": "email" }))
            .await
            .card();
        browser.press_with_password("remove", remove).await.card();
        assert_eq!(rows("otp_methods").await?, 0);
        app.travel(61.seconds());
        world.sent();
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        next.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// A box that isn't on the screen, since its package isn't there now, says nothing: the way stays off for
/// when it comes back.
#[laravel::test]
async fn a_way_that_was_turned_off_stays_off_while_its_package_is_away() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        settings(&json!({ "way_pager": "", "way_app": "" })).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        saves(&mut browser, &[("way_app", "1")])
            .await
            .assert_redirect_to(SETTINGS);
        let kept = stored().await?;
        assert_eq!((&kept["way_pager"], &kept["way_app"]), (&json!(""), &json!("1")));

        Ok(())
    })
    .await
}

/// What can't be read any more is mended on the screen by whoever `OTP_DISABLED` let in, their own role
/// named among them.
#[laravel::test]
async fn settings_that_can_t_be_read_are_mended_with_one_s_own_role_named() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).with_env("OTP_DISABLED", "true").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let administrators = role("administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        settings(&json!({ "remember_days": "a week" })).await?;
        saves(&mut browser, &[("roles", &administrators), ("remember_days", "30")])
            .await
            .assert_redirect_to(SETTINGS);
        assert!(said(browser.last()).is_empty(), "{}", said(browser.last()));
        assert_eq!(stored().await?["roles"], json!(administrators));

        Ok(())
    })
    .await
}

/// A channel that never says whether it can send costs the pages that ask it two seconds, and takes none
/// of them away.
#[laravel::test]
async fn a_channel_that_never_answers_leaves_the_pages() -> laravel::Result<()> {
    struct Silent;
    impl otwdesign_otp::Channel for Silent {
        fn id(&self) -> &str {
            "silent"
        }

        fn label(&self) -> &str {
            "Silent"
        }

        fn address(&self, typed: &str) -> Result<String, String> {
            Ok(typed.to_owned())
        }

        async fn ready(&self) -> laravel::Result<bool> {
            std::future::pending().await
        }

        async fn send(&self, _: &str, _: &otwdesign_otp::Message) -> laravel::Result<()> {
            Ok(())
        }
    }
    let world = World::default();
    let app = with_pager(&world)
        .with_services(|app| {
            use otwdesign_otp::RegistersOtp;
            app.otp().channel(Silent);
        })
        .create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let began = std::time::Instant::now();
        let page = browser.page(SETTINGS).await.to_string();
        assert!(page.contains("couldn't say whether it can send right now"), "{page}");
        browser.section("/admin/profile").await;
        saves(&mut browser, &[("way_silent", "")])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(stored().await?["way_silent"], "");
        assert!(began.elapsed().as_secs() < 12, "{:?}", began.elapsed());

        Ok(())
    })
    .await
}
