//! Wrong codes: how long none is looked at after so many, whom that keeps out and whom it doesn't, and who
//! hears of it.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::*;
use laravel::db::{self, col};
use laravel::time::ToSpan;
use otwdesign_otp::Channel;
use serde_json::json;

const WRONG: &str = "Too many wrong codes. Codes are looked at again in";

/// Types `many` wrong codes for `way`, each in a browser that is new, with the application's cache emptied
/// before each: what counts them is in the database.
async fn guesses(app: &laravel::Application, account: &Account, way: &str, many: usize) -> laravel::Result<()> {
    for nth in 0..many {
        laravel::cache::flush().await?;
        let mut thief = Browser::new(app);
        thief.sign_in(account).await.assert_redirect_to(CODE);
        thief.type_code(way, &format!("{nth:06}")).await.assert_guest();
    }

    Ok(())
}

async fn wrong(account: &Account) -> laravel::Result<Vec<i64>> {
    db::table("otp_tries")
        .filter(col("user_id").eq(account.id))
        .order_by(col("browser").asc())
        .pluck("wrong")
        .await
}

/// Whether a browser nobody passed in gets `code` looked at, and what the page says when it doesn't.
async fn is_told(app: &laravel::Application, account: &Account, way: &str, code: &str) -> laravel::Result<String> {
    laravel::cache::flush().await?;
    let mut next = Browser::new(app);
    next.sign_in(account).await.assert_redirect_to(CODE);

    Ok(said(next.type_code(way, code).await))
}

#[laravel::test]
async fn the_wait_grows_until_a_right_code_comes_whatever_happens_to_the_cache() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (key, _) = sets_up_an_app(&mut browser).await;
        world.told(1).await;
        app.travel(61.seconds());

        // Four are nothing, and a right one forgets them.
        guesses(&app, &ada, "app", 4).await?;
        assert_eq!(wrong(&ada).await?, [4]);
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        hers.type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&ada);
        assert_eq!(wrong(&ada).await?, [0; 0]);
        world.told(0).await;

        // Five are a wait. The right code isn't looked at either, and nothing counts on.
        guesses(&app, &ada, "app", 5).await?;
        for (minutes, words) in [(0, "15 minutes"), (14, "a minute")] {
            app.travel(minutes.minutes());
            let refused = is_told(&app, &ada, "app", &app_shows(&key, 0)).await?;
            assert!(refused.contains(&format!("{WRONG} {words}.")), "{refused}");
            assert!(refused.contains("A backup code works now"), "{refused}");
        }
        assert_eq!(wrong(&ada).await?, [5]);

        // After it one guess is looked at, and the next one waits again; from the tenth on for an hour.
        app.travel(61.seconds());
        for many in 6..=10 {
            guesses(&app, &ada, "app", 1).await?;
            assert_eq!(wrong(&ada).await?, [many]);
            let refused = is_told(&app, &ada, "app", "123456").await?;
            assert!(refused.contains(WRONG), "{refused}");
            app.travel(16.minutes());
        }
        let refused = is_told(&app, &ada, "app", "123456").await?;
        assert!(refused.contains(&format!("{WRONG} 44 minutes.")), "{refused}");
        app.travel(45.minutes());
        guesses(&app, &ada, "app", 1).await?;
        assert_eq!(wrong(&ada).await?, [11]);

        // She hears of it once, and not again within a day.
        let told = world.told(1).await;
        assert_eq!(told[0].to, "ada@example.test");
        assert_eq!(told[0].subject, "[Acme] Somebody typed wrong codes for your account");
        assert!(told[0].text.contains("they know your password"));
        app.travel(24.hours());
        guesses(&app, &ada, "app", 1).await?;
        world.told(1).await;

        // A right code, once codes are looked at again, ends it.
        app.travel(61.minutes());
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        hers.type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&ada);
        assert_eq!(wrong(&ada).await?, [0; 0]);

        // And a month without one.
        guesses(&app, &ada, "app", 5).await?;
        app.travel((31 * 24).hours());
        guesses(&app, &ada, "app", 1).await?;
        assert_eq!(wrong(&ada).await?, [1]);

        Ok(())
    })
    .await
}

