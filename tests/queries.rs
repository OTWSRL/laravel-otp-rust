//! What the package costs: one statement at a sign-in, none on a page after it, and the section's
//! one on Profile and Edit User.

mod common;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use common::*;
use laravel::db;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

/// Every statement run since the last look.
#[derive(Clone, Default)]
struct Queries(Arc<Mutex<Vec<String>>>);

impl Queries {
    fn listen() -> Self {
        let queries = Self::default();
        let seen = queries.clone();
        db::listen(move |query| {
            seen.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(query.sql.clone());
        });

        queries
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// How many of those since the last look ask where a password came from.
    fn of_the_password(&self) -> usize {
        self.take().iter().filter(|sql| asks_of_the_password(sql)).count()
    }

    /// Those since the last look, once a sign-in's question where the password came from is among them, and without it.
    /// Where there is a step the admin asks that behind the answer to whoever is through, unless the step did, and nobody
    /// waits for it: what is counted next would have it for its own.
    async fn once_through(&self) -> Vec<String> {
        let began = Instant::now();
        loop {
            let seen = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if seen.iter().any(|sql| asks_of_the_password(sql)) {
                break;
            }
            assert!(
                began.elapsed() < Duration::from_secs(20),
                "nobody asked where the password came from: {seen:#?}"
            );
            laravel::task::sleep(5.milliseconds()).await;
        }
        let (asked, others): (Vec<_>, Vec<_>) = self.take().into_iter().partition(|sql| asks_of_the_password(sql));
        assert_eq!(asked.len(), 1, "{asked:#?}");

        others
    }

    /// Those since the last look that name a table of this package's.
    fn own(&self) -> Vec<String> {
        self.take().into_iter().filter(|sql| sql.contains("otp_")).collect()
    }
}

fn asks_of_the_password(sql: &str) -> bool {
    sql.contains("admin_password_links")
}

const PAGES: [&str; 5] = [
    "/admin",
    "/admin/packages",
    "/admin/roles",
    "/admin/users",
    "/admin/users/new",
];

/// What a sign-in runs, and each page after it with the length of its data. With the package there is a step, and so the
/// admin's question behind the answer.
async fn cost(
    app: &laravel::Application,
    with_the_package: bool,
) -> laravel::Result<(Vec<String>, Vec<(Vec<String>, usize)>)> {
    let ada = account("Ada", "administrator").await?;
    let queries = Queries::listen();
    let mut browser = Browser::new(app);
    browser.get("/admin/login").await;
    queries.take();
    browser.sign_in(&ada).await.assert_authenticated_as(&ada);
    let sign_in = if with_the_package {
        queries.once_through().await
    } else {
        queries.take()
    };
    // The first answer after a sign-in carries what only that one does.
    browser.page("/admin").await;
    let mut pages = Vec::new();
    for path in PAGES {
        queries.take();
        let page = browser.page(path).await;
        pages.push((queries.take(), page.to_string().len()));
    }

    Ok((sign_in, pages))
}

#[laravel::test]
async fn it_costs_one_statement_at_a_sign_in_and_none_on_a_page() -> laravel::Result<()> {
    let world = World::default();
    let app = without(&world).create();
    let (sign_in, pages) = app.scope(async || cost(&app, false).await).await?;
    let app = with(&world).create();
    let (with_it, pages_with_it) = app.scope(async || cost(&app, true).await).await?;

    let own: Vec<&String> = with_it.iter().filter(|sql| sql.contains("otp_")).collect();
    assert_eq!(own.len(), 1, "{own:#?}");
    assert_eq!(with_it.len(), sign_in.len() + 1, "{with_it:#?}\n{sign_in:#?}");
    for ((path, without), with) in PAGES.iter().zip(&pages).zip(&pages_with_it) {
        assert_eq!(without.0, with.0, "{path} runs other statements");
        // The menu's item for the settings screen under Users, and "All Users" before it, which the admin
        // puts there for the first item under any.
        let more = with.1 - without.1;
        assert!(more <= 150, "{path}: {more} bytes more");
    }

    Ok(())
}

/// A save of another package's, of somebody without a way and of somebody whose browser is remembered.
#[laravel::test]
async fn it_costs_no_statement_at_a_change_of_another_package() -> laravel::Result<()> {
    let world = World::default();
    let saved = async |app: &laravel::Application, browser: &mut Browser<'_>, queries: &Queries| {
        queries.take();
        browser.send(app.post("/admin/of-a-package")).await.assert_ok();

        queries.take()
    };
    let app = without(&world).create();
    let plain = app
        .scope(async || {
            let ada = account("Ada", "administrator").await?;
            let queries = Queries::listen();
            let mut browser = Browser::new(&app);
            browser.sign_in(&ada).await;
            browser.page("/admin").await;

            Ok::<_, laravel::Error>(saved(&app, &mut browser, &queries).await)
        })
        .await?;
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        settings(&json!({ "remember_days": "30" })).await?;
        let queries = Queries::listen();
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        queries.once_through().await;
        browser.page("/admin").await;
        let with_it = saved(&app, &mut browser, &queries).await;
        assert_eq!(with_it.len(), plain.len(), "{with_it:#?}");

