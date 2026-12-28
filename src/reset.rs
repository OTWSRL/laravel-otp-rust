//! What takes everything about somebody away: `otp:reset`, for a person who can't get in and no
//! manager who can, and the end of their account.

use std::marker::PhantomData;

use laravel::console::{Command, Console, clap};
use laravel::db::{self, Builder, col};
use laravel::event::Event;
use laravel::model::Deleted;
use otwdesign_admin::{AdminUser, IntegerKey, Made, NotKnown, Person, by_mail, made_within};

use crate::email::{self, Change};
use crate::people;
use crate::store::{self, Gone};

/// Reset one person's two-step sign-in.
///
/// It takes away the ways they set up, their backup codes and their remembered browsers, as the
/// button on Edit User does, and tells them by email. They set it up again on their Profile. Whether
/// their role must use a code is not changed: then their codes go to their account's email address, also
/// when they set their password by a link that was mailed there.
#[derive(clap::Parser)]
#[command(name = "otp:reset")]
pub(crate) struct Reset<U: AdminUser> {
    /// The person's id in the users table, or the email address they sign in with.
    person: String,
    /// Reset them also when their codes go to another address than their account's: once they are reset, codes go to the
    /// account's. Ask them first which one is theirs.
    #[arg(long)]
    to_the_account: bool,
    #[arg(skip)]
    user: PhantomData<U>,
}

/// What came of it.
enum Did {
    Reset(Was),
    /// Nothing: codes go to one address, and would go to `email`, the account's.
    GoesElsewhere {
        goes: String,
        email: String,
    },
    /// They were deleted meanwhile.
    Gone,
}

impl<U: AdminUser> Command for Reset<U> {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let (id, user) = match find::<U>(&self.person).await? {
            Found::One(id, user) => (id, user),
            Found::None => {
                console.error("Nobody has that id or that email address. Nothing was changed.");
                return Ok(1);
            }
            Found::Several => {
                console
                    .error("More than one person has that email address. Name one by their id. Nothing was changed.");
                return Ok(1);
            }
        };
        let Some(user) = user else {
            return left_behind(id, console).await;
        };
        let (person, to_the_account) = (Person::of(&user).await?, self.to_the_account);
        let resets = async move |person: Person| {
            if !person.is_there().await? {
                return Ok(Did::Gone);
            }
            store::hold_unread().await?;
            // As the account has it while it is held. It may have been changed since it was looked for, and it is that
            // very change that is said here.
            let account = users::<U>()?.filter(col(U::META.key.name()).eq(id));
            let Some(user) = account.shared_lock().first::<U>().await? else {
                return Ok(Did::Gone);
            };
            let email = user.admin_email();
            if !to_the_account && let Some(goes) = goes_elsewhere(id, &email).await? {
                return Ok(Did::GoesElsewhere { goes, email });
            }

            reset(id, &email).await.map(Did::Reset)
        };
        let did = store::tried(|| made_within(store::A_CHANGE_TAKES, async |_| resets(person.clone()).await));
        let was_reset = |did: &Did, kept: Option<&'static str>| {
            if let Did::Reset(was) = did
                && was.is_something()
            {
                tracing::info!(
                    user = id,
                    kept,
                    "Two-step sign-in: somebody's was reset from the console"
                );
            }
        };
        let Some(did) = known(did.await?, was_reset, console)? else {
            return Ok(1);
        };
        let was = match did {
            Did::Reset(was) => was,
            Did::GoesElsewhere { goes, email } => {
                console.error(format!(
                    "Codes by email go to {} and not to the account's address, {email}: that one is new, and no code ever \
                     came back from it. A reset would send them there. Nothing was changed. Ask them which one is \
                     theirs, some other way than by either address. If it is the account's, run this again with \
                     --to-the-account. If it isn't, somebody else has changed it: put theirs back first.",
                    if goes.is_empty() { "no address" } else { &goes },
                ));
                return Ok(1);
            }
            Did::Gone => return left_behind(id, console).await,
        };
        if was.by_mail {
            console.info(
                "They set their password by a link in an email, so no code by email let them in. From now on it does: \
                 make sure that it was them who asked for the link.",
            );
        }
        if !was.is_something() {
            console.info(format!(
                "The user {id} has set up no two-step sign-in. There was nothing to reset."
            ));
            return Ok(0);
        }
        console.success(format!("The two-step sign-in of the user {id} was reset."));
        // Waited for, and not left behind as after a request: this process ends here.
        let mut told = true;
        for (to, change) in was.told() {
            told &= email::told(id, &to, &change).await;
        }
        if !told {
            console.warn(
                "The mail that tells them couldn't be sent, and the application's log says why. Tell them yourself.",
            );
        }

        Ok(0)
    }
}

/// Writes the lines of a change and gives what it made. `None` when the database didn't say whether it is kept: whoever
/// runs the command is told what to do then, since nobody is told by mail of a reset that may not have been made.
fn known<T>(
    made: Made<T>,
    lines: impl FnOnce(&T, Option<&'static str>),
    console: &mut Console,
) -> laravel::Result<Option<T>> {
    match made.said(lines) {
        Err(error) if error.is::<NotKnown>() => {
            console.error(
                "The database did not say whether this was made. Nobody was told of it by mail. Please run it again. If \
                 there is nothing to reset then, the first one was made: tell them yourself.",
            );

            Ok(None)
        }
        known => known.map(Some),
    }
}

/// For somebody who is gone, deleted past the application's model: only what this package kept of them is left.
async fn left_behind(id: i64, console: &mut Console) -> laravel::Result<u8> {
    let gone = made_within(store::A_CHANGE_TAKES, async move |_| store::forget(id).await).await?;
    let was_removed = |gone: &Gone, kept: Option<&'static str>| {
        if gone.set_up || gone.left {
            tracing::info!(
                user = id,
                kept,
                "Two-step sign-in: what was left of somebody was removed from the console"
            );
        }
    };
    let Some(gone) = known(gone, was_removed, console)? else {
        return Ok(1);
    };
    if gone.set_up || gone.left {
        console.success(format!("What was left of the user {id}, who is gone, was removed."));
        return Ok(0);
    }
    console.error("Nobody has that id or that email address. Nothing was changed.");

    Ok(1)
}