/// Whoever has the password can fill that count, and must not keep the owner out with it: a browser they
/// passed in before has a count of its own, and a backup code is looked at always.
#[laravel::test]
async fn whoever_has_the_password_keeps_nobody_out() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        let codes = sets_up_email(&mut hers, &world).await;
        // Setting a way up proves a code too; what makes a browser known is a code typed at the door.
        app.travel(61.seconds());
        hers.post("/admin/logout", &[]).await;
        hers.sign_in(&ada).await.assert_redirect_to(CODE);
        hers.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);
        hers.post("/admin/logout", &[]).await;

        app.travel(61.minutes());
        let mut thief = Browser::new(&app);
        for _ in 0..5 {
            app.travel(61.seconds());
            thief.sign_in(&ada).await;
        }
        assert_eq!(
            world.sent().len(),
            5,
            "every code a new browser may have sent in an hour"
        );
        guesses(&app, &ada, "email", 5).await?;
        world.sent();
        let refused = is_told(&app, &ada, "email", "000000").await?;
        assert!(
            refused.contains("so does a browser you signed in with before"),
            "{refused}"
        );
        assert!(
            world.sent().is_empty(),
            "and none is sent to a browser whose codes aren't looked at"
        );

        // Her own browser: a code of its own arrives, and is looked at.
        hers.sign_in(&ada).await.assert_redirect_to(CODE);
        let code = world.code();
        hers.type_code("email", &code).await.assert_authenticated_as(&ada);

        // Wrong ones there count there.
        hers.post("/admin/logout", &[]).await;
        app.travel(61.minutes());
        hers.sign_in(&ada).await;
        for _ in 0..5 {
            hers.type_code("email", "000000").await.assert_guest();
        }
        laravel::cache::flush().await?;
        let refused = said(hers.type_code("email", "000000").await);
        assert!(
            refused.contains(WRONG) && !refused.contains("browser you signed"),
            "{refused}"
        );
        let counts = wrong(&ada).await?;
        assert_eq!((counts.len(), counts[1]), (2, 5), "{counts:?}");

        // In a new browser, a backup code.
        let mut last = Browser::new(&app);
        last.sign_in(&ada).await.assert_redirect_to(CODE);
        last.type_code("backup", &codes[0]).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// Whoever has the password can fill nobody's inbox with codes that aren't looked at.
#[laravel::test]
async fn no_code_is_sent_while_none_is_looked_at() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_email(&mut browser, &world).await;
        app.travel(61.minutes());
        guesses(&app, &ada, "email", 5).await?;
        assert_eq!(world.sent().len(), 1, "one a minute");
        for minutes in [2, 4, 6] {
            app.travel(minutes.minutes());
            laravel::cache::flush().await?;
            let mut thief = Browser::new(&app);
            thief.sign_in(&ada).await.assert_redirect_to(CODE);
            assert!(said(thief.last()).contains(WRONG), "{}", said(thief.last()));
            let refused = said(thief.send_code("email").await);
            assert!(refused.contains(WRONG), "{refused}");
            assert!(world.sent().is_empty(), "after {minutes} more minutes");
        }
        app.travel(4.minutes());
        Browser::new(&app).sign_in(&ada).await;
        assert_eq!(world.sent().len(), 1, "the wait is over");

        Ok(())
    })
    .await
}

/// A code that went to a browser nobody passed in is no code for one of its owner's, and the other way
/// round: else one of them would use up the other's tries.
#[laravel::test]
async fn codes_of_a_known_browser_are_apart() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut hers = Browser::new(&app);
        hers.sign_in(&ada).await;
        sets_up_email(&mut hers, &world).await;
        app.travel(61.seconds());
        hers.post("/admin/logout", &[]).await;
        hers.sign_in(&ada).await;
        hers.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);
        hers.post("/admin/logout", &[]).await;
        app.travel(61.seconds());

        hers.sign_in(&ada).await;
        let of_hers = world.code();
        let mut other = Browser::new(&app);
        other.sign_in(&ada).await;
        let of_the_other = world.code();
        let known: Vec<bool> = db::table("otp_codes")
            .filter(col("used_at").is_null())
            .order_by(col("id").asc())
            .pluck("known")
            .await?;
        assert_eq!(known, [true, false]);
        other.type_code("email", &of_hers).await.assert_guest();
        hers.type_code("email", &of_the_other).await.assert_guest();
        let tries: Vec<i64> = db::table("otp_codes")
            .filter(col("used_at").is_null())
            .pluck("tries")
            .await?;
        assert_eq!(tries, [1, 1]);
        other
            .type_code("email", &of_the_other)
            .await
            .assert_authenticated_as(&ada);
        hers.type_code("email", &of_hers).await.assert_authenticated_as(&ada);

        Ok(())
    })
    .await
}

