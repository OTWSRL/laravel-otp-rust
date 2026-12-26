//! That no code, no secret and no address of anybody's is in the log or in an error, whatever goes
//! wrong. One test, in a file of its own: the log is the whole program's.

mod common;

use common::log::{keep_the_log, logged};
use common::*;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

#[laravel::test]
async fn nothing_of_a_code_a_secret_or_an_address_is_in_the_log() -> laravel::Result<()> {
    keep_the_log();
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
        world.told(2).await;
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

    let lines = logged("").join("\n");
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
