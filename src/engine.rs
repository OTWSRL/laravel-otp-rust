//! Who is asked for a code, by which ways, and whether one is right.
//!
//! **Closed when in doubt.** A way somebody set up may be out of order, turned off in the settings, or
//! impossible to ask about. None of that means that their password is enough: they have another way, a
//! code by email, a backup code, or somebody who resets them. The password alone is enough for one kind
//! of person where a code is required: somebody whose role needs one, who never set anything up, on
//! a site that certainly sends no mail. Without that, naming a role would shut everybody out of a site
//! whose mail isn't set up yet.
//!
//! **A lost password opens nothing by itself.** Whoever reads somebody's mail can have a link to a new
//! password sent there, and would read the code as well: two steps, and one thing to have. So while a
//! password is one that such a link set, no code goes to the address of the account and none that went
//! there is taken, until the person signed in another way or somebody reset them. The admin says when
//! that is ([`Person::password_came_by_mail`]).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use laravel::time::ToSpan;
use otwdesign_admin::{Checked, Held, Person, Sending, Visit};

use crate::channel::{AnyChannel, Otp, Purpose};
use crate::email::{self, Change};
use crate::names::{APP, BACKUP, EMAIL};
use crate::sent::{self, Letter};
use crate::store::{self, State};
use crate::tries::Tries;
use crate::{config, people};

/// How long a channel has to say whether it can send, and all that are asked for one answer together,
/// in milliseconds. The admin gives the whole answer five seconds.
const READY_TAKES: u64 = 2_000;
const ALL_TAKE: u64 = 3_000;

pub(crate) const NOT_A_WAY: &str = "That way isn't available right now. Try another.";
const NOT_LOOKED_AT: &str =
    "Your account is being changed right now, so the code wasn't looked at. Try again in a minute.";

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

// ── Whether a channel can send ──────────────────────────────────────────────────────────────

/// What a channel says when it is asked whether it can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ready {
    Yes,
    /// Certainly not.
    No,
    /// It failed, or gave no answer in time.
    CantTell,
}

/// The time that is left to ask channels in, for one answer of this package's, and what they said.
pub(crate) struct Asking {
    until: Instant,
    said: BTreeMap<String, Ready>,
}

impl Asking {
    pub(crate) fn new() -> Self {
        Self {
            until: Instant::now() + Duration::from_millis(ALL_TAKE),
            said: BTreeMap::new(),
        }
    }

    pub(crate) async fn is_ready(&mut self, channel: &dyn AnyChannel) -> Ready {
        if let Some(said) = self.said.get(channel.id()) {
            return *said;
        }
        let left = self.until.saturating_duration_since(Instant::now());
        let takes = left.min(Duration::from_millis(READY_TAKES));
        let takes = i64::try_from(takes.as_millis()).unwrap_or(0).milliseconds();
        let answer = laravel::task::timeout(takes, channel.ready()).await;

        let said = match answer.and_then(|answer| answer) {
            Ok(true) => Ready::Yes,
            Ok(false) => Ready::No,
            Err(error) => {
                let channel = channel.id();
                tracing::error!(channel, %error, "Two-step sign-in: a channel couldn't say whether it can send");
                Ready::CantTell
            }
        };
        self.said.insert(channel.id().to_owned(), said);

        said
    }
}

// ── The ways ────────────────────────────────────────────────────────────────────────────────

/// A way somebody can pass right now.
pub(crate) enum Way {
    App,
    Channel {
        channel: Arc<dyn AnyChannel>,
        address: String,
    },
}

/// Where a code goes on `channel` for `person`: where they `named`, or to the address of their account
/// that a code proved last. `None` when there is none a code can go to.
pub(crate) fn address(channel: &dyn AnyChannel, person: &Person, state: &State, named: Option<&str>) -> Option<String> {
    match channel.asks_for() {
        None => channel
            .address(state.proved.as_deref().unwrap_or_else(|| person.email()))
            .ok(),
        Some(_) => named.map(str::to_owned),
    }
}

