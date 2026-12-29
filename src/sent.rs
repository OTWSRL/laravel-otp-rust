//! Codes that are sent: made, counted, kept as hashes, and used once.

use std::sync::Arc;

use laravel::db::{self, Condition, col, values};
use laravel::time::{Timestamp, ToSpan};
use otwdesign_admin::{Act, Invalid, Person};

use crate::channel::{AnyChannel, Message, Purpose};
use crate::config;
use crate::old;
use crate::secrets::{self, Keys, without};
use crate::store::{self, now};
use crate::tries::Tries;

const TABLE: &str = "otp_codes";

/// Wrong codes one sent code takes before it stops working.
const TRIES: i64 = 5;
/// The shortest wait between two codes to one address, in seconds.
const WAIT: i64 = 60;
/// Codes one address is sent in an hour.
const AN_ADDRESS: usize = 5;
/// Codes one person is sent in an hour, wherever they go.
const A_PERSON: usize = 10;
/// How long a channel has to send one, in seconds. The admin gives the whole answer twenty.
const SENDING_TAKES: i64 = 15;

const WAIT_A_MINUTE: &str = "Wait a minute before you ask for another code.";
const TOO_MANY_THERE: &str = "Too many codes were sent there. Try again in an hour.";
const TOO_MANY: &str = "Too many codes were sent. Try again in an hour.";
const NOT_NOW: &str = "Codes can't be sent right now. Try again later.";
const NOT_SENT: &str = "We couldn't send your code. Try again later.";

/// Whom a code is for, and where it goes.
#[derive(Clone)]
pub(crate) struct Letter {
    pub(crate) user: i64,
    pub(crate) channel: Arc<dyn AnyChannel>,
    pub(crate) address: String,
    pub(crate) purpose: Purpose,
    /// Whether it is asked for in a browser its owner typed a right code in before. Codes of those
    /// are apart from the others: they are counted by themselves, and are typed there.
    pub(crate) known: bool,
}

impl Letter {
    /// What a code is hashed with: one that went to another address, or was sent for something
    /// else, is another code.
    fn parts<'b>(&'b self, user: &'b str, counted_as: &'b str, code: &'b str) -> [&'b str; 6] {
        ["code", self.purpose.name(), user, self.channel.id(), counted_as, code]
    }

    /// The codes of this kind that a try is taken from.
    fn codes(&self) -> Condition {
        col("user_id").eq(self.user)
            & col("purpose").eq(self.purpose.name())
            & col("channel").eq(self.channel.id())
            & col("known").eq(self.known)
    }
}

/// A code that went out within the hour.
#[derive(db::FromRow)]
struct Earlier {
    user_id: i64,
    purpose: String,
    channel: String,
    sent_to: String,
    known: bool,
    created_at: Timestamp,
}

/// Why no code goes out, or nothing when one may.
///
/// Three kinds are counted apart, each with the same limits: codes for signing in that a browser asks
/// for in which their owner typed a right code before, those any other browser asks for, and codes for
/// setting a way up. Whoever only has somebody's password uses up the second kind and no other. And
/// an address that people type can be typed by anyone: counted together, somebody setting up a
/// stranger's number on their own account would use up the codes its owner signs in with.
fn refusal(earlier: &[Earlier], letter: &Letter, sent_to: &str, limit: usize, now: Timestamp) -> Option<&'static str> {
    let kind = |code: &&Earlier| code.purpose == letter.purpose.name() && code.known == letter.known;
    let there: Vec<&Earlier> = earlier
        .iter()
        .filter(kind)
        .filter(|code| code.sent_to == sent_to)
        .collect();
    if there.iter().any(|code| code.created_at > now - WAIT.seconds()) {
        return Some(WAIT_A_MINUTE);
    }
    if there.len() >= AN_ADDRESS {
        return Some(TOO_MANY_THERE);
    }
    let theirs = earlier
        .iter()
        .filter(kind)
        .filter(|code| code.user_id == letter.user)
        .count();
    if theirs >= A_PERSON {
        return Some(TOO_MANY);
    }
    if letter.purpose != Purpose::SetUp {
        return None;
    }
    let setups = earlier
        .iter()
        .filter(kind)
        .filter(|code| code.channel == letter.channel.id())
        .count();
    // The second half of them is for whoever had none this hour: a few people who ask for all they may
    // leave the others theirs.
    if setups >= limit || (setups >= limit / 2 && theirs > 0) {
        tracing::warn!(
            channel = letter.channel.id(),
            limit,
            sent = setups,
            "Two-step sign-in: many codes were sent this hour to people setting this way up, so somebody was sent none. \
             From half of what the settings allow on, only people who had none this hour are sent one"
        );
        return Some(NOT_NOW);
    }

    None
}

