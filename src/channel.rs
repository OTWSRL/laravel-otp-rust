//! The channels a code can be sent by. Email is one of them, added like every other.
//!
//! ```ignore
//! struct TextMessage;
//!
//! impl Channel for TextMessage {
//!     fn id(&self) -> &str {
//!         "sms"
//!     }
//!
//!     fn label(&self) -> &str {
//!         "Text message"
//!     }
//!
//!     fn asks_for(&self) -> Option<Field> {
//!         Some(Field::text("to", "Mobile number").help("With its country code, such as +39 333 123 4567."))
//!     }
//!
//!     fn address(&self, typed: &str) -> Result<String, String> {
//!         mobile_number(typed).ok_or_else(|| "Enter the number with its country code.".to_owned())
//!     }
//!
//!     async fn send(&self, to: &str, message: &Message) -> laravel::Result<()> {
//!         text(to, &message.text()).await
//!     }
//! }
//!
//! // In a provider's `register`, or the application's `with_services`:
//! app.otp().channel(TextMessage);
//! ```

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use laravel::container::Registrar;
use otwdesign_admin::Field;

use crate::names::{APP, BACKUP};

/// A way to send somebody a code. Register it with [`Otp::channel`].
///
/// The package does the rest: people set the channel up on their Profile, with a code sent there
/// first, and sign in with it; it is a box to tick on the settings screen; the codes are made,
/// limited, kept and judged as those sent by email are.
pub trait Channel: Send + Sync + 'static {
    /// The channel's name wherever it is stored: lowercase letters, digits and `_`, starting with a
    /// letter, 32 at most. No two channels have one.
    fn id(&self) -> &str;

    /// What people see: "Text message".
    fn label(&self) -> &str;

    /// The field in which a person types where their codes go. `None` sends them to the address of
    /// their account: the one a code by email proved to be theirs last, and until one did the one the account
    /// has when the code is sent. [`address`](Self::address) may give that a form of its service's, which is this
    /// channel's alone: a code that comes back from there proves nothing about anybody's mail.
    ///
    /// A channel without a field of its own is left out while the person's password is one that a link
    /// set which was mailed to that same address: whoever reads that mail would have both.
    fn asks_for(&self) -> Option<Field> {
        None
    }

    /// What was typed as the channel keeps it, and as it is given to [`send`](Self::send). Or why it is
    /// none, in words for the person.
    ///
    /// # Errors
    ///
    /// The message to show beside the field.
    fn address(&self, typed: &str) -> Result<String, String> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Err("Type where your codes should go.".to_owned());
        }

        Ok(typed.to_owned())
    }

    /// An address as the limits count it: always the same for one inbox or one phone, however it is
    /// written. Without this it is the address as it is kept.
    fn counted_as(&self, address: &str) -> String {
        address.to_owned()
    }

    /// An address as a page shows it: enough for its owner to know it by, and no more. It is shown
    /// to whoever typed the right password, and that may be somebody else.
    fn masked(&self, address: &str) -> String {
        masked(address)
    }

    /// Whether it can send now: its keys are there, its service is chosen. It is asked at the
    /// sign-in of everyone who set the channel up, so it has to be quick: no answer within two seconds
    /// is none. While it says no the channel is offered to nobody, and whoever set it up needs another
    /// way, a backup code or a manager. An error is no "no": say no only when it is certain, since a
    /// role that must use a code lets somebody who never set anything up in on their password while
    /// the email channel says no.
    fn ready(&self) -> impl Future<Output = laravel::Result<bool>> + Send {
        async { Ok(true) }
    }

    /// Sends the code, or fails with a reason for the log. It has fifteen seconds. A reason that
    /// quotes the address or the code has both taken out of it before it is written down.
    fn send(&self, to: &str, message: &Message) -> impl Future<Output = laravel::Result<()>> + Send;
}

/// `ada@example.com` as `a•••@example.com`, and anything else by its last three characters.
#[must_use]
pub fn masked(address: &str) -> String {
    if let Some((name, host)) = address.rsplit_once('@') {
        let first = name.chars().next().map(String::from).unwrap_or_default();
        return format!("{first}•••@{host}");
    }
    let length = address.chars().count();
    // Of a short one, three characters would be most of it.
    let shown: String = address.chars().skip(length.saturating_sub(3).max(length / 2)).collect();

    format!("•••{shown}")
}

