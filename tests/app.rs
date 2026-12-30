//! An authenticator app: setting it up on Profile, and signing in with it.

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::time::ToSpan;
use serde_json::json;

#[laravel::test]
async fn an_app_is_set_up_with_a_code_it_shows_and_asked_for_from_then_on() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await.assert_redirect_to("/admin");

        let card = browser.section("/admin/profile").await;
        assert!(
            card.text().starts_with("Off: you sign in with your password alone."),
            "{card:?}"
        );
        assert!(card.has("start_app", "") && card.has("start", "email"));
        assert_eq!(card.row("Email").unwrap(), "Codes go to a•••@example.test.");
        assert!(card.row("Backup codes").is_none());

        // The picture and the key are one secret, and it is only in this answer.
        let card = browser.press("start_app", json!({})).await.card();
        let key = card.key();
        assert_eq!(key.len(), 32, "{key}");
        let picture = card.0["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["across"].is_number())
            .expect("a picture");
        let across = picture["across"].as_u64().unwrap();
        assert_eq!(picture["dark"].as_str().unwrap().len() as u64, across * across);
        assert_eq!(rows("otp_methods").await?, 0, "nothing is kept yet");
        let begun = card.button("confirm_app", "").unwrap();
        assert!(
            !begun.to_string().contains(&key),
            "the page's data has it once, as text to read"
        );

        // A wrong code, and one that is no code, turn nothing on.
        for wrong in ["000000", "12345", "", "abcdef"] {
            let said = browser
                .press("confirm_app", also(&begun, &[("code", wrong)]))
                .await
                .refused();
            assert!(
                said.contains("That code isn't right.") && said.contains("\"code\""),
                "{said}"
            );
        }
        assert_eq!(rows("otp_methods").await?, 0);
        assert_eq!(rows("otp_backup_codes").await?, 0);

        // Typed as an app writes it, in two halves.
        let shown = app_shows(&key, 0);
        let typed = format!("{} {}", &shown[..3], &shown[3..]);
        let done = browser.press("confirm_app", also(&begun, &[("code", &typed)])).await;
        assert!(done.said().starts_with("Authenticator app is on"), "{done:?}");
        let codes = done.card().codes();
        assert_eq!(codes.len(), 10);
        assert_eq!(world.told_of().await, "[Acme] Two-step sign-in: a way was added");

        // What is stored gives neither the secret nor a backup code away.
        let secret: String = db::table("otp_methods").value("secret").await?.expect("a secret");
        assert!(!secret.contains(&key) && secret.len() > 60);
        assert_eq!(laravel::crypt::decrypt_string(&secret)?, key);
        let hashes: Vec<String> = db::table("otp_backup_codes").pluck("code_hash").await?;
        assert_eq!(hashes.len(), 10);
        assert!(hashes.iter().all(|hash| hash.len() == 64 && !codes.contains(hash)));

        // The section says so, and shows neither again.
        let card = browser.press("back", json!({})).await.card();
        assert_eq!(card.text(), "On: after your password, you're asked for a code.");
        assert!(card.has("remove", "app") && !card.has("start_app", ""));
        assert!(card.row("Backup codes").unwrap().starts_with("You have 10 of 10 left."));
        let page = browser.page("/admin/profile").await.to_string();
        assert!(!page.contains(&key) && codes.iter().all(|code| !page.contains(code)));
        // This session proved a code just now: it isn't asked.
        app.travel(16.minutes());
        browser.get("/admin").await.assert_ok();

        // The next sign-in is.
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
        assert_eq!(next.ways().await, ["app", "backup"]);
        next.type_code("app", "000000").await.assert_guest();
        next.type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn a_code_of_an_app_works_once_and_none_before_it_any_more() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (key, _) = sets_up_an_app(&mut browser).await;

        // The one that turned it on is used, and so is the one before it.
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        for steps in [0, -1] {
            next.type_code("app", &app_shows(&key, steps)).await.assert_guest();
        }
        // One step ahead is a phone whose clock is a little fast; two is no code of now.
        next.type_code("app", &app_shows(&key, 2)).await.assert_guest();
        next.type_code("app", &app_shows(&key, 1))
            .await
            .assert_authenticated_as(&ada);

        let ahead = app_shows(&key, 1);
        app.travel(30.seconds());
        assert_eq!(app_shows(&key, 0), ahead);
        let mut again = Browser::new(&app);
        again.sign_in(&ada).await;
        again.type_code("app", &ahead).await.assert_guest();
        app.travel(60.seconds());
        // The last step's, for a phone that is slow.
        again
            .type_code("app", &app_shows(&key, -1))
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// What setting a way up brings to the page and back is sealed: it is one person's, for one way,
/// for half an hour, and nobody can write one.
#[laravel::test]
async fn what_was_begun_is_finished_by_whoever_began_it_and_in_time() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "editor").await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let mut his = Browser::new(&app);
        his.sign_in(&ben).await;

        let card = hers.press("start_app", json!({})).await.card();
        let (key, begun) = (card.key(), card.button("confirm_app", "").unwrap());
        // On his own account, hers would be an app somebody else has.
        let stolen = also(&begun, &[("code", &app_shows(&key, 0))]);
        assert!(
            his.press("confirm_app", stolen.clone())
                .await
                .refused()
                .contains("Start again.")
        );
        for made_up in ["", "x", "eyJpdiI6IiJ9"] {
            let values = also(&stolen, &[("begun", made_up)]);
            assert!(
                hers.press("confirm_app", values)
                    .await
                    .refused()
                    .contains("Start again.")
            );
        }
        // An app's is none for email.
        let as_email = also(&stolen, &[("way", "email")]);
        assert!(hers.press("confirm", as_email).await.refused().contains("Start again."));

        app.travel(31.minutes());
        let late = also(&begun, &[("code", &app_shows(&key, 0))]);
        // The password was typed long ago too, and is asked for first.
        let answer = hers.press_with_password("confirm_app", late).await;
        assert!(answer.refused().contains("Start again."));
        assert_eq!(rows("otp_methods").await?, 0);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn an_app_is_set_up_once() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        // Two pages, both begun before either is finished.
        let first = browser.press("start_app", json!({})).await.card();
        let second = browser.press("start_app", json!({})).await.card();
        assert_ne!(first.key(), second.key());
        let finish = |card: &Card| {
            also(
                &card.button("confirm_app", "").unwrap(),
                &[("code", &app_shows(&card.key(), 0))],
            )
        };
        // The one that was begun last is the one there is.
        let said = browser.press("confirm_app", finish(&first)).await.refused();
        assert!(said.contains("Start again."), "{said}");
        assert_eq!(
            browser.press("confirm_app", finish(&second)).await.card().codes().len(),
            10
        );
        let said = browser.press("confirm_app", finish(&second)).await.refused();
        assert!(said.contains("Authenticator app is set up already."), "{said}");
        assert!(
            browser
                .press("start_app", json!({}))
                .await
                .refused()
                .contains("set up already")
        );
        let kept: String = db::table("otp_methods").value("secret").await?.unwrap();
        assert_eq!(laravel::crypt::decrypt_string(&kept)?, second.key());

        Ok(())
    })
    .await
}

