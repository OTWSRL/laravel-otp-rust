//! That no code, no secret and no address of anybody's is in the log or in an error, whatever goes
//! wrong. One test, in a file of its own: the log is the whole program's.

mod common;

use std::sync::Mutex;

use common::*;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Keeps every line of the program's, the framework's included, but for the statements a debug
/// line writes with what they are given: that is a developer's own machine.
struct Kept;

struct Line<'a>(&'a mut String);

impl tracing::field::Visit for Line<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write;

        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl tracing::Subscriber for Kept {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.is_event() && *metadata.level() <= tracing::Level::INFO
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut line = format!("{} {} ", event.metadata().level(), event.metadata().target());
        event.record(&mut Line(&mut line));
        LINES.lock().unwrap().push(line);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[laravel::test]
async fn nothing_of_a_code_a_secret_or_an_address_is_in_the_log() -> laravel::Result<()> {
    let _ = tracing::subscriber::set_global_default(Kept);
    let world = World::default();
    let app = with_pager(&world).create();
    let mut secrets: Vec<String> = Vec::new();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (key, codes) = sets_up_an_app(&mut browser).await;
        secrets.push(key.clone());
        secrets.extend(codes.clone());
        secrets.push(app_shows(&key, 0));
        world.arrived();
        let card = browser
            .press("send", json!({ "way": "pager", "number": "5550123" }))
            .await
            .card();
        let code = world.code();
        secrets.push(code.clone());
        secrets.push("5550123".to_owned());
        let confirm = card.button("confirm", "pager").unwrap();
        browser
            .press("confirm", also(&confirm, &[("code", &code)]))
            .await
            .card();
        browser.press("start", json!({ "way": "email" })).await.card();
        app.travel(61.seconds());

        // Every service that refuses quotes the address and the code, as real ones do.
        world.arrived();
        world.state().mail = Mood::Fails;
        world.state().pager = Mood::Fails;
        let mut next = Browser::new(&app);
        next.sign_in(&ada).await;
        next.send_code("pager").await;
        browser.press("start", json!({ "way": "email" })).await;
        next.type_code("backup", &codes[0]).await.assert_authenticated_as(&ada);
        // A notice that can't be sent, and a change that is made all the same.
        browser
            .press_with_password("remove", json!({ "way": "pager" }))
            .await
            .card();
        world.state().pager_ready = None;
        browser.section("/admin/profile").await;

        Ok::<_, laravel::Error>(())
    })
    .await?;
    app.command("otp:reset ada@example.test").await.assert_successful();

    let lines = LINES.lock().unwrap().join("\n");
    for said in [
        "a code couldn't be sent",
        "the service refused a page to …: … is your Acme code.",
        "couldn't be queued",
        "a channel couldn't say whether it can send",
        "somebody's was reset from the console",
    ] {
        assert!(lines.contains(said), "not said: {said}\n{lines}");
    }
    secrets.push("ada@example.test".to_owned());
    for secret in &secrets {
        assert!(!lines.contains(secret.as_str()), "{secret} is in the log:\n{lines}");
    }

    Ok(())
}
