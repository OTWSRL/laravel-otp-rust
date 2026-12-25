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
        world.arrived();

        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        assert_eq!(next.ways().await, ["app", "backup"]);
        next.type_code("backup", "aaaaa-aaaaa").await.assert_guest();
        assert!(world.arrived().is_empty());
        // However it was written down.
        let typed = format!(" {} ", codes[3].to_uppercase().replace('-', " "));
        next.type_code("backup", &typed).await.assert_authenticated_as(&ada);
        let told = world.arrived();
        assert_eq!(told.len(), 1);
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
        world.arrived();
        let made = browser.press("new_codes", json!({})).await;
        assert!(made.said().contains("The old ones stopped working."));
        let new = made.card().codes();
        assert_eq!(new.len(), 10);
        assert_eq!(rows("otp_backup_codes").await?, 10);
        assert_eq!(world.subjects(), ["[Acme] New backup codes were made"]);

        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        next.type_code("backup", &old[0]).await.assert_guest();
        next.type_code("backup", &new[0]).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// They stand in for a way of one's own, and are offered with none.
#[laravel::test]
async fn backup_codes_are_no_way_by_themselves() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (_, codes) = sets_up_an_app(&mut browser).await;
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
        assert_eq!(sets_up_email(&mut browser, &world).await.len(), 10);
        assert_eq!(rows("otp_backup_codes").await?, 10);

        // Somebody whose only way is switched off isn't asked for a backup code either.
        settings(&json!({ "way_app": "", "way_email": "" })).await?;
        let mut later = Browser::new(&app);
        later.sign_in(&ada).await.assert_authenticated_as(&ada);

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
