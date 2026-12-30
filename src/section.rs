//! The section on Profile, where a person sets their own sign-in up, and on Edit User, where a
//! manager sees how somebody's stands and can reset it.

use std::pin::Pin;
use std::sync::Arc;

use laravel::time::ToSpan;
use otwdesign_admin::mail::{Reach, reaches_people};
use otwdesign_admin::{About, Act, Answer, Asks, Button, Card, Field, Invalid, Notice, Section};
use qrcode::{Color, QrCode};
use serde::{Deserialize, Serialize};

use crate::channel::{AnyChannel, Purpose};
use crate::email::{self, Change};
use crate::engine::{self, Asking, Out, Ready, Stand, Way};
use crate::names::APP;
use crate::sent::{self, Letter};
use crate::store::{self, Confirmed, Kept, NewCodes, State, Taken};
use crate::{config, people, totp};

pub(crate) struct TwoStep;

const APP_LABEL: &str = "Authenticator app";
/// How long somebody has to finish setting a way up, in minutes. A code that was sent runs out
/// earlier.
const SETTING_UP_TAKES: i64 = 30;

const WRONG_APP_CODE: &str = "That code isn't right. Check that your phone sets its time automatically, and try the \
                              next code.";
const WRONG_SENT_CODE: &str = "That code isn't right, or it has run out. Ask for a new one.";
const START_AGAIN: &str = "Setting this up took too long. Start again.";
const NOT_HERE: &str = "That way isn't available on this site.";
const TOO_LONG: &str = "That is too long for an address codes can go to.";
/// The longest address that is kept, in bytes: what its column holds, whatever the letters.
const LONGEST_ADDRESS: usize = 191;
const NOT_IN_USE: &str = "Set up, but not working right now: you aren't asked for a code from it.";
const TURNED_OFF: &str = "Set up, and turned off for everybody on this site: you aren't asked for a code from it.";
const RULES_CHANGED: &str = "The site's settings for two-step sign-in were changed just now. Try again.";
const TOO_MANY_CHANGES: &str = "You changed your two-step sign-in ten times within an hour, and were told of each by \
                                email. Try again in an hour.";
const OTHERS_ARE_ASKED: &str = "Your other browsers are asked for a code again soon.";
/// The same where the browser at work may be one that isn't asked at sign-in: it was let in for that, and is no longer.
const ALL_ARE_ASKED: &str = "Your other browsers are asked for a code again soon, and so is this one if you ticked \"Don't ask \
                             again\" in it.";
const NO_CODE_CAME_YET: &str = "Your role must sign in with a code, and this is your last way to get one. Set up another \
                                way first. When it is Email, a code that arrives there shows that they reach you.";

impl Section for TwoStep {
    fn id(&self) -> &str {
        "two_step"
    }

    fn title(&self) -> &str {
        "Two-step sign-in"
    }

    async fn show(&self, about: &About) -> laravel::Result<Option<Card>> {
        let state = store::state(engine::key(about.person())?, None).await?;

        if about.own() {
            own_card(about, &state).await.map(Some)
        } else {
            managed_card(about, &state).await.map(Some)
        }
    }

    /// Whoever takes a way away, one's own or somebody's, types their password for it each time:
    /// a session left open mustn't be enough. Forgetting browsers only asks for more codes.
    fn asks(&self, action: &str) -> Asks {
        match action {
            "remove" | "reset" => Asks::EachTime,
            "forget" | "back" => Asks::Never,
            _ => Asks::Lately,
        }
    }

