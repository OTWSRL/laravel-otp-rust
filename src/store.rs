//! What is kept about a person's sign-in, and every write to it.
//!
//! Whoever changes more than one row holds the settings' row while they do: it is the one lock of
//! this package. It comes after whatever the admin holds for a change, and in front of every other
//! row here, so no two changes wait for each other in a circle.

use laravel::db::{self, Builder, col, values};
use laravel::time::{Timestamp, ToSpan};

use crate::names::APP;
use crate::rules::{ROW, Rules, TABLE};
use crate::secrets::{self, BACKUP_CODES, Keys};

const METHODS: &str = "otp_methods";
const BACKUPS: &str = "otp_backup_codes";
const CODES: &str = "otp_codes";
const BROWSERS: &str = "otp_browsers";

const NO_SETTINGS: &str = "two-step sign-in has no settings: the one row of `otp_settings` isn't there. Run `migrate`; \
                           if the table is there and empty, insert a row with the id 1 and the choices `{}`.";

pub(crate) fn now() -> Timestamp {
    laravel::now().timestamp()
}

/// A way somebody set up.
pub(crate) struct Method {
    /// `app`, or a channel's id.
    pub(crate) id: String,
    /// An app's secret, encrypted.
    secret: Option<String>,
    /// Where a channel's codes go, when the person named it.
    pub(crate) address: Option<String>,
}

/// All there is about one person, and the rules.
pub(crate) struct State {
    pub(crate) rules: Rules,
    /// In the order they were set up.
    pub(crate) methods: Vec<Method>,
    pub(crate) backups_left: i64,
    pub(crate) backups_made: i64,
    /// How many browsers aren't asked.
    pub(crate) browsers: i64,
    /// Whether the browser that was asked about is one of them.
    pub(crate) known: bool,
}

#[derive(db::FromRow)]
struct Read {
    choices: String,
    method: Option<String>,
    secret: Option<String>,
    address: Option<String>,
    backups_left: i64,
    backups_made: i64,
    browsers: i64,
    known: i64,
}

/// The settings and everything about `user`, in one statement. It is asked of the database that is
/// written to: a copy that lags behind could still say what was so before a change.
///
/// # Errors
///
/// Fails when the settings aren't there or can't be read, and with the database.
pub(crate) async fn state(user: i64, browser: Option<&str>) -> laravel::Result<State> {
    let of = |table: &str| db::table(table).filter(col(format!("{table}.user_id")).eq(user));
    let count = |rows: Builder| rows.select([col("*").count()]);
    let remembered = || of(BROWSERS).filter(col(format!("{BROWSERS}.expires_at")).gt(now()));

    let rows: Vec<Read> = db::table(TABLE)
        .left_join(METHODS, col(format!("{METHODS}.user_id")).eq(user))
        .filter(col(format!("{TABLE}.id")).eq(ROW))
        .select((
            col(format!("{TABLE}.choices")),
            col(format!("{METHODS}.method")),
            col(format!("{METHODS}.secret")),
            col(format!("{METHODS}.address")),
            count(of(BACKUPS).filter(col(format!("{BACKUPS}.used_at")).is_null())).alias("backups_left"),
            count(of(BACKUPS)).alias("backups_made"),
            count(remembered()).alias("browsers"),
            // No browser is kept under an empty name.
            count(remembered().filter(col(format!("{BROWSERS}.browser_hash")).eq(browser.unwrap_or_default())))
                .alias("known"),
        ))
        .order_by(col(format!("{METHODS}.id")).asc())
        .use_write_connection()
        .get()
        .await?;
    let Some(first) = rows.first() else {
        return Err(laravel::Error::msg(NO_SETTINGS));
    };

    Ok(State {
        rules: Rules::stored(&first.choices)?,
        backups_left: first.backups_left,
        backups_made: first.backups_made,
        browsers: first.browsers,
        known: first.known > 0,
        methods: rows
            .into_iter()
            .filter_map(|row| {
                Some(Method {
                    id: row.method?,
                    secret: row.secret,
                    address: row.address,
                })
            })
            .collect(),
    })
}

/// The settings as they are stored, for the screen that changes them.
pub(crate) async fn choices() -> laravel::Result<String> {
    settings()
        .value("choices")
        .await?
        .ok_or_else(|| laravel::Error::msg(NO_SETTINGS))
}

