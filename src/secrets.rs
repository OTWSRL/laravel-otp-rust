//! Codes and what is kept of them. A code that was sent, and a backup code, is kept as a hash that
//! only this application can make: it is keyed with the application's key, so a copy of the
//! database alone doesn't give a six-digit code away to whoever tries all of them.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// How many backup codes a person gets.
pub(crate) const BACKUP_CODES: usize = 10;
/// How long one is.
const BACKUP_LENGTH: usize = 10;
/// Letters and digits that can't be taken for one another when they were written down by hand.
const BACKUP_LETTERS: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
/// Said in front of what is hashed, so that nothing else the application's key signs is one of
/// these.
const CONTEXT: &str = "two-step sign-in";

pub(crate) fn bytes<const N: usize>() -> laravel::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|error| laravel::Error::msg(format!("the operating system gave no random bytes: {error}")))?;

    Ok(bytes)
}

/// Six digits, each number of them as likely as the next.
pub(crate) fn six_digits() -> laravel::Result<String> {
    /// The largest multiple of a million a draw can be under.
    const LIMIT: u32 = u32::MAX - u32::MAX % 1_000_000;

    loop {
        let drawn = u32::from_le_bytes(bytes()?);
        if drawn < LIMIT {
            return Ok(format!("{:06}", drawn % 1_000_000));
        }
    }
}

/// A random text nobody guesses, which only has to be another one each time.
pub(crate) fn mark() -> laravel::Result<String> {
    Ok(bytes::<16>()?.iter().fold(String::with_capacity(32), |mut hex, byte| {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
        hex
    }))
}

/// A backup code, as it is read out: `abcde-fghjk`.
pub(crate) fn backup_code() -> laravel::Result<String> {
    /// The largest multiple of 31 in a byte.
    const LIMIT: u8 = 248;

    let mut code = String::with_capacity(BACKUP_LENGTH + 1);
    while code.len() <= BACKUP_LENGTH {
        for byte in bytes::<16>()?.into_iter().filter(|byte| *byte < LIMIT) {
            if code.len() == BACKUP_LENGTH / 2 {
                code.push('-');
            }
            if code.len() <= BACKUP_LENGTH {
                code.push(char::from(BACKUP_LETTERS[usize::from(byte) % BACKUP_LETTERS.len()]));
            }
        }
    }

    Ok(code)
}

/// What was typed for a backup code, however it was written: capitals, spaces, with or without the
/// dash. `None` when it is none.
pub(crate) fn plain_backup_code(typed: &str) -> Option<String> {
    let plain: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();

    (plain.len() == BACKUP_LENGTH && plain.bytes().all(|byte| BACKUP_LETTERS.contains(&byte))).then_some(plain)
}

/// Whether two hashes are one, in the same time whatever they are.
pub(crate) fn same(one: &str, other: &str) -> bool {
    bool::from(one.as_bytes().ct_eq(other.as_bytes()))
}

/// The hashes this application makes. The first key makes them; the ones it had before are still
/// good for what was hashed with them, as they are for what it encrypted.
pub(crate) struct Keys(Vec<String>);

impl Keys {
    /// The application's own.
    ///
    /// # Errors
    ///
    /// Fails without an `APP_KEY`.
    pub(crate) fn of_the_application() -> laravel::Result<Self> {
        let app = &laravel::config().app;
        let Some(key) = app.key.clone().filter(|key| !key.is_empty()) else {
            return Err(laravel::Error::msg(
                "two-step sign-in needs the application's key: set APP_KEY, as `key:generate` does",
            ));
        };

        Ok(Self(
            std::iter::once(key).chain(app.previous_keys.iter().cloned()).collect(),
        ))
    }

    /// The hash of `parts`, which can't run into one another.
    pub(crate) fn hash(&self, parts: &[&str]) -> String {
        hashed(&self.0[0], parts)
    }

    /// Whether `hash` is the hash of `parts`, made with this key or one before it.
    pub(crate) fn made(&self, hash: &str, parts: &[&str]) -> bool {
        self.0
            .iter()
            .fold(false, |made, key| made | same(hash, &hashed(key, parts)))
    }
}

fn hashed(key: &str, parts: &[&str]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("a key of any length makes a hash");
    for part in std::iter::once(&CONTEXT).chain(parts) {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part.as_bytes());
    }

    mac.finalize()
        .into_bytes()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// `text` without `secrets`, for the log. A service quotes what it was sent in its own spelling: in
/// a URL, in capitals, a number without its plus or in groups. All of those are taken out.
pub(crate) fn without(text: &str, secrets: &[&str]) -> String {
    let mut text = text.to_owned();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        let digits: String = secret.chars().filter(char::is_ascii_digit).collect();
        // Few digits are part of many a text that is no address.
        if digits.len() >= 6 && !secret.contains(char::is_alphabetic) {
            text = without_digits(&text, &digits);
        }
        for spelled in [(*secret).to_owned(), percent_encoded(secret)] {
            text = without_letters(&text, &spelled);
        }
    }

    text
}