/// What is turned off while somebody is setting it up isn't kept: it would be a way that lets
/// nobody in, and that nobody who runs the site wanted.
#[laravel::test]
async fn a_way_that_is_turned_off_meanwhile_is_not_kept() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.press("start_app", json!({})).await.card();
        settings(&json!({ "way_app": "" })).await?;
        let finish = also(
            &card.button("confirm_app", "").unwrap(),
            &[("code", &app_shows(&card.key(), 0))],
        );
        for (action, values) in [("confirm_app", finish), ("start_app", json!({}))] {
            let said = browser.press(action, values).await.refused();
            assert!(said.contains("That way isn't available on this site."), "{said}");
        }
        assert_eq!((rows("otp_methods").await?, rows("otp_backup_codes").await?), (0, 0));

        Ok(())
    })
    .await
}

/// A session left open isn't enough to change how somebody signs in, and removing a way asks for
/// the password however lately it was typed.
#[laravel::test]
async fn a_way_is_removed_with_the_password_and_the_last_one_takes_all_with_it() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        settings(&json!({ "remember_days": "30" })).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (key, codes) = sets_up_an_app(&mut browser).await;
        let more = sets_up_email(&mut browser, &world).await;
        assert!(more.is_empty(), "the backup codes are for every way");
        app.travel(30.seconds());
        let mut trusted = Browser::new(&app);
        trusted.sign_in(&ada).await;
        trusted
            .post(CODE, &[("way", "app"), ("code", &app_shows(&key, 0)), ("trust", "1")])
            .await
            .assert_authenticated_as(&ada);
        assert_eq!(rows("otp_browsers").await?, 1);
        world.told(2).await;

        let refused = browser.press("remove", json!({ "way": "app" })).await;
        assert_ne!(refused.status, 200, "{refused:?}");
        assert_eq!(rows("otp_methods").await?, 2);
        let gone = browser.press_with_password("remove", json!({ "way": "app" })).await;
        assert_eq!(
            gone.said(),
            "Authenticator app was removed from your sign-in. Your other browsers are asked for a code again soon, \
             and so is this one if you ticked \"Don't ask again\" in it."
        );
        assert_eq!(world.told_of().await, "[Acme] Two-step sign-in: a way was removed");
        assert_eq!((rows("otp_methods").await?, rows("otp_backup_codes").await?), (1, 10));
        // A browser that is remembered may be so by a code of the app that is gone.
        assert_eq!(rows("otp_browsers").await?, 0);

        let last = browser.press_with_password("remove", json!({ "way": "email" })).await;
        assert_eq!(last.said(), "Email was removed from your sign-in.");
        for table in ["otp_methods", "otp_backup_codes", "otp_browsers"] {
            assert_eq!(rows(table).await?, 0, "{table}");
        }
        let again = browser.press_with_password("remove", json!({ "way": "email" })).await;
        assert!(again.refused().contains("That way isn't set up."));

        // Signing in is as it was.
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_authenticated_as(&ada);
        // No code that was hers opens anything if she sets an app up again.
        let (_, new) = sets_up_an_app(&mut next).await;
        assert!(codes.iter().all(|code| !new.contains(code)));
        let mut thief = Browser::new(&app);
        thief.sign_in(&ada).await;
        thief.type_code("backup", &codes[0]).await.assert_guest();

        // An hour later, setting anything up needs the password first.
        app.travel(61.minutes());
        let asked = next.press("start", json!({ "way": "email" })).await;
        assert_ne!(asked.status, 200, "{asked:?}");
        assert_eq!(
            db::table("otp_codes")
                .filter(col("purpose").eq("setup"))
                .count()
                .await?,
            1,
            "and nothing was sent"
        );

        Ok(())
    })
    .await
}

