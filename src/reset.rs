//! What takes everything about somebody away: `otp:reset`, for a person who can't get in and no
//! manager who can, and the end of their account.

use std::marker::PhantomData;

use laravel::console::{Command, Console, clap};
use laravel::db;
use laravel::event::Event;
use laravel::model::Deleted;
use otwdesign_admin::{AdminUser, IntegerKey};

use crate::email::{self, Change};
use crate::store;

/// Reset one person's two-step sign-in.
///
/// It takes away the ways they set up, their backup codes and their remembered browsers, as the
/// button on Edit User does, and tells them by email. They set it up again on their Profile. Whether
/// their role must use a code is not changed: then their codes go to their email address.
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
        let to = user.map(|user| user.admin_email());
        let known = to.is_some();
        let gone = db::transaction(async move |_| {
            let gone = store::forget(id).await?;
            if let Some(to) = to.filter(|_| gone.set_up) {
                email::tell(id, to, Change::Reset).await?;
            }

            Ok(gone)
        })
        .await?;
        if gone.set_up || (gone.codes && !known) {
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

enum Found<U> {
    /// Their key, and themselves unless only what this package kept of them is left.
    One(i64, Option<U>),
    None,
    Several,
}

async fn find<U: AdminUser>(named: &str) -> laravel::Result<Found<U>> {
    let named = named.trim();
    if let Some(key) = <U::Key as IntegerKey>::spelled(named) {
        let Ok(id) = named.parse() else {
            return Ok(Found::None);
        };
        return Ok(Found::One(
            id,
            U::admin_users().filter(U::META.key.eq(key)).first().await?,
        ));
    }
    let Some(like) = U::admin_search(named).filter(|_| named.contains('@')) else {
        return Ok(Found::None);
    };
    let mut same: Vec<U> = U::admin_users()
        .filter(like)
        .get()
        .await?
        .into_iter()
        .filter(|user| user.admin_email().eq_ignore_ascii_case(named))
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
