//! What is kept about a person's sign-in, and every write to it.
//!
//! Whoever changes more than one row holds the settings' row while they do: it is the one lock of
//! this package. It comes after whatever the admin holds for a change, and in front of every other
//! row here, so no two changes wait for each other in a circle.

use std::time::{Duration, Instant};

use laravel::db::{self, Builder, col, exists, values};
use laravel::time::{Timestamp, ToSpan};
use otwdesign_admin::{Held, Invalid, Person, Unmade, Values, Visit, change_within};

use crate::channel::Purpose;
use crate::names::APP;
use crate::old;
use crate::people::{self, May};
use crate::rules::{ROW, Rules, TABLE};
use crate::secrets::{self, BACKUP_CODES, Keys};
use crate::sent::{self, Earlier, Kind};
use crate::tries::{self, Tries};

const METHODS: &str = "otp_methods";
const BACKUPS: &str = "otp_backup_codes";
const CODES: &str = "otp_codes";
const BROWSERS: &str = "otp_browsers";

pub(crate) const NO_SETTINGS: &str = "two-step sign-in has no settings: the one row of `otp_settings` isn't there. Run `migrate`; \
                           if the table is there and empty, insert a row with the id 1 and the choices `{}`.";

pub(crate) fn now() -> Timestamp {
    laravel::now().timestamp()
}

/// A way somebody set up.
#[derive(Clone)]
pub(crate) struct Method {
    /// `app`, or a channel's id.
    pub(crate) id: String,
    /// An app's secret, encrypted.
    secret: Option<String>,
    /// Where a channel's codes go, when the person named it.
    pub(crate) address: Option<String>,
}

/// All there is about one person, and the rules.
#[derive(Clone)]
pub(crate) struct State {
    pub(crate) rules: Rules,
    /// In the order they were set up.
    pub(crate) methods: Vec<Method>,
    pub(crate) backups_left: i64,
    pub(crate) backups_made: i64,
    /// How many browsers aren't asked.
    pub(crate) browsers: i64,
    /// Whether the browser that was asked about is one of them.
    pub(crate) known: bool,
    /// Where codes go that are sent to the account's address: the one a code proved last, or the one
    /// they had when they first needed codes.
    pub(crate) proved: Option<String>,
    /// Whether a code that went there came back.
    pub(crate) reached: bool,
    /// The set-up they began last, by its name.
    pub(crate) begun: Option<String>,
    /// Wrong codes in a row, in the count the browser belongs to that was asked about.
    pub(crate) tries: Tries,
    /// Their mark: see [`people::both`].
    pub(crate) mark: String,
    /// What they were sent within the hour, where a code is asked for: see [`state_to_send`].
    pub(crate) earlier: Vec<Earlier>,
}

impl State {
    /// Whether they set up anything a code has to be typed for: a way, or backup codes.
    pub(crate) const fn is_set_up(&self) -> bool {
        !self.methods.is_empty() || self.backups_left > 0
    }

    pub(crate) fn has(&self, way: &str) -> Option<&Method> {
        self.methods.iter().find(|method| method.id == way)
    }
}

#[derive(db::FromRow, PartialEq)]
struct Read {
    choices: String,
    method: Option<String>,
    secret: Option<String>,
    address: Option<String>,
    backups_left: i64,
    backups_made: i64,
    browsers: i64,
    known: i64,
    proved: Option<String>,
    reached: Option<bool>,
    begun: Option<String>,
    wrong: Option<i64>,
    last_wrong_at: Option<Timestamp>,
    everyone: Option<String>,
    theirs: Option<String>,
}

/// The settings and everything about `user`, in one statement. It is asked of the database that is
/// written to: a copy that lags behind could still say what was so before a change.
///
/// # Errors
///
/// Fails when the settings aren't there or can't be read, and with the database.
pub(crate) async fn state(user: i64, visit: Option<&Visit>) -> laravel::Result<State> {
    read(user, visit, None, None).await
}

