//! Codes by email: setting it up, signing in with it, and how often one is sent.

mod common;

use common::*;
use laravel::config::mail::MailerConfig;
use laravel::db::{self, col};
use laravel::testing::MakesConsoleRequests;
use laravel::time::ToSpan;
use serde_json::json;

#[laravel::test]
async fn email_is_set_up_with_a_code_sent_there_and_sends_one_at_each_sign_in() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;

        let card = browser.press("start", json!({ "way": "email" })).await.card();
        assert!(card.text().contains("We sent a code to a•••@example.test."), "{card:?}");
        let sent = world.sent();
        assert_eq!((sent.len(), sent[0].to.as_str()), (1, "ada@example.test"));
        assert_eq!(sent[0].subject, "[Acme] Your code");
        assert!(sent[0].private && sent[0].awaited);
        assert!(sent[0].text.contains("It works for 10 minutes."), "{}", sent[0].text);
        assert!(!card.0.to_string().contains(&sent[0].code()));
        let confirm = card.button("confirm", "email").unwrap();
        let wrong = browser
            .press("confirm", also(&confirm, &[("code", "000000")]))
            .await
            .refused();
        assert!(wrong.contains("That code isn't right, or it has run out."), "{wrong}");
        let done = browser
            .press("confirm", also(&confirm, &[("code", &sent[0].code())]))
            .await;
        assert_eq!(done.card().codes().len(), 10);
        let kept: Vec<Option<String>> = db::table("otp_methods").pluck("address").await?;
        assert_eq!(kept, [None]);
        let proved: Vec<Option<String>> = db::table("otp_people").pluck("address").await?;
        assert_eq!(proved, [Some("ada@example.test".to_owned())]);
        world.sent();

        // The code is on its way before anything is pressed.
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        let sent = world.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].subject, "[Acme] Your sign-in code");
        assert!(sent[0].text.contains("someone else has your password"));
        assert!(sent[0].private, "no log of the site's mails may keep a code");
        assert!(sent[0].awaited, "and no flood of other mails may hold it back");
        let page = next.page(CODE).await.to_string();
        assert!(
            page.contains("a•••@example.test") && !page.contains("ada@example.test"),
            "{page}"
        );
        assert_eq!(next.ways().await, ["email", "backup"]);
        next.type_code("email", &sent[0].code())
            .await
            .assert_authenticated_as(&ada);

        // Stored as a hash, and used up.
        let hashes: Vec<String> = db::table("otp_codes").pluck("code_hash").await?;
        assert!(hashes.iter().all(|hash| hash.len() == 64));
        let there: Vec<String> = db::table("otp_codes").pluck("sent_to").await?;
        assert!(there.iter().all(|to| to.len() == 64 && !to.contains('@')));
        // Within the minute no other code goes out, and the one that was used is no code any more.
        let mut reader = Browser::new(&app);
        reader.sign_in(&ada).await;
        assert!(world.sent().is_empty());
        reader.type_code("email", &sent[0].code()).await.assert_guest();
        app.travel(61.seconds());
        let mut thief = Browser::new(&app);
        world.state().mail = Mood::Fails;
        thief.sign_in(&ada).await;
        thief.type_code("email", &sent[0].code()).await.assert_guest();

        Ok(())
    })
    .await
}

#[laravel::test]
async fn a_code_works_for_ten_minutes_and_one_that_is_sent_after_it_stops_none() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        world.sent();

        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        let first = world.code();
        assert!(said(next.send_code("email").await).contains("Wait a minute"));
        assert!(world.sent().is_empty());
        // Whoever has her password asks for another in between. The one she is typing works.
        app.travel(61.seconds());
        let mut thief = Browser::new(&app);
        thief.sign_in(&ada).await;
        let second = world.code();
        next.type_code("email", &first).await.assert_authenticated_as(&ada);
        thief.type_code("email", &first).await.assert_guest();
        app.travel(530.seconds());
        thief.type_code("email", &second).await.assert_authenticated_as(&ada);

        // How long it works is said when it is sent: the settings don't change it later.
        app.travel(1.hours());
        let mut late = Browser::new(&app);
        late.sign_in(&ada).await;
        let third = world.code();
        settings(&json!({ "code_minutes": "5" })).await?;
        app.travel(9.minutes());
        late.type_code("email", &third).await.assert_authenticated_as(&ada);
        app.travel(1.hours());
        let mut short = Browser::new(&app);
        short.sign_in(&ada).await;
        let fourth = world.code();
        app.travel(5.minutes());
        short.type_code("email", &fourth).await.assert_guest();
        assert_eq!(
            db::table("otp_codes").filter(col("used_at").is_null()).count().await?,
            1
        );

        Ok(())
    })
    .await
}

