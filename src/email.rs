//! Email: the channel this package brings, and what people are told about their sign-in.

use laravel::db;
use laravel::mail::{self, Message as Mailed};
use otwdesign_admin::mail::{Awaited, Line, Private, Reach, check_of, reaches_people};

use crate::channel::{Channel, Message, Purpose};
use crate::config;
use crate::names::EMAIL;
use crate::secrets::without;

/// The line of mails in which these words stand. Whoever types wrong codes for somebody's account must not hold back the
/// word of it by filling a form of the site that sends mail.
pub(crate) const NOTICES: &str = "otp.notices";

/// Codes by email, to the address of the account, through the application's own mail.
pub(crate) struct Email;

impl Channel for Email {
    fn id(&self) -> &str {
        EMAIL
    }

    fn label(&self) -> &str {
        "Email"
    }

    /// As the account has it: which letters are the same is for the service that has the inbox.
    fn address(&self, typed: &str) -> Result<String, String> {
        usable(typed).ok_or_else(|| "Your account has no email address a code can go to.".to_owned())
    }

    /// The size of a plain letter tells no two inboxes apart. Of any other letter it may.
    fn counted_as(&self, address: &str) -> String {
        address.to_ascii_lowercase()
    }

    async fn ready(&self) -> laravel::Result<bool> {
        check_of(&laravel::config().mail.default).await
    }

    /// Now, and not through the queue: whoever waits for a code has it when a worker would. The mail is
    /// private: whatever keeps a log of the site's mails may not keep a code. And it goes before others where a
    /// mailer has to choose: nobody has one sent who hasn't given the password.
    async fn send(&self, to: &str, message: &Message) -> laravel::Result<()> {
        let (subject, if_not_you) = match message.purpose() {
            Purpose::SignIn => (
                "Your sign-in code",
                "If you didn't just sign in, someone else has your password: change it now.",
            ),
            _ => ("Your code", "If you didn't ask for it, ignore this email."),
        };
        let text = format!(
            "Your code is {}.\n\nIt works for {} minutes.\n{if_not_you}",
            message.code(),
            message.minutes()
        );
        let mailed = Mailed::new()
            .subject(format!("[{}] {subject}", message.site()))
            .text(text)
            .with(Private)
            .with(Awaited);
        mail::to(to).send(mailed).await?;

        Ok(())
    }
}

/// The address in `text`, when mail can go to one.
pub(crate) fn usable(text: &str) -> Option<String> {
    let address = text.trim();
    let (name, host) = address.split_once('@')?;

    (!name.is_empty() && !host.is_empty()).then(|| address.to_owned())
}

/// A change to somebody's sign-in that they are told about: it may be somebody else's doing.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// A way was set up, by what it is called.
    Added(String),
    Removed(String),
    /// A backup code was used, and how many are left.
    BackupUsed(usize),
    NewBackupCodes,
    /// Codes for the account's address go to another one from now on.
    Moved,
    /// Wrong codes in a row, after the right password.
    WrongCodes,
    Reset,
}

const IF_NOT_YOU: &str = "If this wasn't you, change your password now and check your account.";

impl Change {
    /// The subject and the text.
    fn words(&self) -> (&'static str, String) {
        match self {
            Self::Added(way) => (
                "Two-step sign-in: a way was added",
                format!("{way} was set up for signing in to your account. {IF_NOT_YOU}"),
            ),
            Self::Removed(way) => (
                "Two-step sign-in: a way was removed",
                format!("{way} was removed from your account's sign-in. {IF_NOT_YOU}"),
            ),
            Self::BackupUsed(left) => (
                "A backup code was used to sign in",
                format!("One of your backup codes was just used to sign in. You have {left} left. {IF_NOT_YOU}"),
            ),
            Self::NewBackupCodes => (
                "New backup codes were made",
                format!("New backup codes were made for your account; the old ones no longer work. {IF_NOT_YOU}"),
            ),
            Self::Moved => (
                "Your sign-in codes go to another address",
                format!("Codes for signing in to your account are no longer sent to this address. {IF_NOT_YOU}"),
            ),
            Self::WrongCodes => (
                "Somebody typed wrong codes for your account",
                "Somebody signed in with your password and typed several wrong codes. They didn't get in. If this wasn't \
                 you, they know your password: change it now."
                    .to_owned(),
            ),
            Self::Reset => (
                "Your two-step sign-in was reset",
                format!(
                    "Your two-step sign-in was reset: the ways you had to get codes, your backup codes and your \
                     remembered browsers are gone. Set it up again from your profile. {IF_NOT_YOU}"
                ),
            ),
        }
    }
}

/// Tells whoever has the address `to` of a change to their sign-in, through the application's queue.
///
/// Inside a transaction it waits for the commit, and is dropped with a change that wasn't kept. It
/// never undoes one: the change is made and the person sees it, so a mail that can't be queued is
/// said in the log, by the person's id and without the address.
///
/// Nobody waits for it: on the `sync` queue the mail goes out while it is queued, and a slow mail
/// service would hold the change's place, which everybody's changes share.
pub(crate) async fn tell(user: i64, to: String, change: Change) -> laravel::Result<()> {
    db::after_commit(async move || {
        let queued = laravel::task::background(async move {
            told(user, &to, &change).await;

            Ok(())
        });
        if let Err(error) = queued {
            not_told(user, &format!("{error:#}"));
        }

        Ok(())
    })
    .await
}

/// Tells them now, and says whether the mail is on its way: handed to the queue, or sent where the queue does it
/// at once. Why it isn't is in the log.
pub(crate) async fn told(user: i64, to: &str, change: &Change) -> bool {
    // One that can't be told may arrive, so it is sent.
    if reaches_people().await == Reach::Nobody {
        tracing::warn!(
            user,
            "Two-step sign-in: this site's mail reaches nobody now, so nobody was told of a change to their sign-in"
        );
        return false;
    }
    let (subject, text) = change.words();
    let mailed = Mailed::new()
        .subject(format!("[{}] {subject}", config::site()))
        .text(text)
        .with(Line::of(NOTICES));
    let mut queued = mail::to(to).queue(mailed);
    if let Some(queue) = config::queue() {
        queued = queued.on_queue(queue);
    }
    let queued = queued.await;
    if let Err(error) = &queued {
        not_told(user, &without(&format!("{error:#}"), &[to]));
    }

    queued.is_ok()
}

fn not_told(user: i64, error: &str) {
    tracing::error!(
        user,
        error,
        "Two-step sign-in: the mail about a change to somebody's sign-in couldn't be queued"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_sent_to_as_it_is_and_counted_as_one() {
        assert_eq!(Email.address(" Ada@Example.COM ").unwrap(), "Ada@Example.COM");
        assert_eq!(Email.counted_as("Ada@Example.COM"), "ada@example.com");
        // The Kelvin sign is another letter than a K, and another inbox.
        assert_ne!(
            Email.counted_as("\u{212A}im@example.com"),
            Email.counted_as("kim@example.com")
        );
        for none in ["", "ada", "@example.com", "ada@"] {
            assert!(Email.address(none).is_err(), "{none}");
        }
    }
}
