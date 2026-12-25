//! The section on Profile, where a person sets their own sign-in up, and on Edit User, where a
//! manager sees how somebody's stands and can reset it.

use std::sync::Arc;

use laravel::time::ToSpan;
use otwdesign_admin::{About, Act, Answer, Asks, Button, Card, Field, Invalid, Notice, Section};
use qrcode::{Color, QrCode};
use serde::{Deserialize, Serialize};

use crate::channel::{AnyChannel, Purpose};
use crate::email::{self, Change};
use crate::engine::{self, Required};
use crate::names::{APP, EMAIL};
use crate::sent::{self, Letter};
use crate::store::{self, Kept, State};
use crate::{config, totp};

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
const NOT_IN_USE: &str = "Set up, but not in use on this site right now.";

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
        match (act.about().own(), act.action()) {
            (true, "start_app") => start_app(act).await,
            (true, "confirm_app") => confirm_app(act).await,
            (true, "start") => start(act).await,
            (true, "send") => send(act).await,
            (true, "confirm") => confirm(act).await,
            (true, "remove") => remove(act).await,
            (true, "new_codes") => new_codes(act).await,
            (true, "forget") => forget(act).await,
            (true, "back") => Ok(Answer::default()),
            (false, "reset") => reset(act).await,
            _ => Ok(Answer::refused(Invalid::form("There is no such button here."))),
        }
    }
}

// ── What is shown ───────────────────────────────────────────────────────────────────────────

/// Whether `channel` can be used here now. For a page: a channel that can't say is one that can't,
/// and the page stands, with the button that removes it.
async fn works(channel: &dyn AnyChannel, state: &State) -> bool {
    if !state.rules.allows(channel.id()) {
        return false;
    }

    channel.ready().await.unwrap_or_else(|error| {
        tracing::error!(channel = channel.id(), %error, "Two-step sign-in: a channel couldn't say whether it can send");
        false
    })
}

fn remove_button(way: &str) -> Button {
    Button::new("remove", "Remove").removes().with("way", way)
}