/// The admin counts five wrong codes for an account; the package counts five for a code, so that
/// one that was sent before the quarter of an hour was over isn't good for five more.
#[laravel::test]
async fn a_sent_code_takes_five_tries_whoever_counts_beside_it() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        settings(&json!({ "code_minutes": "15" })).await?;
        let card = browser.press("start", json!({ "way": "email" })).await.card();
        let (code, confirm) = (world.code(), card.button("confirm", "email").unwrap());
        for _ in 0..5 {
            browser
                .press("confirm", also(&confirm, &[("code", "000000")]))
                .await
                .refused();
        }
        browser
            .press("confirm", also(&confirm, &[("code", &code)]))
            .await
            .refused();
        assert_eq!(rows("otp_methods").await?, 0);
        let tries: i64 = db::table("otp_codes").value("tries").await?.unwrap();
        assert_eq!(tries, 5);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn an_address_is_sent_five_codes_an_hour() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        world.sent();
        let mut thief = Browser::new(&app);
        for _ in 0..5 {
            app.travel(61.seconds());
            thief = Browser::new(&app);
            thief.sign_in(&ada).await;
            world.code();
        }
        app.travel(61.seconds());
        assert!(said(thief.send_code("email").await).contains("Too many codes were sent there."));
        assert!(world.sent().is_empty());
        // Whoever knows her password can keep her from a new code for an hour, and from nothing
        // else she has.
        let mut hers = Browser::new(&app);
        let answer = hers.sign_in(&ada).await;
        assert!(
            said(answer).contains("Too many codes were sent there."),
            "{}",
            said(answer)
        );
        assert_eq!(hers.ways().await, ["email", "backup"]);
        app.travel(56.minutes());
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        hers.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// A mail that can't be sent: the page says so without a reason, the code counts as sent, and she
/// can ask again at once.
#[laravel::test]
async fn a_code_that_could_not_be_sent_may_be_asked_for_again_at_once() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        world.sent();
        world.state().mail = Mood::Fails;
        let mut next = Browser::new(&app);
        let answer = next.sign_in(&ada).await;
        answer.assert_redirect_to(CODE).assert_guest();
        assert!(said(answer).contains("We couldn't send your code."), "{}", said(answer));
        assert!(!said(answer).contains("the service refused"));
        world.state().mail = Mood::Well;
        next.send_code("email").await;
        next.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);
        // They are counted all the same.
        for _ in 0..3 {
            app.travel(61.seconds());
            world.state().mail = Mood::Fails;
            Browser::new(&app).sign_in(&ada).await;
        }
        world.state().mail = Mood::Well;
        let mut last = Browser::new(&app);
        assert!(said(last.sign_in(&ada).await).contains("Too many codes were sent there."));

        Ok(())
    })
    .await
}

/// Where the mail goes into the log, a code would be there for whoever reads it: email isn't offered. And
/// who had set it up isn't let in for that: a backup code, a manager or the console lets them in.
#[laravel::test]
async fn without_a_mailer_that_reaches_people_email_is_no_way() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).with_env("MAIL_MAILER", "log").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let card = browser.section("/admin/profile").await;
        assert!(card.has("start_app", "") && card.row("Email").is_none());
        let refused = browser.press("start", json!({ "way": "email" })).await.refused();
        assert!(refused.contains("That way isn't available on this site."));
        db::table("otp_methods")
            .insert(db::values! { user_id: ada.id, method: "email", created_at: laravel::now() })
            .await?;
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
        assert!(next.ways().await.is_empty());
        let words = next.page(CODE).await["props"]["options"]["note"].to_string();
        assert!(words.contains("otp:reset") && words.contains("Email"), "{words}");
        // The session that was open shows it, and what was set up can be taken away there.
        let card = browser.section("/admin/profile").await;
        assert!(card.row("Email").unwrap().contains("not working right now"));
        assert!(card.has("remove", "email"));

        Ok(())
    })
    .await
}

