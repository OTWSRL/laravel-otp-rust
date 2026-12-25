//! What the settings screen decides: who has to use a code, by which ways, and how long things
//! last. It is one row, read in the same statement as a person's ways.

use std::collections::BTreeSet;

use otwdesign_admin::{Invalid, Values};

use crate::names::EMAIL;

/// The one row of `otp_settings`.
pub(crate) const TABLE: &str = "otp_settings";
pub(crate) const ROW: i64 = 1;

/// The fields, by their keys.
pub(crate) const ROLES: &str = "roles";
pub(crate) const MINUTES: &str = "code_minutes";
pub(crate) const REMEMBER: &str = "remember_days";
pub(crate) const SETUP_LIMIT: &str = "setup_limit";

/// What the two drop-downs offer, the default among them.
pub(crate) const MINUTES_OFFERED: [i64; 3] = [5, 10, 15];
pub(crate) const DAYS_OFFERED: [u16; 4] = [0, 7, 30, 90];
pub(crate) const DEFAULT_MINUTES: i64 = 10;
pub(crate) const DEFAULT_SETUP_LIMIT: usize = 100;
/// The most codes an hour the ceiling can be raised to.
pub(crate) const MOST_SETUPS: usize = 1000;

const WAY: &str = "way_";

/// The key of the box that turns a way on.
pub(crate) fn way_key(way: &str) -> String {
    format!("{WAY}{way}")
}

/// Whether `key` is that of such a box, for a channel the site has or once had.
pub(crate) fn is_way(key: &str) -> bool {
    key.starts_with(WAY)
}

/// What the settings say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rules {
    /// The ids of the roles whose people have to use a code.
    pub(crate) roles: BTreeSet<String>,
    /// The boxes for ways that aren't ticked. A way nobody decided about yet is on.
    off: BTreeSet<String>,
    /// How long a code that was sent works.
    pub(crate) minutes: i64,
    /// For how long a browser can be remembered. 0 offers it to nobody.
    pub(crate) remember_days: u16,
    /// How many codes an hour a channel sends to people who are setting it up.
    pub(crate) setup_limit: usize,
}

impl Rules {
    /// The rules as they are stored.
    ///
    /// # Errors
    ///
    /// Fails when they can't be read. Nobody is let in on that: a rule that can't be read may be
    /// one that asks for a code.
    pub(crate) fn stored(choices: &str) -> laravel::Result<Self> {
        let values: Values = serde_json::from_str(choices)
            .map_err(|error| laravel::Error::msg(format!("the settings of two-step sign-in can't be read: {error}")))?;

        Self::of(&values).map_err(|_| {
            laravel::Error::msg("the settings of two-step sign-in hold a value that is none of those they can have")
        })
    }

    /// The rules `values` make, each with its default where nothing was chosen yet.
    ///
    /// # Errors
    ///
    /// What is wrong with them, by field.
    pub(crate) fn of(values: &Values) -> Result<Self, Invalid> {
        let chosen = |key: &str| values.get(key).map(String::as_str).filter(|value| !value.is_empty());
        let minutes = match chosen(MINUTES) {
            None => DEFAULT_MINUTES,
            Some(minutes) => MINUTES_OFFERED
                .into_iter()
                .find(|offered| offered.to_string() == minutes)
                .ok_or_else(|| Invalid::field(MINUTES, "Choose one of these."))?,
        };
        let remember_days = match chosen(REMEMBER) {
            None => 0,
            Some(days) => DAYS_OFFERED
                .into_iter()
                .find(|offered| offered.to_string() == days)
                .ok_or_else(|| Invalid::field(REMEMBER, "Choose one of these."))?,
        };
        let setup_limit = match chosen(SETUP_LIMIT) {
            None => DEFAULT_SETUP_LIMIT,
            Some(limit) => limit
                .parse()
                .ok()
                .filter(|limit| (1..=MOST_SETUPS).contains(limit))
                .ok_or_else(|| Invalid::field(SETUP_LIMIT, format!("Enter a whole number from 1 to {MOST_SETUPS}.")))?,
        };

        Ok(Self {
            roles: chosen(ROLES)
                .unwrap_or_default()
                .split(',')
                .filter(|role| !role.is_empty())
                .map(str::to_owned)
                .collect(),
            off: values
                .iter()
                .filter(|(key, value)| is_way(key) && *value != "1")
                .map(|(key, _)| key.clone())
                .collect(),
            minutes,
            remember_days,
            setup_limit,
        })
    }

    /// The ways that are off, by the names they are stored under.
    pub(crate) fn ways_off(&self) -> impl Iterator<Item = &str> {
        self.off.iter().filter_map(|key| key.strip_prefix(WAY))
    }

    /// Whether `way` may be used: `app`, or a channel's id.
    pub(crate) fn allows(&self, way: &str) -> bool {
        !self.off.contains(&way_key(way))
    }

    /// What is wrong with rules somebody wants to save, whatever the site has.
    pub(crate) fn problem(&self) -> Option<Invalid> {
        (!self.roles.is_empty() && !self.allows(EMAIL)).then(|| {
            Invalid::field(
                ROLES,
                "Leave Email on, or name no role: somebody who hasn't set up a way of their own gets their codes by \
                 email.",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(of: &[(&str, &str)]) -> Values {
        of.iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn nothing_chosen_is_the_defaults() {
        let rules = Rules::stored("{}").unwrap();

        assert!(rules.roles.is_empty());
        assert_eq!((rules.minutes, rules.remember_days, rules.setup_limit), (10, 0, 100));
        assert!(rules.allows("app") && rules.allows("email") && rules.allows("one_added_later"));
        assert_eq!(rules, Rules::of(&values(&[(ROLES, ""), (MINUTES, "")])).unwrap());
    }

    #[test]
    fn a_box_that_isn_t_ticked_is_a_way_that_is_off() {
        let rules = Rules::of(&values(&[("way_app", ""), ("way_email", "1"), ("way_sms", "on")])).unwrap();

        assert!(!rules.allows("app"));
        assert!(rules.allows("email"));
        assert!(!rules.allows("sms"), "only what the admin's box says is a yes");
    }

    #[test]
    fn what_can_t_be_read_is_no_rule_at_all() {
        for stored in [
            "",
            "[]",
            "{\"roles\": 3}",
            "{\"code_minutes\": \"7\"}",
            "{\"code_minutes\": \"010\"}",
            "{\"remember_days\": \"365\"}",
            "{\"setup_limit\": \"0\"}",
            "{\"setup_limit\": \"1001\"}",
            "{\"setup_limit\": \"many\"}",
        ] {
            assert!(Rules::stored(stored).is_err(), "{stored}");
        }
    }

    #[test]
    fn a_role_that_must_use_a_code_needs_email() {
        let rules = |email: &str, roles: &str| Rules::of(&values(&[("way_email", email), (ROLES, roles)])).unwrap();

        assert!(rules("", "1,4").problem().is_some());
        assert!(rules("1", "1,4").problem().is_none());
        assert!(rules("", "").problem().is_none());
        assert_eq!(
            rules("1", "1,4").roles,
            BTreeSet::from(["1".to_owned(), "4".to_owned()])
        );
    }
}
