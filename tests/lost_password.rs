//! Somebody who lost their password sets a new one by a link that is mailed to them. Whoever reads
//! their mail can do the same, and would read a code that is mailed as well. So no code by email is
//! taken from them until they signed in another way, or somebody reset them.

mod common;

use common::*;
use laravel::auth::Passwords;
use laravel::hash::Password;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

/// What a mailed link set in the place of [`PASSWORD`].
const NEW: &str = "a new password";

/// `account` with the password a mailed link sets, and what is mailed about it taken away.
async fn loses_their_password(app: &laravel::Application, world: &World, account: &Account) {
    // Past the wait after an earlier link.
    app.travel(8 * 24.hours());
    app.post("/admin/login/lost-password")
        .form([("email", account.email.as_str())])
        .await
        .assert_redirect_to("/admin/login/lost-password");
    let mail = world.told(1).await.remove(0);
    assert_eq!(mail.to, account.email);
    let link = mail.text.split_whitespace().find_map(|word| word.split_once('#'));
    let password = serde_json::to_string(NEW).unwrap();
    app.post("/admin/login/new-password")
        .json(json!({ "link": link.expect("a link").1, "password": password }))
        .await
        .assert_ok();
    assert!(world.told_of().await.contains("password"));
}

/// Signs `account` in with the password a link set.
async fn signs_in<'b>(browser: &'b mut Browser<'_>, account: &Account) -> &'b TestResponse {
    let email = account.email.clone();

    browser
        .post("/admin/login", &[("email", email.as_str()), ("password", NEW)])
        .await
}

/// What the code page says beside its ways, or in their place.
async fn told(browser: &mut Browser<'_>) -> String {
    browser.page(CODE).await["props"]["options"]["note"].to_string()
}

/// Notes of a sign-in are written beside its answer.
async fn noted() {
    laravel::task::sleep(150.milliseconds()).await;
}

#[laravel::test]
async fn a_code_by_email_is_not_enough_after_a_password_that_came_by_email() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": role("editor").await? })).await?;
        // Before it, a code by email is enough.
        let mut browser = Browser::new(&app);
        browser.sign_in(&eve).await.assert_redirect_to(CODE);
        assert_eq!(browser.ways().await, ["email"]);
        browser.send_code("email").await;
        let earlier = world.code();

        loses_their_password(&app, &world, &eve).await;
        let mut thief = Browser::new(&app);
        signs_in(&mut thief, &eve).await.assert_redirect_to(CODE);
        assert!(thief.ways().await.is_empty());
        let words = told(&mut thief).await;
        for part in [
            "it would go where the link to your new password went",
            "Ask somebody who manages users to reset your two-step sign-in",
            "otp:reset",
        ] {
            assert!(words.contains(part), "{words}");
        }
        // What the page doesn't offer is refused, and nothing is sent.
        thief.send_code("email").await;
        assert!(world.sent().is_empty());
        for code in [earlier.as_str(), "000000"] {
            thief.type_code("email", code).await.assert_guest();
        }

        // Somebody who manages users sees why, and the reset the page speaks of helps.
        let edit = format!("/admin/users/{}/edit", eve.id);
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await;
        let card = manager.section(&edit).await;
        for part in ["by a link in an email", "they can't sign in", "Make sure first"] {
            assert!(card.text().contains(part), "{card:?}");
        }
        assert!(card.has("reset", ""));
        let reset = format!("/admin/users/{}/sections/two_step/reset", eve.id);
        let done = manager.press_at_with_password(&reset, json!({})).await;
        assert_eq!(done.said(), "Two-step sign-in was reset for Eve.");
        assert!(done.card().text().contains("so codes are emailed to them"), "{done:?}");
        assert!(!done.card().has("reset", ""));

        let mut own = Browser::new(&app);
        signs_in(&mut own, &eve).await.assert_redirect_to(CODE);
        assert_eq!(own.ways().await, ["email"]);
        own.send_code("email").await;
        own.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&eve);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn an_app_and_a_backup_code_open_and_email_counts_after_them() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let eve = account("Eve", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&eve).await;
        let (key, codes) = sets_up_an_app(&mut browser).await;
        sets_up_email(&mut browser, &world).await;
        world.told(2).await;

        loses_their_password(&app, &world, &eve).await;
        let mut browser = Browser::new(&app);
        signs_in(&mut browser, &eve).await.assert_redirect_to(CODE);
        assert_eq!(browser.ways().await, ["app", "backup"]);
        assert!(told(&mut browser).await.contains("so this time no code is sent there"));
        browser.send_code("email").await;
        assert!(world.sent().is_empty());
        browser
            .type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&eve);
        noted().await;
        let mut browser = Browser::new(&app);
        signs_in(&mut browser, &eve).await;
        assert_eq!(browser.ways().await, ["app", "email", "backup"]);
        assert!(!told(&mut browser).await.contains("link in an email"));

        // The same with nothing left but a backup code.
        settings(&json!({ "way_app": "" })).await?;
        loses_their_password(&app, &world, &eve).await;
        let mut browser = Browser::new(&app);
        signs_in(&mut browser, &eve).await.assert_redirect_to(CODE);
        assert_eq!(browser.ways().await, ["backup"]);
        let words = told(&mut browser).await;
        assert!(
            words.contains("Not available right now: your authenticator app."),
            "{words}"
        );
        assert!(words.contains("so this time no code is sent there"), "{words}");
        browser
            .type_code("backup", &codes[0])
            .await
            .assert_authenticated_as(&eve);
        noted().await;
        let mut browser = Browser::new(&app);
        signs_in(&mut browser, &eve).await;
        assert_eq!(browser.ways().await, ["email", "backup"]);

        Ok(())
    })
    .await
}

