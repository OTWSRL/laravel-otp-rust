# Two-step sign-in for Laravel Rust

A second step after the password for [the WordPress-style admin panel](https://crates.io/crates/otwdesign-laravel-admin)
for [Laravel Rust](https://laravel.com/rust): a code from an authenticator app, a code by email, or one of ten backup
codes. People set it up on their Profile, administrators say who must use it, and another package can add a channel of
its own to send codes through.

It is the admin's sign-in that is held to it, however a session began: at the admin's own sign-in page, by the
application's, by a link in a mail, or by a cookie that remembers a sign-in. The application's own pages are not: they
take a session as they did.

Laravel has a two-factor sign-in of its own, for the application's pages. Whoever turned that on as well is asked for one
code at the admin's sign-in page, and not for two: for this package's where they have to use one, and else for Laravel's.

It is early, and so is everything under it: Laravel Rust is in beta (0.7).

## Installing

Add the crate beside the admin:

```toml
[dependencies]
otwdesign-laravel-admin = "0.4"
otwdesign-laravel-otp = "0.3"
```

Register the provider after the admin's own, naming the same user type:

```rust
.with_providers(|providers| {
    providers.add(otwdesign_admin::service_provider::<User>());
    providers.add(otwdesign_otp::service_provider::<User>());
})
```

```sh
cargo run -- migrate          # the seven otp_ tables
cargo run -- admin:install    # the capability manage_two_step, for administrators
```

MySQL and MariaDB keep each table as it is made. So a `migrate` that was cut short there, by a stopped deployment say, has left
some of them, and the next one says so, and which to drop before it is run again. Nothing is dropped by itself: a table of that
name may be your application's own, and needs another name then.

Three things of the application's are needed:

- **`APP_KEY`.** The secrets of authenticator apps are encrypted with it, and codes are kept as hashes made with it.
  When it changes, put the old one into `APP_PREVIOUS_KEYS`. Without that no app's code and no backup code that was
  made before works any more, and whoever has nothing else needs [a reset](#somebody-who-cant-get-in).
- **Mail that reaches people**, for codes by email and for telling people about changes to their sign-in: a mailer in
  `MAIL_MAILER` such as `resend`, `ses` or one of the application's own. With the `log` mailer, which a new application
  starts with, a code would be in the log and nowhere else, so email isn't offered. Neither is it through a `failover` that
  has `log` in it, whose mails may arrive or not: whoever must use a code and has no other way
  [can't get in there](#somebody-who-cant-get-in). A package that brings the mailer answers for it (the admin's README, "The
  application's mail"): while it has mail switched off there is no code by email, and nobody is let in for that. Each mail
  with a code is marked private there, so a log of the site's mails that keeps to the mark holds neither its subject nor
  its text. It is marked awaited too: a mailer that has more mails than its server takes at once lets it go before them.
- **The queue**, for the mails about changes: they go through `QUEUE_CONNECTION`, like the application's other work.
  They stand in a line of their own, `otp.notices`: with a mailer that knows lines, a flood of mails that are sent at once
  doesn't hold them back. In a queue each job waits for those before it, so a flood of queued mails does. **Where a page
  of yours queues mails for strangers, give them a queue of their own:** `OTP_QUEUE=notices`, and a worker that looks
  there first, `cargo run -- queue:work --queue=notices,default`. Without a worker for it nobody is told anything.
  With `database`, that takes the framework's `jobs` tables and a worker (`cargo run -- queue:work`). Codes don't wait for
  a worker: they are sent at once. With `sync`, the mail is sent while nobody waits for it, and one that is on its way when the
  application stops is lost.

**And one thing of its pages.** A page of the application's own where a signed-in person changes the address or the
password of their account asks first whether the session passed the second step: whoever has only the password can open
that page too.

```rust
let Some(me) = auth.user().await? else { laravel::abort!(403) };
if !otwdesign_admin::has_passed_sign_in_step(&request, &me).await? {
    return Ok(Redirect::to("/admin/login/code").into_response());
}
```

[Where a code goes](#where-a-code-goes) says what this package does by itself when a page doesn't ask, and where that
ends.

## Upgrading from 0.2

- **It needs the admin's 0.4.** Change the lines of all the admin's packages in your `Cargo.toml` at once: each is made for one
  version of the admin.
- Nothing else changes: no table, no setting and no screen.

## Upgrading from 0.1

- **Whoever is signed in by a code is asked for one once more,** at their next change or at a page within a quarter of an hour. What
  stands typed in a form that is open meanwhile can be lost: ask everybody to save before the site is updated. A browser that is
  remembered isn't asked.
- **"Forget them", a way that is removed and a manager's reset reach the sessions that are open,** which went on until now:
  see "What people see". While copies of the old and the new version answer side by side, the old ones let them go on.
- **Removing any way takes the remembered browsers away,** and not only removing the last one.
- No table changes, and no setting is new.

## What people see

**On their Profile**, a section "Two-step sign-in":

- **Authenticator app.** They scan a picture, or type a key into the app, and turn it on with a code it shows. Any app
  reads it: Google Authenticator, 1Password, Authy and the rest (RFC 6238: SHA-1, six digits, thirty seconds).
- **Email.** A code goes to the address of their account ([with one exception](#where-a-code-goes)).
- **Backup codes.** Ten of them come with the first way somebody sets up, are shown once, and work once each. New
  ones take the place of the old.
- **Remembered browsers**, where the settings let people tick "Don't ask again on this device".

Setting a way up asks for the password when it wasn't typed in the last quarter of an hour, and removing one asks each
time. A set-up is finished within half an hour, once, and only the last one that was begun. With any way that is removed go
the remembered browsers, and with the last one the backup codes. Each change is told to the person by email, and so is a backup code that was
used. So there are ten changes an hour, and an eleventh is refused: a flood of mails would hide the one that matters.

**When they sign in**, the code page asks for a code of the first way they have: the app, then a channel they named an
address for, then email. The others are a button away. Sessions that are open elsewhere when somebody sets a way up are
asked within a quarter of an hour, and before any change they make: to users, roles, settings and their own Profile, and to
posts, pages, files and whatever else asks the admin right before it. Until then they still read. Somebody who sets a way
up because another person may be signed in as them sets a new password as well: that ends every other session at once, and
the section says so.

**When a role needs a code from now on**, or somebody gets such a role, a session they have open is asked within a quarter
of an hour, and before any change to users, roles, settings or their own Profile. Until then it still saves posts, pages
and files, unless they have a way set up already.

"Remember Me" remembers the whole sign-in, code included, for as long as the framework keeps it, whatever the settings
say about remembering a browser. It ends with a new password, and whenever browsers are asked again: "Forget them" on
Profile, a first way that is set up, any way that is removed, "Use the new address", a manager's reset, and fewer days in the
settings.

**A session that is open is asked again** after all of these but the last. One that typed a code, or came back by "Remember
Me", needs a new one before any change it makes, to posts and pages too, and at a page within a quarter of an hour. Until
then it still reads. This is so for the person's other sessions: the browser the button was pressed in goes on, when a code
was typed in it, and the page says so. A manager's own sessions have nothing to do with somebody else's reset. Where there
is nothing left to ask for, as after the last way was removed, the others go on with the password alone; where their role
must use a code, they are asked for one by email.

- A form that is open there loses nothing by itself: its autosave is refused, the form says that what is typed isn't being
  kept, and once a code is typed in another tab the next autosave takes all of it. Whoever presses Save is told that a code
  is needed first, with a link to where it is typed. The form stays as it is, and the same press saves it after that.
- It signs nobody out. A new password does, at once: from Profile every other session, and from Edit User every one of that
  person's. That is what to do when somebody else may be signed in, and the section says so.
- New backup codes, a second way beside the first and fewer days in the settings take nothing away from whoever is signed
  in, so they ask no open session. To have the others asked, press "Forget them" or remove the way.
- A session from before the site had this version is asked for a code once more.

A sign-in the application's own page remembered is asked for a code when it comes to the admin.

**On Edit User**, whoever may change that person sees which ways they have, how many backup codes are left and how many
browsers are remembered, and can reset them. No code is shown there, and an address only where codes still go to one
that isn't the account's any more, by its first letter.

## Where a code goes

By email a code goes to the address of the account, until that is changed. Then it goes on going to the address a code
proved last, until a code proves the new one: on their Profile the person presses "Use the new address", in a session
that passed the second step. Otherwise whoever has somebody's password could sign in on a page of the application's that
asks for no code, give the account an address of their own, and have the code sent there.

- **When a manager gives somebody an address** on the Users screen, codes go there from then on. Whoever may do that
  could reset the person as well. A code that was sent to the address before is none any more, and a set-up that was begun
  with it can't be finished. The address before is told, unless a manager typed that one too and no code ever came back
  from it. After a reset, too, codes go to the address of the account.
- **Somebody whose role must use a code** and who never typed one has proved nothing yet. Their address is noted when the
  settings that name the role are saved, and when it is changed through the application's model.
- **Another channel that sends to the account** ([it has no field of its own](#a-channel-of-your-own)) sends to the same
  address. Its codes prove nothing about the person's mail: only one that was sent by email does.
- **An address that is no address** opens nothing. Whoever needs a code and has an account without one stays outside until
  a manager gives them an address.
- **While the password is enough** for somebody, their address is theirs to change, and nothing is held on to.

What this package can't see is an address that is written by a query or in the database itself, past the model
(`Updated<User>` is what it hears). Then codes go on going to the address a code proved, which is safe; but for somebody
who was given a role after it was named and never signed in, there is nothing to compare with, and the code goes to the
new address. So the page that changes addresses asks `has_passed_sign_in_step`, as above, or changes them through the
model.

### After a lost password

"Lost your password?" on the admin's sign-in page mails a link that sets a new password. Whoever reads somebody's mail
can have that link, and would read a code as well: two steps, and one thing to have. So a password that such a link set
opens nothing by itself:

- **No code by email is taken** until the person signed in another way: with their app, a phone or another address they
  named for a channel, or a backup code. None is sent either, and the code page says why.
- **Whoever has no other way** reads there who can help: a manager, who presses "Reset two-step sign-in" or sets a new
  password for them on Edit User, or `otp:reset` on the server. After any of the three a code by email counts again, and
  so it does after `admin:new-password` on the server. Edit User tells the manager the same, and to make sure first that
  it was the person who asked for the link.
- **"Send password reset"** on the Users screen mails the same link, so it helps with the password and not with the code.
- **It ends** with the first sign-in that passes, and from then on codes by email are what they were.
- **Whoever needs no code** signs in with the new password alone, as with the old one.

It is the same after a page of the application's own that sets passwords with the framework's `Passwords`. Every browser
is asked again after any new password, those included that weren't asked any more.

On a site with one administrator whose only second step is email, a lost password therefore ends on the server, at
`otp:reset`, or at `admin:new-password` in the place of the link. Backup codes, or an app beside the email, spare that.

## Settings

Users → Two-step sign-in, for people who manage users and hold `manage_two_step`:

| Setting | |
| --- | --- |
| Roles that must use a code | None at first: it is up to each person. Somebody with such a role and no way of their own gets their codes by email |
| Ways to get a code | A box for the app and one for each channel, all ticked |
| A sent code works for | 5, 10 or 15 minutes. 10 at first |
| Remember a browser | Never, or for 7, 30 or 90 days. Never at first. Fewer days than before ask every browser again at its next sign-in, those with "Remember Me" too |
| Codes an hour for setting a way up | 100 at first, for each channel, all people together. From half of them on, only people who had none this hour are sent one |

While something else is changing or deleting somebody who has a remembered browser, such as an import of the application's in
one long transaction, fewer days aren't saved: the page says so at once, and to try it again. Nobody's sign-in waits for it.

Each save asks for the password of whoever saves: these settings decide how everybody signs in. The log names who
changed which ways may be used and which roles must use a code.

**Naming a role can't lock everyone out.** Whoever names a role they hold needs a way of their own that works with the
settings they are saving, so there is one person who can take it back. For the same reason nobody turns off the last way
of their own that works. Email has to stay on while a role is named.

It holds for that moment. Everybody else with that role gets their codes by email, so if the one with a way of their own is
reset, moved to another role or deleted later, all of them wait for the mail service whenever it is out of order. Let more
than one person who manages users set up an app, and see [below](#somebody-who-cant-get-in) for the way in when nobody can.

**Turning a way off takes nobody's second step away.** Whoever set it up signs in with another way of theirs, with a code
by email, or with a backup code; the page says which of them there is, and their Profile that the way is turned off for
everybody. Nobody is sent a mail about it. Whoever has none of them is let in by a reset. The same holds for a channel
that says it can't send, that can't be asked, or that was taken out of the application.

**The password alone is enough** in two cases, and in no other: for somebody who set nothing up and whose roles need no
code; and for somebody who set nothing up, whose role needs one, on a site whose mail certainly reaches nobody, as with the
`log` mailer of a new application. The log says so at each of those sign-ins: without it nobody could begin. A mailer that
is set up is another matter, whatever becomes of its mail: one that refuses it, that is switched off for now, whose key
can't be read or that can't be asked. Then they wait, and their code page says that no code could be sent. Otherwise whoever
can stop the site's mail could take everybody's second step away.

The settings are one row of this package's own table and not of a settings package's: they are read in the one
statement that reads a person's ways, so a sign-in costs one statement and not two.

## Somebody who can't get in

The page that asks for a code says whom to ask, also to somebody who has ways and gets a code by none of them.

- **A manager** presses "Reset two-step sign-in" on Edit User, with their own password. It takes the person's ways,
  backup codes and remembered browsers away, and tells them by email. A code by email counts again after it, also
  [after a lost password](#after-a-lost-password).
- **On the server,** for one person: `cargo run -- otp:reset <id or email address>`. It does the same, for everybody in
  the users table, also for those the application leaves out of the admin's Users screen. When their codes go to another
  address than their account's, it changes nothing, shows both and ends with 1: whoever has their password may have typed
  the one the account has now. Ask them which one is theirs, some other way than by either address. If it is the
  account's, add `--to-the-account`; if it isn't, put theirs back first. It says when the mail that tells them couldn't
  be sent. When the connection to the database breaks as the reset is to be kept, nobody may know whether it was. The
  command then says so and ends with 1, and so does its line in the log: run it again.
- **Nobody can, because the site's mail doesn't go out:** mend that first. With
  [the mail package](https://crates.io/crates/otwdesign-laravel-mailer), `cargo run -- mailer:own` switches the mail on again
  and gives it back to the application's own mailer, when that is one that sends.
- **Nobody can:** set `OTP_DISABLED=true` in the environment and restart. Nobody is asked for a code while it is set,
  the log says so at each start, and nothing anybody set up is lost. Remove it when the settings are mended.

Somebody whose role must use a code gets their codes by email after a reset, so a reset doesn't let them in while no mail
arrives.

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
one line. Three more things a channel may say: `masked`, how its addresses are shown to somebody who typed the right
password and may be somebody else (the last three characters, unless it says otherwise); `counted_as`, one spelling for
each inbox or phone where an address can be written in several, since the limits count by it; and `ready`, whether it can
send now, which is asked at the sign-in of everyone who set it up and so has to be quick.

- **When sending fails,** the person reads that their code couldn't be sent, and can ask again at once or take another
  way. The reason is in the log, with the address and the code taken out of it. The code counts as sent, for it may have
  arrived.
- **When it is slow,** the person waits, for fifteen seconds at most; then it has failed. Nobody else waits for it.
- **When `ready` says no,** the channel is offered to nobody. Whoever has only that one gets a code by email or types a
  backup code, and is told on the code page which way isn't available.
- **When `ready` fails, or takes more than two seconds,** it is the same: not knowing isn't yes. All channels together have
  three seconds. For email there is a difference: "no" lets somebody in on their password whose role must use a code and
  who set nothing up, and an error doesn't. So say no only when it is certain.
- **When two channels have one id,** the application doesn't start, and says which two.
- **When a channel is taken out** of the application, whoever had set it up sees it on their Profile as not in use, with
  the button that removes it.

The example site adds one (`site/src/pager.rs`).

## Limits

| | |
| --- | --- |
| Wrong codes for an account | After 5 in a row none is looked at, and none sent, for 15 minutes; after 10 for an hour, after 15 for four, after 20 for a day. After each wait one more is looked at. A right code ends it, and so do 30 days without one |
| The admin's own count | 5 in 15 minutes, in the cache store, in front of this one |
| A sent code | Works for the minutes in the settings, for five tries, and once |
| To one address | One code a minute, and five an hour |
| To one person | Ten codes an hour, wherever they go |
| To people setting a way up | The ceiling in the settings, for each channel |
| An app's code | Works once, and for one step of thirty seconds to either side. No code of an earlier step works after it |
| A backup code | Works once. Ten random letters and digits: they are looked at however many wrong codes were typed |

**Whoever has somebody's password** can't guess the code: that is under four hundred guesses in a year. The person is told
by email that somebody types wrong codes after their password, once a day at most.

**They can't keep the owner out either.** A browser in which its owner typed a right code before has a count of its own, and
codes of its own: whatever others type and have sent leaves it as it is. A backup code is looked at always. What such a
person can do is spend the tries and the codes of browsers that are new: there the owner's app and email wait as well, up to
a day after the last wrong code, and a backup code is the way in. A new password stops them, and a manager's reset ends the
wait.

## What is stored

On SQLite, PostgreSQL, MySQL and MariaDB. The framework asks for MySQL 8.0.19 and MariaDB 10.6: its `upsert`, which its
sessions in the database go through, fails on an earlier one.

Seven tables: `otp_settings`, `otp_methods` (which ways, an app's secret encrypted with `APP_KEY`, an address somebody
named for a channel), `otp_backup_codes`, `otp_codes`, `otp_browsers`, `otp_people` (the address of the account that a code
proved, whether a manager typed the one it has, how many changes were made this hour, when they were told of wrong codes)
and `otp_tries` (wrong codes in a row). Each names people by the user's key alone; the two addresses are there to be read,
so they belong to what is told when somebody asks what is stored about them. Codes, backup codes and browsers are there as hashes only; the hash of a code is
made with `APP_KEY`, so a copy of the database alone doesn't give a six-digit code away. What was sent is kept for a day,
for the limits.

Old codes and old counts go fifty at a time, with the next code that is sent and the next wrong one, and one that something
holds is left for the next time. When the settings name a role that must use a code, the address of each of its people is
noted; of somebody whose account something holds then, it is noted as it is once that is through. That is tried for ten
seconds, and a line in the log says how many are left out: save the settings again when it does. None of this waits for
anybody.

Deleting a user takes their rows along, in the same transaction, when the application deletes them as a model
(`delete()`, `destroy()`), as the Users screen does. What they do at that same moment is written before it and removed,
or not written: once the transaction is through, a second look removes what it couldn't see. That one needs a
connection, and a line in the log says when it failed. Only a count of wrong codes, their key and a number, can stay for
up to 30 days. However long the application's transaction goes on, nobody but the person it deletes or changes is kept
waiting by it. They are told after three seconds to try again: until it is through nothing is written about them here, no
code of theirs is judged, sent or used up, and in between the tries they have no connection. What they type meanwhile, right
or wrong, is no try: neither this package nor the admin counts it. The buttons on their Profile say the same, and so does
the reset on Edit User. (A row that only refers to their account, as an import writes it, keeps no sign-in with a code waiting. The
buttons on Profile and the reset wait until that transaction is through, for twelve and for five seconds at the most, and then
nothing is changed.) A mass deletion through the query builder
tells nobody, as in Laravel: run `otp:reset <id>` for those, which also works for an id that is gone.

Changes hold their locks in one order: the account of the person they are about, which they don't wait for, or whatever else
the admin holds for a change to a user, then the one row of `otp_settings`, then the person's row in `otp_people`, then their
other rows. A change to an address begins at `otp_people`. A code is used by an update that only one of two requests can make.

## What it costs

| | |
| --- | --- |
| Not installed | Nothing |
| A sign-in | One statement more. One more where a role must use a code, for the person's roles, and one more in each request about a code by email: whether the password came by email too |
| A page of the admin after it | No statement, but one at one page in a quarter of an hour for whoever typed a code. The menu's item, and All Users in front of it, which the admin adds for the first item under any: 150 bytes of page data at most |
| A change: a save, an autosave | No statement |
| Profile and Edit User | One statement, about 900 and 350 bytes of page data, and the admin's file for sections (5 kB gzipped) |
| The script of any page | Nothing: this package has none |
| The program | 1.4 MB more of 43 MB, stripped (0.6 MB gzipped) |
| Memory | Less than 1 MB more of 36 MB, after 1,500 pages and 60 sign-ins |

`tests/queries.rs` and `tests/asked_again.rs` hold the statements and the page data.

A code that is sent or typed is a change of its own, which the database server ends after five seconds.

## Not in this version

Text messages and WhatsApp messages, passkeys, and codes for an application's own forms.

## Developing

The repository is cloned beside `laravel-admin-rust`, which `Cargo.toml` names by its path.

```sh
./test-all.sh --quick    # format, lint, the Rust tests and the races on SQLite: before a push
```

`./test-all.sh` is the check before a release. It also runs the Rust tests and the races on PostgreSQL, MySQL and
MariaDB, the Rust tests on PostgreSQL 11, MySQL 8.0.19 and MariaDB 10.6 too, the oldest
versions the package was run on, and the browser tests (`e2e/`) in Chromium, Firefox and WebKit. If a server ends in the
middle of a step, the script says so as its reason, with the server's last words. It needs Node, the three
browsers (`npm ci && npx playwright install chromium firefox webkit`), the oldest Rust that `Cargo.toml` promises beside
the newest (`tests/oldest-rust.sh` checks the package with it, and says how it is installed) and six servers, which it
never starts or removes. The image of MySQL 8.0.19 is for `amd64` alone; on another processor Docker has to translate it:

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
