//! A channel another package adds: set up with an address of its own, offered before the inbox,
//! limited and judged as email is, and what happens when it is slow, fails, or isn't alone.

mod common;

use common::*;
use laravel::db;
use laravel::time::ToSpan;
use otwdesign_otp::RegistersOtp;
use serde_json::json;

#[laravel::test]
async fn another_package_s_channel_is_set_up_and_signed_in_with() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.section("/admin/profile").await;
        assert_eq!(card.row("Pager").unwrap(), "Codes go to an address you name.");

        let card = browser.press("start", json!({ "way": "pager" })).await.card();
        assert!(world.sent().is_empty(), "nothing is sent before there is an address");
        let send = card.button("send", "pager").unwrap();
        let wrong = browser.press("send", also(&send, &[("number", "12")])).await.refused();
        assert!(
            wrong.contains("\"number\"") && wrong.contains("seven digits"),
            "{wrong}"
        );
        let long = "1".repeat(192);
        let refused = browser.press("send", also(&send, &[("number", &long)])).await.refused();
        assert!(refused.contains("too long"), "{refused}");
        let card = browser
            .press("send", also(&send, &[("number", "555-01 23")]))
            .await
            .card();
        assert!(
            card.text().contains("We sent a code to the pager that ends in 3."),
            "{card:?}"
        );
        assert!(
            !card.0.to_string().contains("5550123"),
            "the number is in the page only as it is masked"
        );
        let sent = world.sent();
        assert_eq!((sent[0].to.as_str(), sent[0].subject.as_str()), ("5550123", "SetUp"));
        assert!(sent[0].text.contains("is your Acme code. It works for 10 minutes."));
        // Another code to the same one, without typing it again.
        let again = card.button("send", "pager").unwrap();
        assert!(
            browser
                .press("send", again.clone())
                .await
                .refused()
                .contains("Wait a minute")
        );
        app.travel(61.seconds());
        let card = browser.press("send", again).await.card();
        let confirm = card.button("confirm", "pager").unwrap();
        assert_ne!(world.code(), sent[0].code());
        // The one that came first is still good: it was sent to the same number for the same thing.
        let done = browser
            .press("confirm", also(&confirm, &[("code", &sent[0].code())]))
            .await;
        assert_eq!(done.card().codes().len(), 10);
        assert!(done.said().starts_with("Pager is on"));
        let kept: Option<String> = db::table("otp_methods").value("address").await?;
        assert_eq!(kept.unwrap(), "5550123");
        world.sent();

        // Before the inbox, wherever it was set up.
        sets_up_email(&mut browser, &world).await;
        app.travel(61.seconds());
        world.sent();
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        assert_eq!(next.ways().await, ["pager", "email", "backup"]);
        let page = next.page(CODE).await.to_string();
        assert!(page.contains("the pager that ends in 3") && !page.contains("5550123"));
        let first = world.sent();
        assert_eq!(
            (first.len(), first[0].by, first[0].subject.as_str()),
            (1, "pager", "SignIn")
        );
        // A code of one way is none of another.
        next.type_code("email", &first[0].code()).await.assert_guest();
        next.send_code("email").await;
        let mailed = world.code();
        next.type_code("email", &mailed).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// The code proves the address it was sent to and no other: what is typed later isn't kept.
#[laravel::test]
async fn an_address_is_kept_as_the_code_proved_it() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let mine = browser
            .press("send", json!({ "way": "pager", "number": "5550123" }))
            .await
            .card();
        let code = world.code();
        app.travel(61.seconds());
        let theirs = browser
            .press("send", json!({ "way": "pager", "number": "7770000" }))
            .await
            .card();
        let other = world.code();
        // A code that came to a number of one's own proves nothing about a stranger's, whichever
        // of the two was named first. And the one that was begun first is no more.
        for (card, code) in [(&mine, &other), (&theirs, &code), (&mine, &code)] {
            let values = also(&card.button("confirm", "pager").unwrap(), &[("code", code)]);
            browser.press("confirm", values).await.refused();
        }
        assert_eq!(rows("otp_methods").await?, 0);
        // A number typed beside what was sealed changes nothing.
        app.travel(61.seconds());
        let card = browser
            .press("send", json!({ "way": "pager", "number": "5550123" }))
            .await
            .card();
        let values = also(
            &card.button("confirm", "pager").unwrap(),
            &[("code", &world.code()), ("number", "7770000")],
        );
        browser.press("confirm", values).await.card();
        let kept: Option<String> = db::table("otp_methods").value("address").await?;
        assert_eq!(kept.unwrap(), "5550123");

        Ok(())
    })
    .await
}

