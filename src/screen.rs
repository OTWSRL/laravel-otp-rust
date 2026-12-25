//! The settings screen: Users → Two-step sign-in.

use std::marker::PhantomData;

use laravel::db;
use laravel::prelude::*;
use otwdesign_admin::{AdminUser, Asks, Field, Group, Invalid, Person, SettingsScreen, Values, role_choices};

use crate::engine::{Asking, Ready};
use crate::names::{APP, MANAGE_TWO_STEP};
use crate::rules::{
    DAYS_OFFERED, DEFAULT_MINUTES, DEFAULT_SETUP_LIMIT, MINUTES, MINUTES_OFFERED, MOST_SETUPS, REMEMBER, ROLES, Rules,
    SETUP_LIMIT, way_key,
};
use crate::{config, engine, people, store};

/// The screen, for an application whose users are `U`.
pub(crate) struct Settings<U>(PhantomData<fn() -> U>);

impl<U> Settings<U> {
    pub(crate) const fn new() -> Self {
        Self(PhantomData)
    }
}

const NEEDS_A_WAY: &str = "You hold one of these roles, and have no way to get codes that works with these settings. Set \
                           one up on your Profile first: whoever makes the rule has to be able to get in themselves.";
const TURNS_YOURS_OFF: &str = "This turns off every way you set up for yourself, and you'd be the first who can't get a \
                               code. Set another one up on your Profile first, or remove yours there.";

impl<U: AdminUser> SettingsScreen for Settings<U> {
    fn slug(&self) -> &str {
        "two-step"
    }

    fn label(&self) -> &str {
        "Two-step sign-in"
    }

    fn capability(&self) -> &str {
        MANAGE_TWO_STEP
    }

    /// Who may get in is for whoever manages users, whatever else they hold.
    fn managers_only(&self) -> bool {
        true
    }

    /// Each time, as somebody who removes a way of their own is asked: this turns off everybody's.
    fn asks(&self) -> Asks {
        Asks::EachTime
    }

    async fn groups(&self, request: &Request) -> laravel::Result<Vec<Group>> {
        let mut who = Group::new("Who must use a code").field(
            Field::checklist(ROLES, "Roles that must use a code", role_choices(request).await?).help(
                "Until someone with one of these roles sets up a way of their own, their codes go to their email address. \
                 With none ticked it is up to each person.",
            ),
        );
        if config::disabled() {
            who = who.text(
                "Two-step sign-in is switched off on this site for now (OTP_DISABLED): nobody is asked for a code, \
                 whatever is chosen here.",
            );
        }

        let mut ways = Group::new("Ways to get a code")
            .text(
                "Whoever set up a way that you turn off still needs a code. They sign in with another way of theirs, with a \
                 code by email or with a backup code, and without any of those somebody has to reset them.",
            )
            .field(Field::checkbox(way_key(APP), "Authenticator app").initial("1"));
        let mut asking = Asking::new();
        for channel in engine::registry().await?.channels() {
            let field = Field::checkbox(way_key(channel.id()), channel.label()).initial("1");
            ways = ways.field(match asking.is_ready(&*channel).await {
                Ready::Yes => field,
                Ready::No => field.help("This site can't send anything this way yet, so it is offered to nobody."),
                Ready::CantTell => field.help(
                    "It couldn't say whether it can send right now, so it is offered to nobody. The reason is in the log.",
                ),
            });
        }

        let minutes = MINUTES_OFFERED.map(|minutes| (minutes.to_string(), format!("{minutes} minutes")));
        let days = DAYS_OFFERED.map(|days| {
            (
                days.to_string(),
                match days {
                    0 => "No: ask for a code at every sign-in".to_owned(),
                    days => format!("For {days} days"),
                },
            )
        });

        Ok(vec![
            who,
            ways,
            Group::new("Codes")
                .field(
                    Field::select(MINUTES, "A sent code works for", minutes)
                        .required()
                        .initial(DEFAULT_MINUTES.to_string()),
                )
                .field(
                    Field::select(REMEMBER, "Remember a browser", days)
                        .required()
                        .initial("0")
                        .help(
                            "Whether somebody can tick \"Don't ask again on this device\" when they type a code. A browser \
                             that somebody signed in with \"Remember Me\" stays signed in, whatever is chosen here, until they \
                             sign out or ask for a code everywhere on their Profile. A shorter time than before asks every \
                             browser again.",
                        ),
                )
                .field(
                    Field::text(SETUP_LIMIT, "Codes an hour for setting a way up")
                        .required()
                        .max(4)
                        .initial(DEFAULT_SETUP_LIMIT.to_string())
                        .help(format!(
                            "How many codes each way sends in an hour, all people together, to addresses that are being \
                             set up: 1 to {MOST_SETUPS}. Codes for signing in aren't counted."
                        )),
                ),
        ])
    }