/// On one's own Profile.
async fn own_card(about: &About, state: &State) -> laravel::Result<Card> {
    let has = |id: &str| state.methods.iter().find(|method| method.id == id);
    let (mut ways, mut in_use) = (Vec::new(), 0);

    let app = state.rules.allows(APP);
    match (has(APP), app) {
        (Some(_), true) => {
            in_use += 1;
            ways.push((
                APP_LABEL.to_owned(),
                "On: you're asked for a code from your app when you sign in.".to_owned(),
                Some(remove_button(APP)),
            ));
        }
        (Some(_), false) => ways.push((APP_LABEL.to_owned(), NOT_IN_USE.to_owned(), Some(remove_button(APP)))),
        (None, true) => ways.push((
            APP_LABEL.to_owned(),
            "Codes from an app on your phone. They work without a signal, and can't be intercepted.".to_owned(),
            Some(Button::new("start_app", "Set up an app")),
        )),
        (None, false) => {}
    }
    let mut email_works = false;
    for channel in engine::registry().await?.channels() {
        let (id, label) = (channel.id(), channel.label().to_owned());
        let works = works(&*channel, state).await;
        email_works |= works && id == EMAIL;
        let method = has(id);
        let address = engine::address(
            &*channel,
            about.person(),
            method.and_then(|method| method.address.as_deref()),
        );
        let shown = address.map(|address| channel.masked(&address));
        match (method, works) {
            (Some(_), true) => {
                in_use += 1;
                let text = shown.map_or("On.".to_owned(), |to| format!("On: codes go to {to}."));
                ways.push((label, text, Some(remove_button(id))));
            }
            (Some(_), false) => ways.push((label, NOT_IN_USE.to_owned(), Some(remove_button(id)))),
            (None, true) => {
                let text = match (channel.asks_for().is_some(), shown) {
                    (true, _) => "Codes go to an address you name.".to_owned(),
                    (false, Some(to)) => format!("Codes go to {to}."),
                    (false, None) => continue,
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
    card = card.text(if in_use > 0 {
        "On: after your password, you're asked for a code."
    } else if state.rules.roles.is_empty() || !is_required(about, state).await? {
        "Off: you sign in with your password alone. Set up a way to get a code, so a stolen password isn't enough."
    } else if email_works {
        "Your role must sign in with a code. Until you set up a way of your own, codes are emailed to you."
    } else {
        "Your role must sign in with a code. Set up a way to get one."
    });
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

async fn is_required(about: &About, state: &State) -> laravel::Result<bool> {
    Ok(!matches!(engine::required(about.person(), state).await?, Required::No))
}

/// On Edit User: what somebody has, and no address of theirs.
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
    if named.is_empty() {
        let text = match engine::required(about.person(), state).await? {
            Required::No => "Off: they sign in with their password alone.",
            Required::ByEmail(_) => {
                "They set up no way of their own. Their role must use a code, so codes are emailed to them."
            }
            Required::ButNoMail => {
                "They set up no way of their own. Their role must use a code, and this site can't email them one: they sign \
                 in with their password alone."
            }
        };
        let card = Card::new().text(text);
        // A browser of somebody who gets their codes by email is remembered too.
        if state.browsers == 0 {
            return Ok(card);
        }

        return Ok(card
            .row("Remembered browsers", state.browsers.to_string(), None)
            .buttons([Button::new("reset", "Forget them").removes()]));
    }

    Ok(Card::new()
        .row("Set up", named.join(", "), None)
        .row("Backup codes", format!("{} left", state.backups_left), None)
        .row("Remembered browsers", state.browsers.to_string(), None)
        .text(
            "A reset is for somebody who can't get a code any more. It takes their ways, their backup codes and their \
             remembered browsers away, and tells them by email.",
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

/// A way somebody has begun to set up. Nothing of it is stored until a code proved it: it goes to
/// the page they do it on and comes back, encrypted with the application's key, and only this
/// person can finish it, for half an hour.
#[derive(Serialize, Deserialize)]
struct Begun {
    user: i64,
    way: String,
    /// The app's secret, or where the codes go.
    what: String,
    until: i64,
}

fn seal(user: i64, way: &str, what: &str) -> laravel::Result<String> {
    laravel::crypt::encrypt(&Begun {
        user,
        way: way.to_owned(),
        what: what.to_owned(),
        until: (store::now() + SETTING_UP_TAKES.minutes()).as_second(),
    })
}

fn unseal(act: &Act, user: i64, way: &str) -> Option<String> {
    let begun: Begun = laravel::crypt::decrypt(act.value("begun")).ok()?;

    (begun.user == user && begun.way == way && begun.until > store::now().as_second()).then_some(begun.what)
}

async fn start_app(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let user = engine::key(person)?;
    let state = store::state(user, None).await?;
    if !state.rules.allows(APP) {
        return Ok(Answer::refused(Invalid::form(NOT_HERE)));
    }
    if state.methods.iter().any(|method| method.id == APP) {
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
                .with("begun", seal(user, APP, &secret)?),
            Button::new("back", "Cancel"),
        ]);

    Ok(Answer::show(card))
}

async fn confirm_app(act: &Act) -> laravel::Result<Answer> {
    let user = engine::key(act.about().person())?;
    let Some(secret) = unseal(act, user, APP) else {
        return Ok(Answer::refused(Invalid::form(START_AGAIN)));
    };
    let Some(step) = totp::step(&secret, &digits(act), store::now())? else {
        return Ok(Answer::refused(Invalid::field("code", WRONG_APP_CODE)));
    };
    let secret = laravel::crypt::encrypt_string(&secret)?;

    // The step this code was of is used, so the same code signs nobody in after it.
    keep(act, user, APP, APP_LABEL, Some(secret), None, Some(step)).await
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

/// The channel an action names, when the site has it and it works. An error of the channel's own
/// is passed on: nothing was done.
async fn named(act: &Act, state: &State) -> laravel::Result<Option<Arc<dyn AnyChannel>>> {
    let id = act.value("way");
    let Some(channel) = engine::registry().await?.find(id).filter(|_| state.rules.allows(id)) else {
        return Ok(None);
    };

    Ok(channel.ready().await?.then_some(channel))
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
    let state = store::state(user, None).await?;
    let Some(channel) = named(act, &state).await? else {
        return Ok(Answer::refused(Invalid::form(NOT_HERE)));
    };
    if state.methods.iter().any(|method| method.id == channel.id()) {
        return Ok(already(channel.label()));
    }
    let field = channel.asks_for();
    let typed = match &field {
        None => person.email().to_owned(),
        // "Send a new code" types nothing: it is the address that was named.
        Some(field) => unseal(act, user, channel.id()).unwrap_or_else(|| act.value(&field.key).to_owned()),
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
        channel: &*channel,
        address: &address,
        purpose: Purpose::SetUp,
    };
    if let Err(refusal) = sent::send(letter).await? {
        return Ok(Answer::refused(Invalid::form(refusal)));
    }
    let begun = seal(user, channel.id(), &address)?;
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
    let user = engine::key(act.about().person())?;
    let state = store::state(user, None).await?;
    let Some(channel) = named(act, &state).await? else {
        return Ok(Answer::refused(Invalid::form(NOT_HERE)));
    };
    let Some(address) = unseal(act, user, channel.id()) else {
        return Ok(Answer::refused(Invalid::form(START_AGAIN)));
    };
    let letter = Letter {
        user,
        channel: &*channel,
        address: &address,
        purpose: Purpose::SetUp,
    };
    // Outside the change, which is undone when it is refused: a wrong try stays counted.
    if !sent::redeem(&letter, &digits(act)).await? {
        return Ok(Answer::refused(Invalid::field("code", WRONG_SENT_CODE)));
    }
    // The address of the account is not written down: it is the one the account has at the time.
    let named = channel.asks_for().map(|_| address.clone());

    keep(act, user, channel.id(), channel.label(), None, named, None).await
}

/// Keeps a way that a code proved, and shows the backup codes that came with a first one.
async fn keep(
    act: &Act,
    user: i64,
    way: &str,
    label: &str,
    secret: Option<String>,
    address: Option<String>,
    step: Option<i64>,
) -> laravel::Result<Answer> {
    let to = act.about().person().email().to_owned();
    let (way, name) = (way.to_owned(), label.to_owned());
    let kept = act
        .change(async move {
            let kept = store::add(user, &way, secret, address, step).await?;
            if matches!(kept, Kept::New(_)) {
                email::tell(user, to, Change::Added(name)).await?;
            }

            Ok(kept)
        })
        .await?;
    let codes = match kept {
        Kept::Already => return Ok(already(label)),
        Kept::Off => return Ok(Answer::refused(Invalid::form(NOT_HERE))),
        Kept::New(codes) => codes,
    };
    let done = format!("{label} is on: you're asked for a code from the next time you sign in.");

    // They proved a code just now, so this session needn't be asked for one.
    Ok(if codes.is_empty() {
        Answer::done(done).passed()
    } else {
        Answer::show(codes_card(codes)).say(Notice::success(done)).passed()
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
    let (to, name, taken) = (person.email().to_owned(), label.clone(), way.clone());
    let removed = act
        .change(async move {
            let removed = store::remove(user, &taken).await?;
            if removed {
                email::tell(user, to, Change::Removed(name)).await?;
            }

            Ok(removed)
        })
        .await?;
    if !removed {
        return Ok(Answer::refused(Invalid::form(
            "That way isn't set up. Reload the page to see what is.",
        )));
    }

    Ok(Answer::done(format!("{label} was removed from your sign-in.")))
}

async fn new_codes(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let (user, to) = (engine::key(person)?, person.email().to_owned());
    let codes = act
        .change(async move {
            let codes = store::new_backup_codes(user).await?;
            if codes.is_some() {
                email::tell(user, to, Change::NewBackupCodes).await?;
            }

            Ok(codes)
        })
        .await?;
    let Some(codes) = codes else {
        return Ok(Answer::refused(Invalid::form(
            "Set up a way to get codes first: backup codes stand in for it.",
        )));
    };

    Ok(Answer::show(codes_card(codes)).say(Notice::success(
        "You have new backup codes. The old ones stopped working.",
    )))
}

async fn forget(act: &Act) -> laravel::Result<Answer> {
    let user = engine::key(act.about().person())?;
    act.change(async move { store::forget_browsers(user).await }).await?;

    Ok(Answer::done("Every browser is asked for a code again."))
}

/// A manager's reset of somebody who can't get in any more.
async fn reset(act: &Act) -> laravel::Result<Answer> {
    let person = act.about().person();
    let (user, to) = (engine::key(person)?, person.email().to_owned());
    act.change(async move {
        if store::forget(user).await?.set_up {
            email::tell(user, to, Change::Reset).await?;
        }

        Ok(())
    })
    .await?;

    Ok(Answer::done(format!(
        "Two-step sign-in was reset for {}.",
        person.name()
    )))
}