fn percent_encoded(text: &str) -> String {
    text.bytes()
        .fold(String::with_capacity(text.len()), |mut encoded, byte| {
            use std::fmt::Write as _;
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                encoded.push(char::from(byte));
            } else {
                let _ = write!(encoded, "%{byte:02X}");
            }
            encoded
        })
}

/// Takes `secret` out wherever it stands, in capitals or not.
fn without_letters(text: &str, secret: &str) -> String {
    // The same length in bytes: only plain letters change.
    let (low, wanted) = (text.to_ascii_lowercase(), secret.to_ascii_lowercase());
    let (mut left, mut from) = (String::with_capacity(text.len()), 0);
    while let Some(at) = low[from..].find(&wanted) {
        left.push_str(&text[from..from + at]);
        left.push('…');
        from += at + wanted.len();
    }
    left.push_str(&text[from..]);

    left
}

/// Takes `digits` out wherever they stand one after the other, with what groups them or without.
fn without_digits(text: &str, digits: &str) -> String {
    let mut left = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let mut wanted = digits.chars().peekable();
        let mut end = 0;
        for (at, letter) in rest.char_indices() {
            match wanted.peek() {
                Some(digit) if letter == *digit => {
                    wanted.next();
                    end = at + letter.len_utf8();
                }
                Some(_) if at > 0 && " -.()/\u{a0}".contains(letter) => {}
                _ => break,
            }
        }
        if wanted.peek().is_none() {
            left.push('…');
            rest = &rest[end..];
        } else {
            left.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }

    left
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn a_code_is_six_digits_and_not_always_the_same() {
        let codes: BTreeSet<String> = (0..200).map(|_| six_digits().unwrap()).collect();

        assert!(codes.len() > 190);
        assert!(
            codes
                .iter()
                .all(|code| code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()))
        );
    }

    #[test]
    fn a_backup_code_is_read_back_however_it_was_written() {
        for _ in 0..200 {
            let code = backup_code().unwrap();
            assert_eq!(code.len(), 11, "{code}");
            assert_eq!(code.find('-'), Some(5));
            let plain = code.replace('-', "");
            for typed in [
                code.clone(),
                plain.clone(),
                code.to_uppercase(),
                format!(" {} {} ", &plain[..5], &plain[5..]),
            ] {
                assert_eq!(plain_backup_code(&typed).as_ref(), Some(&plain));
            }
        }
    }

    #[test]
    fn what_is_no_backup_code_is_none() {
        for typed in ["", "abcde", "abcde-fghj", "abcde-fghjkm", "abcde-fghj0", "abcde-fghjé"] {
            assert_eq!(plain_backup_code(typed), None, "{typed}");
        }
    }

    #[test]
    fn an_address_and_a_code_are_taken_out_of_a_log_line_however_they_are_spelled() {
        let secrets = ["+15550101777", "123456"];
        for (said, left) in [
            ("no route to +15550101777", "no route to …"),
            ("GET /send?to=%2B15550101777&text=123456", "GET /send?to=…&text=…"),
            ("to 15550101777: refused", "to …: refused"),
            ("(1) 555 010-1777, code 123 456.", "(…, code …."),
            ("{\"to\":\"1.555.010.1777\"}", "{\"to\":\"…\"}"),
            ("error 12345", "error 12345"),
            ("", ""),
        ] {
            assert!(!without(said, &secrets).contains("5550101777"), "{said}");
            assert_eq!(
                without(said, &secrets).replace("+…", "…").replace("%2B…", "…"),
                left,
                "{said}"
            );
        }
        let secrets = ["Ada.Smith@Example.com", ""];
        for said in [
            "<ada.smith@example.com>: 550",
            "to=Ada.Smith%40Example.com",
            "to=ada.smith%40EXAMPLE.com é",
        ] {
            assert!(!without(said, &secrets).to_lowercase().contains("smith"), "{said}");
        }
        assert_eq!(without("é 1", &["+15550101777"]), "é 1");
        assert_eq!(without("mail 24 of 7", &["ada24.7000000@example.com"]), "mail 24 of 7");
    }

    #[test]
    fn a_hash_is_the_key_s_and_its_parts_don_t_run_together() {
        let (now, before) = (Keys(vec!["new".into(), "old".into()]), Keys(vec!["old".into()]));
        let hash = before.hash(&["12", "3"]);

        assert_eq!(hash.len(), 64);
        assert!(now.made(&hash, &["12", "3"]), "a key it had before");
        assert!(!before.made(&now.hash(&["12", "3"]), &["12", "3"]), "a key it hasn't");
        assert!(!now.made(&hash, &["1", "23"]));
        assert!(!now.made(&hash, &["12", "3", ""]));
    }
}