    async fn act(&self, act: &Act) -> laravel::Result<Answer> {
        // On the heap: the future of an answer is as large as its largest.
        let answer: Pin<Box<dyn Future<Output = laravel::Result<Answer>> + Send + '_>> =
            match (act.about().own(), act.action()) {
                (true, "start_app") => Box::pin(start_app(act)),
                (true, "confirm_app") => Box::pin(confirm_app(act)),
                (true, "start") => Box::pin(start(act)),
                (true, "send") => Box::pin(send(act)),
                (true, "confirm") => Box::pin(confirm(act)),
                (true, "remove") => Box::pin(remove(act)),
                (true, "new_codes") => Box::pin(new_codes(act)),
                (true, "forget") => Box::pin(forget(act)),
                (true, "back") => Box::pin(back(act)),
                (false, "reset") => Box::pin(reset(act)),
                _ => return Ok(Answer::refused(Invalid::form("There is no such button here."))),
            };

        answer.await
    }
}

// ── What is shown ───────────────────────────────────────────────────────────────────────────

/// Whether `channel` can be used here now. For a page: a channel that can't say is one that can't,
/// and the page stands, with the button that removes it.
async fn works(channel: &dyn AnyChannel, state: &State, asking: &mut Asking) -> bool {
    state.rules.allows(channel.id()) && asking.is_ready(channel).await == Ready::Yes
}

fn remove_button(way: &str) -> Button {
    Button::new("remove", "Remove").removes().with("way", way)
}

/// The account's address, when codes go to another one because no code has proved this one.
fn unproved<'a>(about: &'a About, state: &State) -> Option<&'a str> {
    let now = about.person().email();

    state
        .proved
        .as_deref()
        .filter(|proved| !people::same(proved, now))
        .map(|_| now)
}

/// On one's own Profile.
async fn own_card(about: &About, state: &State) -> laravel::Result<Card> {
    let mut asking = Asking::new();
    let (mut ways, mut in_use) = (Vec::new(), 0);

    match (state.has(APP), state.rules.allows(APP)) {
        (Some(_), true) => {
            in_use += 1;
            ways.push((
                APP_LABEL.to_owned(),
                "On: you're asked for a code from your app when you sign in.".to_owned(),
                Some(remove_button(APP)),
            ));
        }
        (Some(_), false) => ways.push((APP_LABEL.to_owned(), TURNED_OFF.to_owned(), Some(remove_button(APP)))),
        (None, true) => ways.push((
            APP_LABEL.to_owned(),
            "Codes from an app on your phone. They work without a signal, and can't be intercepted.".to_owned(),
            Some(Button::new("start_app", "Set up an app")),
        )),
        (None, false) => {}
    }
    for channel in engine::registry().await?.channels() {
        let (id, label) = (channel.id(), channel.label().to_owned());
        let works = works(&*channel, state, &mut asking).await;
        let method = state.has(id);
        let address = engine::address(
            &*channel,
            about.person(),
            state,
            method.and_then(|method| method.address.as_deref()),
        );
        let shown = address.map(|address| channel.masked(&address));
        // Codes for the account's address go on going to the one before, until a code by email proves this one.
        let new = unproved(about, state)
            .filter(|_| works && engine::proves_the_address(&*channel))
            .and_then(|new| channel.address(new).ok())
            .map(|new| channel.masked(&new));
        match (method, works) {
            (Some(_), true) => {
                in_use += 1;
                let text = shown.map_or("On.".to_owned(), |to| format!("On: codes go to {to}."));
                ways.push((label.clone(), text, Some(remove_button(id))));
                if let Some(new) = new {
                    ways.push((
                        format!("{label}: a new address"),
                        format!(
                            "Your account's address is {new} now. Codes go to the one before until a code shows that the new \
                             one is yours."
                        ),
                        Some(Button::new("start", "Use the new address").with("way", id)),
                    ));
                }
            }
            (Some(_), false) => {
                let why = if state.rules.allows(id) { NOT_IN_USE } else { TURNED_OFF };
                ways.push((label, why.to_owned(), Some(remove_button(id))));
            }
            (None, true) => {
                let text = match (channel.asks_for().is_some(), shown, new) {
                    (true, ..) => "Codes go to an address you name.".to_owned(),
                    (false, _, Some(new)) => format!("Codes go to {new}, once one shows that it is yours."),
                    (false, Some(to), None) => format!("Codes go to {to}."),
                    (false, None, None) => continue,
                };
                ways.push((label, text, Some(Button::new("start", "Set up").with("way", id))));
            }
            (None, false) => {}
        }
    }

    let mut card = Card::new();
    if config::disabled() {
        card = card.notice(Notice::error(
            "Two-step sign-in is switched off on this site for now: nobody is asked for a code.",
        ));
    }
    if in_use > 0 {
        card = card.text("On: after your password, you're asked for a code.");
    } else {
        card = match engine::stand_with(about.person(), state, &mut asking).await? {
            Stand::Closed { .. } => card.notice(Notice::error(
                "You need a code to sign in, and there is no way to get you one now. Set up a way before you sign out: \
                 you couldn't sign in again.",
            )),
            stand => card.text(without_a_way(&stand, state)),
        };
    }
    for (label, text, button) in ways {
        card = card.row(label, text, button);
    }
    if !state.methods.is_empty() {
        let (left, made) = (state.backups_left, state.backups_made);
        let text = if made == 0 {
            "You have none.".to_owned()
        } else {
            format!("You have {left} of {made} left. Each signs you in once, when you can't get a code.")
        };
        let button = Button::new("new_codes", "Make new codes");
        card = card.row(
            "Backup codes",
            text,
            Some(if left > 0 {
                button.confirm("The codes you have now will stop working. Make new ones?")
            } else {
                button
            }),
        );
    }

    Ok(match state.browsers {
        0 => card,
        1 => card.row(
            "Remembered browsers",
            "1 browser doesn't ask you for a code.",
            Some(Button::new("forget", "Forget it")),
        ),
        many => card.row(
            "Remembered browsers",
            format!("{many} browsers don't ask you for a code."),
            Some(Button::new("forget", "Forget them")),
        ),
    })
}

