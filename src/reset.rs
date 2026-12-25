//! What takes everything about somebody away: `otp:reset`, for a person who can't get in and no
//! manager who can, and the end of their account.

use std::marker::PhantomData;

use laravel::console::{Command, Console, clap};
use laravel::db::{self, Builder};
use laravel::event::Event;
use laravel::model::Deleted;
use otwdesign_admin::{AdminUser, IntegerKey, by_mail};

use crate::email::{self, Change};
use crate::store::{self, Gone};
use crate::{channel, people};

/// Reset one person's two-step sign-in.
///
/// It takes away the ways they set up, their backup codes and their remembered browsers, as the
/// button on Edit User does, and tells them by email. They set it up again on their Profile. Whether
/// their role must use a code is not changed: then their codes go to their email address, also when
/// they set their password by a link that was mailed there.
#[derive(clap::Parser)]
#[command(name = "otp:reset")]
pub(crate) struct Reset<U: AdminUser> {
    /// The person's id in the users table, or the email address they sign in with.
    person: String,
    #[arg(skip)]
    user: PhantomData<U>,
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
        let email = user.map(|user| user.admin_email());
        let known = email.is_some();
        let now_is = email.clone();
        let Was {
            gone,
            codes_went_to,
            by_mail,
        } = db::transaction(async move |_| match email {
            Some(email) => reset(id, &email).await,
            // Nobody is there to be told, or to keep a row for.
            None => Ok(Was {
                gone: store::forget(id).await?,
                codes_went_to: None,
                by_mail: false,
            }),
        })
        .await?;
        if let (Some(before), Some(now_is)) = (&codes_went_to, &now_is) {
            console.warn(format!(
                "Codes by email went to {} until now, and go to the account's address, {}, from now on. No code ever came \
                 back from that one: make sure that it is theirs.",
                if before.is_empty() { "no address".to_owned() } else { channel::masked(before) },
                channel::masked(now_is)
            ));
        }
        if by_mail {
            console.info(
                "They set their password by a link in an email, so no code by email let them in. From now on it does: make sure \
                 that it was them who asked for the link.",
            );
        }
        if gone.set_up || codes_went_to.is_some() || by_mail || (gone.left && !known) {
            tracing::info!(user = id, "Two-step sign-in: somebody's was reset from the console");
            console.success(format!("The two-step sign-in of the user {id} was reset."));
        } else if known {
            console.info(format!(
                "The user {id} has set up no two-step sign-in. There was nothing to reset."
            ));
        } else {
            console.error("Nobody has that id or that email address. Nothing was changed.");
            return Ok(1);
        }

        Ok(0)
    }
}

/// What there was before a reset.
pub(crate) struct Was {
    gone: Gone,
    /// Where codes by email went, when that was another address than their account's.
    codes_went_to: Option<String>,
    /// Whether their password was one that a mailed link set, so that no code by email was taken.
    by_mail: bool,
}

/// Resets somebody whose account has the address `email`, and tells them. Inside a transaction.
///
/// Where their codes went to another address, both are told: the one before is the one that is known
/// to be theirs.
///
/// Whoever does this vouches for them, so a code by email counts again though their password came by
/// email too: else it would help nobody whose role must use a code.
pub(crate) async fn reset(user: i64, email: &str) -> laravel::Result<Was> {
    let before = people::codes_go_to(user).await?;
    let gone = store::reset(user).await?;
    let by_mail = by_mail::forget(&user.to_string()).await?;
    let codes_went_to = before.filter(|before| !people::same(before, email));
    if let Some(before) = codes_went_to.as_ref().filter(|before| email::usable(before).is_some()) {
        let change = if gone.set_up { Change::Reset } else { Change::Moved };
        email::tell(user, before.clone(), change).await?;
    }
    if gone.set_up {
        email::tell(user, email.to_owned(), Change::Reset).await?;
    }

    Ok(Was {
        gone,
        codes_went_to,
        by_mail,
    })
}

enum Found<U> {
    /// Their key, and themselves unless only what this package kept of them is left.
    One(i64, Option<U>),
    None,
    Several,
}

/// The users table itself, and not `admin_users`: whom the application leaves out there signs in as
/// well, and can be reset nowhere but here.
fn users<U: AdminUser>() -> laravel::Result<Builder> {
    Ok(match U::META.connection {
        Some(connection) => db::connection(connection)?.table(U::META.table),
        None => db::table(U::META.table),
    })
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
/// both happen or neither does.
pub(crate) async fn goes_with<U: AdminUser>(event: Event<Deleted<U>>) -> laravel::Result<()> {
    if let Ok(user) = event.model.auth_id().to_string().parse() {
        store::forget(user).await?;
    }

    Ok(())
}