/// Somebody who sets a stranger's number up on their own account, again and again, doesn't use up
/// the codes its owner signs in with; and all of them together have a ceiling.
#[laravel::test]
async fn setting_up_has_limits_of_its_own() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_a_pager(&mut browser, &world, "5550123").await;
        let mut his = Browser::new(&app);
        his.sign_in(&ben).await;
        let ask = json!({ "way": "pager", "number": "5550123" });
        app.travel(1.seconds());
        assert!(his.press("send", ask.clone()).await.refused().contains("Wait a minute"));
        for _ in 0..4 {
            app.travel(61.seconds());
            his.press("send", ask.clone()).await.card();
        }
        app.travel(61.seconds());
        let refused = his.press("send", ask).await.refused();
        assert!(refused.contains("Too many codes were sent there."), "{refused}");
        // Hers go on.
        world.sent();
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        hers.type_code("pager", &world.code())
            .await
            .assert_authenticated_as(&ada);

        // Ten an hour to one person, wherever they go: he had four, and gets six more.
        for number in 0..6 {
            his.press("send", json!({ "way": "pager", "number": format!("888000{number}") }))
                .await
                .card();
        }
        let last = json!({ "way": "pager", "number": "8880009" });
        let refused = his.press("send", last).await.refused();
        assert!(
            refused.contains("Too many codes were sent. Try again in an hour."),
            "{refused}"
        );

        // And a ceiling for everyone who is setting this way up. Eleven went out within the hour.
        settings(&json!({ "setup_limit": "11" })).await?;
        let cy = account("Cy", "administrator").await?;
        let mut theirs = Browser::new(&app);
        theirs.sign_in(&cy).await;
        let one = json!({ "way": "pager", "number": "9990001" });
        assert!(
            theirs
                .press("send", one.clone())
                .await
                .refused()
                .contains("Codes can't be sent right now.")
        );
        // The second half of it is for who had none this hour, so nobody uses up the others'.
        settings(&json!({ "setup_limit": "22" })).await?;
        theirs.press("send", one).await.card();
        app.travel(61.seconds());
        let more = json!({ "way": "pager", "number": "9990002" });
        assert!(
            theirs
                .press("send", more)
                .await
                .refused()
                .contains("Codes can't be sent right now.")
        );
        // It is a channel's own: email goes on, and so do sign-ins.
        theirs.press("start", json!({ "way": "email" })).await.card();

        Ok(())
    })
    .await
}