/// How somebody signs in of whose own ways none works, in words for them.
fn without_a_way(stand: &Stand, state: &State) -> &'static str {
    match (stand, state.is_set_up()) {
        (Stand::Asked { ways, .. }, _) if ways.is_empty() => {
            "None of the ways you set up can be used right now: you sign in with a backup code. Set up another way."
        }
        (Stand::Asked { .. }, true) => {
            "None of the ways you set up can be used right now, so codes are emailed to you. Set up another way."
        }
        (Stand::Asked { .. }, false) => {
            "Your role must sign in with a code. Until you set up a way of your own, codes are emailed to you."
        }
        (Stand::Free { required: true }, _) => "Your role must sign in with a code. Set up a way to get one.",
        _ => {
            "Off: you sign in with your password alone. Set up a way to get a code, so a stolen password isn't enough. If \
             somebody else may be signed in as you now, set a new password too: that signs out every other browser."
        }
    }
}

/// On Edit User: what somebody has. The only address of theirs is one that isn't on their account any
/// more, by a letter of it.
async fn managed_card(about: &About, state: &State) -> laravel::Result<Card> {
    let registry = engine::registry().await?;
    let named: Vec<String> = state
        .methods
        .iter()
        .map(|method| {
            if method.id == APP {
                APP_LABEL.to_owned()
            } else {
                registry
                    .find(&method.id)
                    .map_or_else(|| method.id.clone(), |channel| channel.label().to_owned())
            }
        })
        .collect();
    let stand = engine::stand(about.person(), state).await?;
    let mut card = Card::new();
    let elsewhere = unproved(about, state).is_some();
    if let Some(proved) = state.proved.as_deref().filter(|_| elsewhere) {
        let still = email::usable(proved).map_or_else(
            || "no code is emailed to them".to_owned(),
            |address| format!("codes by email go to {} still", crate::channel::masked(&address)),
        );
        card = card.notice(Notice::error(format!(
            "Their account's address was changed, and no code has shown that the new one is theirs: {still}. A reset sends \
             them to the account's address from then on, so ask them first whether they changed it."
        )));
    }
    let mailed = matches!(
        &stand,
        Stand::Asked {
            out: Out { mailed: true, .. },
            ..
        } | Stand::Closed { mailed: true, .. }
    );
    if mailed {
        card = card.text(
            "They set their password by a link in an email and haven't signed in since. No code is emailed to them until they \
             have: whoever reads their mail would have both.",
        );
    }
    if named.is_empty() {
        let text = match &stand {
            Stand::Free { required: false } => "Off: they sign in with their password alone.",
            Stand::Free { required: true } => {
                "They set up no way of their own. Their role must use a code, and this site can't email them one: they sign \
                 in with their password alone."
            }
            Stand::Asked { ways, .. } if ways.is_empty() => "They have backup codes and no way to get another code.",
            Stand::Asked { .. } => {
                "They set up no way of their own. Their role must use a code, so codes are emailed to them."
            }
            Stand::Closed { mailed: true, .. } => {
                "They set up no way of their own, and their role must use a code: they can't sign in. After a reset, codes \
                 are emailed to them again. Make sure first that it was them who asked for the new password."
            }
            Stand::Closed { .. } => {
                "They set up no way of their own. Their role must use a code and none can be sent to them now: they can't \
                 sign in."
            }
        };
        card = card.text(text);
        // A browser of somebody who gets their codes by email is remembered too.
        if state.browsers > 0 {
            card = card.row("Remembered browsers", state.browsers.to_string(), None);
        }
        let button = match (elsewhere, state.browsers) {
            (true, _) => "Send codes to the account's address",
            (false, 0) if state.backups_left == 0 && !mailed => return Ok(card),
            (false, 0) => "Reset two-step sign-in",
            (false, _) => "Forget them",
        };

        return Ok(card.buttons([Button::new("reset", button).removes()]));
    }
    let now = match &stand {
        Stand::Asked { own: true, .. } => None,
        Stand::Asked { ways, .. } if ways.is_empty() => {
            Some("None of their ways can be used on this site now: they sign in with a backup code.")
        }
        Stand::Asked { .. } => Some("None of their ways can be used on this site now, so codes are emailed to them."),
        Stand::Closed { mailed: true, .. } => Some(
            "They have no other way to get a code and no backup code: they can't sign in. A reset lets them in. Make sure first \
             that it was them who asked for the new password.",
        ),
        _ => Some("None of their ways can be used on this site now, and they have no backup code: they can't sign in."),
    };
    if let Some(now) = now {
        card = card.text(now);
    }

    Ok(card
        .row("Set up", named.join(", "), None)
        .row("Backup codes", format!("{} left", state.backups_left), None)
        .row("Remembered browsers", state.browsers.to_string(), None)
        .text(
            "A reset is for somebody who can't get a code any more. It takes their ways, their backup codes and their \
             remembered browsers away, and tells them by email. Where their role must use a code, email is how they get \
             one after it: while mail doesn't arrive, a reset keeps them out. Wherever they are signed in now they stay \
             signed in, and type a code there once more where their role must use one. If somebody else may be signed in \
             as them, give them a new password too: that signs out every browser of theirs.",
        )
        .buttons([Button::new("reset", "Reset two-step sign-in").removes()]))
}