/// What is left of an earlier time, whatever left it there, counts for nothing beside a first way:
/// a browser remembered back then would never be asked for the code that was just set up.
#[laravel::test]
async fn a_first_way_begins_with_nothing_left_over() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        db::table("otp_browsers")
            .insert(db::values! {
                user_id: ada.id,
                browser_hash: "one",
                expires_at: laravel::now().timestamp() + 48.hours(),
            })
            .await?;
        db::table("otp_backup_codes")
            .insert(db::values! { user_id: ada.id, code_hash: "one", used_at: laravel::now() })
            .await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (_, codes) = sets_up_an_app(&mut browser).await;
        assert_eq!(codes.len(), 10);
        assert_eq!((rows("otp_browsers").await?, rows("otp_backup_codes").await?), (0, 10));

        Ok(())
    })
    .await
}

/// A phone's secret is no good to whoever has the database and another key: it can't be read, and
/// nobody gets in on that.
#[laravel::test]
async fn a_secret_that_can_t_be_read_lets_nobody_in() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (key, codes) = sets_up_an_app(&mut browser).await;
        db::table("otp_methods")
            .update(db::values! { secret: "made with another key" })
            .await?;
        app.travel(30.seconds());
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        next.type_code("app", &app_shows(&key, 0)).await.assert_guest();
        // A backup code is what they are for.
        next.type_code("backup", &codes[0]).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}