fn settings() -> Builder {
    db::table(TABLE).filter(col("id").eq(ROW)).use_write_connection()
}

/// Takes the settings' row until the transaction ends, and gives the rules as they are then.
pub(crate) async fn hold() -> laravel::Result<Rules> {
    let choices: Option<String> = settings().lock_for_update().value("choices").await?;

    Rules::stored(&choices.ok_or_else(|| laravel::Error::msg(NO_SETTINGS))?)
}

/// Stores the settings. Inside the admin's transaction for a save.
///
/// A browser that was remembered for longer than one can be now is forgotten.
pub(crate) async fn save(choices: &str, rules: &Rules) -> laravel::Result<()> {
    settings().lock_for_update().value::<String>("choices").await?;
    settings().update(values! { choices: choices }).await?;
    let latest = now() + (i64::from(rules.remember_days) * 24).hours();
    db::table(BROWSERS)
        .filter(col("expires_at").gt(latest))
        .delete()
        .await?;

    Ok(())
}

// ── Ways ────────────────────────────────────────────────────────────────────────────────────

/// What came of keeping a way somebody confirmed.
pub(crate) enum Kept {
    /// It is there now, and with it these backup codes when the person had none.
    New(Vec<String>),
    /// They have that way already.
    Already,
    /// The settings turned it off meanwhile.
    Off,
}

/// Keeps a way that was just confirmed with a code. Inside the transaction of a change.
pub(crate) async fn add(
    user: i64,
    method: &str,
    secret: Option<String>,
    address: Option<String>,
    last_step: Option<i64>,
) -> laravel::Result<Kept> {
    if !hold().await?.allows(method) {
        return Ok(Kept::Off);
    }
    let have: Vec<String> = theirs(METHODS, user).pluck("method").await?;
    if have.iter().any(|one| one == method) {
        return Ok(Kept::Already);
    }
    if have.is_empty() {
        // Nothing of an earlier time counts beside a first way: a browser remembered back then
        // would never be asked for the code that was just set up.
        theirs(BROWSERS, user).delete().await?;
        theirs(BACKUPS, user).delete().await?;
    }
    db::table(METHODS)
        .insert(values! {
            user_id: user,
            method: method,
            secret: secret,
            address: address,
            last_step: last_step,
            created_at: now(),
        })
        .await?;
    let has_codes = theirs(BACKUPS, user).filter(col("used_at").is_null()).exists().await?;

    Ok(Kept::New(if has_codes {
        Vec::new()
    } else {
        backup_codes(user).await?
    }))
}

/// Takes a way away, and with the last one the backup codes and the remembered browsers, which
/// stand in for it. Inside the transaction of a change. `false` when they have no such way.
pub(crate) async fn remove(user: i64, method: &str) -> laravel::Result<bool> {
    hold().await?;
    if theirs(METHODS, user).filter(col("method").eq(method)).delete().await? == 0 {
        return Ok(false);
    }
    if !theirs(METHODS, user).exists().await? {
        theirs(BACKUPS, user).delete().await?;
        theirs(BROWSERS, user).delete().await?;
    }

    Ok(true)
}

/// What there was about somebody, before all of it was removed.
pub(crate) struct Gone {
    /// A way, a backup code or a remembered browser: something of theirs to tell them about.
    pub(crate) set_up: bool,
    /// Codes that were sent to them.
    pub(crate) codes: bool,
}

/// Removes all there is about somebody.
pub(crate) async fn forget(user: i64) -> laravel::Result<Gone> {
    settings().lock_for_update().value::<String>("choices").await?;
    let mut found = 0;
    for table in [METHODS, BACKUPS, BROWSERS] {
        found += theirs(table, user).delete().await?;
    }

    Ok(Gone {
        set_up: found > 0,
        codes: theirs(CODES, user).delete().await? > 0,
    })
}

fn theirs(table: &str, user: i64) -> Builder {
    db::table(table).filter(col("user_id").eq(user))
}