/// A phone is another thing to have than the inbox.
#[laravel::test]
async fn a_channel_with_an_address_of_its_own_stays() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let eve = account("Eve", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&eve).await;
        sets_up_a_pager(&mut browser, &world, "0123456789").await;
        sets_up_email(&mut browser, &world).await;
        world.told(2).await;

        loses_their_password(&app, &world, &eve).await;
        let mut browser = Browser::new(&app);
        signs_in(&mut browser, &eve).await;
        assert_eq!(browser.ways().await, ["pager", "backup"]);
        browser.send_code("pager").await;
        browser
            .type_code("pager", &world.code())
            .await
            .assert_authenticated_as(&eve);

        Ok(())
    })
    .await
}

/// A browser that wasn't asked any more is asked, whether the settings remembered it or "Remember Me" did.
#[laravel::test]
async fn every_browser_is_asked_again() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "remember_days": "30" })).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&eve).await;
        let (_, codes) = sets_up_an_app(&mut browser).await;
        world.told(1).await;
        let email = eve.email.clone();
        let mut trusted = Browser::new(&app);
        let form = [("email", email.as_str()), ("password", PASSWORD), ("remember", "1")];
        trusted.post("/admin/login", &form).await;
        trusted
            .post(CODE, &[("way", "backup"), ("code", &codes[0]), ("trust", "1")])
            .await
            .assert_authenticated_as(&eve);
        world.told(1).await;
        trusted.sign_in(&eve).await.assert_authenticated_as(&eve);

        loses_their_password(&app, &world, &eve).await;
        for open in [&mut trusted, &mut browser] {
            open.get("/admin").await.assert_redirect_to("/admin/login");
        }
        signs_in(&mut trusted, &eve).await.assert_redirect_to(CODE);
        assert_eq!(trusted.ways().await, ["app", "backup"]);

        Ok(())
    })
    .await
}

/// Whoever is asked for no code at all is let in by the password, as before.
#[laravel::test]
async fn nobody_else_is_asked_for_more() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let eve = account("Eve", "editor").await?;
        loses_their_password(&app, &world, &eve).await;
        signs_in(&mut Browser::new(&app), &eve)
            .await
            .assert_authenticated_as(&eve);

        Ok(())
    })
    .await
}

/// A page of the application's own sets it with the framework's `Passwords`.
async fn own_reset(passwords: Passwords<Account>) -> laravel::Result<&'static str> {
    let mailed = std::sync::Mutex::new(String::new());
    passwords
        .send_reset_link_with("eve@example.test", async |_, token| {
            *mailed.lock().unwrap() = token;
            Ok(())
        })
        .await?;
    let token = mailed.into_inner().unwrap();
    passwords
        .reset("eve@example.test", &token, &Password::from(NEW.to_owned()))
        .await?;

    Ok("Set.")
}

#[laravel::test]
async fn it_is_the_same_after_the_application_s_own_page() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world)
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/own-reset", own_reset);
            });
        })
        .create();
    app.scope(async || {
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": role("editor").await? })).await?;
        app.post("/own-reset").await.assert_ok();
        let mut browser = Browser::new(&app);
        signs_in(&mut browser, &eve).await.assert_redirect_to(CODE);
        assert!(browser.ways().await.is_empty());

        Ok(())
    })
    .await
}

/// On a site with one administrator, the command is the way in.
#[laravel::test]
async fn the_console_lets_somebody_in_whose_only_way_is_email() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    let ada = app
        .scope(async || {
            let ada = account("Ada", "administrator").await?;
            settings(&json!({ "roles": role("administrator").await? })).await?;
            loses_their_password(&app, &world, &ada).await;
            let mut browser = Browser::new(&app);
            signs_in(&mut browser, &ada).await;
            assert!(browser.ways().await.is_empty());

            Ok::<_, laravel::Error>(ada)
        })
        .await?;
    let run = async || {
        let ran = app.command(&format!("otp:reset {}", ada.email)).await;
        ran.assert_successful();
        // The console wraps its lines.
        let said = format!("{} {}", ran.output(), ran.error_output());

        said.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let said = run().await;
    for part in ["make sure that it was them", "was reset."] {
        assert!(said.contains(part), "{said}");
    }
    let again = run().await;
    assert!(again.contains("There was nothing to reset."), "{again}");
    // Nothing they had set up is gone, so there is nothing to tell them of.
    world.told(0).await;

    app.scope(async || {
        let mut browser = Browser::new(&app);
        signs_in(&mut browser, &ada).await;
        browser.send_code("email").await;
        browser
            .type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// A password that was set on the server didn't come by mail, so a code by email counts with it. The command that sets it says
/// that a code is still asked for, and what ends that.
#[laravel::test]
async fn a_new_password_from_the_server_takes_a_code_by_email() -> laravel::Result<()> {
    const FROM_THE_SERVER: &str = "a-new-one-from-the-server";
    let world = World::default();
    let app = with(&world).with_env("ADMIN_NEW_PASSWORD", FROM_THE_SERVER).create();
    let ada = app
        .scope(async || {
            let ada = account("Ada", "administrator").await?;
            settings(&json!({ "roles": role("administrator").await? })).await?;
            loses_their_password(&app, &world, &ada).await;

            Ok::<_, laravel::Error>(ada)
        })
        .await?;
    let ran = app.command(&format!("admin:new-password {}", ada.email)).await;
    ran.assert_successful();
    let said = format!("{} {}", ran.output(), ran.error_output());
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(said.contains(&format!("otp:reset {}", ada.id)), "{said}");

    app.scope(async || {
        let mut browser = Browser::new(&app);
        browser
            .post(
                "/admin/login",
                &[("email", ada.email.as_str()), ("password", FROM_THE_SERVER)],
            )
            .await;
        browser.send_code("email").await;
        browser
            .type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}
