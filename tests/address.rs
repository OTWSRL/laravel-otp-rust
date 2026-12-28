//! Where a code goes that is sent to the address of somebody's account, when that address is changed: by
//! themselves on a page that asks for no code, by whoever has their password, by a manager.

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::time::ToSpan;
use serde_json::json;
use spatie_permission::HasRoles;

const THIEF: &str = "thief@elsewhere.test";

/// Signs `account` in on the application's own page, which asks for no code, and changes the address there.
async fn changes_their_address(app: &laravel::Application, account: &Account, to: &str) {
    let mut own = Browser::new(app);
    own.get(&format!("/own-sign-in/{}", account.id)).await.assert_ok();
    own.post("/own-profile", &[("email", to)]).await.assert_ok();
}

async fn proved(account: &Account) -> laravel::Result<Option<String>> {
    let address: Option<Option<String>> = db::table("otp_people")
        .filter(col("user_id").eq(account.id))
        .value("address")
        .await?;

    Ok(address.flatten())
}

async fn as_it_is(account: &Account) -> laravel::Result<Account> {
    Ok(Account::find(account.id).await?.expect("the account"))
}

/// Whoever has the password signs in on the application's page and gives the account an address of their
/// own. The admin's code goes to its owner all the same.
#[laravel::test]
async fn a_code_goes_where_one_came_back_from_and_not_to_an_address_that_was_changed_since() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let codes = sets_up_email(&mut browser, &world).await;
        app.travel(61.seconds());

        changes_their_address(&app, &ada, THIEF).await;
        let now = as_it_is(&ada).await?;
        assert_eq!(now.email, THIEF);
        let mut thief = Browser::new(&app);
        thief.sign_in(&now).await.assert_redirect_to(CODE).assert_guest();
        let sent = world.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to, "ada@example.test");
        let page = thief.page(CODE).await.to_string();
        assert!(!page.contains("elsewhere") && page.contains("example.test"), "{page}");

        // She did it herself: the code that came to the old address, or a backup code, lets her in, and a code
        // from the new one makes it hers.
        let mut hers = Browser::new(&app);
        hers.sign_in(&now).await;
        hers.type_code("backup", &codes[0]).await.assert_authenticated_as(&now);
        world.sent();
        world.told(2).await;
        app.travel(61.seconds());
        let card = hers.section("/admin/profile").await;
        let row = card.row("Email: a new address").expect("the row");
        assert!(row.contains("Codes go to the one before"), "{row}");
        let start = card.button("start", "email").expect("the button");
        let mut hers = signed_in_again(&app, &now, &world).await;
        let card = hers.press("start", start).await.card();
        let sent = world.sent();
        assert_eq!(sent[0].to, THIEF);
        let confirm = also(&card.button("confirm", "email").unwrap(), &[("code", &sent[0].code())]);
        let done = hers.press("confirm", confirm).await;
        assert!(done.said().contains("new address from now on"), "{done:?}");
        // The one before is told.
        let told = world.told(1).await;
        assert_eq!(told[0].to, "ada@example.test");
        assert_eq!(told[0].subject, "[Acme] Your sign-in codes go to another address");
        assert_eq!(proved(&ada).await?.as_deref(), Some(THIEF));
        app.travel(61.seconds());
        Browser::new(&app).sign_in(&now).await.assert_redirect_to(CODE);
        assert_eq!(world.sent()[0].to, THIEF);

        Ok(())
    })
    .await
}

/// A session of `account` that typed the code that was sent.
async fn signed_in_again<'a>(app: &'a laravel::Application, account: &Account, world: &World) -> Browser<'a> {
    let mut browser = Browser::new(app);
    browser.sign_in(account).await.assert_redirect_to(CODE);
    browser
        .type_code("email", &world.code())
        .await
        .assert_authenticated_as(account);

    browser
}