        let (key, _) = sets_up_an_app(&mut browser).await;
        app.travel(61.seconds());
        let mut trusted = Browser::new(&app);
        trusted.sign_in(&ada).await;
        trusted
            .post(CODE, &[("way", "app"), ("code", &app_shows(&key, 0)), ("trust", "1")])
            .await;
        queries.once_through().await;
        trusted.post("/admin/logout", &[]).await;
        trusted.sign_in(&ada).await.assert_authenticated_as(&ada);
        queries.once_through().await;
        trusted.page("/admin").await;
        let remembered = saved(&app, &mut trusted, &queries).await;
        assert_eq!(remembered.len(), plain.len(), "{remembered:#?}");

        Ok(())
    })
    .await
}

#[laravel::test]
async fn each_step_of_a_sign_in_and_each_screen_runs_what_is_written_here() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let queries = Queries::listen();
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        queries.take();
        browser.page("/admin/profile").await;
        assert_eq!(queries.own().len(), 1, "Profile");
        browser.page(&format!("/admin/users/{}/edit", eve.id)).await;
        assert_eq!(queries.own().len(), 1, "Edit User");
        browser.page(SETTINGS).await;
        assert_eq!(queries.own().len(), 1, "the settings");

        let (key, codes) = sets_up_an_app(&mut browser).await;
        app.travel(61.seconds());
        queries.take();
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        assert_eq!(queries.own().len(), 1, "a sign-in that waits for an app's code");
        next.type_code("app", &app_shows(&key, 0))
            .await
            .assert_authenticated_as(&ada);
        // The ways again, the secret with the rules, and the step that is used up.
        assert_eq!(queries.own().len(), 3, "an app's code");

        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        queries.take();
        next.type_code("backup", &codes[0]).await.assert_authenticated_as(&ada);
        // The ways, the codes there are, the use, and where the mail about it goes.
        let own = queries.own();
        assert_eq!(own.len(), 4, "a backup code: {own:#?}");

        browser
            .press_with_password("remove", json!({ "way": "app" }))
            .await
            .card();
        sets_up_email(&mut browser, &world).await;
        app.travel(61.seconds());
        world.sent();
        queries.take();
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        // The ways, them again for where it goes, the settings held, the hour's codes, the new
        // one, and the old ones gone.
        let own = queries.own();
        assert_eq!(own.len(), 6, "a sign-in that sends a code: {own:#?}");
        next.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&ada);
        // The ways, them again with the wrong codes there were, the codes that work, and the use.
        let own = queries.own();
        assert_eq!(own.len(), 4, "a code that was sent: {own:#?}");

        // Where a role must use a code, somebody's roles are read once more, by the admin's own
        // statement.
        settings(&json!({ "roles": role("editor").await? })).await?;
        app.travel(61.seconds());
        queries.take();
        Browser::new(&app).sign_in(&ada).await;
        assert_eq!(queries.own().len(), 6);

        Ok(())
    })
    .await
}

