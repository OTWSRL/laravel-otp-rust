//! The step after the password: this package's answers to what the admin asks at a sign-in.

use laravel::db::Builder;
use otwdesign_admin::{Checked, Person, Sending, SignInStep, Visit, Way, Ways};

use crate::engine::{Stand, WHO_HELPS};
use crate::names::{APP, BACKUP};
use crate::{engine, people, store};

pub(crate) struct TwoStep;

impl SignInStep for TwoStep {
    fn name(&self) -> &str {
        env!("CARGO_PKG_NAME")
    }

    /// One statement. A second, of the person's roles, only where a role must use a code and they
    /// have set nothing up; and one more where a code would go to the address of their account, of
    /// whether their password came there as well.
    async fn ways(&self, person: &Person, visit: &Visit) -> laravel::Result<Ways> {
        if engine::switched_off() {
            return Ok(Ways::none());
        }
        let state = store::state(engine::key(person)?, Some(visit)).await?;
        let days = state.rules.remember_days;
        if state.known && days > 0 {
            return Ok(Ways::none());
        }
        let (ways, out) = match engine::stand(person, &state).await? {
            Stand::Free { required } => {
                if required {
                    tracing::warn!(
                        user = person.id(),
                        "Two-step sign-in: this person's role must use a code, they set up no way of their own, and this \
                         site can't send them one by email, so their password alone let them in"
                    );
                } else {
                    people::needs_none(person, &state).await?;
                }
                return Ok(Ways::none());
            }
            Stand::Closed { why, .. } => return Ok(Ways::closed(why)),
            Stand::Asked { ways, out, .. } => (ways, out),
        };
        let mut ways: Vec<Way> = ways.iter().map(offered).collect();
        if state.backups_left > 0 {
            ways.push(
                Way::new(
                    BACKUP,
                    "Backup code",
                    "Enter one of your backup codes. Each works once.",
                )
                .beyond_guessing(),
            );
        }
        let ways = Ways::of(ways).remember_for(days).marked(state.mark);

        // Also beside a way that works: somebody whose phone is lost still has it.
        let out = out.words().map(|out| format!("{out} ")).unwrap_or_default();

        Ok(ways.say(format!("{out}Can't get a code? {WHO_HELPS}")))
    }

    /// Whoever has a way set up, but for a browser of theirs that isn't to be asked. Once the site has switched this
    /// off, no code is wanted whatever they have, and saying that costs no statement.
    fn may_ask(&self, user_id: &str, visit: &Visit) -> Option<Builder> {
        if engine::switched_off() {
            return None;
        }

        Some(store::has_a_way(user_id.parse().ok()?, visit))
    }

    async fn send(&self, person: &Person, way: &str, visit: &Visit) -> laravel::Result<Sending> {
        engine::send(person, way, visit).await
    }

    async fn check(&self, person: &Person, way: &str, code: &str, visit: &Visit) -> laravel::Result<Checked> {
        engine::check(person, way, code, visit).await
    }

    async fn remember(&self, person: &Person, browser: &str, days: u16) -> laravel::Result<()> {
        store::remember(person, engine::key(person)?, browser, days).await
    }

    async fn mark(&self, person: &Person) -> laravel::Result<String> {
        people::mark(engine::key(person)?).await
    }

    /// Over once the person had every browser forgotten, was reset, or has another set of ways than the one a code was typed
    /// for, but for a way that came beside others. New backup codes take nothing away, so they aren't among it.
    fn mark_stands(&self, user_id: &str, mark: &str) -> Option<Builder> {
        if engine::switched_off() {
            return None;
        }

        // Whoever has another key than a number has nothing here, and no mark that could stand.
        let (user, mark) = user_id.parse().map_or((0, ""), |user| (user, mark));

        Some(people::has_the_mark(user, mark))
    }

    /// `admin:new-password` names it: a new password from the server takes no way of theirs away. Once the site has switched
    /// this off nobody is asked for a code, and there is nothing to name.
    fn reset_command(&self) -> Option<&str> {
        (!engine::switched_off()).then_some("otp:reset")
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