/// Whether `code` is one the person's app shows now, and used for the first time: each step of
/// thirty seconds is good once, and none before it any more.
pub(crate) async fn uses_app_code(user: i64, state: &State, code: &str) -> laravel::Result<bool> {
    let secret = state
        .methods
        .iter()
        .find(|method| method.id == APP)
        .and_then(|method| method.secret.as_deref());
    let Some(secret) = secret else {
        return Ok(false);
    };
    let secret = laravel::crypt::decrypt_string(secret).map_err(|_| {
        laravel::Error::msg(
            "the secret of an authenticator app can't be decrypted: was APP_KEY changed without keeping the old one in \
             APP_PREVIOUS_KEYS?",
        )
    })?;
    let Some(step) = crate::totp::step(&secret, code, now())? else {
        return Ok(false);
    };
    // Of two requests with one code, one finds the row as it was.
    let used = theirs(METHODS, user)
        .filter(col("method").eq(APP) & (col("last_step").is_null() | col("last_step").lt(step)))
        .update(values! { last_step: step })
        .await?;

    Ok(used == 1)
}

// ── Backup codes ────────────────────────────────────────────────────────────────────────────

/// New backup codes in the place of those there are. Inside a transaction.
async fn backup_codes(user: i64) -> laravel::Result<Vec<String>> {
    let keys = Keys::of_the_application()?;
    let codes = (0..BACKUP_CODES)
        .map(|_| secrets::backup_code())
        .collect::<laravel::Result<Vec<String>>>()?;
    let person = user.to_string();
    let rows: Vec<db::Values> = codes
        .iter()
        .filter_map(|code| secrets::plain_backup_code(code))
        .map(|code| values! { user_id: user, code_hash: keys.hash(&["backup", &person, &code]) })
        .collect();
    theirs(BACKUPS, user).delete().await?;
    db::table(BACKUPS).insert(rows).await?;

    Ok(codes)
}

/// The same for somebody who asks for new ones. `None` when they have no way of their own that the
/// codes would stand in for. Inside the transaction of a change.
pub(crate) async fn new_backup_codes(user: i64) -> laravel::Result<Option<Vec<String>>> {
    hold().await?;
    if !theirs(METHODS, user).exists().await? {
        return Ok(None);
    }

    backup_codes(user).await.map(Some)
}

/// Uses up a backup code, and says how many are left. `None` when it is none of theirs.
pub(crate) async fn uses_backup_code(user: i64, typed: &str) -> laravel::Result<Option<usize>> {
    let Some(code) = secrets::plain_backup_code(typed) else {
        return Ok(None);
    };
    let unused = theirs(BACKUPS, user).filter(col("used_at").is_null());
    let rows: Vec<(i64, String)> = unused
        .clone()
        .select(("id", "code_hash"))
        .use_write_connection()
        .get()
        .await?;
    let (keys, person) = (Keys::of_the_application()?, user.to_string());
    let parts = ["backup", person.as_str(), code.as_str()];
    // Every one is compared, whichever it is.
    let found = rows.iter().fold(
        None,
        |found, (id, hash)| {
            if keys.made(hash, &parts) { Some(*id) } else { found }
        },
    );
    let Some(id) = found else {
        return Ok(None);
    };
    let used = unused
        .filter(col("id").eq(id))
        .update(values! { used_at: now() })
        .await?;

    Ok((used == 1).then(|| rows.len() - 1))
}

// ── Remembered browsers ─────────────────────────────────────────────────────────────────────

/// Doesn't ask this browser for `days`, or for as long as the settings allow by now.
pub(crate) async fn remember(user: i64, browser: &str, days: u16) -> laravel::Result<()> {
    db::transaction(async |_| {
        let days = days.min(hold().await?.remember_days);
        let now = now();
        theirs(BROWSERS, user)
            .filter(col("expires_at").le(now) | col("browser_hash").eq(browser))
            .delete()
            .await?;
        if days > 0 {
            db::table(BROWSERS)
                .insert(values! {
                    user_id: user,
                    browser_hash: browser,
                    expires_at: now + (i64::from(days) * 24).hours(),
                })
                .await?;
        }

        Ok(())
    })
    .await
}

pub(crate) async fn forget_browsers(user: i64) -> laravel::Result<()> {
    hold().await?;
    theirs(BROWSERS, user).delete().await?;

    Ok(())
}