/// "Send a code", pressed again within the minute, on the code page and as a way is set up. It reads what a press reads, and
/// begins no change: that would hold the account, and the settings' row that everybody who is sent a code waits for.
#[laravel::test]
async fn a_press_that_is_refused_begins_no_change() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let queries = Queries::listen();
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        queries.once_through().await;
        browser.press("start", json!({ "way": "email" })).await;
        world.sent();
        for (after, sends, runs) in [(1, 0, 1), (61, 1, 8)] {
            app.travel(after.seconds());
            queries.take();
            browser.press("send", json!({ "way": "email" })).await;
            let own = queries.own();
            assert_eq!(world.sent().len(), sends, "a set-up, after {after} s");
            assert_eq!(own.len(), runs, "a set-up, after {after} s: {own:#?}");
        }

        app.travel(61.seconds());
        sets_up_email(&mut browser, &world).await;
        app.travel(61.seconds());
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        world.sent();
        for (after, sends, runs) in [(1, 0, 2), (61, 1, 6)] {
            app.travel(after.seconds());
            queries.take();
            next.send_code("email").await;
            let own = queries.own();
            assert_eq!(world.sent().len(), sends, "a sign-in, after {after} s");
            assert_eq!(own.len(), runs, "a sign-in, after {after} s: {own:#?}");
        }

        Ok(())
    })
    .await
}

/// Whether a password came by mail is asked only where a code would go to the account's address, and
/// once for a request.
#[laravel::test]
async fn where_a_password_came_from_is_asked_only_for_a_code_by_email() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let (ada, eve) = (account("Ada", "administrator").await?, account("Eve", "editor").await?);
        let queries = Queries::listen();
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        queries.once_through().await;
        let (key, _) = sets_up_an_app(&mut browser).await;
        let mut hers = Browser::new(&app);
        hers.sign_in(&eve).await;
        queries.once_through().await;
        sets_up_email(&mut hers, &world).await;
        app.travel(61.seconds());

        queries.take();
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        assert_eq!(queries.of_the_password(), 0, "a sign-in that waits for an app's code");
        next.type_code("app", &app_shows(&key, 0)).await;
        queries.once_through().await;
        next.page(&format!("/admin/users/{}/edit", ada.id)).await;

        let mut next = Browser::new(&app);
        queries.take();
        next.sign_in(&eve).await;
        assert_eq!(queries.of_the_password(), 1, "a sign-in that sends a code");
        next.page(CODE).await;
        assert_eq!(queries.of_the_password(), 1, "the code page");
        next.type_code("email", &world.code())
            .await
            .assert_authenticated_as(&eve);
        assert_eq!(queries.of_the_password(), 1, "a code that was sent");
        next.page("/admin/profile").await;
        assert_eq!(queries.of_the_password(), 0, "Profile");

        Ok(())
    })
    .await
}

/// The section's file is on the pages that show one, and its data is small.
#[laravel::test]
async fn the_section_is_on_profile_and_edit_user_and_nowhere_else() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let eve = account("Eve", "editor").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        for path in PAGES {
            let page = browser.page(path).await.to_string();
            assert!(!page.contains("panels.js") && !page.contains("two_step"), "{path}");
        }
        for path in ["/admin/profile".to_owned(), format!("/admin/users/{}/edit", eve.id)] {
            let page = browser.page(&path).await;
            let sections = page["props"]["sections"].to_string();
            assert!(
                sections.contains("two_step") && sections.len() < 900,
                "{path}: {}",
                sections.len()
            );
        }

        Ok(())
    })
    .await
}
