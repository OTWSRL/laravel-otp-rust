# Two-step sign-in for Laravel Rust

A second step after the password for [the WordPress-style admin panel](https://crates.io/crates/otwdesign-laravel-admin)
for [Laravel Rust](https://laravel.com/rust): a code from an authenticator app, a code by email, or one of ten backup
codes. People set it up on their Profile, administrators say who must use it, and another package can add a channel of
its own to send codes through.

It is the admin's sign-in that is held to it, however a session began: at the admin's own sign-in page, by the
application's, by a link in a mail, or by a cookie that remembers a sign-in. The application's own pages are not: they
take a session as they did.

It is early, and so is everything under it: Laravel Rust is in beta (0.5).

## Installing

Add the crate beside the admin:

```toml
[dependencies]
otwdesign-laravel-admin = "0.2"
otwdesign-laravel-otp = "0.1"
```

Register the provider after the admin's own, naming the same user type:

```rust
.with_providers(|providers| {
    providers.add(otwdesign_admin::service_provider::<User>());
    providers.add(otwdesign_otp::service_provider::<User>());
})
```

```sh
cargo run -- migrate          # the five otp_ tables
cargo run -- admin:install    # the capability manage_two_step, for administrators
```

Three things of the application's are needed:

- **`APP_KEY`.** The secrets of authenticator apps are encrypted with it, and codes are kept as hashes made with it.
  When it changes, put the old one into `APP_PREVIOUS_KEYS`. Without that no app's code and no backup code that was
  made before works any more, and whoever has nothing else needs [a reset](#somebody-who-cant-get-in).
- **Mail that reaches people**, for codes by email and for telling people about changes to their sign-in: a mailer in
  `MAIL_MAILER` such as `resend`, `ses` or one of the application's own. With the `log` mailer, which a new application
  starts with, a code would be in the log and nowhere else, so email isn't offered, and neither is it through a
  `failover` that has `log` in it.
- **The queue**, for the mails about changes: they go through `QUEUE_CONNECTION`, like the application's other work.
  With `database`, that takes the framework's `jobs` tables and a worker (`cargo run -- queue:work`). Codes don't wait
  for a worker: they are sent at once.

## What people see

**On their Profile**, a section "Two-step sign-in":

- **Authenticator app.** They scan a picture, or type a key into the app, and turn it on with a code it shows. Any app
  reads it: Google Authenticator, 1Password, Authy and the rest (RFC 6238: SHA-1, six digits, thirty seconds).
- **Email.** A code goes to the address of their account, whatever that is at the time.
- **Backup codes.** Ten of them come with the first way somebody sets up, are shown once, and work once each. New
  ones take the place of the old.
- **Remembered browsers**, where the settings let people tick "Don't ask again on this device".

Setting a way up asks for the password when it wasn't typed in the last quarter of an hour, and removing one asks each
time. With the last way go the backup codes and the remembered browsers. Each change is told to the person by email, and
so is a backup code that was used.

**When they sign in**, the code page asks for a code of the first way they have: the app, then a channel they named an
address for, then email. The others are a button away. Sessions that are open elsewhere when somebody sets a way up are
asked within a quarter of an hour.

"Remember Me" remembers the whole sign-in, code included, and ends with a new password; the admin's README says how. A
sign-in the application's own page remembered is asked for a code when it comes to the admin.

**On Edit User**, whoever may change that person sees which ways they have, how many backup codes are left and how many
browsers are remembered, without an address or a code, and can reset them.

## Settings

Users → Two-step sign-in, for people who manage users and hold `manage_two_step`:

| Setting | |
| --- | --- |
| Roles that must use a code | None at first: it is up to each person. Somebody with such a role and no way of their own gets their codes by email |
| Ways to get a code | A box for the app and one for each channel, all ticked |
| A sent code works for | 5, 10 or 15 minutes. 10 at first |
| Remember a browser | Never, or for 7, 30 or 90 days. Never at first. Fewer days forget the browsers that were remembered for longer |
| Codes an hour for setting a way up | 100 at first, for each channel, all people together |

**Naming a role can't lock everyone out.** Whoever names a role they hold needs a way of their own that works with the
settings they are saving, so there is one person who can take it back. Email has to stay on while a role is named. And
where the site can't send mail at all, people with no way of their own get in with their password alone, and the log
says so at each of those sign-ins: a code that can't arrive would keep out whoever could mend it. A mailer that is
set up and refuses the mail is another matter: then they wait, and their code page says that no code could be sent.

The settings are one row of this package's own table and not of a settings package's: they are read in the one
statement that reads a person's ways, so a sign-in costs one statement and not two.

## Somebody who can't get in

- **A manager** presses "Reset two-step sign-in" on Edit User, with their own password. It takes the person's ways,
  backup codes and remembered browsers away, and tells them by email.
- **On the server,** for one person: `cargo run -- otp:reset <id or email address>`. It does the same.
- **Nobody can:** set `OTP_DISABLED=true` in the environment and restart. Nobody is asked for a code while it is set,
  the log says so at each start, and nothing anybody set up is lost. Remove it when the settings are mended.

Somebody whose role must use a code gets their codes by email after a reset.

## A channel of your own

Text messages, a chat, a pager: whatever can carry six digits is a `Channel`. Email is one, added through the same call.

```rust
use laravel::prelude::*;
use otwdesign_admin::Field;
use otwdesign_otp::{Channel, Message, RegistersOtp};

pub struct Pager;

impl Channel for Pager {
    /// Its name wherever it is stored: small letters, digits and `_`.
    fn id(&self) -> &str {
        "pager"
    }

    fn label(&self) -> &str {
        "Pager"
    }

    /// What people type to say where their codes go. Leave it out to send to the account's own address.
    fn asks_for(&self) -> Option<Field> {
        Some(Field::text("pager", "Pager number").max(20))
    }

    /// One number however it is typed: the limits are counted by it. Or why it is none.
    fn address(&self, typed: &str) -> Result<String, String> {
        let digits: String = typed.chars().filter(char::is_ascii_digit).collect();

        (digits.len() == 7)
            .then_some(digits)
            .ok_or_else(|| "A pager's number has seven digits.".to_owned())
    }

    async fn send(&self, to: &str, message: &Message) -> laravel::Result<()> {
        page(to, &message.text()).await
    }
}

// In a provider's `register`, or in the application's `with_services`:
app.otp().channel(Pager);
```

That is all: people set it up on their Profile, with a code that is sent there first, and sign in with it; it is a box on
the settings screen; and this package makes the codes, limits them, keeps them as hashes and judges them. `Message` has
the code, how long it works, the site's name, what it is for (`Purpose::SignIn` or `Purpose::SetUp`), and all of it in
one line. Two more things a channel may say: `masked`, how its addresses are shown to somebody who typed the right
password and may be somebody else (the last three characters, unless it says otherwise), and `ready`, whether it can send
now, which is asked at the sign-in of everyone who set it up and so has to be quick.

- **When sending fails,** the person reads that their code couldn't be sent, and can ask again at once or take another
  way. The reason is in the log, with the address and the code taken out of it. The code counts as sent, for it may have
  arrived.
- **When it is slow,** the person waits, for fifteen seconds at most; then it has failed. Nobody else waits for it.
- **When `ready` says no,** the channel is offered to nobody. Whoever has only that one gets in as if they had none.
- **When `ready` fails,** nobody who has only that one gets in: not knowing isn't no. Their other ways work.
- **When two channels have one id,** the application doesn't start, and says which two.
- **When a channel is taken out** of the application, whoever had set it up sees it on their Profile as not in use, with
  the button that removes it.

The example site adds one (`site/src/pager.rs`).

## Limits

| | |
| --- | --- |
| Wrong codes for an account | 5 in 15 minutes, over all its sign-ins, ways and copies of the application (the admin's count) |
| A sent code | Works for the minutes in the settings, for five tries, once, and only the newest |
| To one address | One code a minute, and five an hour. Signing in and setting up are counted apart |
| To one person | Ten codes an hour, wherever they go |
| To people setting a way up | The ceiling in the settings, for each channel |
| An app's code | Works once, and for one step of thirty seconds to either side. No code of an earlier step works after it |

So whoever has somebody's password can use up that person's codes by email for an hour, or their five tries for a quarter
of one, and can't get in. An app or a backup code goes past the first of the two.

## What is stored

Five tables, each with a user's key and nothing else that names them: `otp_settings`, `otp_methods` (which ways, an app's
secret encrypted with `APP_KEY`, an address somebody named for a channel), `otp_backup_codes`, `otp_codes` and
`otp_browsers`. Codes, backup codes and browsers are there as hashes only; the hash of a code is made with `APP_KEY`, so a
copy of the database alone doesn't give a six-digit code away. What was sent is kept for a day, for the limits.

Deleting a user takes their rows along, in the same transaction, when the application deletes them as a model (`delete()`,
`destroy()`), as the Users screen does. A mass deletion through the query builder tells nobody, as in Laravel: run
`otp:reset <id>` for those, which also works for an id that is gone.

Changes hold their locks in one order: what the admin holds for a change to a user, then the one row of `otp_settings`,
then the rows of the person. A code is used by an update that only one of two requests can make.

## What it costs

| | |
| --- | --- |
| Not installed | Nothing |
| A sign-in | One statement more. One more where a role must use a code, for the person's roles |
| A page of the admin after it | No statement. The menu's item, at most 90 bytes of page data |
| Profile and Edit User | One statement, about 900 and 350 bytes of page data, and the admin's file for sections (5 kB gzipped) |
| The script of any page | Nothing: this package has none |
| The program | 1.4 MB more of 43 MB, stripped (0.6 MB gzipped) |
| Memory | Less than 1 MB more of 36 MB, after 1,500 pages and 60 sign-ins |

`tests/queries.rs` holds the statements and the page data.

## Not in this version

Text messages and WhatsApp messages, passkeys, and codes for an application's own forms.

## Developing

The repository is cloned beside `laravel-admin-rust`, which `Cargo.toml` names by its path.

```sh
./test-all.sh --quick    # format, lint, the Rust tests and the races on SQLite: before a push
```

`./test-all.sh` is the check before a release. It also runs the Rust tests and the races on PostgreSQL, MySQL and
MariaDB, and the browser tests (`e2e/`) in Chromium, Firefox and WebKit. It needs Node, the three browsers
(`npm ci && npx playwright install chromium firefox webkit`) and three servers, which it never starts or removes:

```sh
docker compose -p otp-tests -f tests/databases.yml up -d --wait
./test-all.sh
docker compose -p otp-tests -f tests/databases.yml down --volumes
```

The races (`tests/races.sh sqlite|postgres|mysql|mariadb`) run two copies of the example site on one database and send
the same code to both at the same moment.

To look at the screens in a browser:

```sh
E2E_PASSWORD='<a password you choose>' ./e2e/serve.sh
```

Then open http://127.0.0.1:8981/admin and sign in as `ada-chromium@example.test` (an administrator) or
`eve-chromium@example.test` (an editor) with that password. Every code the site sends is a line in
`e2e/.run/storage/app/outbox.jsonl`. The script empties the database it runs on, so it runs on its own SQLite file or,
with `E2E_DATABASE`, on `otp_e2e` on one of the three servers, and takes no address.

## License

GNU General Public License, version 2 or (at your option) any later version; see [LICENSE](LICENSE) and
[NOTICE](NOTICE). Copyright 2026 OTW SRL.

Some crates the framework is built with are under the Apache License 2.0 alone, which goes with version 3 of the GPL and
not with version 2, so a program built from all of them is distributed under version 3 or later.
