//! The settings screen: Users → Two-step sign-in.

use laravel::prelude::*;
use otwdesign_admin::{Field, Group, Invalid, Person, SettingsScreen, Values, role_choices};

use crate::names::{APP, MANAGE_TWO_STEP};
use crate::rules::{
    DAYS_OFFERED, DEFAULT_MINUTES, DEFAULT_SETUP_LIMIT, MINUTES, MINUTES_OFFERED, MOST_SETUPS, REMEMBER, ROLES, Rules,
    SETUP_LIMIT, way_key,
};
use crate::{config, engine, store};

pub(crate) struct Settings;

const NEEDS_A_WAY: &str = "You hold one of these roles, and have no way to get codes that works with these settings. Set \
                           one up on your Profile first: whoever makes the rule has to be able to get in themselves.";

impl SettingsScreen for Settings {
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

        let mut ways =
            Group::new("Ways to get a code").field(Field::checkbox(way_key(APP), "Authenticator app").initial("1"));
        for channel in engine::registry().await?.channels() {
            let field = Field::checkbox(way_key(channel.id()), channel.label()).initial("1");
            let works = channel.ready().await.unwrap_or_else(|error| {
                tracing::error!(channel = channel.id(), %error, "Two-step sign-in: a channel couldn't say whether it can send");
                false
            });
            ways = ways.field(if works {
                field
            } else {
                field.help("This site can't send anything this way yet, so it is offered to nobody.")
            });
        }

        let minutes = MINUTES_OFFERED.map(|minutes| (minutes.to_string(), format!("{minutes} minutes")));
        let days = DAYS_OFFERED.map(|days| {
            (
                days.to_string(),
                match days {
                    0 => "Never: ask for a code at every sign-in".to_owned(),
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
                        .help("Whether somebody can tick \"Don't ask again on this device\" when they type a code."),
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

    async fn save(&self, values: Values, by: &Person) -> laravel::Result<Result<(), Invalid>> {
        let rules = match Rules::of(&values) {
            Ok(rules) => rules,
            Err(invalid) => return Ok(Err(invalid)),
        };
        if let Some(invalid) = rules.problem() {
            return Ok(Err(invalid));
        }
        // A rule that asks its own maker for a code they can't get would leave nobody to take it
        // back. Where mail doesn't arrive after all, that is everyone the rule names.
        let held = by.roles().await?;
        if held.iter().any(|role| rules.roles.contains(role)) {
            let mut state = store::state(engine::key(by)?, None).await?;
            state.rules = rules.clone();
            if engine::own(by, &state).await?.is_empty() {
                return Ok(Err(Invalid::field(ROLES, NEEDS_A_WAY)));
            }
        }
        store::save(&serde_json::to_string(&values)?, &rules).await?;

        Ok(Ok(()))
    }
}
