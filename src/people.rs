//! What there is about a person beside their ways: the address a code proved, the marks that end what
//! browsers remember, the set-up they began, and how often they changed something.
//!
//! **Codes go where a code proved to be theirs.** The address of an account is the application's, and
//! many let a signed-in person change it on a page that asks for no code. If codes went wherever
//! the account says, whoever has the password would have them sent to themselves. So a code goes
//! to the address the last right one went to, until the person proves another on their Profile
//! or somebody who manages users sets one.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use laravel::db::{self, IntoUpdates, Values, col, values};
use laravel::event::Event;
use laravel::model::Updated;
use laravel::time::{Timestamp, ToSpan};
use otwdesign_admin::{AdminUser, EmailChangedByManager, Held, Person, change_within};

use crate::channel::Channel;
use crate::email::{self, Change, Email};
use crate::store::{self, now};
use crate::{engine, reset, secrets, sent};

pub(crate) const TABLE: &str = "otp_people";

/// How many changes of their own that they are told of by mail somebody makes in an hour.
const CHANGES: i64 = 10;
/// How often somebody is told that wrong codes are typed after their password, in hours.
const TOLD_EVERY: i64 = 24;
/// How many people's addresses are read and noted at a time.
const PAGE: usize = 500;

fn row(user: i64) -> db::Builder {
    db::table(TABLE).filter(col("user_id").eq(user))
}

/// Writes `updates` to the person's row, which `new` is when there is none yet.
async fn write(new: Values, updates: impl IntoUpdates + Send) -> laravel::Result<()> {
    db::table(TABLE).upsert(new, ["user_id"], updates).await?;

    Ok(())
}

/// Takes the person's row until the transaction ends, and makes it when there is none.
///
/// Of a person's rows it is the first a change takes, behind that of the settings or without it: a change of the
/// application's own to their address has it already when the admin says who made it.
pub(crate) async fn hold(user: i64) -> laravel::Result<()> {
    write(values! { user_id: user }, ["user_id"]).await
}

/// Notes that a code that went to `address` came back.
pub(crate) async fn proved(user: i64, address: &str) -> laravel::Result<()> {
    write(
        values! { user_id: user, address: address, reached: true },
        ["address", "reached"],
    )
    .await
}

/// From now on every browser of theirs is asked for a code at its next sign-in, whatever it remembers, and every session
/// that typed one is asked again. Gives their own half of the [mark](mark) they have by it.
pub(crate) async fn ask_again(user: i64) -> laravel::Result<String> {
    let mark = secrets::mark()?;
    write(values! { user_id: user, mark: &mark }, ["mark"]).await?;

    Ok(mark)
}

/// Notes a set-up that begins, and names it. One that was begun before can't be finished any more. Behind their account.
pub(crate) async fn begins(user: i64) -> laravel::Result<String> {
    let name = secrets::mark()?;
    store::hold_unread().await?;
    write(values! { user_id: user, begun: &name }, ["begun"]).await?;

    Ok(name)
}

/// The set-up they began is called off.
pub(crate) async fn calls_off(user: i64) -> laravel::Result<()> {
    row(user).update(values! { begun: None::<String> }).await?;

    Ok(())
}

/// Finishes the set-up named `name`: `false` when it isn't the one they began last, or was finished
/// or called off. Of two that arrive together, one finishes it.
pub(crate) async fn finishes(user: i64, name: &str) -> laravel::Result<bool> {
    let begun = row(user).filter(col("begun").eq(name));

    Ok(begun.update(values! { begun: None::<String> }).await? == 1)
}

/// Whether somebody may make another change of their own.
pub(crate) enum May {
    /// They may, and this is their own half of the [mark](mark) they have before it.
    Change(String),
    /// They made too many this hour.
    NotNow,
}