/// The codes, once.
fn codes_card(codes: Vec<String>) -> Card {
    Card::new()
        .text(
            "Save your backup codes. Each signs you in once, when you can't get a code: keep them where you keep \
             passwords. They're shown only now.",
        )
        .codes(codes)
        .buttons([Button::new("back", "I've saved them").primary()])
}

// ── What is being set up ────────────────────────────────────────────────────────────────────

/// A way somebody has begun to set up. Nothing of it is stored but its name until a code proved it: it
/// goes to the page they do it on and comes back, encrypted with the application's key. Only this
/// person can finish it, for half an hour, once, and until they call it off or begin another.
#[derive(Serialize, Deserialize)]
struct Begun {
    name: String,
    user: i64,
    way: String,
    /// The app's secret, or where the codes go.
    what: String,
    until: i64,
}

/// Begins a set-up, in the place of any before it.
async fn begin(act: &Act, way: &str, what: &str) -> laravel::Result<String> {
    let person = act.about().person();
    let user = engine::key(person)?;
    store::is_free(person).await?;

    laravel::crypt::encrypt(&Begun {
        name: act.change(people::begins(user)).await?,
        user,
        way: way.to_owned(),
        what: what.to_owned(),
        until: (store::now() + SETTING_UP_TAKES.minutes()).as_second(),
    })
}

