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
/// What is kept beside those: a reset leaves of them what asks the person's browsers again.
const MORE: [&str; 2] = ["otp_people", "otp_tries"];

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
    let mut wrong = Browser::new(app);
    wrong.sign_in(account).await;
    wrong.type_code("app", "000000").await.assert_guest();
    for table in TABLES.into_iter().chain(MORE) {
        assert!(theirs(table, account).await? > 0, "{table}");
    }
    // Two ways, and a backup code.
    world.told(3).await;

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
        let told = world.told(1).await;
        assert_eq!(told[0].to, "eve@example.test");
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
        world.told(0).await;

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
        for table in TABLES.into_iter().chain(MORE) {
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
    world.told(0).await;

    let said = run(&eve.id.to_string(), 0).await;
    assert!(said.contains(&format!("The two-step sign-in of the user {} was reset.", eve.id)));
    assert_eq!(world.told(1).await[0].to, "eve@example.test");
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
        for table in TABLES.into_iter().chain(MORE) {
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

/// Somebody the application keeps out of the Users screen signs in all the same, and nobody can reset
/// them there: the console is all there is.
#[laravel::test]
async fn the_console_resets_somebody_who_is_not_on_the_users_screen() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    let (eve, ben) = app
        .scope(async || {
            let people = (
                account("Eve", "administrator").await?,
                account("Ben", "administrator").await?,
            );
            db::table("accounts").update(db::values! { staff: true }).await?;
            for person in [&people.0, &people.1] {
                with_everything(&app, &world, person).await?;
            }

            Ok::<_, laravel::Error>(people)
        })
        .await?;
    for (named, account) in [("Eve@example.test".to_owned(), &eve), (ben.id.to_string(), &ben)] {
        app.command(&format!("otp:reset {named}")).await.assert_successful();
        assert_eq!(world.told(1).await[0].to, account.email);
        app.scope(async || {
            for table in TABLES {
                assert_eq!(theirs(table, account).await?, 0, "{table}");
            }

            Ok::<_, laravel::Error>(())
        })
        .await?;
    }

    Ok(())
}

/// Codes went to the address from before a change. After a reset they'd go to the one of the account, and whoever has
/// the password may have written that one. So whoever types the command is told first, and nothing happens until they
/// say that it is the person's; then both addresses are told.
#[laravel::test]
async fn the_console_sends_nobody_s_codes_elsewhere_unless_it_is_told_to() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let eve = account("Eve", "editor").await?;
        with_everything(&app, &world, &eve).await?;
        let mut own = Browser::new(&app);
        own.get(&format!("/own-sign-in/{}", eve.id)).await.assert_ok();
        own.post("/own-profile", &[("email", "mallory@elsewhere.test")])
            .await
            .assert_ok();

        Ok::<_, laravel::Error>(())
    })
    .await?;
    let run = async |line: &str, code: u8| {
        let ran = app.command(line).await;
        ran.assert_exit_code(code);
        let said = format!("{} {}", ran.output(), ran.error_output());

        said.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let said = run("otp:reset mallory@elsewhere.test", 1).await;
    // In full: they are read out to the person, who says which one is theirs.
    for part in [
        "eve@example.test",
        "mallory@elsewhere.test",
        "Nothing was changed",
        "--to-the-account",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    app.scope(async || {
        assert_eq!(rows("otp_methods").await?, 2);
        world.told(0).await;

        Ok::<_, laravel::Error>(())
    })
    .await?;
    let said = run("otp:reset mallory@elsewhere.test --to-the-account", 0).await;
    assert!(said.contains("was reset"), "{said}");
    let mut told: Vec<String> = world.told(2).await.into_iter().map(|one| one.to).collect();
    told.sort();
    assert_eq!(told, ["eve@example.test", "mallory@elsewhere.test"]);

    Ok(())
}

/// The console ends when its work is done, so it waits for the mail and says when nobody was told.
#[laravel::test]
async fn the_console_says_when_nobody_could_be_told() -> laravel::Result<()> {
    for (mail, says) in [(Mood::Fails, Says::Yes), (Mood::Well, Says::No)] {
        let world = World::default();
        let app = with(&world).create();
        app.scope(async || with_everything(&app, &world, &account("Eve", "editor").await?).await)
            .await?;
        {
            let mut state = world.state();
            (state.mail, state.mail_says) = (mail, says);
        }
        let ran = app.command("otp:reset eve@example.test").await;
        ran.assert_successful();
        let said = format!("{} {}", ran.output(), ran.error_output());
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            said.contains("was reset") && said.contains("Tell them yourself"),
            "{mail:?} {says:?}: {said}"
        );
    }

    Ok(())
}

/// A manager who resets somebody is told as well.
#[laravel::test]
async fn a_reset_says_when_nobody_is_told_of_it() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        with_everything(&app, &world, &eve).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.section(&format!("/admin/users/{}/edit", eve.id)).await;
        assert!(
            card.text()
                .contains("while mail doesn't arrive, a reset keeps them out"),
            "{card:?}"
        );
        world.state().mail_says = Says::No;
        let reset = format!("/admin/users/{}/sections/two_step/reset", eve.id);
        let done = browser.press_at_with_password(&reset, json!({})).await;
        assert!(done.said().contains("tell them yourself"), "{}", done.said());

        Ok(())
    })
    .await
}
