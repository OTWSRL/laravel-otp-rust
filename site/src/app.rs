use laravel::auth::Auth;
use laravel::config::mail::MailerConfig;
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;
use laravel::{Application, model};
use otwdesign_admin::RegistersAdmin;
use otwdesign_otp::RegistersOtp;

use crate::models::Account;
use crate::outbox::{self, Outbox};
use crate::pager::Pager;

laravel::db::migrations!(fn migrations = "database/migrations");

/// What the site's own sign-in page sends.
#[laravel::input]
struct Asked {
    email: String,
    password: laravel::hash::Password,
}

/// The site's own sign-in, for the pages it has beside the admin. It knows nothing of codes: the
/// admin asks for one at its own door.
async fn sign_in(auth: Auth<Account>, request: Request) -> laravel::Result<&'static str> {
    let asked = request.parse::<Asked>()?;
    let account = Account::query().filter(Account::email.eq(&asked.email)).first().await?;
    let Some(account) = account else {
        laravel::abort!(422);
    };
    if !laravel::hash::check(&asked.password, &account.password).await {
        laravel::abort!(422);
    }
    auth.login(&account).await?;

    Ok("You are signed in to the site.")
}

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_config(|config, _| {
            config
                .mail
                .add_mailer(outbox::MAILER, MailerConfig::custom(outbox::MAILER));
        })
        .with_auth(|auth, _| {
            auth.session::<model::Users<Account>>();
        })
        .with_providers(|providers| {
            providers.add(otwdesign_admin::service_provider::<Account>());
            providers.add(otwdesign_otp::service_provider::<Account>());
        })
        .with_services(|app| {
            app.mail().extend(outbox::MAILER, async |_, _| Ok(Outbox));
            app.otp().channel(Pager);
            // This application is a member of the package's workspace, so the lock file is one up.
            app.admin().packages(otwdesign_admin::packages!("../Cargo.lock"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", async || "The site's own home page.");
                route.post("/sign-in", sign_in);
            });
            routing.health("/up");
        })
}