/// The same for whoever asks for a code, and in the same statement what they were sent within the hour that counts for it.
/// That is ten at most.
pub(crate) async fn state_to_send(user: i64, visit: Option<&Visit>, purpose: Purpose) -> laravel::Result<State> {
    read(user, visit, None, Some(purpose)).await
}

/// The same as if the settings were `rules`: what is stored may be what can't be read.
pub(crate) async fn state_under(user: i64, rules: &Rules) -> laravel::Result<State> {
    read(user, None, Some(rules), None).await
}

async fn read(
    user: i64,
    visit: Option<&Visit>,
    rules: Option<&Rules>,
    purpose: Option<Purpose>,
) -> laravel::Result<State> {
    // No browser is kept under an empty name; wrong codes in one that isn't known are.
    let remembered_as = visit.and_then(Visit::browser).unwrap_or_default();
    let counted_as = visit.and_then(Visit::passed_before).unwrap_or_default();
    let of = |table: &str| db::table(table).filter(col(format!("{table}.user_id")).eq(user));
    let count = |rows: Builder| rows.select([col("*").count()]);
    let remembered = || of(BROWSERS).filter(col(format!("{BROWSERS}.expires_at")).gt(now()));

    let read = db::table(TABLE)
        .left_join(METHODS, col(format!("{METHODS}.user_id")).eq(user))
        .left_join(people::TABLE, col(format!("{}.user_id", people::TABLE)).eq(user))
        .left_join(
            tries::TABLE,
            col(format!("{}.user_id", tries::TABLE)).eq(user) & col(format!("{}.browser", tries::TABLE)).eq(counted_as),
        )
        .filter(col(format!("{TABLE}.id")).eq(ROW))
        .select((
            col(format!("{TABLE}.choices")),
            col(format!("{METHODS}.method")),
            col(format!("{METHODS}.secret")),
            col(format!("{METHODS}.address")),
            count(of(BACKUPS).filter(col(format!("{BACKUPS}.used_at")).is_null())).alias("backups_left"),
            count(of(BACKUPS)).alias("backups_made"),
            count(remembered()).alias("browsers"),
            count(remembered().filter(col(format!("{BROWSERS}.browser_hash")).eq(remembered_as))).alias("known"),
        ))
        .add_select((
            col(format!("{}.address", people::TABLE)).alias("proved"),
            col(format!("{}.reached", people::TABLE)),
            col(format!("{}.begun", people::TABLE)),
            col(format!("{}.wrong", tries::TABLE)),
            col(format!("{}.last_at", tries::TABLE)).alias("last_wrong_at"),
            col(format!("{TABLE}.mark")).alias("everyone"),
            col(format!("{}.mark", people::TABLE)).alias("theirs"),
        ))
        .order_by(col(format!("{METHODS}.id")).asc())
        .use_write_connection();
    let (rows, earlier): (Vec<Read>, _) = match purpose {
        Some(purpose) => {
            let known = !counted_as.is_empty();

            Kind { purpose, known }.with_earlier(user, read).await?
        }
        None => (read.get().await?, Vec::new()),
    };
    let Some(first) = rows.first() else {
        return Err(laravel::Error::msg(NO_SETTINGS));
    };

    Ok(State {
        rules: match rules {
            Some(rules) => rules.clone(),
            None => Rules::stored(&first.choices)?,
        },
        backups_left: first.backups_left,
        backups_made: first.backups_made,
        browsers: first.browsers,
        known: first.known > 0,
        proved: first.proved.clone(),
        reached: first.reached.unwrap_or_default(),
        begun: first.begun.clone(),
        tries: Tries::read(user, counted_as, first.wrong, first.last_wrong_at),
        mark: people::both(first.everyone.as_deref(), first.theirs.as_deref()),
        earlier,
        methods: rows
            .into_iter()
            .filter_map(|row| {
                Some(Method {
                    id: row.method?,
                    secret: row.secret,
                    address: row.address,
                })
            })
            .collect(),
    })
}