/// What a code is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Purpose {
    /// Signing in.
    SignIn,
    /// Setting the channel up: whoever reads the code there has the address.
    SetUp,
}

impl Purpose {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::SignIn => "sign_in",
            Self::SetUp => "setup",
        }
    }
}

/// A code on its way to somebody, for a channel to word and send.
#[derive(Clone)]
pub struct Message {
    pub(crate) code: String,
    pub(crate) minutes: i64,
    pub(crate) site: String,
    pub(crate) purpose: Purpose,
}

/// What it is for, and nothing of the code.
impl fmt::Debug for Message {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Message")
            .field("purpose", &self.purpose)
            .field("minutes", &self.minutes)
            .finish_non_exhaustive()
    }
}

impl Message {
    /// The six digits.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// How many minutes it works for.
    #[must_use]
    pub const fn minutes(&self) -> i64 {
        self.minutes
    }

    /// The site's name, as the admin shows it.
    #[must_use]
    pub fn site(&self) -> &str {
        &self.site
    }

    /// What the code is for.
    #[must_use]
    pub const fn purpose(&self) -> Purpose {
        self.purpose
    }

    /// The whole message in one line, the code first, as a phone shows the start of one.
    #[must_use]
    pub fn text(&self) -> String {
        format!(
            "{} is your {} code. It works for {} minutes.",
            self.code, self.site, self.minutes
        )
    }
}

pub(crate) type Pending<'a, T> = Pin<Box<dyn Future<Output = laravel::Result<T>> + Send + 'a>>;

/// A [`Channel`] behind a pointer.
pub(crate) trait AnyChannel: Send + Sync {
    fn id(&self) -> &str;
    fn label(&self) -> &str;
    fn asks_for(&self) -> Option<Field>;
    fn address(&self, typed: &str) -> Result<String, String>;
    fn counted_as(&self, address: &str) -> String;
    fn masked(&self, address: &str) -> String;
    fn ready(&self) -> Pending<'_, bool>;
    fn send<'a>(&'a self, to: &'a str, message: &'a Message) -> Pending<'a, ()>;
}

impl<C: Channel> AnyChannel for C {
    fn id(&self) -> &str {
        Channel::id(self)
    }

    fn label(&self) -> &str {
        Channel::label(self)
    }

    fn asks_for(&self) -> Option<Field> {
        Channel::asks_for(self)
    }

    fn address(&self, typed: &str) -> Result<String, String> {
        Channel::address(self, typed)
    }

    fn counted_as(&self, address: &str) -> String {
        Channel::counted_as(self, address)
    }

    fn masked(&self, address: &str) -> String {
        Channel::masked(self, address)
    }

    fn ready(&self) -> Pending<'_, bool> {
        Box::pin(Channel::ready(self))
    }

    fn send<'a>(&'a self, to: &'a str, message: &'a Message) -> Pending<'a, ()> {
        Box::pin(Channel::send(self, to, message))
    }
}

/// The registry of two-step sign-in. Reach it with [`RegistersOtp::otp`] inside a provider's
/// `register` or the application's `with_services`.
#[derive(Default)]
pub struct Otp {
    channels: Vec<Arc<dyn AnyChannel>>,
}

impl fmt::Debug for Otp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<&str> = self.channels.iter().map(|channel| channel.id()).collect();

        formatter.debug_struct("Otp").field("channels", &ids).finish()
    }
}

impl Otp {
    /// Adds a channel. With two of one [id](Channel::id) the application doesn't start, and says
    /// which two.
    pub fn channel(&mut self, channel: impl Channel) -> &mut Self {
        self.channels.push(Arc::new(channel));
        self
    }

    /// The channels, those a person names an address for first: what a stolen password alone is
    /// least likely to reach, a phone before an inbox.
    pub(crate) fn channels(&self) -> Vec<Arc<dyn AnyChannel>> {
        let mut channels = self.channels.clone();
        channels.sort_by_key(|channel| channel.asks_for().is_none());

        channels
    }

