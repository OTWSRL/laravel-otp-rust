//! Wrong codes in a row, and how long none is looked at after so many.
//!
//! The admin counts wrong codes too, five in a quarter of an hour, in the application's cache store.
//! That count holds while every copy of the application shares one store and the store keeps what it
//! was told, and it starts afresh every quarter of an hour. Six digits are found in the end by
//! whoever may go on for ever. So this one is kept in the database, and the wait grows until a right
//! code comes.
//!
//! A browser its owner typed a right code in has a count of its own. Whoever only has the password
//! fills the count that all other browsers share, and the owner goes on in theirs.

use laravel::db::{self, Condition, col, excluded, exists, values};
use laravel::time::{Timestamp, ToSpan};
use otwdesign_admin::Person;

use crate::old;
use crate::store::{about, now};

pub(crate) const TABLE: &str = "otp_tries";

/// How many wrong codes in a row cost no wait.
const FREE: i64 = 5;
/// After how many days without another one they are forgotten.
const FORGOTTEN_AFTER: i64 = 30;

/// For how long no code is looked at after `wrong` wrong ones in a row, in minutes. From the fifth on
/// that is one guess for each wait: under four hundred in a year.
const fn wait(wrong: i64) -> i64 {
    match wrong {
        ..FREE => 0,
        FREE..10 => 15,
        10..15 => 60,
        15..20 => 4 * 60,
        _ => 24 * 60,
    }
}

fn long_ago() -> Timestamp {
    now() - (FORGOTTEN_AFTER * 24).hours()
}

/// The wrong codes in a row in one count, as they were read.
#[derive(Debug, Clone)]
pub(crate) struct Tries {
    user: i64,
    browser: String,
    wrong: i64,
    last_at: Option<Timestamp>,
    /// Whether what is stored is of long ago and counts no more.
    old: bool,
}

impl Tries {
    pub(crate) fn read(user: i64, browser: &str, wrong: Option<i64>, last_at: Option<Timestamp>) -> Self {
        let lately = last_at.filter(|at| *at > long_ago());

        Self {
            user,
            browser: browser.to_owned(),
            wrong: wrong.filter(|_| lately.is_some()).unwrap_or(0),
            last_at: lately,
            old: last_at.is_some() && lately.is_none(),
        }
    }

    /// Whether the browser is one its owner typed a right code in before.
    pub(crate) const fn is_known(&self) -> bool {
        !self.browser.is_empty()
    }

    /// How long until a code is looked at again, in words. `None` when one is now.
    pub(crate) fn wait(&self) -> Option<String> {
        self.wait_at(now())
    }

    fn wait_at(&self, now: Timestamp) -> Option<String> {
        let until = self.last_at? + wait(self.wrong).minutes();
        let seconds = until.as_second() - now.as_second();
        // Another copy's clock may be ahead of this one.
        let minutes = (seconds.min(wait(self.wrong) * 60) + 59) / 60;

        (seconds > 0).then(|| match minutes {
            1 => "a minute".to_owned(),
            2..120 => format!("{minutes} minutes"),
            _ => format!("{} hours", (minutes + 59) / 60),
        })
    }

    /// Holds while no more wrong codes were typed than had been when this was read, or none that cost
    /// a wait. A right code is taken only under it. So of a hundred codes typed at one moment, before
    /// any was counted, the right one is taken only when fewer wrong ones were written before it than
    /// cost a wait.
    pub(crate) fn still(&self) -> Condition {
        !exists(
            self.row()
                .filter(col(format!("{TABLE}.wrong")).gt(self.wrong.max(FREE - 1)))
                .filter(col(format!("{TABLE}.last_at")).gt(long_ago())),
        )
    }

    fn row(&self) -> db::Builder {
        db::table(TABLE).filter(
            col(format!("{TABLE}.user_id")).eq(self.user) & col(format!("{TABLE}.browser")).eq(self.browser.as_str()),
        )
    }

    /// Counts a wrong code of `person`'s, in one statement. `true` when there are now so many in a row that the
    /// person should hear of it.
    pub(crate) async fn count(&self, person: &Person) -> laravel::Result<bool> {
        let counted = about(person, || {
            let tries = self.clone();

            async move { tries.is_one_more().await }
        });
        counted.await?;
        if self.wrong == 0 {
            sweep().await;
        }

        Ok(self.wrong + 1 >= FREE)
    }

    async fn is_one_more(&self) -> laravel::Result<()> {
        if self.old {
            self.row().filter(col("last_at").le(long_ago())).delete().await?;
        }
        db::table(TABLE)
            .upsert(
                values! {
                    user_id: self.user,
                    browser: self.browser.as_str(),
                    wrong: 1,
                    last_at: now(),
                },
                ["user_id", "browser"],
                values! { wrong: col(format!("{TABLE}.wrong")) + 1, last_at: excluded("last_at") },
            )
            .await
            .map(|_| ())
    }

    /// Forgets them, after a right code of `person`'s. It costs nothing where there were none. They passed whatever comes
    /// of this: wrong ones that stay in the count make the next wait come sooner.
    pub(crate) async fn forget(&self, person: &Person) {
        if self.wrong > 0
            && let Err(error) = about(person, || self.row().delete()).await
        {
            tracing::warn!(user = self.user, %error, "Two-step sign-in: wrong codes before a right one stay counted");
        }
    }
}

/// Removes a few counts of long ago, whoever's they are, with the first wrong code of a row. They count nothing any
/// more, and one that was written for somebody while they were being deleted is nobody's to remove.
async fn sweep() {
    if let Err(error) = old::sweep(TABLE, "last_at", long_ago()).await {
        tracing::warn!(%error, "Two-step sign-in: old counts of wrong codes couldn't be removed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_grows_and_never_ends() {
        assert_eq!([0, 4].map(wait), [0, 0]);
        assert_eq!([5, 9].map(wait), [15, 15]);
        assert_eq!([10, 14].map(wait), [60, 60]);
        assert_eq!([15, 19].map(wait), [240, 240]);
        assert_eq!([20, 1_000_000].map(wait), [1440, 1440]);
    }

    #[test]
    fn a_wait_is_said_in_words() {
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let said = |wrong: i64, ago: i64| {
            Tries {
                user: 1,
                browser: String::new(),
                wrong,
                last_at: Some(now - ago.seconds()),
                old: false,
            }
            .wait_at(now)
        };

        assert_eq!(said(4, 0), None);
        assert_eq!(said(5, 0).unwrap(), "15 minutes");
        assert_eq!(said(5, 14 * 60 + 30).unwrap(), "a minute");
        assert_eq!(said(5, 15 * 60), None);
        assert_eq!(said(10, 0).unwrap(), "60 minutes");
        assert_eq!(said(20, 0).unwrap(), "24 hours");
        assert_eq!(said(20, 24 * 3600), None);
        assert_eq!(said(5, -90).unwrap(), "15 minutes", "a clock ahead of this one");
    }
}