/// A row for each way this person has set up, and none for a browser that is remembered for them. Fewer days in the
/// settings take such a browser away, so the settings aren't asked.
pub(crate) fn has_a_way(user: i64, visit: &Visit) -> Builder {
    let ways = theirs(METHODS, user);
    let Some(browser) = visit.browser() else {
        return ways;
    };
    let remembered = theirs(BROWSERS, user).filter(col("browser_hash").eq(browser) & col("expires_at").gt(now()));

    ways.filter(!exists(remembered))
}

/// The settings as they are stored, for the screen that changes them.
pub(crate) async fn choices() -> laravel::Result<String> {
    settings()
        .value("choices")
        .await?
        .ok_or_else(|| laravel::Error::msg(NO_SETTINGS))
}

fn settings() -> Builder {
    db::table(TABLE).filter(col("id").eq(ROW)).use_write_connection()
}

/// Takes the settings' row until the transaction ends, and gives the rules as they are then.
pub(crate) async fn hold() -> laravel::Result<Rules> {
    Ok(hold_with_the_mark().await?.0)
}

/// The same, with everyone's half of a person's [mark](people::both).
async fn hold_with_the_mark() -> laravel::Result<(Rules, Option<String>)> {
    let held: Option<(String, Option<String>)> =
        settings().select(("choices", "mark")).lock_for_update().first().await?;
    let (choices, mark) = held.ok_or_else(|| laravel::Error::msg(NO_SETTINGS))?;

    Ok((Rules::stored(&choices)?, mark))
}

/// Takes the same row and says nothing of what it holds. A reset, a deletion and a note about somebody have
/// to go through where the settings can't be read, too: that is when they are needed.
pub(crate) async fn hold_unread() -> laravel::Result<()> {
    settings().lock_for_update().value::<String>("choices").await?;

    Ok(())
}

/// How long a change of this package's own has, in seconds, one that isn't made through the admin: at a
/// sign-in. It holds the settings' row, which every other change here waits for.
pub(crate) const A_CHANGE_TAKES: u16 = 5;

/// How long something about somebody whose account is held is tried again, and how long after each time, in
/// milliseconds: so many, and up to as many more. Two that are in each other's way don't come back at the same moment.
const TRIED_FOR: Duration = Duration::from_secs(3);
const TRIED_AFTER: u32 = 40;
const OR_LATER: u32 = 120;

/// How many milliseconds until it is tried again, by the last digits of a clock: another each time.
fn again_after(began: Duration) -> i64 {
    i64::from(TRIED_AFTER + began.subsec_micros() % OR_LATER)
}

/// Does `change`, and does it again for a while when it found somebody's account held ([`Held`]), or when another change was
/// in its way and the database undid it. It holds nothing between the times, no connection either. Nothing belongs in
/// `change` but statements.
pub(crate) async fn tried<T, F: Future<Output = laravel::Result<T>>>(change: impl Fn() -> F) -> laravel::Result<T> {
    let began = Instant::now();
    loop {
        match change().await {
            Err(error) if is_anothers(&error) && began.elapsed() < TRIED_FOR => {
                laravel::task::sleep(again_after(began.elapsed()).milliseconds()).await;
            }
            ended => return ended,
        }
    }
}

/// Whether a change came to nothing for another's sake, and nothing of it is kept.
fn is_anothers(error: &laravel::Error) -> bool {
    error.is::<Held>() || Unmade::of(error) == Some(Unmade::InTheWay)
}

