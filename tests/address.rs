//! Where a code goes that is sent to the address of somebody's account, when that address is changed: by
//! themselves on a page that asks for no code, by whoever has their password, by a manager.

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::time::ToSpan;
use serde_json::json;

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