/// What was begun, when it is the last this person began and may be finished still.
fn begun(act: &Act, user: i64, state: &State, way: &str) -> Option<Begun> {
    let begun: Begun = laravel::crypt::decrypt(act.value("begun")).ok()?;
    let theirs = begun.user == user && begun.way == way && begun.until > store::now().as_second();

    (theirs && state.begun.as_ref() == Some(&begun.name)).then_some(begun)
}

/// "Cancel", and "I've saved them" under the backup codes: what was begun can't be finished after it.
async fn back(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let user = engine::key(person)?;
    store::is_free(person).await?;
    act.change(people::calls_off(user)).await?;

    Ok(Answer::default())
}

async fn start_app(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let user = engine::key(person)?;
    let state = store::state(user, None).await?;
    if !state.rules.allows(APP) {
        return Ok(Answer::refused(Invalid::form(NOT_HERE)));
    }
    if state.has(APP).is_some() {
        return Ok(already(APP_LABEL));
    }
    let secret = totp::new_secret()?;
    let address = totp::address(&secret, person.email(), &config::site());
    let picture = QrCode::new(address.as_bytes()).map_err(|_| {
        // Of a name or an address that is far too long. The address holds the secret, so it isn't quoted.
        laravel::Error::msg("the address an authenticator app reads doesn't fit in a QR code")
    })?;
    let card = Card::new()
        .text("1. Open your authenticator app (Google Authenticator, 1Password, Authy or another) and scan this code.")
        .squares(
            "QR code for your authenticator app",
            picture.width(),
            picture.to_colors().into_iter().map(|color| color == Color::Dark),
        )
        .text(format!(
            "Can't scan it? Enter this key in the app instead: {}",
            totp::grouped(&secret)
        ))
        .text("2. Enter the 6-digit code the app shows, to check it's set up right.")
        .code("code", "Code from the app")
        .buttons([
            Button::new("confirm_app", "Turn on")
                .primary()
                .with("begun", begin(act, APP, &secret).await?),
            Button::new("back", "Cancel"),
        ]);

    Ok(Answer::show(card))
}

async fn confirm_app(act: &Act) -> laravel::Result<Answer> {
    let user = engine::key(act.about().person())?;
    let state = store::state(user, None).await?;
    if state.has(APP).is_some() {
        return Ok(already(APP_LABEL));
    }
    let Some(begun) = begun(act, user, &state, APP) else {
        return Ok(Answer::refused(Invalid::form(START_AGAIN)));
    };
    let Some(step) = totp::step(&begun.what, &digits(act), store::now())? else {
        return Ok(Answer::refused(Invalid::field("code", WRONG_APP_CODE)));
    };
    let way = Confirmed {
        method: APP.to_owned(),
        secret: Some(laravel::crypt::encrypt_string(&begun.what)?),
        address: None,
        proved: None,
        // The step this code was of is used, so the same code signs nobody in after it.
        last_step: Some(step),
        begun: begun.name,
    };

    keep(act, user, APP_LABEL, way).await
}

/// The code that was typed, without the space an app or a mail shows in its middle.
fn digits(act: &Act) -> String {
    act.value("code").chars().filter(|c| !c.is_whitespace()).collect()
}

fn already(label: &str) -> Answer {
    Answer::refused(Invalid::form(format!(
        "{label} is set up already. Reload the page to see it."
    )))
}

