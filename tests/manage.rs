//! What is done for somebody else: a reset on Edit User and from the console, and what is left of
//! somebody who is deleted. And the switch in the environment.

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;
use spatie_permission::HasRoles;

const TABLES: [&str; 4] = ["otp_methods", "otp_backup_codes", "otp_browsers", "otp_codes"];

/// `account` with an app, email, a remembered browser and a code that was sent.
async fn with_everything(app: &laravel::Application, world: &World, account: &Account) -> laravel::Result<()> {
    settings(&json!({ "remember_days": "30" })).await?;
    let mut browser = Browser::new(app);
    browser.sign_in(account).await;
    let (_, codes) = sets_up_an_app(&mut browser).await;
    sets_up_email(&mut browser, world).await;
    let mut trusted = Browser::new(app);
    trusted.sign_in(account).await;
    trusted
        .post(CODE, &[("way", "backup"), ("code", &codes[0]), ("trust", "1")])
        .await
        .assert_authenticated_as(account);
    for table in TABLES {
        assert!(theirs(table, account).await? > 0, "{table}");
    }
    world.arrived();

    Ok(())
}

async fn theirs(table: &'static str, account: &Account) -> laravel::Result<u64> {
    db::table(table).filter(col("user_id").eq(account.id)).count().await
}

#[laravel::test]
async fn a_manager_resets_somebody_who_can_t_get_in() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let ben = account("Ben", "editor").await?;
        with_everything(&app, &world, &eve).await?;
        with_everything(&app, &world, &ben).await?;

        let edit = format!("/admin/users/{}/edit", eve.id);
        let reset = format!("/admin/users/{}/sections/two_step/reset", eve.id);
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.section(&edit).await;
        assert_eq!(card.row("Set up").unwrap(), "Authenticator app, Email");
        assert_eq!(card.row("Backup codes").unwrap(), "9 left");
        assert_eq!(card.row("Remembered browsers").unwrap(), "1");
        assert!(card.has("reset", ""));
        assert!(!card.0.to_string().contains("•••"), "no address of hers: {card:?}");

        // The password, each time.
        assert_ne!(browser.press_at(&reset, json!({})).await.status, 200);
        assert!(theirs("otp_methods", &eve).await? > 0);
        let done = browser.press_at_with_password(&reset, json!({})).await;
        assert_eq!(done.said(), "Two-step sign-in was reset for Eve.");
        for table in TABLES {
            assert_eq!(theirs(table, &eve).await?, 0, "{table}");
            assert!(theirs(table, &ben).await? > 0, "{table}: his are his");
        }
        let told = world.arrived();
        assert_eq!((told.len(), told[0].to.as_str()), (1, "eve@example.test"));
        assert_eq!(told[0].subject, "[Acme] Your two-step sign-in was reset");
        assert!(
            done.card()
                .text()
                .starts_with("Off: they sign in with their password alone.")
        );
        Browser::new(&app).sign_in(&eve).await.assert_authenticated_as(&eve);

        // Where her role must use a code, it is email's turn, not the password's alone.
        settings(&json!({ "roles": role("editor").await? })).await?;
        Browser::new(&app)
            .sign_in(&eve)
            .await
            .assert_redirect_to(CODE)
            .assert_guest();
        let card = browser.section(&edit).await;
        assert!(card.text().contains("so codes are emailed to them"));

        // What a manager may not do for her: anything but the reset.
        for action in ["start_app", "remove", "new_codes", "forget", "confirm"] {
            let url = format!("/admin/users/{}/sections/two_step/{action}", eve.id);
            let answer = browser.press_at_with_password(&url, json!({ "way": "app" })).await;
            assert!(answer.refused().contains("There is no such button here."), "{action}");
        }
        // And nobody resets themselves on Profile: a way is removed there.
        assert!(
            browser
                .press_with_password("reset", json!({}))
                .await
                .refused()
                .contains("no such button")
        );

        Ok(())
    })
    .await
}

/// Who may act on whom is the admin's rule for every change to a user.
#[laravel::test]
async fn somebody_who_doesn_t_manage_users_resets_nobody() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        with_everything(&app, &world, &ada).await?;
        let reset = format!("/admin/users/{}/sections/two_step/reset", ada.id);
        let mut browser = Browser::new(&app);
        browser.sign_in(&eve).await;
        assert_eq!(browser.press_at_with_password(&reset, json!({})).await.status, 403);
        // A manager of users who isn't an administrator, on an administrator.
        for right in ["list_users", "edit_users"] {
            eve.give_permission_to(right).await?;
        }
        let mut manager = Browser::new(&app);
        manager.sign_in(&eve).await;
        let answer = manager.press_at_with_password(&reset, json!({})).await;
        assert!([403, 422].contains(&answer.status), "{answer:?}");
        assert_eq!(theirs("otp_methods", &ada).await?, 2);
        assert!(world.arrived().is_empty());

        Ok(())
    })
    .await
}