/// The same for somebody who set nothing up and whose role must use a code: the address they had when the
/// rule came is theirs.
#[laravel::test]
async fn somebody_whose_role_must_use_a_code_can_t_have_it_sent_elsewhere_either() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        // Before there is a rule, and with nothing set up, an address is an address.
        changes_their_address(&app, &eve, "eve.two@example.test").await;
        assert_eq!(proved(&eve).await?, None);
        settings(&json!({ "roles": role("editor").await? })).await?;

        for to in [THIEF, "no address", "", "Thief@Elsewhere.test"] {
            changes_their_address(&app, &eve, to).await;
            let now = as_it_is(&eve).await?;
            assert_eq!(now.email, to);
            assert_eq!(proved(&eve).await?.as_deref(), Some("eve.two@example.test"), "{to}");
            db::table("otp_codes").delete().await?;
            let mut next = Browser::new(&app);
            // Not every one of them can be typed at the sign-in; the session of the application's own page
            // comes to the same door.
            next.get(&format!("/own-sign-in/{}", eve.id)).await.assert_ok();
            next.get("/admin").await.assert_redirect_to(CODE);
            next.get(CODE).await.assert_ok();
            next.send_code("email").await;
            let sent = world.sent();
            assert_eq!(sent.len(), 1, "{to}");
            assert_eq!(sent[0].to, "eve.two@example.test", "{to}");
        }

        // What a manager sees, and can do for her.
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let edit = format!("/admin/users/{}/edit", eve.id);
        let card = browser.section(&edit).await.0.to_string();
        assert!(
            card.contains("codes by email go to e") && card.contains("example.test"),
            "{card}"
        );
        assert!(!card.contains("eve.two"), "only a letter of it: {card}");
        let reset = format!("/admin/users/{}/sections/two_step/reset", eve.id);
        browser.press_at_with_password(&reset, json!({})).await.card();
        let told = world.told(1).await;
        assert_eq!(told[0].to, "eve.two@example.test");
        assert_eq!(proved(&eve).await?, None);
        app.travel(61.seconds());
        Browser::new(&app).sign_in(&as_it_is(&eve).await?).await;
        // As the account has it, but for the host, which the mail library folds.
        assert_eq!(world.sent()[0].to, "Thief@elsewhere.test");

        Ok(())
    })
    .await
}

/// The application's page may write the address with a query of its own, which tells nobody. So the
/// addresses are noted when a role is named, of everybody who holds it and of nobody else.
#[laravel::test]
async fn the_people_of_a_role_are_reached_where_they_were_when_it_was_named() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let art = account("Art", "author").await?;
        let staff = account("Sue", "editor").await?;
        db::table("accounts")
            .filter(col("id").eq(staff.id))
            .update(db::values! { staff: true })
            .await?;
        // More of them than are read at a time.
        many_editors(1_000, eve.id).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        saves(&mut browser, &[("roles", &role("editor").await?)])
            .await
            .assert_redirect_to(SETTINGS);
        assert!(said(browser.last()).is_empty(), "{}", said(browser.last()));
        assert_eq!(rows("otp_people").await?, 1_002);
        assert_eq!(proved(&art).await?, None);

        for person in [&eve, &staff] {
            db::table("accounts")
                .filter(col("id").eq(person.id))
                .update(db::values! { email: format!("thief{}@elsewhere.test", person.id) })
                .await?;
            let mut next = Browser::new(&app);
            next.get(&format!("/own-sign-in/{}", person.id)).await.assert_ok();
            next.get("/admin").await.assert_redirect_to(CODE);
            next.send_code("email").await;
            assert_eq!(world.sent()[0].to, person.email);
        }

        // Another role later says nothing about whom the first one named, whoever holds both.
        eve.assign_role("author").await?;
        let both = format!("{},{}", role("editor").await?, role("author").await?);
        saves(&mut browser, &[("roles", &both)])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(proved(&eve).await?.as_deref(), Some("eve@example.test"));
        assert_eq!(proved(&art).await?.as_deref(), Some("art@example.test"));

        Ok(())
    })
    .await
}

/// `many` accounts with the role of the account `like`.
async fn many_editors(many: i64, like: i64) -> laravel::Result<()> {
    let held: Vec<(i64, String)> = db::table("model_has_roles")
        .filter(col("model_id").eq(like))
        .select(("role_id", "model_type"))
        .get()
        .await?;
    let (role, kind) = &held[0];
    for page in 0..many / 100 {
        let ids = (0..100).map(|nth| 10_000 + page * 100 + nth);
        let people: Vec<db::Values> = ids
            .clone()
            .map(|id| {
                db::values! { id: id, name: format!("E{id}"), email: format!("e{id}@example.test"), password: "x", staff: false }
            })
            .collect();
        db::table("accounts").insert(people).await?;
        let roles: Vec<db::Values> = ids
            .map(|id| db::values! { role_id: *role, model_type: kind, model_id: id })
            .collect();
        db::table("model_has_roles").insert(roles).await?;
    }

    Ok(())
}

