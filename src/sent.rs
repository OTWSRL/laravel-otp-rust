//! Codes that are sent: made, counted, kept as hashes, and used once.

use laravel::db::{self, col, values};
use laravel::time::{Timestamp, ToSpan};

use crate::channel::{AnyChannel, Message, Purpose};
use crate::config;
use crate::secrets::{self, Keys};
use crate::store::{self, now};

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
pub(crate) struct Letter<'a> {
    pub(crate) user: i64,
    pub(crate) channel: &'a dyn AnyChannel,
    pub(crate) address: &'a str,
    pub(crate) purpose: Purpose,
}

impl Letter<'_> {
    /// What a code is hashed with: one that went to another address, or was sent for something
    /// else, is another code.
    fn code(&self, keys: &Keys, code: &str) -> String {
        keys.hash(&self.parts(&self.user.to_string(), code))
    }

    fn parts<'b>(&'b self, user: &'b str, code: &'b str) -> [&'b str; 6] {
        ["code", self.purpose.name(), user, self.channel.id(), self.address, code]
    }
}

/// A code that went out within the hour.
#[derive(db::FromRow)]
struct Earlier {
    user_id: i64,
    purpose: String,
    channel: String,
    sent_to: String,
    created_at: Timestamp,
}

/// Why no code goes out, or nothing when one may.
///
/// An address is sent five an hour for signing in, and five for being set up, counted apart. An
/// address that people type can be typed by anyone: counted together, somebody setting up a
/// stranger's number on their own account would use up the codes its owner signs in with.
fn refusal(
    earlier: &[Earlier],
    letter: &Letter<'_>,
    sent_to: &str,
    limit: usize,
    now: Timestamp,
) -> Option<&'static str> {
    let there: Vec<&Earlier> = earlier
        .iter()
        .filter(|code| code.sent_to == sent_to && code.purpose == letter.purpose.name())
        .collect();
    if there.iter().any(|code| code.created_at > now - WAIT.seconds()) {
        return Some(WAIT_A_MINUTE);
    }
    if there.len() >= AN_ADDRESS {
        return Some(TOO_MANY_THERE);
    }
    if earlier.iter().filter(|code| code.user_id == letter.user).count() >= A_PERSON {
        return Some(TOO_MANY);
    }
    let setups = earlier
        .iter()
        .filter(|code| code.purpose == Purpose::SetUp.name() && code.channel == letter.channel.id());
    if letter.purpose == Purpose::SetUp && setups.count() >= limit {
        tracing::warn!(
            channel = letter.channel.id(),
            limit,
            "Two-step sign-in: as many codes were sent this hour to people setting this way up as the settings allow, \
             so no more are until the hour is over"
        );
        return Some(NOT_NOW);
    }

    None
}

/// Makes a code and sends it, within the limits. The older ones for the same thing stop working.
/// `Err` is a refusal, in words for the person.
pub(crate) async fn send(letter: Letter<'_>) -> laravel::Result<Result<(), &'static str>> {
    let keys = Keys::of_the_application()?;
    let code = secrets::six_digits()?;
    let sent_to = keys.hash(&["address", letter.channel.id(), letter.address]);
    let hash = letter.code(&keys, &code);

    // One after another behind the settings' row, so that two at the same moment count each other.
    // Nothing is sent in here: a service that takes its time would hold everybody's.
    let issued = db::transaction(async |_| {
        let rules = store::hold().await?;
        let now = now();
        let hour = col("created_at").gt(now - 1.hour());
        let mut relevant = col("user_id").eq(letter.user) | col("sent_to").eq(&sent_to);
        if letter.purpose == Purpose::SetUp {
            relevant |= col("purpose").eq(letter.purpose.name()) & col("channel").eq(letter.channel.id());
        }
        let earlier: Vec<Earlier> = db::table(TABLE)
            .filter(hour & relevant)
            .select(("user_id", "purpose", "channel", "sent_to", "created_at"))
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
                    expires_at: now + rules.minutes.minutes(),
                    created_at: now,
                },
                "id",
            )
            .await?;

        Ok(Ok((id, now, rules.minutes)))
    })
    .await?;
    let (id, at, minutes) = match issued {
        Ok(issued) => issued,
        Err(refusal) => return Ok(Err(refusal)),
    };

    let message = Message {
        code,
        minutes,
        site: config::site(),
        purpose: letter.purpose,
    };
    let sent = laravel::task::timeout(SENDING_TAKES.seconds(), letter.channel.send(letter.address, &message)).await;
    let Err(reason) = sent.and_then(|sent| sent) else {
        clean_up(at).await;
        return Ok(Ok(()));
    };
    tracing::error!(
        channel = letter.channel.id(),
        user = letter.user,
        reason = without(&format!("{reason:#}"), &[letter.address, &message.code]),
        "Two-step sign-in: a code couldn't be sent"
    );
    // It may have arrived all the same, so it stays good and is counted. They can ask again at
    // once, though: the minute's wait is for whoever got one.
    db::table(TABLE)
        .filter(col("id").eq(id))
        .update(values! { created_at: at - WAIT.seconds() })
        .await?;

    Ok(Err(NOT_SENT))
}

/// Removes what is older than a day: nothing counts it any more. A failure costs nothing but
/// the rows' room, so it is said and not passed on.
async fn clean_up(now: Timestamp) {
    let old = db::table(TABLE).filter(col("created_at").lt(now - 24.hours()));
    if let Err(error) = old.delete().await {
        tracing::warn!(%error, "Two-step sign-in: old codes couldn't be removed");
    }
}

/// `text` without `secrets`, for the log.
fn without(text: &str, secrets: &[&str]) -> String {
    secrets
        .iter()
        .filter(|secret| !secret.is_empty())
        .fold(text.to_owned(), |text, secret| text.replace(secret, "…"))
}

#[derive(db::FromRow)]
struct Newest {
    id: i64,
    code_hash: String,
    tries: i64,
    used_at: Option<Timestamp>,
    expires_at: Timestamp,
}

/// Whether `code` is the newest one that was sent for this, and uses it up when it is. A try is
/// counted before the code is looked at, so that a hundred at the same moment are still five.
pub(crate) async fn redeem(letter: &Letter<'_>, code: &str) -> laravel::Result<bool> {
    let newest: Option<Newest> = db::table(TABLE)
        .filter(
            col("user_id").eq(letter.user)
                & col("purpose").eq(letter.purpose.name())
                & col("channel").eq(letter.channel.id()),
        )
        .order_by(col("id").desc())
        .limit(1)
        .select(("id", "code_hash", "tries", "used_at", "expires_at"))
        .use_write_connection()
        .first()
        .await?;
    let now = now();
    let Some(newest) = newest.filter(|code| code.used_at.is_none() && code.tries < TRIES && code.expires_at > now)
    else {
        return Ok(false);
    };
    let still = || db::table(TABLE).filter(col("id").eq(newest.id) & col("used_at").is_null());
    if still().filter(col("tries").lt(TRIES)).increment("tries", 1).await? != 1 {
        return Ok(false);
    }
    let user = letter.user.to_string();
    if !Keys::of_the_application()?.made(&newest.code_hash, &letter.parts(&user, code)) {
        return Ok(false);
    }

    // Of two requests with one code, one finds it unused.
    Ok(still().update(values! { used_at: now }).await? == 1)
}