    pub(crate) fn find(&self, id: &str) -> Option<Arc<dyn AnyChannel>> {
        self.channels.iter().find(|channel| channel.id() == id).cloned()
    }

    /// What is wrong with the channels that were added, in words for the developer.
    pub(crate) fn problem(&self) -> Option<String> {
        for (nth, channel) in self.channels.iter().enumerate() {
            let id = channel.id();
            if !is_id(id) {
                return Some(format!(
                    "the channel `{}` has the id `{id}`: an id is lowercase letters, digits and `_`, starts with a \
                     letter and has 32 characters at most",
                    channel.label()
                ));
            }
            if [APP, BACKUP].contains(&id) {
                return Some(format!(
                    "the channel `{}` has the id `{id}`, which is this package's own way to sign in",
                    channel.label()
                ));
            }
            if let Some(other) = self.channels[..nth].iter().find(|other| other.id() == id) {
                return Some(format!(
                    "the channels `{}` and `{}` both have the id `{id}`: remove one of them",
                    other.label(),
                    channel.label()
                ));
            }
        }

        None
    }
}

fn is_id(id: &str) -> bool {
    id.len() <= 32
        && id.starts_with(|first: char| first.is_ascii_lowercase())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Gives a provider's `register` and the application's `with_services` the registry of two-step
/// sign-in: `app.otp()`.
pub trait RegistersOtp {
    /// The registry.
    fn otp(&mut self) -> &mut Otp;
}

impl RegistersOtp for Registrar {
    fn otp(&mut self) -> &mut Otp {
        self.builder()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Named(&'static str, &'static str, bool);

    impl Channel for Named {
        fn id(&self) -> &str {
            self.0
        }

        fn label(&self) -> &str {
            self.1
        }

        fn asks_for(&self) -> Option<Field> {
            self.2.then(|| Field::text("to", "To"))
        }

        async fn send(&self, _: &str, _: &Message) -> laravel::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_address_is_shown_by_a_letter_or_its_end() {
        assert_eq!(masked("ada@example.com"), "a•••@example.com");
        assert_eq!(masked("\"a@b\"@example.com"), "\"•••@example.com");
        assert_eq!(masked("@example.com"), "•••@example.com");
        assert_eq!(masked("+393331234567"), "•••567");
        assert_eq!(masked("1234"), "•••34");
        assert_eq!(masked("12"), "•••2");
        assert_eq!(masked(""), "•••");
    }

    #[test]
    fn two_channels_of_one_id_are_named_both() {
        let mut otp = Otp::default();
        otp.channel(Named("sms", "Text message", true))
            .channel(Named("sms", "Pigeon", true));

        assert_eq!(
            otp.problem().unwrap(),
            "the channels `Text message` and `Pigeon` both have the id `sms`: remove one of them"
        );
    }

    #[test]
    fn an_id_is_a_plain_name_of_its_own() {
        for id in ["", "Sms", "1st", "a-b", "a b", "app", "backup", &"a".repeat(33)] {
            let mut otp = Otp::default();
            otp.channel(Named(String::from(id).leak(), "One", false));
            assert!(otp.problem().is_some(), "{id}");
        }
    }

    #[test]
    fn a_phone_comes_before_an_inbox() {
        let mut otp = Otp::default();
        otp.channel(Named("email", "Email", false))
            .channel(Named("sms", "Text message", true))
            .channel(Named("letter", "Letter", true));
        let ids: Vec<String> = otp.channels().iter().map(|one| one.id().to_owned()).collect();

        assert_eq!(ids, ["sms", "letter", "email"]);
    }

    #[test]
    fn a_message_quoted_in_a_log_says_no_code() {
        let message = Message {
            code: "123456".to_owned(),
            minutes: 10,
            site: "Acme".to_owned(),
            purpose: Purpose::SignIn,
        };

        assert!(!format!("{message:?}").contains("123456"));
        assert_eq!(message.text(), "123456 is your Acme code. It works for 10 minutes.");
    }
}