/// While nobody asks somebody for a code, the address of their account is theirs to change, and codes go
/// to that one once a role of theirs is named.
#[laravel::test]
async fn an_address_that_was_noted_is_forgotten_while_the_password_is_enough() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        browser
            .press_with_password("remove", json!({ "way": "email" }))
            .await
            .card();
        assert_eq!(proved(&ada).await?.as_deref(), Some("ada@example.test"));
        changes_their_address(&app, &ada, "ada.two@example.test").await;
        let now = as_it_is(&ada).await?;
        Browser::new(&app).sign_in(&now).await.assert_authenticated_as(&now);
        assert_eq!(proved(&ada).await?, None);
        settings(&json!({ "roles": role("administrator").await? })).await?;
        app.travel(61.seconds());
        Browser::new(&app).sign_in(&now).await.assert_redirect_to(CODE);
        assert_eq!(world.sent()[0].to, "ada.two@example.test");

        Ok(())
    })
    .await
}

/// Whether somebody needs a code is asked again inside a change of theirs. What is noted of them is forgotten at another
/// time then, and the change is made.
#[laravel::test]
async fn an_address_that_is_noted_still_is_in_no_changes_way() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        browser
            .press_with_password("remove", json!({ "way": "email" }))
            .await
            .card();
        let mut asked_nothing = Browser::new(&app);
        asked_nothing.sign_in(&ada).await.assert_authenticated_as(&ada);
        // By a query, of which nobody is told.
        let theirs = db::table("accounts").filter(col("id").eq(ada.id));
        theirs.update(db::values! { email: "ada.two@example.test" }).await?;
        assert_eq!(proved(&ada).await?.as_deref(), Some("ada@example.test"));

        saves(&mut asked_nothing, &[("roles", "")])
            .await
            .assert_redirect_to(SETTINGS);
        asked_nothing.press("start_app", json!({})).await.card();
        assert_eq!(proved(&ada).await?.as_deref(), Some("ada@example.test"));
        let now = as_it_is(&ada).await?;
        Browser::new(&app).sign_in(&now).await.assert_authenticated_as(&now);
        assert_eq!(proved(&ada).await?, None);

        Ok(())
    })
    .await
}

/// The same for an address that was noted when a role was named, and with somebody who never opens the admin while
/// their password is enough.
#[laravel::test]
async fn an_address_of_a_rule_that_is_gone_is_forgotten_with_the_next_change() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let editors = role("editor").await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await;
        for named in [&editors, ""] {
            saves(&mut manager, &[("roles", named)])
                .await
                .assert_redirect_to(SETTINGS);
            assert_eq!(proved(&eve).await?.as_deref(), Some("eve@example.test"));
        }
        changes_their_address(&app, &eve, "eve.two@example.test").await;
        saves(&mut manager, &[("roles", &editors)])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(proved(&eve).await?.as_deref(), Some("eve.two@example.test"));
        world.sent();
        let mut hers = Browser::new(&app);
        hers.sign_in(&as_it_is(&eve).await?).await.assert_redirect_to(CODE);
        assert_eq!(world.sent()[0].to, "eve.two@example.test");

        Ok(())
    })
    .await
}

/// Nobody's address is noted for a rule that was never kept.
#[laravel::test]
async fn a_rule_that_is_refused_notes_nobody_s_address() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let editors = role("editor").await?;
        // A session from before she set an app up is sent to the code page instead.
        let mut before = Browser::new(&app);
        before.sign_in(&ada).await;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        sets_up_an_app(&mut hers).await;
        saves(&mut before, &[("roles", &editors)])
            .await
            .assert_redirect_to(CODE);
        // And one that has the wrong password.
        saves_with(&mut hers, &[("roles", &editors)], "wrong-horse").await;
        assert_eq!(proved(&eve).await?, None);
        saves(&mut hers, &[("roles", &editors)])
            .await
            .assert_redirect_to(SETTINGS);
        assert_eq!(proved(&eve).await?.as_deref(), Some("eve@example.test"));

        Ok(())
    })
    .await
}