/// Another package may send the application's mail, and it knows whether that works now: mail that was
/// switched off is no mail, and one that can't be asked about isn't either. Neither is a way past the
/// second step for somebody who has one, and only a certain "no" lets in somebody who never had one.
#[laravel::test]
async fn whoever_brings_the_mailer_says_whether_its_mail_reaches_people() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        settings(&json!({ "roles": role("editor").await? })).await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        app.travel(61.seconds());
        world.told(1).await;

        for says in [Says::No, Says::Fails, Says::Hangs] {
            world.state().mail_says = says;
            let mut next = Browser::new(&app);
            next.sign_in(&ada).await.assert_redirect_to(CODE).assert_guest();
            assert_eq!(next.ways().await, ["backup"], "{says:?}");
            assert!(world.sent().is_empty(), "{says:?}");

            let mut hers = Browser::new(&app);
            let answer = hers.sign_in(&eve).await;
            if says == Says::No {
                answer.assert_authenticated_as(&eve);
            } else {
                answer.assert_guest();
            }
        }
        world.state().mail_says = Says::Yes;
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await.assert_redirect_to(CODE);
        next.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// Nobody is told of a change by a mail that reaches nobody, and the log says that nobody was. One that
/// may or may not arrive is sent.
#[laravel::test]
async fn a_change_is_told_unless_mail_certainly_reaches_nobody() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        world.state().mail_says = Says::No;
        sets_up_an_app(&mut browser).await;
        world.told(0).await;
        world.state().mail_says = Says::Fails;
        browser.press_with_password("new_codes", json!({})).await;
        let told = world.told(1).await;
        assert!(!told[0].private, "there is nothing in it that lets anybody in");
        assert!(!told[0].awaited, "and nobody waits for it");
        assert_eq!(
            told[0].line,
            Some("otp.notices"),
            "and no flood of a form's mails may hold it back"
        );

        Ok(())
    })
    .await
}

/// A page that queues mails for strangers may have thousands of them wait. With a queue of its own the word to somebody
/// about their sign-in goes before them, and without one it waits as every job does.
#[laravel::test]
async fn a_change_is_told_before_all_that_waits_where_it_has_a_queue_of_its_own() -> laravel::Result<()> {
    for (queue, is_first) in [("notices", true), ("", false)] {
        let world = World::default();
        let app = with(&world)
            .with_env("QUEUE_CONNECTION", "database")
            .with_env("OTP_QUEUE", queue)
            .create();
        app.scope(async || {
            for _ in 0..3 {
                let question = laravel::mail::Message::new()
                    .subject("A question")
                    .text("What does it cost?");
                laravel::mail::to("shop@example.test").queue(question).await?;
            }
            let ada = account("Ada", "administrator").await?;
            let mut browser = Browser::new(&app);
            browser.sign_in(&ada).await;
            sets_up_an_app(&mut browser).await;
            for _ in 0..500 {
                if rows("jobs").await? == 4 {
                    break;
                }
                laravel::task::sleep(20.milliseconds()).await;
            }

            Ok::<_, laravel::Error>(())
        })
        .await?;
        app.command("queue:work --queue=notices,default --max-jobs=1").await;
        let first = world.told(1).await.remove(0);
        assert_eq!(first.to == "ada@example.test", is_first, "{queue:?}: {first:?}");
        app.command("queue:work --queue=notices,default --stop-when-empty")
            .await;
        world.told(3).await;
    }

    Ok(())
}

/// Mail that has another way when the first fails may arrive, whatever its last way is: so whoever must
/// use a code is not let in without one, and a change is told.
#[laravel::test]
async fn mail_with_the_log_as_its_last_way_lets_nobody_in_and_tells_of_a_change() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world)
        .with_env("MAIL_MAILER", "careful")
        .with_config(|config, _| {
            config
                .mail
                .add_mailer("careful", MailerConfig::failover(["post", "log"]));
        })
        .create();
    app.scope(async || {
        settings(&json!({ "roles": role("editor").await? })).await?;
        let eve = account("Eve", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&eve).await.assert_redirect_to(CODE);
        browser.get("/admin").await.assert_redirect_to("/admin/login");

        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        assert!(world.told(1).await[0].text.contains("was set up"));

        Ok(())
    })
    .await
}

/// Rows of an earlier day go when a code is sent.
#[laravel::test]
async fn what_was_sent_is_kept_for_a_day() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        Browser::new(&app).sign_in(&ada).await;
        assert_eq!(rows("otp_codes").await?, 2);
        app.travel(23.hours());
        Browser::new(&app).sign_in(&ada).await;
        assert_eq!(rows("otp_codes").await?, 3);
        app.travel(2.hours());
        Browser::new(&app).sign_in(&ada).await;
        assert_eq!(rows("otp_codes").await?, 2);

        Ok(())
    })
    .await
}