/// Does something about `person` in a change of its own, and gives `None` when they are gone. Every statement of a
/// sign-in, and of the card on their Profile, that could wait for a row of theirs is made in one.
///
/// Whoever is deleted leaves nothing here. Their account is held first, so that it is there until this is through, or
/// is gone and nothing is written; and [`forget_the_rest`] removes what was written before that.
///
/// It is for what is right whatever else is changed about them meanwhile. On PostgreSQL a new password and a role go
/// along with it then, however often it is asked: whoever presses a button of a sign-in again and again keeps nobody
/// from changing that account. What is right only while the account is as it is, or waits for a row that a new address
/// takes, is for [`about_now`].
///
/// So the account doesn't put this in an order with "Forget them", a removal or a reset. The settings' row does: a browser
/// that is remembered and a code that is issued have it until they are through, as those three do, and none is missed.
///
/// What the application does to somebody may take its time, and holds their account meanwhile, and in it whatever there
/// is about them here. So the account isn't waited for: whoever waits has a connection, and one person in a few tabs would
/// have all of them.
pub(crate) async fn about<T: Send + 'static, F>(person: &Person, done: impl Fn() -> F) -> laravel::Result<Option<T>>
where
    F: Future<Output = laravel::Result<T>> + Send + 'static,
{
    tried(|| {
        let (person, done) = (person.clone(), done());

        change_within(A_CHANGE_TAKES, async move {
            if !person.stays_there().await? {
                return Ok(None);
            }

            done.await.map(Some)
        })
    })
    .await
}

/// The same while nothing else is changed about them, tried once.
pub(crate) async fn about_now<T: Send + 'static>(
    person: &Person,
    done: impl Future<Output = laravel::Result<T>> + Send + 'static,
) -> laravel::Result<Option<T>> {
    let person = person.clone();

    change_within(A_CHANGE_TAKES, async move {
        if !person.is_there().await? {
            return Ok(None);
        }

        done.await.map(Some)
    })
    .await
}

/// Writes in `person`'s own row, behind the settings' row. The account comes first: everybody who is sent a code waits
/// for the settings' row, so nobody has it who may have to wait for somebody's account, nor for that row of theirs. The
/// application takes it when it changes their address, in a transaction that goes on for as long as it likes.
pub(crate) async fn note<T: Send + 'static, F>(person: &Person, written: impl Fn() -> F) -> laravel::Result<Option<T>>
where
    F: Future<Output = laravel::Result<T>> + Send + 'static,
{
    tried(|| {
        let written = written();

        about_now(person, async move {
            hold_unread().await?;

            written.await
        })
    })
    .await
}

/// Fails with [`Held`] when something else holds `person`'s account for as long as is tried. It is asked in front of a change
/// that is made through the admin, which waits for the account with a connection, and a place of the few there are: whoever
/// is held would wait so for as long as that takes, and hear nothing of why.
pub(crate) async fn is_free(person: &Person) -> laravel::Result<()> {
    tried(|| about_now(person, async { Ok(()) })).await.map(drop)
}

/// Stores the settings, and gives the rules there were and there are. Inside the admin's transaction
/// for a save.
///
/// A box of a channel the site doesn't have now isn't on the screen, so it stays as it was: a way
/// somebody turned off would be on again when its package comes back.
///
/// A browser that was remembered for longer than one can be now is forgotten, and whatever else
/// remembers a sign-in is asked again.
pub(crate) async fn save(mut values: Values) -> laravel::Result<(Option<Rules>, Rules)> {
    let stored: Option<String> = settings().lock_for_update().value("choices").await?;
    let stored = stored.ok_or_else(|| laravel::Error::msg(NO_SETTINGS))?;
    // What can't be read is no rule, and says nothing about any way.
    let before = Rules::stored(&stored).ok();
    for (key, value) in serde_json::from_str::<Values>(&stored).unwrap_or_default() {
        if crate::rules::is_way(&key) {
            values.entry(key).or_insert(value);
        }
    }
    let rules = Rules::of(&values).map_err(|_| laravel::Error::msg("settings that were judged can't be read"))?;
    settings()
        .update(values! { choices: serde_json::to_string(&values)? })
        .await?;
    if before
        .as_ref()
        .is_none_or(|before| rules.remember_days < before.remember_days)
    {
        settings().update(values! { mark: secrets::mark()? }).await?;
        forget_beyond(now() + (i64::from(rules.remember_days) * 24).hours()).await?;
    }

    Ok((before, rules))
}