/// Makes a code and sends it, within the limits. The ones sent before go on working for as long as
/// they do: were they to stop, whoever has the password could stop the code its owner is typing by
/// asking for another. `Err` is a refusal, in words for the person.
pub(crate) async fn send(person: &Person, letter: Letter) -> laravel::Result<Result<(), &'static str>> {
    let draft = Draft::of(letter)?;

    match store::about(person, || draft.issues()).await? {
        Some(Ok(issued)) => goes_out(person, draft, issued).await,
        Some(Err(refusal)) => Ok(Err(refusal)),
        // Deleted meanwhile: nobody would ever take the row away.
        None => Ok(Err(NOT_NOW)),
    }
}

/// The same for a button on somebody's card. The code is written down as the card's other changes are, by who may still make
/// them once the account is free, and nothing is sent before that.
pub(crate) async fn send_from(act: &Act, letter: Letter) -> laravel::Result<Result<(), &'static str>> {
    let person = act.about().person();
    let draft = Draft::of(letter)?;
    let issues = draft.issues();
    store::is_free(person).await?;
    // Nothing is changed where none goes out, and the log says so.
    let issued = act.change(async { issues.await?.map_err(|refusal| Invalid::form(refusal).into()) });

    goes_out(person, draft, issued.await?).await
}

/// A code that was made and isn't written down yet.
struct Draft {
    letter: Letter,
    code: String,
    sent_to: String,
    hash: String,
}

impl Draft {
    fn of(letter: Letter) -> laravel::Result<Self> {
        let keys = Keys::of_the_application()?;
        let code = secrets::six_digits()?;
        let counted_as = letter.channel.counted_as(&letter.address);

        Ok(Self {
            sent_to: keys.hash(&["address", letter.channel.id(), &counted_as]),
            hash: keys.hash(&letter.parts(&letter.user.to_string(), &counted_as, &code)),
            letter,
            code,
        })
    }

    fn issues(&self) -> impl Future<Output = laravel::Result<Result<Issued, &'static str>>> + Send + 'static {
        issues(self.letter.clone(), self.sent_to.clone(), self.hash.clone())
    }
}

/// Sends what was written down. `Err` says that it didn't go.
async fn goes_out(
    person: &Person,
    Draft { letter, code, .. }: Draft,
    (id, at, minutes): Issued,
) -> laravel::Result<Result<(), &'static str>> {
    let message = Message {
        code,
        minutes,
        site: config::site(),
        purpose: letter.purpose,
    };
    let sent = laravel::task::timeout(SENDING_TAKES.seconds(), letter.channel.send(&letter.address, &message)).await;
    let Err(reason) = sent.and_then(|sent| sent) else {
        clean_up(at).await;
        return Ok(Ok(()));
    };
    tracing::error!(
        channel = letter.channel.id(),
        user = letter.user,
        reason = without(&format!("{reason:#}"), &[&letter.address, &message.code]),
        "Two-step sign-in: a code couldn't be sent"
    );
    // It may have arrived all the same, so it stays good and is counted. They can ask again at
    // once, though: the minute's wait is for whoever got one.
    let sent = db::table(TABLE).filter(col("id").eq(id));
    store::about(person, || {
        sent.clone().update(values! { created_at: at - WAIT.seconds() })
    })
    .await?;

    Ok(Err(NOT_SENT))
}

/// The id of a code that is written down, when that was, and for how many minutes it works.
type Issued = (i64, Timestamp, i64);

/// Writes a code down that is about to be sent, within the limits.
///
/// One after another behind the settings' row, so that two at the same moment count each other. Nothing is sent in here: a
/// service that takes its time would hold everybody's.
async fn issues(letter: Letter, sent_to: String, hash: String) -> laravel::Result<Result<Issued, &'static str>> {
    let rules = store::hold().await?;
    let now = now();
    let hour = col("created_at").gt(now - 1.hour());
    let mut relevant = col("user_id").eq(letter.user) | col("sent_to").eq(&sent_to);
    if letter.purpose == Purpose::SetUp {
        relevant |= col("purpose").eq(letter.purpose.name()) & col("channel").eq(letter.channel.id());
    }
    let earlier: Vec<Earlier> = db::table(TABLE)
        .filter(hour & relevant)
        .select(("user_id", "purpose", "channel", "sent_to", "known", "created_at"))
        .get()
        .await?;
    if let Some(refusal) = refusal(&earlier, &letter, &sent_to, rules.setup_limit, now) {
        return Ok(Err(refusal));
    }
    let id = db::table(TABLE)
        .insert_get_id(
            values! {
                user_id: letter.user,
                purpose: letter.purpose.name(),
                channel: letter.channel.id(),
                sent_to: &sent_to,
                code_hash: &hash,
                known: letter.known,
                expires_at: now + rules.minutes.minutes(),
                created_at: now,
            },
            "id",
        )
        .await?;

    Ok(Ok((id, now, rules.minutes)))
}