/// Which ways aren't offered to somebody now, and why.
#[derive(Debug, Default)]
pub(crate) struct Out {
    /// What those are called that don't work.
    broken: Vec<String>,
    /// Codes to the address of the account work and aren't taken: their password came there as well.
    pub(crate) mailed: bool,
}

impl Out {
    /// In words for the person.
    pub(crate) fn words(&self) -> Option<String> {
        let broken = (!self.broken.is_empty()).then(|| format!("Not available right now: {}.", self.broken.join(", ")));
        let mailed = self.mailed.then(|| MAILED.to_owned());

        match (broken, mailed) {
            (Some(broken), Some(mailed)) => Some(format!("{broken} {mailed}")),
            (one, other) => one.or(other),
        }
    }
}

/// Why no code by email is offered to somebody who set their password by a mailed link.
const MAILED: &str = "You set your password by a link in an email, so this time no code is sent there: it would prove \
                      nothing more.";

/// What a person set up themselves.
pub(crate) struct Own {
    /// The ways that work now: turned on in the settings, with something to send through. An app first,
    /// then the channels, a phone before an inbox.
    pub(crate) works: Vec<Way>,
    out: Out,
}

/// Whether a code on `channel` would show nothing more than the person's password did: it goes to the
/// address of their account, and so did the link that set the password. One statement, and only for
/// such a channel.
async fn shows_nothing_more(channel: &dyn AnyChannel, person: &Person) -> laravel::Result<bool> {
    Ok(channel.asks_for().is_none() && person.password_came_by_mail().await?)
}

pub(crate) async fn own(person: &Person, state: &State, asking: &mut Asking) -> laravel::Result<Own> {
    let mut own = Own {
        works: Vec::new(),
        out: Out::default(),
    };
    if state.methods.is_empty() {
        return Ok(own);
    }
    if state.has(APP).is_some() {
        if state.rules.allows(APP) {
            own.works.push(Way::App);
        } else {
            own.out.broken.push("your authenticator app".to_owned());
        }
    }
    if state.methods.iter().all(|method| method.id == APP) {
        return Ok(own);
    }
    for channel in registry().await?.channels() {
        let Some(method) = state.has(channel.id()) else {
            continue;
        };
        let address = address(&*channel, person, state, method.address.as_deref());
        let way = address.filter(|_| state.rules.allows(channel.id()));
        match way {
            Some(address) if asking.is_ready(&*channel).await == Ready::Yes => {
                if shows_nothing_more(&*channel, person).await? {
                    own.out.mailed = true;
                } else {
                    own.works.push(Way::Channel { channel, address });
                }
            }
            _ => own.out.broken.push(channel.label().to_owned()),
        }
    }

    Ok(own)
}

/// Whether one of the person's roles must use a code. Their roles are read only where any is named.
pub(crate) async fn must_use_a_code(person: &Person, state: &State) -> laravel::Result<bool> {
    let named = &state.rules.roles;

    Ok(!named.is_empty() && person.roles().await?.iter().any(|role| named.contains(role)))
}

/// Whether a code can go to the address of somebody's account.
enum ByEmail {
    Yes(Way),
    /// It can, and isn't taken: their password came there as well.
    Mailed,
    /// This site certainly sends nobody a code by email.
    NoMail,
    /// The account has no address, or had none until one was given to it that no code proved.
    NoAddress,
    CantTell,
}

async fn by_email(person: &Person, state: &State, asking: &mut Asking) -> laravel::Result<ByEmail> {
    let Some(channel) = registry().await?.find(EMAIL).filter(|_| state.rules.allows(EMAIL)) else {
        return Ok(ByEmail::NoMail);
    };
    let ready = asking.is_ready(&*channel).await;
    let Some(address) = address(&*channel, person, state, None) else {
        return Ok(ByEmail::of(ready, None));
    };
    if ready == Ready::Yes && shows_nothing_more(&*channel, person).await? {
        return Ok(ByEmail::Mailed);
    }

    Ok(ByEmail::of(ready, Some(Way::Channel { channel, address })))
}

impl ByEmail {
    fn of(ready: Ready, way: Option<Way>) -> Self {
        match (ready, way) {
            (Ready::No, _) => Self::NoMail,
            (Ready::CantTell, _) => Self::CantTell,
            (Ready::Yes, Some(way)) => Self::Yes(way),
            (Ready::Yes, None) => Self::NoAddress,
        }
    }
}