/// The channel an action names, when the site has it and it works.
async fn named(act: &Act, state: &State) -> laravel::Result<Option<Arc<dyn AnyChannel>>> {
    let Some(channel) = engine::registry().await?.find(act.value("way")) else {
        return Ok(None);
    };

    Ok(works(&*channel, state, &mut Asking::new()).await.then_some(channel))
}

/// Whether there is nothing left to set up for `channel`: they have it, and it isn't the one that would show that
/// their account's new address is theirs.
fn is_done(act: &Act, state: &State, channel: &dyn AnyChannel) -> bool {
    let moves = engine::proves_the_address(channel) && unproved(act.about(), state).is_some();

    state.has(channel.id()).is_some() && !moves
}

/// The address of the account a channel without a field sends the code of a set-up to: the one that code is to show
/// as theirs, or else the one its codes for signing in will go to.
fn of_the_account<'a>(channel: &dyn AnyChannel, act: &'a Act, state: &'a State) -> &'a str {
    let email = act.about().person().email();

    if engine::proves_the_address(channel) {
        email
    } else {
        state.proved.as_deref().unwrap_or(email)
    }
}

/// The first press on a channel: its field, when it asks for an address, or a code at once.
async fn start(act: &Act) -> laravel::Result<Answer> {
    let state = store::state(engine::key(act.about().person())?, None).await?;
    let Some(channel) = named(act, &state).await? else {
        return Ok(Answer::refused(Invalid::form(NOT_HERE)));
    };
    let Some(field) = channel.asks_for() else {
        return send(act).await;
    };

    Ok(Answer::show(address_card(&*channel, field)))
}

fn address_card(channel: &dyn AnyChannel, field: Field) -> Card {
    Card::new()
        .text("A code is sent there, to check that it's yours.")
        .field(field)
        .buttons([
            Button::new("send", "Send a code").primary().with("way", channel.id()),
            Button::new("back", "Cancel"),
        ])
}

/// Sends the code that confirms an address, or another one.
async fn send(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let user = engine::key(person)?;
    let state = store::state_to_send(user, None, Purpose::SetUp).await?;
    let Some(channel) = named(act, &state).await? else {
        return Ok(Answer::refused(Invalid::form(NOT_HERE)));
    };
    if is_done(act, &state, &*channel) {
        return Ok(already(channel.label()));
    }
    let field = channel.asks_for();
    let typed = match &field {
        None => of_the_account(&*channel, act, &state).to_owned(),
        // "Send a new code" types nothing: it is the address that was named.
        Some(field) => {
            begun(act, user, &state, channel.id()).map_or_else(|| act.value(&field.key).to_owned(), |begun| begun.what)
        }
    };
    let kept = channel.address(&typed).and_then(|address| {
        // The account's own isn't written down, so its length is the application's.
        if field.is_some() && address.len() > LONGEST_ADDRESS {
            return Err(TOO_LONG.to_owned());
        }

        Ok(address)
    });
    let address = match (kept, field) {
        (Ok(address), _) => address,
        (Err(why), Some(field)) => return Ok(Answer::refused(Invalid::field(field.key, why))),
        (Err(why), None) => return Ok(Answer::refused(Invalid::form(why))),
    };
    let letter = Letter {
        user,
        channel: Arc::clone(&channel),
        address: address.clone(),
        purpose: Purpose::SetUp,
        known: false,
    };
    if let Err(refusal) = sent::send(person, letter, &state.earlier).await? {
        return Ok(Answer::refused(Invalid::form(refusal)));
    }
    let begun = begin(act, channel.id(), &address).await?;
    let card = Card::new()
        .text(format!(
            "We sent a code to {}. Enter it to turn this on.",
            channel.masked(&address)
        ))
        .code("code", "Code")
        .buttons([
            Button::new("confirm", "Turn on")
                .primary()
                .with("way", channel.id())
                .with("begun", begun.clone()),
            Button::new("send", "Send a new code")
                .with("way", channel.id())
                .with("begun", begun),
            Button::new("back", "Cancel"),
        ]);

    Ok(Answer::show(card))
}