    async fn load(&self) -> laravel::Result<Values> {
        // What can't be read is shown as the defaults: saving the screen is how it is mended, by
        // somebody OTP_DISABLED let in.
        Ok(serde_json::from_str(&store::choices().await?).unwrap_or_else(|error| {
            tracing::error!(%error, "Two-step sign-in: the settings can't be read, so their screen shows the defaults");
            Values::new()
        }))
    }

    /// A rule that asks its own maker for a code they can't get would leave nobody to take it back.
    /// Where mail doesn't arrive after all, that is everyone the rule names. And nobody turns off the last way
    /// of their own that works: one that is there still and out of order, or of a package that is gone, is
    /// none.
    async fn check(&self, values: &Values, by: &Person) -> laravel::Result<Result<(), Invalid>> {
        let rules = match judged(values) {
            Ok(rules) => rules,
            Err(invalid) => return Ok(Err(invalid)),
        };
        let user = engine::key(by)?;
        let then = store::state_under(user, &rules).await?;
        let mut asking = Asking::new();
        if !engine::own(by, &then, &mut asking).await?.works.is_empty() {
            return Ok(Ok(()));
        }
        if names_a_role_of(&rules, by).await? {
            return Ok(Err(Invalid::field(ROLES, NEEDS_A_WAY)));
        }
        // Settings that can't be read take nothing away when they are replaced.
        if !then.methods.is_empty()
            && let Ok(stored) = Rules::stored(&store::choices().await?)
            && !engine::own(by, &store::state_under(user, &stored).await?, &mut asking)
                .await?
                .works
                .is_empty()
        {
            return Ok(Err(Invalid::form(TURNS_YOURS_OFF)));
        }

        Ok(Ok(()))
    }

    async fn save(&self, values: Values, by: &Person) -> laravel::Result<Result<(), Invalid>> {
        let rules = match judged(&values) {
            Ok(rules) => rules,
            Err(invalid) => return Ok(Err(invalid)),
        };
        // Whether the ways work was asked in `check`. That they are still there is asked behind the lock.
        let state = store::state_under(engine::key(by)?, &rules).await?;
        let allowed = state.methods.iter().any(|method| rules.allows(&method.id));
        if !allowed && names_a_role_of(&rules, by).await? {
            return Ok(Err(Invalid::field(ROLES, NEEDS_A_WAY)));
        }
        if !allowed && !state.methods.is_empty() {
            return Ok(Err(Invalid::form(TURNS_YOURS_OFF)));
        }
        let (before, now) = store::save(values).await?;
        let by = by.id().to_owned();
        db::after_commit(async move || {
            say(&by, before.as_ref(), &now);

            // Whoever must use a code gets it where they are reached today, whatever is changed before they
            // sign in for the first time. For every role that is named, so a save that was cut short here is
            // mended by the next.
            people::note_addresses::<U>(now.roles.into_iter().collect()).await
        })
        .await?;

        Ok(Ok(()))
    }
}

fn judged(values: &Values) -> Result<Rules, Invalid> {
    let rules = Rules::of(values)?;

    rules.problem().map_or(Ok(rules), Err)
}

async fn names_a_role_of(rules: &Rules, person: &Person) -> laravel::Result<bool> {
    Ok(!rules.roles.is_empty() && person.roles().await?.iter().any(|role| rules.roles.contains(role)))
}

/// Says in the log which ways are off now, and which roles must use a code: this decides how
/// everybody signs in.
fn say(by: &str, before: Option<&Rules>, now: &Rules) {
    let words = |of: Option<&Rules>| {
        of.map_or_else(
            || ("unreadable".to_owned(), "unreadable".to_owned()),
            |rules| {
                (
                    rules.ways_off().collect::<Vec<_>>().join(","),
                    rules.roles.iter().map(String::as_str).collect::<Vec<_>>().join(","),
                )
            },
        )
    };
    let ((off_before, roles_before), (off, roles)) = (words(before), words(Some(now)));
    if (&off_before, &roles_before) == (&off, &roles) {
        return;
    }
    tracing::warn!(
        actor = by,
        ways_off = off,
        ways_off_before = off_before,
        roles,
        roles_before,
        "Two-step sign-in: who must use a code, or how one can be had, was changed"
    );
}
