use laravel::auth::Auth;
use laravel::config::mail::MailerConfig;
use laravel::foundation::ApplicationBuilder;
use laravel::model::update;
use laravel::prelude::*;
use laravel::time::ToSpan;
use laravel::{Application, db, model};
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

/// What the site's own page about one's account sends.
#[laravel::input]
struct Changed {
    email: String,
    /// How long the site takes between reading the account and saving it, in milliseconds.
    takes: u32,
}

/// The site's own page that changes one's address, in one change that reads the account and saves it later. It
/// asks for no code, so the admin's codes go on to the address one came back from.
async fn own_address(auth: Auth<Account>, request: Request) -> laravel::Result<&'static str> {
    let changed = request.parse::<Changed>()?;
    let Some(signed_in) = auth.user().await? else {
        laravel::abort!(401);
    };
    db::transaction(async |_| {
        let Some(mut account) = Account::find(signed_in.id).await? else {
            laravel::abort!(404);
        };
        laravel::task::sleep(i64::from(changed.takes).milliseconds()).await;
        update!(account {
            email: changed.email.clone()
        })
        .await
    })
    .await?;

    Ok("Changed.")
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
                route.post("/own-address", own_address);
            });
            routing.health("/up");
        })
}