/// Forgets every browser that is remembered until after `latest`. Everybody who is sent a code waits for the settings' row,
/// which this is behind. So it waits for none that something else holds, such as a deletion of its person that goes on: the
/// whole save is given up then. Nor is that one left out, since nothing would take it away later.
async fn forget_beyond(latest: Timestamp) -> laravel::Result<()> {
    let longer = db::table(BROWSERS).filter(col("expires_at").gt(latest));
    let ids: Vec<i64> = match longer.lock_for_update().no_wait().pluck("id").await {
        // As an error, so that what was written before it goes too. The form says it.
        Err(error) if old::is_held(&error) => return Err(Invalid::form(IN_THE_WAY).into()),
        ids => ids?,
    };
    for some in ids.chunks(REMOVED_AT_A_TIME) {
        old::remove(BROWSERS, some.to_vec()).await?;
    }

    Ok(())
}

const IN_THE_WAY: &str = "Nothing was saved: something else is changing somebody who has a remembered browser, and isn't \
                          through yet. Try it again in a minute.";
/// How many rows one statement names.
const REMOVED_AT_A_TIME: usize = 1_000;

// ── Ways ────────────────────────────────────────────────────────────────────────────────────

/// What came of keeping a way somebody confirmed. With the [mark](people::both) they have from now on.
pub(crate) enum Kept {
    /// It is there now, and with it these backup codes when the person had none.
    New { codes: Vec<String>, mark: String },
    /// They had it, and its codes go to another address of their account from now on.
    Moved { mark: String },
    /// They have that way already.
    Already,
    /// The settings turned it off meanwhile.
    Off,
    /// They called it off, began another one or finished it already.
    CalledOff,
    /// They changed so much this hour that they are told of no more.
    TooMany,
}

/// A way somebody confirmed with a code.
pub(crate) struct Confirmed {
    pub(crate) method: String,
    /// An app's secret, encrypted.
    pub(crate) secret: Option<String>,
    /// Where a channel's codes go, when the person named it.
    pub(crate) address: Option<String>,
    /// The account's own address, when the code went there.
    pub(crate) proved: Option<String>,
    /// The step the app's code was of.
    pub(crate) last_step: Option<i64>,
    /// The set-up it was, by its name.
    pub(crate) begun: String,
}

/// Keeps a way that was just confirmed with a code. Inside the transaction of a change.
///
/// What is read behind the settings' row is read with a lock: on MySQL and MariaDB a plain read would
/// still see what was so when this change began, before whoever held the row in front of it.
pub(crate) async fn add(user: i64, way: Confirmed) -> laravel::Result<Kept> {
    let (rules, everyone) = hold_with_the_mark().await?;
    if !rules.allows(&way.method) {
        return Ok(Kept::Off);
    }
    let have: Vec<String> = theirs(METHODS, user).lock_for_update().pluck("method").await?;
    let has_it = have.contains(&way.method);
    if has_it && way.proved.is_none() {
        return Ok(Kept::Already);
    }
    if !people::finishes(user, &way.begun).await? {
        return Ok(Kept::CalledOff);
    }
    let May::Change(mut mark) = people::may_change(user).await? else {
        return Ok(Kept::TooMany);
    };
    if let Some(address) = &way.proved {
        people::proved(user, address).await?;
    }
    if have.is_empty() {
        theirs(BACKUPS, user).delete().await?;
    }
    // Nothing of an earlier time counts beside a first way: a browser remembered back then would never be asked for the
    // code that was just set up. Nor does a code that went to an address they left.
    if have.is_empty() || has_it {
        mark = trust_no_browser(user).await?;
    }
    let mark = people::both(everyone.as_deref(), Some(&mark));
    if has_it {
        return Ok(Kept::Moved { mark });
    }
    db::table(METHODS)
        .insert(values! {
            user_id: user,
            method: way.method,
            secret: way.secret,
            address: way.address,
            last_step: way.last_step,
            created_at: now(),
        })
        .await?;
    let unused: Vec<i64> = theirs(BACKUPS, user)
        .filter(col("used_at").is_null())
        .lock_for_update()
        .pluck("id")
        .await?;

    let codes = if unused.is_empty() {
        backup_codes(user).await?
    } else {
        Vec::new()
    };

    Ok(Kept::New { codes, mark })
}