/// What there was before a reset.
pub(crate) struct Was {
    gone: Gone,
    /// Where codes by email went, when that was another address than their account's.
    codes_went_to: Option<String>,
    /// Whether their password was one that a mailed link set, so that no code by email was taken.
    by_mail: bool,
    email: String,
}

impl Was {
    /// Whether there was anything to reset.
    fn is_something(&self) -> bool {
        self.gone.set_up || self.codes_went_to.is_some() || self.by_mail
    }

    /// The mails that tell of it. Where their codes went to another address, both are told: the one before is the
    /// one that is known to be theirs.
    pub(crate) fn told(self) -> Vec<(String, Change)> {
        let Self {
            gone,
            codes_went_to,
            email,
            ..
        } = self;
        let before = codes_went_to.filter(|before| email::usable(before).is_some());
        let mut told: Vec<(String, Change)> = before
            .map(|before| (before, if gone.set_up { Change::Reset } else { Change::Moved }))
            .into_iter()
            .collect();
        if gone.set_up {
            told.push((email, Change::Reset));
        }

        told
    }
}

/// Resets somebody whose account has the address `email`. Inside a transaction, and whoever is to hear of it is
/// told once that is kept.
///
/// Whoever does this vouches for them, so a code by email counts again though their password came by
/// email too: else it would help nobody whose role must use a code.
pub(crate) async fn reset(user: i64, email: &str) -> laravel::Result<Was> {
    let codes_went_to = goes_elsewhere(user, email).await?;

    Ok(Was {
        gone: store::reset(user).await?,
        codes_went_to,
        by_mail: by_mail::forget(&user.to_string()).await?,
        email: email.to_owned(),
    })
}

/// Where somebody's codes by email go, when that is another address than their account's, `email`.
async fn goes_elsewhere(user: i64, email: &str) -> laravel::Result<Option<String>> {
    Ok(people::codes_go_to(user)
        .await?
        .filter(|goes| !people::same(goes, email)))
}

enum Found<U> {
    /// Their key, and themselves unless only what this package kept of them is left.
    One(i64, Option<U>),
    None,
    Several,
}

/// The users table itself, and not `admin_users`: whom the application leaves out there signs in as
/// well, and can be reset nowhere but here.
pub(crate) fn users<U: AdminUser>() -> laravel::Result<Builder> {
    let users = match U::META.connection {
        Some(connection) => db::connection(connection)?.table(U::META.table),
        None => db::table(U::META.table),
    };

    // The model's own columns, by name. PostgreSQL refuses a statement it has prepared for every column there is when one is
    // added, once on each connection.
    Ok(users.select(
        U::META
            .columns
            .iter()
            .map(|column| col(column.name))
            .collect::<Vec<_>>(),
    ))
}

async fn find<U: AdminUser>(named: &str) -> laravel::Result<Found<U>> {
    let named = named.trim();
    if let Some(key) = <U::Key as IntegerKey>::spelled(named) {
        let Ok(id) = named.parse() else {
            return Ok(Found::None);
        };
        return Ok(Found::One(id, users::<U>()?.filter(U::META.key.eq(key)).first().await?));
    }
    let Some(like) = U::admin_search(named).filter(|_| named.contains('@')) else {
        return Ok(Found::None);
    };
    let mut same: Vec<U> = users::<U>()?
        .filter(like)
        .get::<U>()
        .await?
        .into_iter()
        .filter(|user| people::same(&user.admin_email(), named))
        .collect();
    let Some(user) = same.pop() else {
        return Ok(Found::None);
    };
    if !same.is_empty() {
        return Ok(Found::Several);
    }

    Ok(match user.auth_id().to_string().parse() {
        Ok(id) => Found::One(id, Some(user)),
        Err(_) => Found::None,
    })
}

/// A user who is deleted leaves nothing here. It runs inside the transaction that deletes them, so
/// both happen or neither does, and [`goes_after`] once that is through.
pub(crate) async fn goes_with<U: AdminUser>(event: Event<Deleted<U>>) -> laravel::Result<()> {
    if let Ok(user) = event.model.auth_id().to_string().parse() {
        store::goes_with(user).await?;
    }

    Ok(())
}

/// What they did while they were being deleted goes as well. It is said when that can't be: nobody asks again, and
/// `otp:reset` with their id takes it away.
pub(crate) async fn goes_after<U: AdminUser>(event: Event<Deleted<U>>) -> laravel::Result<()> {
    let Ok(user) = event.model.auth_id().to_string().parse() else {
        return Ok(());
    };
    let account = users::<U>()?.filter(col(U::META.key.name()).eq(user));
    if let Err(error) = store::forget_the_rest(user, account).await {
        // Nothing fails for it: what the application does after the deletion is still to come.
        tracing::error!(
            user,
            reason = format!("{error:#}"),
            "Two-step sign-in: something may be left of somebody who was deleted. Run `otp:reset` with their id"
        );
    }

    Ok(())
}
