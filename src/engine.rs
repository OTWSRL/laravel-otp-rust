//! Who is asked for a code, by which ways, and whether one is right.

use otwdesign_admin::Person;

use crate::channel::{AnyChannel, Otp, Purpose};
use crate::names::{APP, BACKUP, EMAIL};
use crate::sent::{self, Letter};
use crate::store::{self, State};
use crate::{config, email};

/// The person's key, as these tables hold it.
///
/// # Errors
///
/// Fails for a key that is no integer of 64 bits, which the admin has none of.
pub(crate) fn key(person: &Person) -> laravel::Result<i64> {
    person.id().parse().map_err(|_| {
        laravel::Error::msg("two-step sign-in keeps people by a whole number, and this person's key is none")
    })
}

pub(crate) async fn registry() -> laravel::Result<laravel::container::Inject<Otp>> {
    laravel::resolve::<Otp>().await
}

/// A way somebody can pass right now.
pub(crate) enum Way {
    App,
    Channel {
        channel: std::sync::Arc<dyn AnyChannel>,
        address: String,
    },
}

/// Where a code goes on `channel` for `person`, who has `named` an address for it or not.
pub(crate) fn address(channel: &dyn AnyChannel, person: &Person, named: Option<&str>) -> Option<String> {
    match channel.asks_for() {
        None => channel.address(person.email()).ok(),
        Some(_) => named.map(str::to_owned),
    }
}

/// The ways `person` set up themselves that work now: turned on in the settings, with something to
/// send through. An app first, then the channels, a phone before an inbox.
///
/// # Errors
///
/// Fails when a channel can't say whether it can send and nothing else of theirs works: that is no
/// "they have no way", which would let them in. Beside a way that works it is left out.
pub(crate) async fn own(person: &Person, state: &State) -> laravel::Result<Vec<Way>> {
    let has = |id: &str| state.methods.iter().find(|method| method.id == id);
    let mut ways = Vec::new();
    if state.rules.allows(APP) && has(APP).is_some() {
        ways.push(Way::App);
    }
    if state.methods.iter().all(|method| method.id == APP) {
        return Ok(ways);
    }
    let mut failed = None;
    for channel in registry().await?.channels() {
        let Some(method) = has(channel.id()).filter(|_| state.rules.allows(channel.id())) else {
            continue;
        };
        let Some(address) = address(&*channel, person, method.address.as_deref()) else {
            continue;
        };
        match channel.ready().await {
            Ok(true) => ways.push(Way::Channel { channel, address }),
            Ok(false) => {}
            Err(error) => {
                let channel = channel.id();
                tracing::error!(channel, %error, "Two-step sign-in: a channel couldn't say whether it can send");
                failed = Some(error);
            }
        }
    }

    match failed {
        Some(error) if ways.is_empty() => Err(error),
        _ => Ok(ways),
    }
}

/// What a role that must use a code means for somebody with no way of their own that works.
pub(crate) enum Required {
    /// None of their roles is named.
    No,
    /// One is, and their codes go to the address of their account.
    ByEmail(Way),
    /// One is, and no mail can be sent: they get in with the password alone. Asking for a code
    /// that can't arrive would lock everyone out at once, whoever could mend it included.
    ButNoMail,
}

/// Whether one of the person's roles must use a code. Their roles are read only where any is named.
pub(crate) async fn required(person: &Person, state: &State) -> laravel::Result<Required> {
    if state.rules.roles.is_empty()
        || !person
            .roles()
            .await?
            .iter()
            .any(|role| state.rules.roles.contains(role))
    {
        return Ok(Required::No);
    }
    let Some(channel) = registry().await?.find(EMAIL).filter(|_| state.rules.allows(EMAIL)) else {
        return Ok(Required::ButNoMail);
    };
    let Some(address) = address(&*channel, person, None) else {
        return Ok(Required::ButNoMail);
    };
    if !channel.ready().await? {
        return Ok(Required::ButNoMail);
    }

    Ok(Required::ByEmail(Way::Channel { channel, address }))
}

/// The ways `person` can pass now, and whether they are ones they set up themselves.
///
/// Without one, and with none required, the password is enough.
pub(crate) async fn ways(person: &Person, state: &State) -> laravel::Result<(Vec<Way>, bool)> {
    let own = own(person, state).await?;
    if !own.is_empty() {
        return Ok((own, true));
    }
    match required(person, state).await? {
        Required::ByEmail(email) => return Ok((vec![email], false)),
        Required::ButNoMail => tracing::warn!(
            user = person.id(),
            "Two-step sign-in: this person's role must use a code, they have no way of their own that works, and this \
             site can't send them one by email, so their password alone let them in"
        ),
        Required::No if !state.methods.is_empty() => tracing::warn!(
            user = person.id(),
            "Two-step sign-in: this person set up a way to get codes and none of theirs works on this site now, so \
             their password alone let them in"
        ),
        Required::No => {}
    }

    Ok((Vec::new(), false))
}

/// The channel `way` and where it sends this person's codes for signing in. `None` when there is no
/// such way for them now.
async fn channel(
    person: &Person,
    state: &State,
    way: &str,
) -> laravel::Result<Option<(std::sync::Arc<dyn AnyChannel>, String)>> {
    let (ways, _) = ways(person, state).await?;

    Ok(ways.into_iter().find_map(|one| match one {
        Way::Channel { channel, address } if channel.id() == way => Some((channel, address)),
        _ => None,
    }))
}

/// Sends a code for signing in. `Err` is a refusal, in words for the person.
pub(crate) async fn send(person: &Person, way: &str) -> laravel::Result<Result<(), &'static str>> {
    let user = key(person)?;
    let state = store::state(user, None).await?;
    let Some((channel, address)) = channel(person, &state, way).await? else {
        return Ok(Err("That way isn't available right now. Try another."));
    };

    sent::send(Letter {
        user,
        channel: &*channel,
        address: &address,
        purpose: Purpose::SignIn,
    })
    .await
}

/// Whether `code` lets `person` in by `way`. A right one is used up.
pub(crate) async fn check(person: &Person, way: &str, code: &str) -> laravel::Result<bool> {
    let user = key(person)?;
    if way == BACKUP {
        return backup(user, person.email().to_owned(), code.to_owned()).await;
    }
    let state = store::state(user, None).await?;
    if way == APP {
        return Ok(state.rules.allows(APP) && store::uses_app_code(user, &state, code).await?);
    }
    let Some((channel, address)) = channel(person, &state, way).await? else {
        return Ok(false);
    };
    let letter = Letter {
        user,
        channel: &*channel,
        address: &address,
        purpose: Purpose::SignIn,
    };

    sent::redeem(&letter, code).await
}

/// Uses a backup code and tells its owner. It goes on when the browser hangs up: a code that was
/// used is one its owner hears of.
async fn backup(user: i64, email: String, code: String) -> laravel::Result<bool> {
    laravel::task::spawn(async move {
        let Some(left) = store::uses_backup_code(user, &code).await? else {
            return Ok(false);
        };
        email::tell(user, email, email::Change::BackupUsed(left)).await?;

        Ok(true)
    })
    .await?
}

/// Whether nobody is asked for a code, by the word of whoever runs the site.
pub(crate) fn switched_off() -> bool {
    config::disabled()
}