/// What came of taking a way away.
pub(crate) enum Taken {
    Gone {
        /// The [mark](people::both) they have from now on.
        mark: String,
        /// Whether it was their last one.
        last: bool,
    },
    /// They have no such way.
    NotThere,
    /// It is their last one, and nothing shows that they would get a code without it.
    TheirLast,
    /// It is their last one, and the settings were changed since they were asked whether it may go.
    RulesChanged,
    TooMany,
}

/// Takes a way away, and with it every browser that is remembered and every session's pass: any of them may have come by a
/// code of that way. With the last one go the backup codes, which stand in for it. Inside the transaction of a change.
/// `last` says whether they may be left without one, as it was under the rules `seen`.
pub(crate) async fn remove(user: i64, method: &str, last: bool, seen: &Rules) -> laravel::Result<Taken> {
    let (rules, everyone) = hold_with_the_mark().await?;
    let have: Vec<String> = theirs(METHODS, user).lock_for_update().pluck("method").await?;
    if !have.iter().any(|one| one == method) {
        return Ok(Taken::NotThere);
    }
    let is_last = have.len() == 1;
    if is_last && !last {
        return Ok(Taken::TheirLast);
    }
    // A role of theirs may have been named a moment ago.
    if is_last && rules != *seen {
        return Ok(Taken::RulesChanged);
    }
    if let May::NotNow = people::may_change(user).await? {
        return Ok(Taken::TooMany);
    }
    theirs(METHODS, user).filter(col("method").eq(method)).delete().await?;
    // Whatever was begun was begun beside this way.
    people::calls_off(user).await?;
    if is_last {
        theirs(BACKUPS, user).delete().await?;
    }
    let mark = trust_no_browser(user).await?;

    Ok(Taken::Gone {
        mark: people::both(everyone.as_deref(), Some(&mark)),
        last: is_last,
    })
}

/// What there was about somebody, before all of it was removed.
pub(crate) struct Gone {
    /// A way, a backup code or a remembered browser: something of theirs to tell them about.
    pub(crate) set_up: bool,
    /// Whatever else is kept: codes that were sent to them, wrong ones they typed.
    pub(crate) left: bool,
}

/// Removes all there is about somebody. Every browser of theirs is asked for a code at its next sign-in, if one is
/// needed after it, and codes go to the address of their account as it is by then.
pub(crate) async fn reset(user: i64) -> laravel::Result<Gone> {
    let gone = forget(user).await?;
    people::ask_again(user).await?;

    Ok(gone)
}

/// Removes every row of somebody who is no more, inside a transaction.
pub(crate) async fn forget(user: i64) -> laravel::Result<Gone> {
    hold_unread().await?;
    // First, as in every change to more than one of a person's rows.
    let mut left = theirs(people::TABLE, user).delete().await?;
    let mut found = 0;
    for table in [METHODS, BACKUPS, BROWSERS] {
        found += theirs(table, user).delete().await?;
    }
    sent::hold_all(user).await?;
    left += theirs(CODES, user).delete().await?;
    left += theirs(tries::TABLE, user).delete().await?;

    Ok(Gone {
        set_up: found > 0,
        left: left > 0,
    })
}

