//! The codes of an authenticator app: RFC 6238 with SHA-1, six digits and thirty seconds, which is
//! what every app reads, and one step to either side for a phone whose clock is a little off.

use laravel::time::Timestamp;
use totp_rs::{Builder, Secret, Totp};

use crate::secrets;

/// How many bytes a secret has: what RFC 4226 recommends for SHA-1.
const SECRET_BYTES: usize = 20;

/// A new secret, in base32, as an app is given it.
pub(crate) fn new_secret() -> laravel::Result<String> {
    Ok(Secret::from(secrets::bytes::<SECRET_BYTES>()?).to_base32())
}

/// The secret in groups of four, for whoever types it.
pub(crate) fn grouped(secret: &str) -> String {
    let letters: Vec<char> = secret.chars().collect();
    let groups: Vec<String> = letters.chunks(4).map(|four| four.iter().collect()).collect();

    groups.join(" ")
}

/// The address an app reads from the picture it scans. `site` is the name the app lists it under.
pub(crate) fn address(secret: &str, account: &str, site: &str) -> String {
    // The colon is what parts the two names of the label.
    let (site, account) = (percent(&site.replace(':', " ")), percent(&account.replace(':', " ")));

    format!("otpauth://totp/{site}:{account}?secret={secret}&issuer={site}&algorithm=SHA1&digits=6&period=30")
}

/// The step whose code `code` is, for a phone whose clock is at most a step off `at`.
///
/// # Errors
///
/// Fails when `secret` isn't a secret this package made.
pub(crate) fn step(secret: &str, code: &str, at: Timestamp) -> laravel::Result<Option<i64>> {
    let six = code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit());
    let (Ok(at), true) = (u64::try_from(at.as_second()), six) else {
        return Ok(None);
    };

    Ok(app(secret)?.check(code, at).and_then(|step| i64::try_from(step).ok()))
}

fn app(secret: &str) -> laravel::Result<Totp> {
    let unreadable = |_| laravel::Error::msg("the secret of an authenticator app can't be read");
    let secret = Secret::try_from_base32(secret).map_err(|_| unreadable(()))?;

    Builder::new().with_secret(secret).build().map_err(|_| unreadable(()))
}

/// `text` for a URL: everything but the letters, digits and marks that mean nothing in one.
fn percent(text: &str) -> String {
    text.bytes().fold(String::with_capacity(text.len()), |mut url, byte| {
        use std::fmt::Write as _;
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
        url
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The secret of RFC 6238's test vectors, "12345678901234567890", in base32.
    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    /// RFC 6238, appendix B, the rows for SHA-1. The RFC writes eight digits; six are its last six.
    #[test]
    fn the_codes_are_the_rfc_s() {
        for (second, code, step_of) in [
            (59, "287082", 1),
            (1_111_111_109, "081804", 37_037_036),
            (1_111_111_111, "050471", 37_037_037),
            (1_234_567_890, "005924", 41_152_263),
            (2_000_000_000, "279037", 66_666_666),
            (20_000_000_000, "353130", 666_666_666),
        ] {
            assert_eq!(step(RFC_SECRET, code, at(second)).unwrap(), Some(step_of), "{second}");
        }
    }

    #[test]
    fn a_code_is_good_one_step_early_and_one_late() {
        // The code of step 37037037, which begins at 1111111110.
        let code = "050471";
        for (second, good) in [
            (1_111_111_110 - 31, false),
            (1_111_111_110 - 30, true),
            (1_111_111_110, true),
            (1_111_111_110 + 59, true),
            (1_111_111_110 + 60, false),
        ] {
            assert_eq!(step(RFC_SECRET, code, at(second)).unwrap().is_some(), good, "{second}");
        }
    }

    #[test]
    fn what_is_no_code_is_none() {
        for typed in ["", "28708", "2870820", "28708a", "٢٨٧٠٨٢"] {
            assert_eq!(step(RFC_SECRET, typed, at(59)).unwrap(), None, "{typed}");
        }
        assert!(step("not base32!", "287082", at(59)).is_err());
    }

    #[test]
    fn a_new_secret_is_160_bits_an_app_can_read() {
        let (one, other) = (new_secret().unwrap(), new_secret().unwrap());

        assert_eq!(one.len(), 32);
        assert_ne!(one, other);
        assert_eq!(step(&one, "000000", at(-1)).unwrap(), None);
        assert_eq!(grouped(&one).replace(' ', ""), one);
        assert_eq!(grouped("ABCDEFGHIJ"), "ABCD EFGH IJ");
    }

    #[test]
    fn names_are_written_so_that_they_stay_names() {
        assert_eq!(
            address("ABC", "ada+1@example.com", "Ann: Müller & Sons?secret=x"),
            "otpauth://totp/Ann%20%20M%C3%BCller%20%26%20Sons%3Fsecret%3Dx:ada%2B1%40example.com?secret=ABC\
             &issuer=Ann%20%20M%C3%BCller%20%26%20Sons%3Fsecret%3Dx&algorithm=SHA1&digits=6&period=30"
        );
    }
}