async fn confirm(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let user = engine::key(person)?;
    let state = store::state(user, None).await?;
    let Some(channel) = named(act, &state).await? else {
        return Ok(Answer::refused(Invalid::form(NOT_HERE)));
    };
    if is_done(act, &state, &*channel) {
        return Ok(already(channel.label()));
    }
    let Some(begun) = begun(act, user, &state, channel.id()) else {
        return Ok(Answer::refused(Invalid::form(START_AGAIN)));
    };
    let named = channel.asks_for().is_some();
    // The account has another address by now, so the code says nothing of where the next one would go.
    if !named && channel.address(of_the_account(&*channel, act, &state)).ok().as_ref() != Some(&begun.what) {
        return Ok(Answer::refused(Invalid::form(START_AGAIN)));
    }
    let letter = Letter {
        user,
        channel: Arc::clone(&channel),
        address: begun.what.clone(),
        purpose: Purpose::SetUp,
        known: false,
    };
    // In a change of its own, and not in the one that keeps the way, which is undone when it is refused: a wrong try
    // stays counted.
    let redeems = || {
        let (letter, code) = (letter.clone(), digits(act));

        async move { sent::redeem(&letter, &code, None).await }
    };
    if !store::about(person, redeems).await?.unwrap_or_default() {
        return Ok(Answer::refused(Invalid::field("code", WRONG_SENT_CODE)));
    }
    let way = Confirmed {
        method: channel.id().to_owned(),
        secret: None,
        // An address they named is this way's own. The account's is the person's, for every code and notice
        // that goes there, and only a mail that arrived shows that it is.
        address: named.then(|| begun.what.clone()),
        proved: (!named && engine::proves_the_address(&*channel)).then_some(begun.what),
        last_step: None,
        begun: begun.name,
    };

    keep(act, user, channel.label(), way).await
}

/// Keeps a way that a code proved, and shows the backup codes that came with a first one.
async fn keep(act: &Act, user: i64, label: &str, way: Confirmed) -> laravel::Result<Answer> {
    let (email, name) = (act.about().person().email().to_owned(), label.to_owned());
    let kept = act
        .change(async move {
            // Whoever had the codes until now is told of it, and not the address that is new.
            let to = people::notices_go_to(user, &email).await?;
            let kept = store::add(user, way).await?;
            match &kept {
                Kept::New { .. } => email::tell(user, to, Change::Added(name)).await?,
                Kept::Moved { .. } => email::tell(user, to, Change::Moved).await?,
                _ => {}
            }

            Ok(kept)
        })
        .await?;
    let refused = |why: &str| Ok(Answer::refused(Invalid::form(why)));
    // They proved a code just now, so this session needn't be asked for one.
    let (codes, mark) = match kept {
        Kept::Already => return Ok(already(label)),
        Kept::Off => return refused(NOT_HERE),
        Kept::CalledOff => return refused(START_AGAIN),
        Kept::TooMany => return refused(TOO_MANY_CHANGES),
        Kept::Moved { mark } => {
            let done = format!("Codes go to your account's new address from now on. {OTHERS_ARE_ASKED}");

            return Ok(Answer::done(done).passed().marked(mark));
        }
        Kept::New { codes, mark } => (codes, mark),
    };
    let done = format!("{label} is on: you're asked for a code from the next time you sign in.");

    let answer = if codes.is_empty() {
        Answer::done(done)
    } else {
        Answer::show(codes_card(codes)).say(Notice::success(done))
    };

    Ok(answer.passed().marked(mark))
}