/// How a person stands at a sign-in.
pub(crate) enum Stand {
    /// Their password is enough. `required`: though a role of theirs must use a code.
    Free { required: bool },
    /// They type a code.
    Asked {
        /// The ways to get one, the best first. Without any, a backup code is the only one.
        ways: Vec<Way>,
        /// Whether the ways are of their own setting up.
        own: bool,
        out: Out,
    },
    /// They need a code and there is no way to get one. Why, and what they can do.
    Closed { why: String, mailed: bool },
}

/// What somebody can do whom nothing on the page helps. Whoever runs the server is named last: on a site
/// with one administrator, that is the way in.
pub(crate) const WHO_HELPS: &str = "Ask somebody who manages users to reset your two-step sign-in. Whoever runs the server can do it \
                         too, with the command otp:reset.";

pub(crate) async fn stand(person: &Person, state: &State) -> laravel::Result<Stand> {
    stand_with(person, state, &mut Asking::new()).await
}

/// The same with channels that were asked before.
pub(crate) async fn stand_with(person: &Person, state: &State, asking: &mut Asking) -> laravel::Result<Stand> {
    let own = own(person, state, asking).await?;
    if !own.works.is_empty() {
        return Ok(Stand::Asked {
            ways: own.works,
            own: true,
            out: own.out,
        });
    }
    let set_up = state.is_set_up();
    if !set_up && !must_use_a_code(person, state).await? {
        return Ok(Stand::Free { required: false });
    }
    let by_email = by_email(person, state, asking).await?;
    let stand = without_a_way_of_their_own(by_email, set_up, state.backups_left > 0, own.out);
    if let Stand::Closed { why, .. } = &stand {
        tracing::warn!(
            user = person.id(),
            why,
            "Two-step sign-in: somebody who needs a code can't get one and has no backup code, so they can't sign in. A \
             reset on Edit User or `otp:reset` lets them in"
        );
    }

    Ok(stand)
}

/// How somebody stands who needs a code while none of the ways they set up works, or who set none up.
///
/// One answer lets them in on their password: mail that certainly isn't sent, for somebody who never
/// set anything up. Whoever did is asked for a backup code or not let in, however certain that is, and
/// "I can't tell" is no "no" for anybody.
fn without_a_way_of_their_own(by_email: ByEmail, set_up: bool, has_backups: bool, mut out: Out) -> Stand {
    out.mailed |= matches!(by_email, ByEmail::Mailed);
    let mailed = out.mailed;
    let why = match by_email {
        ByEmail::Yes(email) => {
            return Stand::Asked {
                ways: vec![email],
                own: false,
                out,
            };
        }
        ByEmail::NoMail if !set_up => return Stand::Free { required: true },
        _ if has_backups => {
            return Stand::Asked {
                ways: Vec::new(),
                own: false,
                out,
            };
        }
        ByEmail::Mailed => {
            // Said once.
            out.mailed = false;
            "You sign in with a code, and it would go where the link to your new password went: whoever reads your mail \
             would have both, so it isn't enough this time."
        }
        ByEmail::NoAddress => "You sign in with a code, and there is no email address known to be yours to send it to.",
        ByEmail::NoMail => "You sign in with a code, and this site has no way to get you one now.",
        ByEmail::CantTell => "You sign in with a code, and none can be sent right now. Try again later.",
    };
    let out = out.words().map(|out| format!(" {out}")).unwrap_or_default();

    Stand::Closed {
        why: format!("{why}{out} {WHO_HELPS}"),
        mailed,
    }
}

// ── Sending and checking ────────────────────────────────────────────────────────────────────

/// The channel `way` and where it sends this person's codes for signing in. `None` when there is no
/// such way for them now.
async fn channel(person: &Person, state: &State, way: &str) -> laravel::Result<Option<(Arc<dyn AnyChannel>, String)>> {
    let Stand::Asked { ways, .. } = stand(person, state).await? else {
        return Ok(None);
    };

    Ok(ways.into_iter().find_map(|one| match one {
        Way::Channel { channel, address } if channel.id() == way => Some((channel, address)),
        _ => None,
    }))
}