/// Removes what there is about somebody inside the transaction that deletes them. That one is the application's, and
/// goes on for as long as it likes, so nothing is held here that anybody else needs: not the settings' row, which
/// everybody who is sent a code waits for, and not the place where MySQL and MariaDB look for somebody's rows, where
/// others' may belong. What is written about them until it is through is [`forget_the_rest`]'s to remove.
pub(crate) async fn goes_with(user: i64) -> laravel::Result<()> {
    for table in [people::TABLE, METHODS, BACKUPS, BROWSERS, CODES, tries::TABLE] {
        let ids = theirs(table, user).use_write_connection().pluck("id").await?;
        old::remove(table, ids).await?;
    }

    Ok(())
}

/// Removes what was written about somebody while they were being deleted, once that is through. Behind the settings'
/// row whatever was written is there to be seen, and whoever comes after it finds that the account is gone. `account`
/// is where it was: what somebody has who was added under the same key since stays theirs.
pub(crate) async fn forget_the_rest(user: i64, account: Builder) -> laravel::Result<()> {
    change_within(A_CHANGE_TAKES, async move {
        hold_unread().await?;
        let is_left = [METHODS, BACKUPS, BROWSERS, CODES, tries::TABLE]
            .into_iter()
            .fold(exists(theirs(people::TABLE, user)), |is_left, table| {
                is_left | exists(theirs(table, user))
            });
        if settings().filter(is_left).exists().await? && !account.use_write_connection().exists().await? {
            forget(user).await?;
        }

        Ok(())
    })
    .await
}

fn theirs(table: &str, user: i64) -> Builder {
    db::table(table).filter(col("user_id").eq(user))
}

/// Whether `code` is one the person's app shows now, and used for the first time: each step of
/// thirty seconds is good once, and none before it any more.
pub(crate) async fn uses_app_code(person: &Person, user: i64, state: &State, code: &str) -> laravel::Result<bool> {
    let Some(secret) = state.has(APP).and_then(|method| method.secret.as_deref()) else {
        return Ok(false);
    };
    let secret = laravel::crypt::decrypt_string(secret).map_err(|_| {
        laravel::Error::msg(
            "the secret of an authenticator app can't be decrypted: was APP_KEY changed without keeping the old one in \
             APP_PREVIOUS_KEYS?",
        )
    })?;
    let Some(step) = crate::totp::step(&secret, code, now())? else {
        return Ok(false);
    };
    // Of two requests with one code, one finds the row as it was.
    let unused = theirs(METHODS, user)
        .filter(col("method").eq(APP) & (col("last_step").is_null() | col("last_step").lt(step)))
        .filter(state.tries.still());
    let used = about(person, || unused.clone().update(values! { last_step: step })).await?;

    Ok(used == Some(1))
}

// ── Backup codes ────────────────────────────────────────────────────────────────────────────

/// New backup codes in the place of those there are. Inside a transaction.
async fn backup_codes(user: i64) -> laravel::Result<Vec<String>> {
    let keys = Keys::of_the_application()?;
    let codes = (0..BACKUP_CODES)
        .map(|_| secrets::backup_code())
        .collect::<laravel::Result<Vec<String>>>()?;
    let person = user.to_string();
    let rows: Vec<db::Values> = codes
        .iter()
        .filter_map(|code| secrets::plain_backup_code(code))
        .map(|code| values! { user_id: user, code_hash: keys.hash(&["backup", &person, &code]) })
        .collect();
    theirs(BACKUPS, user).delete().await?;
    db::table(BACKUPS).insert(rows).await?;

    Ok(codes)
}

/// What came of asking for new backup codes.
pub(crate) enum NewCodes {
    Made(Vec<String>),
    /// They have no way of their own that the codes would stand in for.
    NoWay,
    TooMany,
}

