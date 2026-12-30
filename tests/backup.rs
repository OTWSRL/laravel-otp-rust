//! Backup codes: ten, shown once, good once each.

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::time::ToSpan;
use serde_json::json;

#[laravel::test]
async fn a_backup_code_signs_in_once_and_its_owner_is_told() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (_, codes) = sets_up_an_app(&mut browser).await;
        world.told(1).await;

        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        assert_eq!(next.ways().await, ["app", "backup"]);
        next.type_code("backup", "aaaaa-aaaaa").await.assert_guest();
        // However it was written down.
        let typed = format!(" {} ", codes[3].to_uppercase().replace('-', " "));
        next.type_code("backup", &typed).await.assert_authenticated_as(&ada);
        let told = world.told(1).await;
        assert_eq!(told[0].subject, "[Acme] A backup code was used to sign in");
        assert!(told[0].text.contains("You have 9 left."), "{}", told[0].text);
        assert!(!told[0].text.contains(&codes[3]));

        let mut again = Browser::new(&app);
        again.sign_in(&ada).await;
        again.type_code("backup", &codes[3]).await.assert_guest();
        again.type_code("backup", &codes[4]).await.assert_authenticated_as(&ada);
        let card = again.section("/admin/profile").await;
        assert!(card.row("Backup codes").unwrap().starts_with("You have 8 of 10 left."));

        Ok(())
    })
    .await
}

#[laravel::test]
async fn new_codes_take_the_place_of_the_old_ones() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let refused = browser.press("new_codes", json!({})).await.refused();
        assert!(refused.contains("Set up a way to get codes first"), "{refused}");
        assert_eq!(rows("otp_backup_codes").await?, 0);

        let (_, old) = sets_up_an_app(&mut browser).await;
        world.told(1).await;
        let made = browser.press("new_codes", json!({})).await;
        assert!(made.said().contains("The old ones stopped working."));
        let new = made.card().codes();
        assert_eq!(new.len(), 10);
        assert_eq!(rows("otp_backup_codes").await?, 10);
        assert_eq!(world.told_of().await, "[Acme] New backup codes were made");

        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        next.type_code("backup", &old[0]).await.assert_guest();
        next.type_code("backup", &new[0]).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// They stand in for a way of one's own while there are any, also when that way can't be used.
#[laravel::test]
async fn backup_codes_stand_in_for_a_way_that_can_t_be_used() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (key, codes) = sets_up_an_app(&mut browser).await;
        // All used but one, the last isn't offered once it is used too.
        db::table("otp_backup_codes")
            .update(db::values! { used_at: laravel::now() })
            .await?;
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        assert_eq!(next.ways().await, ["app"]);
        next.type_code("backup", &codes[0]).await.assert_guest();
        // New codes are made when a way is added and none is left.
        app.travel(1.seconds());
        let codes = sets_up_email(&mut browser, &world).await;
        assert_eq!((codes.len(), rows("otp_backup_codes").await?), (10, 10));

        // Whoever can't get a code by any of the ways is told who helps, also where the ways work.
        let mut lost = Browser::new(&app);
        lost.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
        assert_eq!(lost.ways().await, ["app", "email", "backup"]);
        assert_eq!(lost.page(CODE).await["props"]["options"]["note"], WHO_HELPS);

        // Somebody whose ways are all switched off needs a code all the same.
        settings(&json!({ "way_app": "", "way_email": "" })).await?;
        let mut later = Browser::new(&app);
        later.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
        assert_eq!(later.ways().await, ["backup"]);
        assert_eq!(
            later.page(CODE).await["props"]["options"]["note"],
            format!("Not available right now: your authenticator app, Email. {WHO_HELPS}")
        );
        // A way that is off is none, whatever is typed for it.
        app.travel(30.seconds());
        later.type_code("app", &app_shows(&key, 0)).await.assert_guest();
        later.type_code("backup", &codes[0]).await.assert_authenticated_as(&ada);
        let card = later.section("/admin/profile").await;
        assert!(card.text().contains("you sign in with a backup code"), "{card:?}");

        // Without one there is no way in, and the page says who can help.
        db::table("otp_backup_codes").delete().await?;
        let mut last = Browser::new(&app);
        last.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
        assert!(last.ways().await.is_empty());
        let words = last.page(CODE).await["props"]["options"]["note"].to_string();
        for part in ["no way to get you one", "somebody who manages users", "otp:reset"] {
            assert!(words.contains(part), "{words}");
        }
        for way in ["app", "backup", "email", ""] {
            last.type_code(way, "000000").await.assert_guest();
        }
        let card = later.section("/admin/profile").await;
        assert!(card.0.to_string().contains("you couldn't sign in again"), "{card:?}");

        Ok(())
    })
    .await
}

/// Whoever has nothing left but backup codes is asked for one, where no code can be sent too: they set
/// something up once, and the password alone isn't enough.
#[laravel::test]
async fn backup_codes_alone_are_asked_for() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).with_env("MAIL_MAILER", "log").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (_, codes) = sets_up_an_app(&mut browser).await;
        db::table("otp_methods").delete().await?;
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
        assert_eq!(next.ways().await, ["backup"]);
        next.type_code("backup", &codes[0]).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// Somebody else's code is none of one's own, though both are in one table.
#[laravel::test]
async fn a_backup_code_is_one_person_s() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "editor").await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let (_, codes) = sets_up_an_app(&mut hers).await;
        let mut his = Browser::new(&app);
        his.sign_in(&ben).await;
        let (_, _) = sets_up_an_app(&mut his).await;
        let mut thief = Browser::new(&app);
        thief.sign_in(&ada).await;
        // Even with her row under his name: the hash says whose it is.
        db::table("otp_backup_codes")
            .filter(col("user_id").eq(ben.id))
            .delete()
            .await?;
        db::table("otp_backup_codes")
            .filter(col("user_id").eq(ada.id))
            .update(db::values! { user_id: ben.id })
            .await?;
        let mut his = Browser::new(&app);
        his.sign_in(&ben).await;
        his.type_code("backup", &codes[0]).await.assert_guest();

        Ok(())
    })
    .await
}