/// A page of the application's that asks, as the README has it, is closed to whoever has the password alone.
#[laravel::test]
async fn a_page_that_asks_for_the_second_step_is_closed_without_it() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": role("administrator").await? })).await?;
        let mut thief = Browser::new(&app);
        thief.get(&format!("/own-sign-in/{}", ada.id)).await.assert_ok();
        let form = [("email", THIEF)];
        thief
            .post("/own-profile-that-asks", &form)
            .await
            .assert_redirect_to("/admin/login/code");
        assert_eq!(as_it_is(&ada).await?.email, "ada@example.test");
        // Whoever passed it, and whoever needs none, goes on.
        let mut hers = signed_in_again(&app, &ada, &world).await;
        let form = [("email", "ada.two@example.test")];
        hers.post("/own-profile-that-asks", &form).await.assert_ok();
        assert_eq!(as_it_is(&ada).await?.email, "ada.two@example.test");
        let mut his = Browser::new(&app);
        his.get(&format!("/own-sign-in/{}", eve.id)).await.assert_ok();
        his.post("/own-profile-that-asks", &[("email", "eve.two@example.test")])
            .await
            .assert_ok();

        Ok(())
    })
    .await
}

/// Capitals are no other inbox, and a code goes to the address as the account has it.
#[laravel::test]
async fn an_address_written_in_other_capitals_is_the_same_one() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        changes_their_address(&app, &ada, "Ada@Example.Test").await;
        let card = browser.section("/admin/profile").await;
        assert!(card.row("Email: a new address").is_none(), "{card:?}");
        assert!(card.row("Email").unwrap().starts_with("On: codes go to"));
        assert!(
            browser
                .press("start", json!({ "way": "email" }))
                .await
                .refused()
                .contains("set up already")
        );

        Ok(())
    })
    .await
}

/// Whoever manages users can reset somebody, so an address they give is that person's from then on. The
/// one before hears of it.
#[laravel::test]
async fn an_address_a_manager_gives_is_where_codes_go() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&eve).await;
        sets_up_email(&mut hers, &world).await;
        world.told(1).await;
        app.travel(61.seconds());

        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        saves_the_address(&mut browser, &eve, "eve.new@example.test").await;
        let now = as_it_is(&eve).await?;
        assert_eq!(now.email, "eve.new@example.test", "{}", said(browser.last()));
        assert_eq!(proved(&eve).await?, None);
        let told = world.told(1).await;
        assert_eq!(told[0].to, "eve@example.test");
        assert_eq!(told[0].subject, "[Acme] Your sign-in codes go to another address");
        let mut next = Browser::new(&app);
        next.sign_in(&now).await.assert_redirect_to(CODE);
        let sent = world.sent();
        assert_eq!(sent[0].to, "eve.new@example.test");
        next.type_code("email", &sent[0].code())
            .await
            .assert_authenticated_as(&now);
        assert_eq!(proved(&eve).await?.as_deref(), Some("eve.new@example.test"));

        // A manager's own address is changed as everybody's is: by proving the new one.
        sets_up_email(&mut browser, &world).await;
        changes_their_address(&app, &ada, THIEF).await;
        assert_eq!(proved(&ada).await?.as_deref(), Some("ada@example.test"));

        Ok(())
    })
    .await
}

/// A mail for the address before can still be on its way then, or a set-up be begun with it: neither makes that one
/// theirs again.
#[laravel::test]
async fn nothing_that_was_sent_to_the_address_before_counts_after_a_manager_gave_another() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let ben = account("Ben", "editor").await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await;

        // Eve pressed Email, and types the code after the change.
        let mut hers = Browser::new(&app);
        hers.sign_in(&eve).await;
        let card = hers.press("start", json!({ "way": "email" })).await.card();
        let typed = also(&card.button("confirm", "email").unwrap(), &[("code", &world.code())]);
        let begun = db::table("otp_people")
            .filter(col("user_id").eq(eve.id))
            .value::<Option<String>>("begun");
        let begun = begun.await?.flatten();
        saves_the_address(&mut manager, &eve, "eve.new@example.test").await;
        let left = db::table("otp_people")
            .filter(col("user_id").eq(eve.id))
            .value::<Option<String>>("begun");
        assert_eq!(left.await?.flatten(), None, "it is begun no more");
        let refused = hers.press("confirm", typed.clone()).await.refused();
        assert!(refused.contains("Start again"), "{refused}");
        assert_eq!((proved(&eve).await?, rows("otp_methods").await?), (None, 0));
        // The same when the press wrote what it had begun a moment after the change.
        db::table("otp_people")
            .filter(col("user_id").eq(eve.id))
            .update(db::values! { begun: begun })
            .await?;
        db::table("otp_codes")
            .update(db::values! { used_at: None::<laravel::time::Timestamp> })
            .await?;
        let refused = hers.press("confirm", typed).await.refused();
        assert!(refused.contains("Start again"), "{refused}");
        assert_eq!((proved(&eve).await?, rows("otp_methods").await?), (None, 0));

        // Ben has to type a code, and it went to the address before.
        settings(&json!({ "roles": role("editor").await? })).await?;
        let mut his = Browser::new(&app);
        his.sign_in(&ben).await.assert_redirect_to(CODE);
        let code = world.code();
        saves_the_address(&mut manager, &ben, "ben.new@example.test").await;
        his.type_code("email", &code).await.assert_guest();
        assert_eq!(proved(&ben).await?, None);
        app.travel(61.seconds());
        world.sent();
        his.sign_in(&as_it_is(&ben).await?).await.assert_redirect_to(CODE);
        assert_eq!(world.sent()[0].to, "ben.new@example.test");

        Ok(())
    })
    .await
}

