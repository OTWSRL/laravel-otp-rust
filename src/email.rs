//! Email: the channel this package brings, and what people are told about their sign-in.

use laravel::config::mail::{Mail, MailerConfig};
use laravel::db;
use laravel::mail::{self, Message as Mailed};

use crate::channel::{Channel, Message, Purpose};
use crate::config;
use crate::names::EMAIL;
use crate::secrets::without;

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
        Ok(sends_mail(&laravel::config().mail))
    }

    /// Now, and not through the queue: whoever waits for a code has it when a worker would.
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
            .text(text);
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

/// Whether the application's mail goes to people. The `log` mailer, which a new application starts
/// with, writes each mail into the log: a code sent through it would be there for whoever reads
/// logs, and nowhere else.
fn sends_mail(mail: &Mail) -> bool {
    /// How deep a failover may name another. Nobody's does; it only has to end.
    const DEEPEST: usize = 8;

    fn sends(mail: &Mail, name: &str, deeper: usize) -> bool {
        match mail.mailers.get(name) {
            None | Some(MailerConfig::Log) => false,
            // One that falls back to the log would write the code there when the others fail.
            Some(MailerConfig::Failover(failover)) => {
                deeper > 0
                    && !failover.mailers.is_empty()
                    && failover.mailers.iter().all(|name| sends(mail, name, deeper - 1))
            }
            Some(_) => true,
        }
    }

    sends(mail, &mail.default, DEEPEST)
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
        if !sends_mail(&laravel::config().mail) {
            tracing::warn!(
                user,
                "Two-step sign-in: this site sends no mail, so nobody was told of a change to their sign-in"
            );
            return Ok(());
        }
        let queued = laravel::task::background(async move {
            let (subject, text) = change.words();
            let mailed = Mailed::new()
                .subject(format!("[{}] {subject}", config::site()))
                .text(text);
            if let Err(error) = mail::to(to.as_str()).queue(mailed).await {
                not_told(user, &without(&format!("{error:#}"), &[&to]));
            }

            Ok(())
        });
        if let Err(error) = queued {
            not_told(user, &format!("{error:#}"));
        }

        Ok(())
    })
    .await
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
    use laravel::config::mail::Resend;

    use super::*;

    fn mail(default: &str) -> Mail {
        let mut mail = Mail {
            default: default.to_owned(),
            ..Mail::default()
        };
        mail.add_mailer("resend", Resend::new("re_made_up"))
            .add_mailer("post", MailerConfig::custom("post"))
            .add_mailer("careful", MailerConfig::failover(["resend", "post"]))
            .add_mailer("careless", MailerConfig::failover(["resend", "log"]))
            .add_mailer("nested", MailerConfig::failover(["careful", "careless"]))
            .add_mailer("round", MailerConfig::failover(["round"]))
            .add_mailer("empty", MailerConfig::failover(Vec::<String>::new()));

        mail
    }

    #[test]
    fn a_code_goes_through_no_mailer_that_writes_it_to_the_log() {
        for (default, sends) in [
            ("log", false),
            ("resend", true),
            ("post", true),
            ("careful", true),
            ("careless", false),
            ("nested", false),
            ("round", false),
            ("empty", false),
            ("none of them", false),
        ] {
            assert_eq!(sends_mail(&mail(default)), sends, "{default}");
        }
    }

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