/// A browser of somebody who only ever gets codes by email is remembered too, and a manager can
/// have it forgotten.
#[laravel::test]
async fn a_remembered_browser_of_somebody_with_no_way_of_their_own_can_be_forgotten() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": role("editor").await?, "remember_days": "7" })).await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&eve).await;
        hers.post(CODE, &[("way", "email"), ("code", &world.code()), ("trust", "1")])
            .await
            .assert_authenticated_as(&eve);
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.section(&format!("/admin/users/{}/edit", eve.id)).await;
        assert_eq!(card.row("Remembered browsers").unwrap(), "1");
        let reset = format!("/admin/users/{}/sections/two_step/reset", eve.id);
        browser.press_at_with_password(&reset, json!({})).await.card();
        app.travel(61.seconds());
        hers.post("/admin/logout", &[]).await;
        hers.sign_in(&eve).await.assert_redirect_to(CODE);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn deleting_somebody_takes_their_rows_with_them() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let ben = account("Ben", "editor").await?;
        with_everything(&app, &world, &eve).await?;
        with_everything(&app, &world, &ben).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let page = browser.page("/admin/users").await;
        assert!(page.to_string().contains("eve@example.test"));
        browser
            .post(
                "/admin/users/bulk",
                &[("action", "delete"), ("ids[]", &eve.id.to_string())],
            )
            .await;
        assert!(Account::find(eve.id).await?.is_none(), "{}", said(browser.last()));
        for table in TABLES {
            assert_eq!(theirs(table, &eve).await?, 0, "{table}");
            assert!(theirs(table, &ben).await? > 0, "{table}");
        }
        // A deletion that is undone undoes this too.
        let undone: laravel::Result<()> = db::transaction(async |_| {
            Account::find(ben.id).await?.unwrap().delete().await?;
            Err(laravel::Error::msg("not after all"))
        })
        .await;
        assert!(undone.is_err());
        for table in TABLES {
            assert!(theirs(table, &ben).await? > 0, "{table}");
        }

        Ok(())
    })
    .await
}

#[laravel::test]
async fn the_console_resets_one_person_by_id_or_by_address() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    let (eve, ben, ada) = app
        .scope(async || {
            let eve = account("Eve", "editor").await?;
            let ben = account("Ben", "editor").await?;
            let ada = account("Ada", "administrator").await?;
            with_everything(&app, &world, &eve).await?;
            with_everything(&app, &world, &ben).await?;

            Ok::<_, laravel::Error>((eve, ben, ada))
        })
        .await?;
    let run = async |named: &str, code: u8| {
        let ran = app.command(&format!("otp:reset {named}")).await;
        ran.assert_exit_code(code);
        // The console wraps its lines.
        let said = format!("{} {}", ran.output(), ran.error_output());

        said.split_whitespace().collect::<Vec<_>>().join(" ")
    };

    for nobody in ["999", "007", "x@example.test", "Eve", "%", "eve@example"] {
        let said = run(nobody, 1).await;
        assert!(said.contains("Nothing was changed."), "{nobody}: {said}");
    }
    let said = run(&ada.id.to_string(), 0).await;
    assert!(said.contains("There was nothing to reset."), "{said}");
    // Codes that were sent to somebody aren't a sign-in they set up: nobody is told of a reset.
    app.scope(async || {
        db::table("otp_codes")
            .insert(db::values! {
                user_id: ada.id,
                purpose: "sign_in",
                channel: "email",
                sent_to: "x",
                code_hash: "x",
                expires_at: laravel::now().timestamp(),
                created_at: laravel::now().timestamp(),
            })
            .await
    })
    .await?;
    let said = run(&ada.id.to_string(), 0).await;
    assert!(said.contains("There was nothing to reset."), "{said}");
    assert!(world.arrived().is_empty());

    let said = run(&eve.id.to_string(), 0).await;
    assert!(said.contains(&format!("The two-step sign-in of the user {} was reset.", eve.id)));
    assert_eq!(world.arrived()[0].to, "eve@example.test");
    app.scope(async || {
        for table in TABLES {
            assert_eq!(theirs(table, &eve).await?, 0, "{table}");
            assert!(theirs(table, &ben).await? > 0, "{table}");
        }

        // Rows of somebody who is gone, deleted past the application's model.
        db::table("accounts").filter(col("id").eq(ben.id)).delete().await?;
        Ok::<_, laravel::Error>(())
    })
    .await?;
    // Nobody has that address any more, and the rows have only his id.
    run("Ben@Example.test", 1).await;
    run(&ben.id.to_string(), 0).await;
    app.scope(async || {
        for table in TABLES {
            assert_eq!(theirs(table, &ben).await?, 0, "{table}");
        }

        Ok(())
    })
    .await
}

/// The way back in for whoever can change the site's environment, and nothing anybody set up is
/// lost by it.
#[laravel::test]
async fn switched_off_it_asks_nobody_and_keeps_everything() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).with_env("OTP_DISABLED", "true").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        settings(&json!({ "roles": role("administrator").await? })).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await.assert_authenticated_as(&ada);
        let (_, codes) = sets_up_an_app(&mut browser).await;
        assert_eq!(codes.len(), 10);
        Browser::new(&app).sign_in(&ada).await.assert_authenticated_as(&ada);
        let card = browser.section("/admin/profile").await;
        assert!(card.0.to_string().contains("switched off on this site for now"));
        assert!(browser.page(SETTINGS).await.to_string().contains("OTP_DISABLED"));
        assert_eq!(rows("otp_methods").await?, 1);

        Ok(())
    })
    .await
}