/// Counts a change of their own that they are told of by mail, or says that there were too many this
/// hour. The change is refused then: were only the mail left out, a flood of changes would hide the
/// one that matters. Behind the settings' row.
pub(crate) async fn may_change(user: i64) -> laravel::Result<May> {
    let (now, hour) = (now(), 1.hour());
    let counted: Option<(i64, Option<Timestamp>, Option<String>)> = row(user)
        .select(("changes", "changes_from", "mark"))
        .lock_for_update()
        .first()
        .await?;
    let (changes, from, mark) = counted.unwrap_or_default();
    let (changes, from) = match from {
        Some(from) if from > now - hour => (changes, from),
        _ => (0, now),
    };
    if changes >= CHANGES {
        return Ok(May::NotNow);
    }
    write(
        values! { user_id: user, changes: changes + 1, changes_from: from },
        ["changes", "changes_from"],
    )
    .await?;

    Ok(May::Change(mark.unwrap_or_default()))
}

/// Whether it is time to tell them of wrong codes, asked once a day at most: of two requests that
/// ask at once, one is told yes. While something else holds their account it isn't, and the next wrong one asks again.
pub(crate) async fn is_told(person: &Person) -> laravel::Result<bool> {
    let user = engine::key(person)?;
    match store::note(person, || is_time_to_tell(user)).await {
        Err(error) if error.is::<Held>() => Ok(false),
        told => Ok(told? == Some(true)),
    }
}

async fn is_time_to_tell(user: i64) -> laravel::Result<bool> {
    let now = now();
    db::table(TABLE).insert_or_ignore(values! { user_id: user }).await?;
    let told = row(user)
        .filter(col("told_at").is_null() | col("told_at").le(now - TOLD_EVERY.hours()))
        .update(values! { told_at: now });

    Ok(told.await? == 1)
}

/// Where the notices about their sign-in go: to the address a code proved, when it is another than
/// the account's by now.
pub(crate) async fn notices_go_to(user: i64, account: &str) -> laravel::Result<String> {
    Ok(inbox(codes_go_to(user).await?, account))
}

/// The address a code proved last, or the one they had when the account's was changed before any did.
pub(crate) async fn codes_go_to(user: i64) -> laravel::Result<Option<String>> {
    let proved: Option<Option<String>> = row(user).use_write_connection().value("address").await?;

    Ok(proved.flatten())
}

/// The address a code proved, unless it is none, or the account's.
pub(crate) fn inbox(proved: Option<String>, account: &str) -> String {
    proved
        .filter(|proved| email::usable(proved).is_some())
        .unwrap_or_else(|| account.to_owned())
}

/// The two texts that make up a person's mark: see [`SignInStep::mark`](otwdesign_admin::SignInStep::mark). `everyone`'s is
/// another one when the settings remember browsers for fewer days, and `theirs` when they have every browser asked again.
pub(crate) fn both(everyone: Option<&str>, theirs: Option<&str>) -> String {
    format!("{}|{}", everyone.unwrap_or_default(), theirs.unwrap_or_default())
}

/// A query that finds a row while a session that typed a code under `mark` is asked for no other: while the person's own
/// half is what it was. The settings' half is about what browsers remember, which is no reason to doubt a session that is
/// open: with it whoever saves fewer days would send everybody on the site to the code page.
pub(crate) fn has_the_mark(user: i64, mark: &str) -> db::Builder {
    match mark.split_once('|') {
        Some((_, "")) => {
            // Nobody asked anything of theirs again so far. There may be no row of theirs, so it is the settings' that is found.
            db::table(crate::rules::TABLE)
                .filter(col("id").eq(crate::rules::ROW) & !db::exists(row(user).filter(col("mark").is_not_null())))
        }
        Some((_, theirs)) => row(user).filter(col("mark").eq(theirs)),
        // None that this package gave.
        None => row(user).filter(col("id").is_null()),
    }
}