/// Where there is no mail, the log has it; and nothing fails.
#[laravel::test]
async fn somebody_who_can_t_be_mailed_is_no_reason_to_stop_counting() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).with_env("MAIL_MAILER", "log").create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        guesses(&app, &ada, "app", 5).await?;
        let refused = is_told(&app, &ada, "app", "123456").await?;
        assert!(refused.contains(WRONG), "{refused}");
        // A reset ends it.
        let mut manager = Browser::new(&app);
        let ben = account("Ben", "administrator").await?;
        manager.sign_in(&ben).await;
        let reset = format!("/admin/users/{}/sections/two_step/reset", ada.id);
        manager.press_at_with_password(&reset, json!({})).await.card();
        assert_eq!(wrong(&ada).await?, [0; 0]);

        Ok(())
    })
    .await
}

/// A hundred codes typed at the same moment are each looked at before any is counted. The right one among
/// them is taken only while fewer wrong ones were written down than cost a wait.
#[laravel::test]
async fn a_right_code_among_many_at_once_is_none() -> laravel::Result<()> {
    let world = World::default();
    let app = with_pager(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_a_pager(&mut browser, &world, "5550123").await;
        for (before, meanwhile, is_let_in) in [(0, 5, false), (0, 4, true), (4, 5, false), (7, 8, false), (7, 7, true)]
        {
            app.travel(61.minutes());
            db::table("otp_tries").delete().await?;
            if before > 0 {
                world.state().guessed_meanwhile = Some((ada.id, before, 1));
                Pager(world.clone()).ready().await?;
                app.travel(61.minutes());
            }
            world.sent();
            let mut next = Browser::new(&app);
            next.sign_in(&ada).await.assert_redirect_to(CODE);
            let code = world.code();
            // The page's ways are asked for first, then the wrong codes there were are read, and then the pager
            // is asked again.
            world.state().guessed_meanwhile = Some((ada.id, meanwhile, 2));
            next.type_code("pager", &code).await;
            assert!(world.state().guessed_meanwhile.is_none(), "it was asked in between");
            let inside = next.get("/admin").await.status().as_u16() == 200;
            assert_eq!(inside, is_let_in, "{before} before, {meanwhile} by then");
        }

        Ok(())
    })
    .await
}

/// The fifth wrong code is counted, and before their owner is told of it something begins to change the account. The code
/// is wrong all the same, whoever typed it hears no more than that, and the next wrong one tells the owner.
#[laravel::test]
async fn a_wrong_code_is_one_whether_or_not_its_owner_can_be_told() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        sets_up_an_app(&mut browser).await;
        world.told(1).await;
        app.travel(61.seconds());
        guesses(&app, &ada, "app", 4).await?;

        let is_held = Arc::new(AtomicBool::new(true));
        let held = Arc::clone(&is_held);
        db::manager().before_executing(move |query| {
            // What asks whether it is time to tell them comes behind the account, and finds it held.
            if query.sql.contains("told_at") && held.load(Ordering::SeqCst) {
                return Err(laravel::Error::new(503, otwdesign_admin::Held));
            }

            Ok(())
        });
        laravel::cache::flush().await?;
        let mut thief = Browser::new(&app);
        thief.sign_in(&ada).await.assert_redirect_to(CODE);
        let answer = thief.type_code("app", "000000").await;
        answer.assert_redirect_to(CODE);
        assert!(said(answer).contains("isn't right"), "{}", said(answer));
        assert_eq!(wrong(&ada).await?, [5]);
        world.told(0).await;

        is_held.store(false, Ordering::SeqCst);
        app.travel(16.minutes());
        guesses(&app, &ada, "app", 1).await?;
        assert_eq!(
            world.told(1).await[0].subject,
            "[Acme] Somebody typed wrong codes for your account"
        );

        Ok(())
    })
    .await
}