/// Whether somebody may be left without a way of their own. Where a role of theirs must use a code,
/// their codes go to their account's address then, so one has to have come there: else nobody knows that
/// they can sign in again, and the one who made the rule may be the only one who could take it back.
async fn may_go_without(act: &Act, state: &State) -> laravel::Result<bool> {
    let person = act.about().person();
    if !engine::must_use_a_code(person, state).await? {
        return Ok(true);
    }
    let nothing = State {
        methods: Vec::new(),
        backups_left: 0,
        ..state.clone()
    };

    Ok(match engine::stand(person, &nothing).await? {
        Stand::Free { .. } => true,
        Stand::Asked { ways, .. } => {
            let goes_there =
                |way: &Way| matches!(way, Way::Channel { address, .. } if state.proved.as_ref() == Some(address));

            state.reached && unproved(act.about(), state).is_none() && ways.iter().any(goes_there)
        }
        Stand::Closed { .. } => false,
    })
}

// ── What is taken away ──────────────────────────────────────────────────────────────────────

async fn remove(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let (user, way) = (engine::key(person)?, act.value("way").to_owned());
    // A way whose package is gone is still theirs to remove, by the name it is stored under.
    let label = if way == APP {
        APP_LABEL.to_owned()
    } else {
        engine::registry()
            .await?
            .find(&way)
            .map_or_else(|| way.clone(), |channel| channel.label().to_owned())
    };
    let state = store::state(user, None).await?;
    let last = may_go_without(act, &state).await?;
    let (email, name, taken) = (person.email().to_owned(), label.clone(), way.clone());
    store::is_free(person).await?;
    let removed = act
        .change(async move {
            let removed = store::remove(user, &taken, last, &state.rules).await?;
            if matches!(removed, Taken::Gone { .. }) {
                let to = people::notices_go_to(user, &email).await?;
                email::tell(user, to, Change::Removed(name)).await?;
            }

            Ok(removed)
        })
        .await?;
    let why = match removed {
        Taken::Gone { mark, last } => {
            let done = format!("{label} was removed from your sign-in.");
            let done = if last { done } else { format!("{done} {ALL_ARE_ASKED}") };

            return Ok(Answer::done(done).marked(mark));
        }
        Taken::NotThere => "That way isn't set up. Reload the page to see what is.",
        Taken::TheirLast => NO_CODE_CAME_YET,
        Taken::RulesChanged => RULES_CHANGED,
        Taken::TooMany => TOO_MANY_CHANGES,
    };

    Ok(Answer::refused(Invalid::form(why)))
}

async fn new_codes(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let (user, email) = (engine::key(person)?, person.email().to_owned());
    store::is_free(person).await?;
    let made = act
        .change(async move {
            let made = store::new_backup_codes(user).await?;
            if matches!(made, NewCodes::Made(_)) {
                let to = people::notices_go_to(user, &email).await?;
                email::tell(user, to, Change::NewBackupCodes).await?;
            }

            Ok(made)
        })
        .await?;
    let why = match made {
        NewCodes::Made(codes) => {
            return Ok(Answer::show(codes_card(codes)).say(Notice::success(
                "You have new backup codes. The old ones stopped working.",
            )));
        }
        NewCodes::NoWay => "Set up a way to get codes first: backup codes stand in for it.",
        NewCodes::TooMany => TOO_MANY_CHANGES,
    };

    Ok(Answer::refused(Invalid::form(why)))
}

async fn forget(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let user = engine::key(person)?;
    store::is_free(person).await?;
    let mark = act.change(async move { store::forget_browsers(user).await }).await?;

    Ok(Answer::done(
        "Every browser is asked for a code at its next sign-in. One that is signed in now is asked before it changes \
         anything, and within a quarter of an hour. This one goes on, if you typed a code when you signed in here.",
    )
    .marked(mark))
}

/// A manager's reset of somebody who can't get in any more.
async fn reset(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let (user, email) = (engine::key(person)?, person.email().to_owned());
    store::is_free(person).await?;
    act.change(async move {
        for (to, change) in crate::reset::reset(user, &email).await?.told() {
            email::tell(user, to, change).await?;
        }

        Ok(())
    })
    .await?;
    let done = format!("Two-step sign-in was reset for {}.", person.name());

    Ok(Answer::done(if reaches_people().await == Reach::Nobody {
        format!("{done} This site's mail reaches nobody now, so tell them yourself.")
    } else {
        done
    }))
}