/// The mark as it is now.
pub(crate) async fn mark(user: i64) -> laravel::Result<String> {
    let marks: Vec<(Option<String>, Option<String>)> = db::table(crate::rules::TABLE)
        .left_join(TABLE, col(format!("{TABLE}.user_id")).eq(user))
        .filter(col(format!("{}.id", crate::rules::TABLE)).eq(crate::rules::ROW))
        .select((
            col(format!("{}.mark", crate::rules::TABLE)).alias("everyone"),
            col(format!("{TABLE}.mark")).alias("theirs"),
        ))
        .use_write_connection()
        .get()
        .await?;
    let (everyone, theirs) = marks
        .into_iter()
        .next()
        .ok_or_else(|| laravel::Error::msg(store::NO_SETTINGS))?;

    Ok(both(everyone.as_deref(), theirs.as_deref()))
}

/// Notes the address of everybody who holds one of `roles`, where none is noted yet: a role was named that
/// must use a code. Nobody has proved an address by then, and the one they have today is a better guess
/// than whatever it is changed to before their first code.
///
/// It is done once the rule is kept, a page of them at a time and each page in a change of its own: a rule that
/// was refused notes nobody, and one for many people holds up nobody. From the moment it is kept a change
/// through the model is noted as it happens ([`address_changed`]).
///
/// Whoever something of the application's holds at that moment may be given another address by it, so they are left for
/// the end, and tried for a while ([`note_those_held`]).
pub(crate) async fn note_addresses<U: AdminUser>(roles: Vec<String>) -> laravel::Result<()> {
    if roles.is_empty() {
        return Ok(());
    }
    let mut held = Vec::new();
    let mut after = None::<String>;
    loop {
        let page = Person::holding::<U>(&roles, after.as_deref(), PAGE as u64).await?;
        let is_last = page.len() < PAGE;
        after = page.last().map(|last| last.id().to_owned());
        held.extend(noted::<U>(page).await);
        if is_last {
            break;
        }
    }
    if held.is_empty() {
        return Ok(());
    }

    // Work of its own. What follows a save of the settings has that one's leave to hold a connection until it is
    // through, and with few connections nobody could save their profile meanwhile.
    note_later::<U>(held, Instant::now(), None)
}

/// How long those who weren't to be had are tried, and how long after each time.
const HELD_TRIED_FOR: Duration = Duration::from_secs(10);
const HELD_TRIED_EVERY_MS: i64 = 500;

/// Notes those of `held` in a moment, who weren't to be had, and tries it for ten seconds from `since` on. It has a
/// connection for as long as it writes and none in between. Each time is a task of its own: an application that is told to
/// stop waits for one of them and begins no other. Those after the `first` begin in its span, and not each in the one
/// before.
fn note_later<U: AdminUser>(held: Vec<Person>, since: Instant, first: Option<tracing::Span>) -> laravel::Result<()> {
    let many = held.len();
    let span = first.clone().unwrap_or_else(tracing::Span::none);
    let begun = span.in_scope(|| {
        laravel::task::background(async move {
            let first = first.unwrap_or_else(tracing::Span::current);
            laravel::task::sleep(HELD_TRIED_EVERY_MS.milliseconds()).await;
            let mut still = Vec::new();
            for some in held.chunks(PAGE) {
                still.extend(noted::<U>(some.to_vec()).await);
            }
            if still.is_empty() {
                return Ok(());
            }
            if since.elapsed() >= HELD_TRIED_FOR {
                return Err(laravel::Error::msg(not_noted(still.len())));
            }

            note_later::<U>(still, since, Some(first))
        })
    });

    begun.map_err(|error| error.context(not_noted(many)))
}

fn not_noted(many: usize) -> String {
    format!(
        "Two-step sign-in: a role must use a code now, and the address of {many} of its people isn't noted, because \
         something else holds their accounts. Until they signed in with a code, or the settings are saved again, their \
         codes go where their account says"
    )
}