/// Why no code is looked at now, after too many wrong ones.
fn too_many(tries: &Tries) -> Option<String> {
    let wait = tries.wait()?;
    let elsewhere = if tries.is_known() {
        ""
    } else {
        ", and so does a browser you signed in with before"
    };

    Some(format!(
        "Too many wrong codes. Codes are looked at again in {wait}. A backup code works now{elsewhere}."
    ))
}

/// Sends a code for signing in, or says why not.
pub(crate) async fn send(person: &Person, way: &str, visit: &Visit) -> laravel::Result<Sending> {
    let user = key(person)?;
    let state = store::state_to_send(user, Some(visit), Purpose::SignIn).await?;
    if let Some(why) = too_many(&state.tries) {
        return Ok(Sending::Refused(why));
    }
    let Some((channel, address)) = channel(person, &state, way).await? else {
        return Ok(Sending::Refused(NOT_A_WAY.to_owned()));
    };
    let letter = Letter {
        user,
        channel,
        address,
        purpose: Purpose::SignIn,
        known: state.tries.is_known(),
    };

    Ok(match sent::send(person, letter, &state.earlier).await? {
        Ok(()) => Sending::Sent,
        Err(refusal) => Sending::Refused(refusal.to_owned()),
    })
}

/// Whether `code` lets `person` in by `way`. A right one is used up.
///
/// While something else holds their account none is looked at, right or wrong. That is said, and is no try to anybody:
/// were it one, whoever types the right one again as the page says would be shut out for it.
pub(crate) async fn check(person: &Person, way: &str, code: &str, visit: &Visit) -> laravel::Result<Checked> {
    match judged(person, way, code, visit).await {
        Err(error) if error.is::<Held>() => {
            tracing::warn!(
                user = person.id(),
                "Two-step sign-in: a code wasn't looked at, because something else holds this person's account"
            );

            Ok(Checked::Refused(NOT_LOOKED_AT.to_owned()))
        }
        judged => judged,
    }
}

async fn judged(person: &Person, way: &str, code: &str, visit: &Visit) -> laravel::Result<Checked> {
    let user = key(person)?;
    if way == BACKUP {
        return Ok(backup(user, person.clone(), code.to_owned()).await?.into());
    }
    let state = store::state(user, Some(visit)).await?;
    if let Some(why) = too_many(&state.tries) {
        return Ok(Checked::Refused(why));
    }
    let right = if way == APP {
        state.rules.allows(APP) && store::uses_app_code(person, user, &state, code).await?
    } else {
        let Some((channel, address)) = channel(person, &state, way).await? else {
            return Ok(Checked::Refused(NOT_A_WAY.to_owned()));
        };
        let shows = proves_the_address(&*channel) && (!state.reached || state.proved.as_ref() != Some(&address));
        let letter = Letter {
            user,
            channel,
            address,
            purpose: Purpose::SignIn,
            known: state.tries.is_known(),
        };
        if shows {
            shows_the_address(person, &letter, code, &state.tries).await?
        } else {
            let redeems = || {
                let (letter, code, tries) = (letter.clone(), code.to_owned(), state.tries.clone());

                async move { sent::redeem(&letter, &code, Some(&tries)).await }
            };
            store::about(person, redeems).await?.unwrap_or_default()
        }
    };
    if !right {
        if state.tries.count(person).await? && people::is_told(person).await? {
            let to = people::inbox(state.proved, person.email());
            email::tell(user, to, Change::WrongCodes).await?;
        }
        return Ok(Checked::Wrong);
    }
    state.tries.forget(person).await;

    Ok(Checked::Right)
}

/// Whether a code that came back by `channel` shows that the mail of the account's address reaches the person.
/// Only one by email does. Another channel may send to the account as well and have the address in a form of its
/// service's: that says where a chat goes, and nothing of a mail.
pub(crate) fn proves_the_address(channel: &dyn AnyChannel) -> bool {
    channel.id() == EMAIL
}

