//! Two-step sign-in for the WordPress-style admin panel for Laravel Rust: after the password, a
//! code from an authenticator app, from a mail, or one of ten backup codes.
//!
//! Add the provider after the admin's own in `src/app.rs`, naming the application's user type:
//!
//! ```ignore
//! .with_providers(|providers| {
//!     providers.add(otwdesign_admin::service_provider::<User>());
//!     providers.add(otwdesign_otp::service_provider::<User>());
//! })
//! ```
//!
//! People set it up on their Profile. Which roles must use a code, and by which ways, is on Users →
//! Two-step sign-in. Another way to send codes, text messages say, is a [`Channel`] that an
//! application or another package adds with [`Otp::channel`].

mod channel;
mod config;
mod email;
mod engine;
mod names;
mod old;
mod people;
mod reset;
mod rules;
mod screen;
mod secrets;
mod section;
mod sent;
mod step;
mod store;
mod totp;
mod tries;

use std::fmt;
use std::marker::PhantomData;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use otwdesign_admin::{AdminUser, RegistersAdmin};

pub use channel::{Channel, Message, Otp, Purpose, RegistersOtp, masked};
pub use config::OtpConfig;
pub use names::MANAGE_TWO_STEP;

laravel::db::migrations!(fn migrations = "database/migrations");

/// The package's service provider, for an application whose users are `U`.
pub struct OtpServiceProvider<U> {
    user: PhantomData<fn() -> U>,
}

impl<U> fmt::Debug for OtpServiceProvider<U> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OtpServiceProvider")
    }
}

/// The package's service provider, for an application whose users are `U`: the same type the
/// admin's provider is given.
#[must_use]
pub fn service_provider<U: AdminUser>() -> OtpServiceProvider<U> {
    OtpServiceProvider { user: PhantomData }
}

impl<U: AdminUser> ServiceProvider for OtpServiceProvider<U> {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.otp().channel(email::Email);
        let admin = app.admin();
        admin.capability(MANAGE_TWO_STEP, "Manage two-step sign-in");
        admin.mail_line(email::NOTICES);
        admin.sign_in_step(step::TwoStep);
        admin.section(section::TwoStep);
        admin.settings(screen::Settings::<U>::new()).under("users");
        app.commands().add::<reset::Reset<U>>();
        app.events()
            .listen_at_dispatch(reset::goes_with::<U>)
            .listen(reset::goes_after::<U>)
            .listen_at_dispatch(people::address_changed::<U>)
            .listen_at_dispatch(people::address_given::<U>);
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        if let Some(problem) = app.resolve::<Otp>().await?.problem() {
            return Err(laravel::Error::msg(format!("two-step sign-in: {problem}")));
        }
        if app.config().section::<OtpConfig>().disabled {
            tracing::warn!("Two-step sign-in is switched off by OTP_DISABLED: nobody is asked for a code");
        }

        Ok(())
    }
}