/// Notes the address of each of `people` who has none noted, and gives those who weren't to be had.
async fn noted<U: AdminUser>(people: Vec<Person>) -> Vec<Person> {
    let some = people.clone();
    let notes = change_within(store::A_CHANGE_TAKES, async move { note_these::<U>(&some).await });
    match notes.await {
        Ok(held) => {
            let is_held = |person: &Person| engine::key(person).is_ok_and(|user| held.contains(&user));

            people.into_iter().filter(is_held).collect()
        }
        // The database may have ended it for another's sake.
        Err(error) => {
            tracing::warn!(%error, "Two-step sign-in: addresses are noted again, which weren't at first");

            people
        }
    }
}

/// The same inside the change, and by their keys. It waits for nobody whose account something else holds, and holds the
/// accounts of the others first: none of them is deleted without this being removed as well, or is given another address.
///
/// The address is the one their account has while it is held. The one it had when `people` were read may have been
/// changed since, and it is no longer theirs when somebody who manages users changed it.
async fn note_these<U: AdminUser>(people: &[Person]) -> laravel::Result<Vec<i64>> {
    let mut held: BTreeSet<i64> = people.iter().map(engine::key).collect::<laravel::Result<_>>()?;
    let key = U::META.key.name();
    let accounts = reset::users::<U>()?.filter(col(key).is_in(held.iter().copied().collect::<Vec<_>>()));
    let there: Vec<U> = accounts.clone().shared_lock().skip_locked().get().await?;
    let mut there: BTreeMap<i64, String> = there
        .iter()
        .filter_map(|user| Some((user.auth_id().to_string().parse().ok()?, user.admin_email())))
        .collect();
    held.retain(|user| !there.contains_key(user));
    if !held.is_empty() {
        // Whoever is gone is left out as well.
        let are: Vec<i64> = accounts.use_write_connection().pluck(key).await?;
        held.retain(|user| are.contains(user));
    }

    let theirs = db::table(TABLE).filter(col("user_id").is_in(there.keys().copied().collect::<Vec<_>>()));
    let has_one = theirs
        .clone()
        .filter(col("address").is_not_null())
        .use_write_connection();
    for user in has_one.pluck::<i64>("user_id").await? {
        there.remove(&user);
    }
    if !there.is_empty() {
        let new = there
            .iter()
            .map(|(user, address)| values! { user_id: *user, address: address });
        db::table(TABLE).insert_or_ignore(new.collect::<Vec<Values>>()).await?;
        // Those who had a row, and no address in it. A code may prove one in this moment, and that one stays.
        let empty = theirs.filter(col("address").is_null()).use_write_connection();
        for user in empty.pluck::<i64>("user_id").await? {
            let empty = row(user).filter(col("address").is_null());
            empty.update(values! { address: there.get(&user) }).await?;
        }
    }

    Ok(held.into_iter().collect())
}

/// Forgets the address that was noted of somebody who signs in with their password alone, once their
/// account has another: while nothing is protected, what the account says is as good. Were it kept, their
/// codes would go to an address of long ago when a role of theirs is named.
///
/// It is for the next sign-in when something else holds their account, and when the admin asks inside a change of
/// theirs, where this can't have one of its own: nothing of this one hangs on it.
pub(crate) async fn needs_none(person: &Person, state: &store::State) -> laravel::Result<()> {
    if !has_an_old_one(person, state) || db::in_transaction()? {
        return Ok(());
    }
    match store::about_now(person, forgets_the_address(engine::key(person)?)).await {
        Err(error) if error.is::<Held>() => Ok(()),
        done => done.map(drop),
    }
}

fn has_an_old_one(person: &Person, state: &store::State) -> bool {
    state
        .proved
        .as_ref()
        .is_some_and(|proved| !same(proved, person.email()))
}

async fn forgets_the_address(user: i64) -> laravel::Result<()> {
    row(user)
        .update(values! { address: None::<String>, reached: false, given: false })
        .await
        .map(drop)
}

