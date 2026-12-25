//! The step after the password: this package's answers to what the admin asks at a sign-in.

use otwdesign_admin::{Person, Sending, SignInStep, Visit, Way, Ways};

use crate::names::{APP, BACKUP};
use crate::{engine, store};

pub(crate) struct TwoStep;

impl SignInStep for TwoStep {
    fn name(&self) -> &str {
        env!("CARGO_PKG_NAME")
    }

    /// One statement. A second, of the person's roles, only where a role must use a code and they
    /// have no way of their own.
    async fn ways(&self, person: &Person, visit: &Visit) -> laravel::Result<Ways> {
        if engine::switched_off() {
            return Ok(Ways::none());
        }
        let state = store::state(engine::key(person)?, visit.browser()).await?;
        let days = state.rules.remember_days;
        if state.known && days > 0 {
            return Ok(Ways::none());
        }
        let (ways, own) = engine::ways(person, &state).await?;
        let mut ways: Vec<Way> = ways.iter().map(offered).collect();
        if own && state.backups_left > 0 {
            ways.push(Way::new(
                BACKUP,
                "Backup code",
                "Enter one of your backup codes. Each works once.",
            ));
        }

        Ok(Ways::of(ways).remember_for(days))
    }

    async fn send(&self, person: &Person, way: &str) -> laravel::Result<Sending> {
        Ok(match engine::send(person, way).await? {
            Ok(()) => Sending::Sent,
            Err(refusal) => Sending::Refused(refusal.to_owned()),
        })
    }

    async fn check(&self, person: &Person, way: &str, code: &str) -> laravel::Result<bool> {
        engine::check(person, way, code).await
    }

    async fn remember(&self, person: &Person, browser: &str, days: u16) -> laravel::Result<()> {
        store::remember(engine::key(person)?, browser, days).await
    }
}

fn offered(way: &engine::Way) -> Way {
    match way {
        engine::Way::App => Way::new(
            APP,
            "Authenticator app",
            "Enter the 6-digit code from your authenticator app.",
        )
        .numeric(),
        engine::Way::Channel { channel, address } => Way::new(
            channel.id(),
            channel.label(),
            format!("Enter the 6-digit code we sent to {}.", channel.masked(address)),
        )
        .sends()
        .numeric(),
    }
}