/// Removes some of what is older than a day: nothing counts it any more. A failure costs nothing but
/// the rows' room, so it is said and not passed on.
async fn clean_up(now: Timestamp) {
    if let Err(error) = old::sweep(TABLE, "created_at", now - 24.hours()).await {
        tracing::warn!(%error, "Two-step sign-in: old codes couldn't be removed");
    }
}

#[derive(db::FromRow)]
struct Good {
    id: i64,
    code_hash: String,
}

/// No code that was sent to somebody and not used yet is good any more. Behind the settings' row. They stay in the
/// count of what was sent.
pub(crate) async fn end_all(user: i64) -> laravel::Result<()> {
    db::table(TABLE)
        .filter(col("user_id").eq(user) & col("used_at").is_null())
        .update(values! { used_at: now() })
        .await?;

    Ok(())
}

/// Whether `code` is one that was sent for this and still works, and uses it up when it is. Each
/// takes five wrong ones, and none of them is looked at while `tries` says to wait.
pub(crate) async fn redeem(letter: &Letter, code: &str, tries: Option<&Tries>) -> laravel::Result<bool> {
    let now = now();
    let good = || {
        db::table(TABLE)
            .filter(letter.codes() & col("used_at").is_null() & col("expires_at").gt(now) & col("tries").lt(TRIES))
    };
    // There are as many as are sent in the minutes one works: a handful.
    let sent = good().select(("id", "code_hash")).order_by("id").use_write_connection();
    let sent: Vec<Good> = sent.get().await?;
    if sent.is_empty() {
        return Ok(false);
    }
    let (keys, user) = (Keys::of_the_application()?, letter.user.to_string());
    let counted_as = letter.channel.counted_as(&letter.address);
    let parts = letter.parts(&user, &counted_as, code);
    // Every one is compared, whichever it is.
    let found = sent.iter().fold(None, |found, sent| {
        if keys.made(&sent.code_hash, &parts) {
            Some(sent.id)
        } else {
            found
        }
    });
    let Some(id) = found else {
        // Each by its key. MySQL and MariaDB may look for them by what they were sent for, and wait for everybody's.
        for sent in &sent {
            good().filter(col("id").eq(sent.id)).increment("tries", 1).await?;
        }
        return Ok(false);
    };

    // Of two requests with one code, one finds it unused. And of a hundred codes typed at the same moment,
    // the right one counts only when fewer than five wrong ones were written down before it.
    let mut unused = good().filter(col("id").eq(id));
    if let Some(tries) = tries {
        unused = unused.filter(tries.still());
    }

    Ok(unused.update(values! { used_at: now }).await? == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::Email;

    fn setup(user: i64, sent_to: &str, minutes_ago: i64, now: Timestamp) -> Earlier {
        Earlier {
            user_id: user,
            purpose: Purpose::SetUp.name().to_owned(),
            channel: "email".to_owned(),
            sent_to: sent_to.to_owned(),
            known: false,
            created_at: now - minutes_ago.minutes(),
        }
    }

    #[test]
    fn the_second_half_of_the_set_ups_is_for_who_had_none() {
        let now = now_for_a_test();
        let letter = |user: i64| Letter {
            user,
            channel: Arc::new(Email),
            address: "ada@example.com".to_owned(),
            purpose: Purpose::SetUp,
            known: false,
        };
        let sent = |many: usize| -> Vec<Earlier> {
            (0..many)
                .map(|nth| setup(1 + nth as i64 % 5, &nth.to_string(), 10, now))
                .collect()
        };

        assert_eq!(refusal(&sent(9), &letter(1), "new", 20, now), None);
        assert_eq!(refusal(&sent(10), &letter(1), "new", 20, now), Some(NOT_NOW));
        assert_eq!(refusal(&sent(10), &letter(9), "new", 20, now), None);
        assert_eq!(refusal(&sent(19), &letter(9), "new", 20, now), None);
        assert_eq!(refusal(&sent(20), &letter(9), "new", 20, now), Some(NOT_NOW));
        // Of one, the only one is for who had none.
        assert_eq!(refusal(&[], &letter(1), "new", 1, now), None);
    }

    fn now_for_a_test() -> Timestamp {
        Timestamp::from_second(1_800_000_000).unwrap()
    }
}