/// The same for somebody who asks for new ones. Inside the transaction of a change.
pub(crate) async fn new_backup_codes(user: i64) -> laravel::Result<NewCodes> {
    hold().await?;
    let have: Vec<i64> = theirs(METHODS, user).lock_for_update().pluck("id").await?;
    if have.is_empty() {
        return Ok(NewCodes::NoWay);
    }
    if let May::NotNow = people::may_change(user).await? {
        return Ok(NewCodes::TooMany);
    }

    backup_codes(user).await.map(NewCodes::Made)
}

/// Uses up a backup code, and says how many are left. `None` when it is none of theirs. Inside [`about`].
pub(crate) async fn uses_backup_code(user: i64, typed: &str) -> laravel::Result<Option<usize>> {
    let Some(code) = secrets::plain_backup_code(typed) else {
        return Ok(None);
    };
    let unused = theirs(BACKUPS, user).filter(col("used_at").is_null());
    let rows: Vec<(i64, String)> = unused
        .clone()
        .select(("id", "code_hash"))
        .use_write_connection()
        .get()
        .await?;
    let (keys, person) = (Keys::of_the_application()?, user.to_string());
    let parts = ["backup", person.as_str(), code.as_str()];
    // Every one is compared, whichever it is.
    let found = rows.iter().fold(
        None,
        |found, (id, hash)| {
            if keys.made(hash, &parts) { Some(*id) } else { found }
        },
    );
    let Some(id) = found else {
        return Ok(None);
    };
    let used = unused
        .filter(col("id").eq(id))
        .update(values! { used_at: now() })
        .await?;

    Ok((used == 1).then(|| rows.len() - 1))
}

// ── Remembered browsers ─────────────────────────────────────────────────────────────────────

/// Doesn't ask this browser for `days`, or for as long as the settings allow by now. Nothing is kept
/// for somebody who was deleted meanwhile: nobody would ever take it away.
pub(crate) async fn remember(person: &Person, user: i64, browser: &str, days: u16) -> laravel::Result<()> {
    about(person, || remembers(user, browser.to_owned(), days))
        .await
        .map(|_| ())
}

async fn remembers(user: i64, browser: String, days: u16) -> laravel::Result<()> {
    let days = days.min(hold().await?.remember_days);
    let now = now();
    theirs(BROWSERS, user)
        .filter(col("expires_at").le(now) | col("browser_hash").eq(browser.as_str()))
        .delete()
        .await?;
    if days > 0 {
        db::table(BROWSERS)
            .insert(values! {
                user_id: user,
                browser_hash: browser,
                expires_at: now + (i64::from(days) * 24).hours(),
            })
            .await?;
    }

    Ok(())
}

/// Every browser is asked at its next sign-in, one that "Remember Me" signs in again among them, and every session that is
/// open before it changes something. Gives the [mark](people::both) of the session that wished it.
pub(crate) async fn forget_browsers(user: i64) -> laravel::Result<String> {
    let (_, everyone) = hold_with_the_mark().await?;
    let mark = trust_no_browser(user).await?;

    Ok(people::both(everyone.as_deref(), Some(&mark)))
}

/// The same for whatever calls for it, behind the settings' row. Gives the person's own half of the mark.
async fn trust_no_browser(user: i64) -> laravel::Result<String> {
    theirs(BROWSERS, user).delete().await?;

    people::ask_again(user).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two that found each other in the way at the same moment don't both come back at the next one.
    #[test]
    fn whoever_finds_an_account_held_comes_back_at_uneven_times() {
        let waits: Vec<_> = (0..240)
            .map(|nth| again_after(Duration::from_micros(3_000 + nth)))
            .collect();

        assert_eq!(waits.iter().min(), Some(&40));
        assert_eq!(waits.iter().max(), Some(&159));
        assert!(waits.windows(2).all(|two| two[0] != two[1]));
    }
}
