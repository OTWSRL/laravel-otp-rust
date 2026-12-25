//! A channel of the application's own: codes to a pager. It stands in for whatever a site has, a
//! text message or a chat, and shows all there is to adding one.

use otwdesign_admin::Field;
use otwdesign_otp::{Channel, Message};
use serde_json::json;

use crate::outbox;

pub struct Pager;

impl Channel for Pager {
    fn id(&self) -> &str {
        "pager"
    }

    fn label(&self) -> &str {
        "Pager"
    }

    fn asks_for(&self) -> Option<Field> {
        Some(
            Field::text("pager", "Pager number")
                .max(20)
                .help("Seven digits, as on the back of it."),
        )
    }

    /// One number however it is typed, so that the limits count it as one.
    fn address(&self, typed: &str) -> Result<String, String> {
        let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
        let plain = typed.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-');

        (plain && digits.len() == 7)
            .then_some(digits)
            .ok_or_else(|| "A pager's number has seven digits.".to_owned())
    }

    async fn send(&self, to: &str, message: &Message) -> laravel::Result<()> {
        outbox::write(&json!({ "by": "pager", "to": to, "text": message.text() }))
    }
}