/// Whoever has a manager's session can type any address. A mail goes to one that is somebody's, by a code that came
/// back or because no manager gave it, and to no other.
#[laravel::test]
async fn an_address_nobody_proved_is_told_nothing_when_a_manager_gives_the_next() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": role("editor").await? })).await?;
        let mut manager = Browser::new(&app);
        manager.sign_in(&ada).await;
        for number in 1..=5 {
            saves_the_address(
                &mut manager,
                &as_it_is(&eve).await?,
                &format!("typed{number}@elsewhere.test"),
            )
            .await;
        }
        assert_eq!(
            as_it_is(&eve).await?.email,
            "typed5@elsewhere.test",
            "{}",
            said(manager.last())
        );
        // Hers is told, which was there before any of them.
        let told = world.told(1).await;
        assert_eq!(told[0].to, "eve@example.test");

        let now = as_it_is(&eve).await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&now).await.assert_redirect_to(CODE);
        hers.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&now);
        saves_the_address(&mut manager, &now, "eve@example.test").await;
        assert_eq!(world.told(1).await[0].to, "typed5@elsewhere.test");

        Ok(())
    })
    .await
}

/// Saves Edit User as it stands, with another address.
async fn saves_the_address(browser: &mut Browser<'_>, account: &Account, to: &str) {
    let path = format!("/admin/users/{}/edit", account.id);
    let page = browser.page(&path).await;
    let shown = &page["props"]["values"];
    let mut form: Vec<(String, String)> = ["name", "email", "role"]
        .iter()
        .filter_map(|key| Some((format!("values[{key}]"), shown[*key].as_str()?.to_owned())))
        .collect();
    form.push(("values[password]".to_owned(), String::new()));
    form.retain(|(key, _)| key != "values[email]");
    form.push(("values[email]".to_owned(), to.to_owned()));
    browser.put(&path, &form).await;
}

/// An account without an address is asked for a code it can't get. Whoever gives it one on a page that asks
/// for no code has shown a password and nothing more, so that opens nothing either.
#[laravel::test]
async fn the_first_address_of_an_account_is_no_way_in() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": role("editor").await? })).await?;
        db::table("accounts")
            .filter(col("id").eq(eve.id))
            .update(db::values! { email: "eve" })
            .await?;
        let closed = async |world: &World| {
            let mut next = Browser::new(&app);
            next.get(&format!("/own-sign-in/{}", eve.id)).await.assert_ok();
            next.get("/admin").await.assert_redirect_to(CODE);
            let page = next.page(CODE).await["props"]["options"].clone();
            assert_eq!(page["ways"], json!([]));
            assert!(
                page["note"]
                    .as_str()
                    .unwrap()
                    .contains("no email address known to be yours"),
                "{page}"
            );
            next.send_code("email").await;
            next.type_code("email", "000000").await;
            next.get("/admin").await.assert_redirect_to(CODE);
            assert!(world.sent().is_empty());
        };
        closed(&world).await;
        changes_their_address(&app, &eve, THIEF).await;
        closed(&world).await;

        // Somebody who manages users gives her one.
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.section(&format!("/admin/users/{}/edit", eve.id)).await;
        assert!(card.0.to_string().contains("no code is emailed to them"), "{card:?}");
        saves_the_address(&mut browser, &eve, "eve@example.test").await;
        let mut next = Browser::new(&app);
        next.sign_in(&as_it_is(&eve).await?).await.assert_redirect_to(CODE);
        next.type_code("email", &world.code()).await;
        next.get("/admin").await.assert_ok();

        Ok(())
    })
    .await
}