/// Whether two addresses are one inbox.
pub(crate) fn same(one: &str, other: &str) -> bool {
    Email.counted_as(one.trim()) == Email.counted_as(other.trim())
}

/// The application changed somebody's address. Where that person has something a code protects and no
/// code proved an address of theirs yet, the one they had is where their codes go on going. It runs
/// inside whatever changed it.
///
/// When they had none a code can go to, that is kept too, and no code goes anywhere: who gives an
/// account its first address on a page that asks for no code has shown a password and nothing more.
///
/// It hears of what is changed through the model, in a column that holds the address as text. A
/// change made in the database itself, or through a query, tells nobody.
pub(crate) async fn address_changed<U: AdminUser>(event: Event<Updated<U>>) -> laravel::Result<()> {
    let now_is = event.model.admin_email();
    // Which column it is in is the application's to know. It is one that changed, and holds it.
    let before = event
        .changes
        .iter()
        .find(|change| text(&change.new).is_some_and(|new| same(new, &now_is)))
        .map(|change| text(&change.old).unwrap_or_default());
    let Some(before) = before.filter(|before| !same(before, &now_is)) else {
        return Ok(());
    };
    let person = Person::of(&event.model).await?;
    let user = engine::key(&person)?;
    let state = store::state(user, None).await?;
    if !state.is_set_up() && !engine::must_use_a_code(&person, &state).await? {
        // Their password is enough, so what was noted while it wasn't is held on to no longer.
        return if has_an_old_one(&person, &state) {
            forgets_the_address(user).await
        } else {
            Ok(())
        };
    }
    if state.proved.is_some() {
        return Ok(());
    }
    // The framework tells of a change to an account that is gone as well. The row, where it is there, is held by
    // this change already; and only a read that holds it sees a deletion that this change began before.
    let account = reset::users::<U>()?.filter(col(U::META.key.name()).eq(user));
    let there: Option<i64> = account.lock_for_update().value(U::META.key.name()).await?;
    if there.is_none() {
        return Ok(());
    }

    // That transaction is the application's, and goes on for as long as it likes. MySQL and MariaDB lock the place behind
    // a row that an upsert finds, and the place of one that an update doesn't find: others' may belong in either.
    if !row(user).use_write_connection().exists().await? {
        db::table(TABLE).insert_or_ignore(values! { user_id: user }).await?;
    }
    row(user).update(values! { address: before }).await?;

    Ok(())
}

fn text<'a>(value: &'a db::Value<'_>) -> Option<&'a str> {
    match value {
        db::Value::Text(text) => text.as_deref(),
        _ => None,
    }
}

/// Somebody who manages users gave a person another address. Their codes go there from now on: whoever
/// does that could reset the person as well. Nothing that was sent to the address before, and no set-up that
/// was begun with it, can be finished after this: it would make that one theirs again.
///
/// The address they went to is told, unless a manager gave them that one as well and no code ever came back
/// from it. Else whoever has a manager's session could have a mail sent to any address, as often as they like.
pub(crate) async fn address_given<U: AdminUser>(event: Event<EmailChangedByManager<U>>) -> laravel::Result<()> {
    let Ok(user) = event.user.auth_id().to_string().parse() else {
        return Ok(());
    };
    hold(user).await?;
    let (before, reached, given): (Option<String>, bool, bool) = row(user)
        .select(("address", "reached", "given"))
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("the row of somebody was removed while it was held"))?;
    row(user)
        .update(values! { address: None::<String>, reached: false, given: true, begun: None::<String> })
        .await?;
    sent::end_all(user).await?;
    let Some(before) = before.filter(|before| email::usable(before).is_some()) else {
        return Ok(());
    };
    if (given && !reached) || same(&before, &event.email) {
        return Ok(());
    }

    email::tell(user, before, Change::Moved).await
}