/// The same as [`sent::redeem`], for the first code from an address, which is noted as theirs with it. Both are
/// one change: a manager who gives them another address at this moment ends the code or finds the note, and
/// the address before isn't theirs again.
async fn shows_the_address(person: &Person, letter: &Letter, code: &str, tries: &Tries) -> laravel::Result<bool> {
    let right = store::note(person, || {
        let (letter, code, tries) = (letter.clone(), code.to_owned(), tries.clone());

        async move {
            people::hold(letter.user).await?;
            let right = sent::redeem(&letter, &code, Some(&tries)).await?;
            if right {
                people::proved(letter.user, &letter.address).await?;
            }

            Ok(right)
        }
    });

    Ok(right.await?.unwrap_or_default())
}

/// Uses a backup code and tells its owner. It goes on when the browser hangs up: a code that was
/// used is one its owner hears of.
async fn backup(user: i64, person: Person, code: String) -> laravel::Result<bool> {
    laravel::task::spawn(async move {
        let uses = || {
            let code = code.clone();

            async move { store::uses_backup_code(user, &code).await }
        };
        let Some(left) = store::about(&person, uses).await?.flatten() else {
            return Ok(false);
        };
        let to = people::notices_go_to(user, person.email()).await?;
        email::tell(user, to, Change::BackupUsed(left)).await?;

        Ok(true)
    })
    .await?
}

/// Whether nobody is asked for a code, by the word of whoever runs the site.
pub(crate) fn switched_off() -> bool {
    config::disabled()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::Email;

    /// A channel that can't say whether it can send has not said no.
    #[test]
    fn only_a_certain_no_is_no_mail() {
        let way = || Some(Way::App);
        assert!(matches!(ByEmail::of(Ready::No, way()), ByEmail::NoMail));
        assert!(matches!(ByEmail::of(Ready::CantTell, way()), ByEmail::CantTell));
        assert!(matches!(ByEmail::of(Ready::CantTell, None), ByEmail::CantTell));
        assert!(matches!(ByEmail::of(Ready::Yes, way()), ByEmail::Yes(Way::App)));
        assert!(matches!(ByEmail::of(Ready::Yes, None), ByEmail::NoAddress));
    }

    /// Every way somebody can stand without one of their own that works.
    #[test]
    fn the_password_is_enough_for_nobody_who_set_something_up_or_whom_mail_may_reach() {
        let email = || {
            ByEmail::Yes(Way::Channel {
                channel: Arc::new(Email),
                address: "ada@example.com".to_owned(),
            })
        };
        for (set_up, has_backups) in [(false, false), (true, false), (true, true)] {
            let stand = without_a_way_of_their_own(email(), set_up, has_backups, Out::default());
            assert!(matches!(&stand, Stand::Asked { ways, own: false, .. } if ways.len() == 1));
            for (name, by_email) in [
                ("no mail", ByEmail::NoMail),
                ("no address", ByEmail::NoAddress),
                ("can't tell", ByEmail::CantTell),
                ("mailed", ByEmail::Mailed),
            ] {
                let pager = Out {
                    broken: vec!["Pager".to_owned()],
                    mailed: false,
                };
                let stand = without_a_way_of_their_own(by_email, set_up, has_backups, pager);
                let by_mail = name == "mailed";
                let found = match &stand {
                    Stand::Free { required } => {
                        assert!(required);
                        "let in"
                    }
                    Stand::Asked { ways, own, out } => {
                        assert!(ways.is_empty() && !own && out.mailed == by_mail);
                        assert!(out.words().is_some_and(|out| out.contains("Pager")));
                        "a backup code"
                    }
                    Stand::Closed { why, mailed } => {
                        assert_eq!(*mailed, by_mail);
                        for part in [
                            "Not available right now: Pager.",
                            "Ask somebody who manages users",
                            "otp:reset",
                        ] {
                            assert!(why.contains(part), "{why}");
                        }
                        "closed"
                    }
                };
                let expected = match (name, set_up, has_backups) {
                    ("no mail", false, _) => "let in",
                    (_, _, true) => "a backup code",
                    _ => "closed",
                };
                assert_eq!(found, expected, "{name}, set up: {set_up}, backup codes: {has_backups}");
            }
        }
    }
}
