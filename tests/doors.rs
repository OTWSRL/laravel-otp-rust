//! The admin's door asks a session that was opened past its own sign-in page: nothing of it is
//! open before a code of this package's is right.

mod common;

use common::*;
use laravel::time::ToSpan;
use serde_json::json;

#[laravel::test]
async fn a_session_the_application_opened_is_asked_for_a_code_at_every_door() -> laravel::Result<()> {
    let world = World::default();
    let app = with(&world).create();
    app.scope(async || {
        let ada = account("Ada", "administrator").await?;
        let mut browser = Browser::new(&app);
        browser.sign_in(&ada).await;
        let (key, _) = sets_up_an_app(&mut browser).await;
        app.travel(30.seconds());

        let mut other = Browser::new(&app);
        other
            .get(&format!("/own-sign-in/{}", ada.id))
            .await
            .assert_ok()
            .assert_authenticated_as(&ada);
        for path in ["/admin", "/admin/profile", "/admin/users", SETTINGS] {
            other.get(path).await.assert_redirect_to(CODE);
        }
        // The section's own buttons are behind it as well, the one that removes a way included.
        for (action, values) in [("remove", json!({ "way": "app" })), ("new_codes", json!({}))] {
            let answer = other.press_with_password(action, values).await;
            assert_eq!(answer.status, 401, "{answer:?}");
        }
        assert_eq!(rows("otp_methods").await?, 1);
        other
            .type_code("app", &app_shows(&key, 0))
            .await
            .assert_redirect_to(SETTINGS);
        other.get("/admin").await.assert_ok();
        // The password is still asked for where the admin asks for it: a code is none.
        other.get("/admin/profile").await.assert_redirect_to("/admin/confirm");

        Ok(())
    })
    .await
}