/// While it can't send, or can't even say, it is offered to nobody; and nobody who set it up gets in on
/// their password. They have another way, a code by email or a backup code.
#[laravel::test]
async fn a_channel_that_is_out_of_order_lets_nobody_in_on_their_password() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let ben = account("Ben", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let codes = sets_up_a_pager(&mut browser, &world, "5550123").await;
        let mut his = Browser::new(&app);
        his.sign_in(&ben).await;
        sets_up_a_pager(&mut his, &world, "7770000").await;
        app.travel(61.seconds());
        sets_up_email(&mut his, &world).await;
        app.travel(61.seconds());

        world.sent();
        for ready in [None, Some(false)] {
            world.state().pager_ready = ready;
            let mut other = Browser::new(&app);
            other.sign_in(&ben).await.assert_redirect_to(CODE).assert_guest();
            assert_eq!(other.ways().await, ["email", "backup"]);
            assert_eq!(world.sent()[0].to, "ben@example.test");
            // Hers is the only one she set up. Her codes go to her inbox meanwhile.
            let mut next = Browser::new(&app);
            let answer = next.sign_in(&ada).await;
            answer.assert_redirect_to(CODE).assert_guest();
            assert!(!said(answer).contains("out of order"), "why is in the log");
            assert_eq!(next.ways().await, ["email", "backup"]);
            let page = next.page(CODE).await;
            assert_eq!(
                page["props"]["options"]["note"],
                format!("Not available right now: Pager. {WHO_HELPS}")
            );
            next.type_code("email", &world.code())
                .await
                .assert_authenticated_as(&ada);
            let card = next.section("/admin/profile").await;
            assert!(card.text().contains("so codes are emailed to you"), "{card:?}");
            // The pages stand, with the button that removes it.
            let card = his.section("/admin/profile").await;
            assert!(card.row("Pager").unwrap().contains("not working right now") && card.has("remove", "pager"));
            his.get(SETTINGS).await.assert_ok();
            app.travel(61.seconds());
        }
        // The same where its box is no longer ticked, and where email is no way either.
        settings(&json!({ "way_pager": "", "way_email": "" })).await?;
        let card = his.section("/admin/profile").await;
        for way in ["Pager", "Email"] {
            assert!(
                card.row(way).unwrap().contains("turned off for everybody on this site"),
                "{card:?}"
            );
        }
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
        assert_eq!(next.ways().await, ["backup"]);
        next.type_code("backup", &codes[0]).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// A channel that sends to the account has its address in a form of its own: that is where a chat goes, and no
/// mail. Codes by email and notices go where they went.
#[laravel::test]
async fn a_channel_that_sends_to_the_account_proves_nothing_about_its_mail() -> laravel::Result<()> {
    let world = World::default();
    let chat = world.clone();
    let app = with(&world)
        .with_services(move |app| {
            app.otp().channel(Chat(chat.clone()));
        })
        .create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.press("start", json!({ "way": "chat" })).await.card();
        let sent = world.sent();
        assert_eq!((sent[0].by, sent[0].to.as_str()), ("chat", "ada@chat.example.net"));
        let confirm = also(&card.button("confirm", "chat").unwrap(), &[("code", &sent[0].code())]);
        browser.press("confirm", confirm).await.card();
        assert_eq!(world.told(1).await[0].to, "ada@example.test");
        let card = browser.section("/admin/profile").await;
        assert!(
            card.row("Email")
                .is_some_and(|email| !email.contains("chat.example.net")),
            "{card:?}"
        );

        // It signs her in, which says no more of her mail.
        app.travel(61.seconds());
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        let sent = world.sent();
        assert_eq!((sent[0].by, sent[0].to.as_str()), ("chat", "ada@chat.example.net"));
        next.type_code("chat", &sent[0].code())
            .await
            .assert_authenticated_as(&ada);
        browser.press("new_codes", json!({})).await.card();
        assert_eq!(world.told(1).await[0].to, "ada@example.test");

        // It is turned off, and codes by email take its place.
        settings(&json!({ "way_chat": "" })).await?;
        app.travel(61.seconds());
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        let sent = world.sent();
        assert_eq!((sent[0].by, sent[0].to.as_str()), ("email", "ada@example.test"));

        Ok(())
    })
    .await
}

/// Its codes go where the account's went, also in a set-up that was begun before the account had another
/// address.
#[laravel::test]
async fn a_channel_that_sends_to_the_account_is_set_up_for_the_address_it_has() -> laravel::Result<()> {
    let world = World::default();
    let chat = world.clone();
    let app = with(&world)
        .with_services(move |app| {
            app.otp().channel(Chat(chat.clone()));
        })
        .create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.press("start", json!({ "way": "chat" })).await.card();
        let confirm = also(&card.button("confirm", "chat").unwrap(), &[("code", &world.code())]);
        browser
            .post("/own-profile", &[("email", "ada.two@example.test")])
            .await
            .assert_ok();
        let refused = browser.press("confirm", confirm).await.refused();
        assert!(refused.contains("Start again"), "{refused}");
        assert_eq!(rows("otp_methods").await?, 0);
        app.travel(61.seconds());
        browser.press("start", json!({ "way": "chat" })).await.card();
        assert_eq!(world.sent()[0].to, "ada.two@chat.example.net");

        Ok(())
    })
    .await
}

/// A channel that never answers has fifteen seconds. What it was asked to send isn't sent again
/// behind the person's back.
#[laravel::test]
async fn a_channel_that_hangs_is_given_up_on() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_a_pager(&mut browser, &world, "5550123").await;
        app.travel(61.seconds());
        sets_up_email(&mut browser, &world).await;
        app.travel(61.seconds());
        world.sent();
        world.state().pager = Mood::Hangs;
        let began = std::time::Instant::now();
        let mut next = Browser::new(&app);
        let answer = next.sign_in(&ada).await;
        answer.assert_redirect_to(CODE).assert_guest();
        assert!(said(answer).contains("We couldn't send your code."), "{}", said(answer));
        assert!(began.elapsed().as_secs() < 18, "{:?}", began.elapsed());
        next.send_code("email").await;
        next.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn two_channels_of_one_id_stop_the_application() {
    let world = World::default();
    let twice = world.clone();
    let app = with_pager(&world)
        .with_services(move |app| {
            app.otp().channel(Pager(twice.clone()));
        })
        .create();
    let error = app.boot().await.expect_err("it doesn't start").to_string();
    assert!(
        error.contains("the channels `Pager` and `Pager` both have the id `pager`"),
        "{error}"
    );
}
