//! A host application for the tests: its own users table, the admin, this package, a post that
//! keeps the mails, and a pager that keeps the pages.
#![allow(dead_code)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use laravel::auth::{Auth, Authenticatable, RememberToken};
use laravel::config::mail::MailerConfig;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::mail::{Email, SentMessage, Transport};
use laravel::model::{self, create, model};
use laravel::prelude::Params;
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use otwdesign_admin::Field;
use otwdesign_otp::{Channel, Message, RegistersOtp};
use serde_json::{Value, json};
use spatie_permission::{HasRoles, PermissionRegistrar};

laravel::db::migrations!(fn migrations = "tests/migrations");

pub const PASSWORD: &str = "correct-horse-battery";
pub const CODE: &str = "/admin/login/code";
pub const SECTION: &str = "/admin/profile/sections/two_step";
pub const SETTINGS: &str = "/admin/settings/two-step";

#[model(table = "accounts")]
#[derive(Authenticatable)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    /// The application's own mark, which neither the admin nor this package reads.
    pub staff: bool,
}

otwdesign_admin::admin_user!(Account, new { staff: false });

/// An account with the role `role`, or with none when `role` is empty.
pub async fn account(name: &str, role: &str) -> laravel::Result<Account> {
    otwdesign_admin::install().await?;
    let account = create!(Account {
        name: name,
        email: format!("{}@example.test", name.to_lowercase()),
        password: PASSWORD,
        staff: false,
    })
    .await?;
    if !role.is_empty() {
        account.assign_role(role).await?;
    }

    Ok(account)
}

/// The id of the role `name`, as the settings name it.
pub async fn role(name: &str) -> laravel::Result<String> {
    otwdesign_admin::install().await?;
    let registrar = laravel::resolve::<PermissionRegistrar>().await?;

    Ok(registrar.find_role(name, "web", None).await?.id.to_string())
}

// ── What was sent ───────────────────────────────────────────────────────────────────────────

/// How something that sends does it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mood {
    #[default]
    Well,
    Fails,
    /// It never answers.
    Hangs,
}

/// Something that arrived: a mail or a page.
#[derive(Debug, Clone)]
pub struct Arrived {
    pub by: &'static str,
    pub to: String,
    pub subject: String,
    pub text: String,
}

impl Arrived {
    /// The six digits in it.
    pub fn code(&self) -> String {
        let digits = |word: &str| word.trim_end_matches('.').to_owned();

        self.text
            .split_whitespace()
            .map(digits)
            .find(|word| word.len() == 6 && word.bytes().all(|byte| byte.is_ascii_digit()))
            .unwrap_or_else(|| panic!("no code in {}", self.text))
    }
}

#[derive(Default)]
pub struct Outside {
    pub arrived: Vec<Arrived>,
    pub mail: Mood,
    pub pager: Mood,
    /// What the pager says when it is asked whether it can send: yes, no, or an error.
    pub pager_ready: Option<bool>,
    /// What somebody saves on the settings screen while the pager is asked that.
    pub meanwhile: Option<Value>,
}

/// Everything outside the application: inboxes and pagers.
#[derive(Clone, Default)]
pub struct World(Arc<Mutex<Outside>>);

impl World {
    pub fn state(&self) -> MutexGuard<'_, Outside> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What arrived since the last look.
    pub fn arrived(&self) -> Vec<Arrived> {
        std::mem::take(&mut self.state().arrived)
    }

    /// The code of the one message that arrived since the last look.
    pub fn code(&self) -> String {
        let arrived = self.arrived();
        assert_eq!(arrived.len(), 1, "one message: {arrived:?}");

        arrived[0].code()
    }

    /// The subjects of the mails that arrived since the last look.
    pub fn subjects(&self) -> Vec<String> {
        self.arrived().into_iter().map(|one| one.subject).collect()
    }
}

async fn send_in_a(mood: Mood, what: &str) -> laravel::Result<()> {
    match mood {
        Mood::Well => Ok(()),
        Mood::Fails => Err(laravel::Error::msg(format!("the service refused {what}"))),
        Mood::Hangs => std::future::pending().await,
    }
}

/// The mailer of the tests.
struct Post(World);

impl Transport for Post {
    async fn send(&self, email: &Email) -> laravel::Result<SentMessage> {
        let mood = self.0.state().mail;
        let to = email.to()[0].email().to_owned();
        let text = email.text().unwrap_or_default().to_owned();
        send_in_a(mood, &format!("a mail to {to}: {text}")).await?;
        self.0.state().arrived.push(Arrived {
            by: "email",
            to,
            subject: email.subject().to_owned(),
            text,
        });

        Ok(SentMessage::new("post"))
    }
}

/// A channel another package adds: it asks for a number, and shows its last digit.
pub struct Pager(pub World);

impl Channel for Pager {
    fn id(&self) -> &str {
        "pager"
    }

    fn label(&self) -> &str {
        "Pager"
    }

    fn asks_for(&self) -> Option<Field> {
        Some(Field::text("number", "Pager number").max(250))
    }

    fn address(&self, typed: &str) -> Result<String, String> {
        let number: String = typed.chars().filter(|c| !" -".contains(*c)).collect();

        (number.len() >= 7 && number.bytes().all(|byte| byte.is_ascii_digit()))
            .then_some(number)
            .ok_or_else(|| "A pager's number has seven digits.".to_owned())
    }

    fn masked(&self, address: &str) -> String {
        format!("the pager that ends in {}", &address[address.len() - 1..])
    }

    async fn ready(&self) -> laravel::Result<bool> {
        let meanwhile = self.0.state().meanwhile.take();
        if let Some(choices) = meanwhile {
            settings(&choices).await?;
        }
        self.0
            .state()
            .pager_ready
            .ok_or_else(|| laravel::Error::msg("the pager service is out of order"))
    }

    async fn send(&self, to: &str, message: &Message) -> laravel::Result<()> {
        let mood = self.0.state().pager;
        send_in_a(mood, &format!("a page to {to}: {}", message.text())).await?;
        self.0.state().arrived.push(Arrived {
            by: "pager",
            to: to.to_owned(),
            subject: format!("{:?}", message.purpose()),
            text: message.text(),
        });

        Ok(())
    }
}

// ── The application ─────────────────────────────────────────────────────────────────────────

/// The database the tests run on: SQLite in memory, or the server that `OTP_TEST_DATABASE_URL`
/// names, such as `mysql://root@127.0.0.1:33971/otp_tests`. On a server, the framework gives each
/// running test a copy of that database of its own.
pub fn database() -> (String, String) {
    match std::env::var("OTP_TEST_DATABASE_URL") {
        Ok(url) if !url.is_empty() => {
            let connection = match url.split("://").next().unwrap_or_default() {
                "postgresql" => "postgres",
                scheme => scheme,
            };
            (connection.to_owned(), url)
        }
        _ => ("sqlite".to_owned(), "sqlite::memory:".to_owned()),
    }
}

/// The application's own sign-in, which knows nothing of codes.
async fn own_sign_in(auth: Auth<Account>, Params(id): Params<i64>) -> laravel::Result<&'static str> {
    let account = Account::find(id).await?.expect("an account");
    auth.login(&account).await?;

    Ok("Signed in.")
}

/// A host whose mails go to `world`, with the admin and nothing of this package.
pub fn without(world: &World) -> ApplicationBuilder {
    let (connection, url) = database();
    let world = world.clone();

    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", &connection)
        .with_env("DATABASE_URL", &url)
        .with_env("ADMIN_NAME", "Acme")
        .with_env("MAIL_MAILER", "post")
        .with_env("QUEUE_CONNECTION", "sync")
        .with_config(|config, _| {
            config.mail.add_mailer("post", MailerConfig::custom("post"));
        })
        .with_migrations(migrations())
        .refresh_database()
        .with_auth(|auth, _| {
            auth.session::<model::Users<Account>>();
        })
        .with_providers(|providers| {
            providers.add(otwdesign_admin::service_provider::<Account>());
        })
        .with_services(move |app| {
            app.mail().extend("post", move |_, _| {
                let world = world.clone();
                async move { Ok(Post(world)) }
            });
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/own-sign-in/{id}", own_sign_in);
            });
        })
}

/// The same with this package.
pub fn with(world: &World) -> ApplicationBuilder {
    without(world).with_providers(|providers| {
        providers.add(otwdesign_otp::service_provider::<Account>());
    })
}

/// The same with a pager beside the email, which works.
pub fn with_pager(world: &World) -> ApplicationBuilder {
    world.state().pager_ready = Some(true);
    let pager = world.clone();

    with(world).with_services(move |app| {
        app.otp().channel(Pager(pager.clone()));
    })
}

/// Stores the settings as the screen would, without its rules.
pub async fn settings(values: &Value) -> laravel::Result<()> {
    db::table("otp_settings")
        .filter(db::col("id").eq(1))
        .update(db::values! { choices: values.to_string() })
        .await?;

    Ok(())
}

/// How many rows of `table` there are.
pub async fn rows(table: &'static str) -> laravel::Result<u64> {
    db::table(table).count().await
}

// ── A browser ───────────────────────────────────────────────────────────────────────────────

/// A browser: it keeps the cookies it was sent.
pub struct Browser<'a> {
    app: &'a Application,
    seen: Vec<TestResponse>,
}

impl<'a> Browser<'a> {
    pub const fn new(app: &'a Application) -> Self {
        Self { app, seen: Vec::new() }
    }

    pub fn cookies(&self, mut request: TestRequest) -> TestRequest {
        for response in &self.seen {
            request = request.with_cookies_from(response);
        }

        request
    }

    pub async fn send(&mut self, request: TestRequest) -> &TestResponse {
        let response = self.cookies(request).await;
        self.seen.push(response);

        self.last()
    }

    pub fn last(&self) -> &TestResponse {
        self.seen.last().expect("an answer")
    }

    pub async fn get(&mut self, path: &str) -> &TestResponse {
        self.send(self.app.get(path)).await
    }

    pub async fn post(&mut self, path: &str, form: &[(&str, &str)]) -> &TestResponse {
        self.send(self.app.post(path).form(form.to_vec())).await
    }

    pub async fn put(&mut self, path: &str, form: &[(String, String)]) -> &TestResponse {
        self.send(self.app.put(path).form(form.to_vec())).await
    }

    pub async fn sign_in(&mut self, account: &Account) -> &TestResponse {
        let email = account.email.clone();

        self.post("/admin/login", &[("email", email.as_str()), ("password", PASSWORD)])
            .await
    }

    pub async fn type_code(&mut self, way: &str, code: &str) -> &TestResponse {
        self.post(CODE, &[("way", way), ("code", code)]).await
    }

    pub async fn send_code(&mut self, way: &str) -> &TestResponse {
        self.post(&format!("{CODE}/send"), &[("way", way)]).await
    }

    /// The ways the code page offers, by their ids.
    pub async fn ways(&mut self) -> Vec<String> {
        let page = self.page(CODE).await;

        page["props"]["options"]["ways"]
            .as_array()
            .expect("ways")
            .iter()
            .map(|way| way["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// What the page says, as the Inertia client gets it.
    pub async fn page(&mut self, path: &str) -> Value {
        let first = self.app.get("/admin/login").await;
        first.assert_ok();
        let html = first.text();
        let start = html.find("\"version\":\"").expect("the page object carries a version") + 11;
        let end = html[start..].find('"').unwrap() + start;
        let version = html[start..end].replace("\\/", "/");
        let request = self
            .app
            .get(path)
            .header("x-inertia", "true")
            .header("x-inertia-version", &version);
        let response = self.send(request).await;
        response.assert_ok();

        response.json()
    }

    /// The parts of this package's section on the page at `path`.
    pub async fn section(&mut self, path: &str) -> Card {
        let page = self.page(path).await;
        let sections = page["props"]["sections"]["sections"].as_array().cloned();
        let section = sections
            .unwrap_or_default()
            .into_iter()
            .find(|section| section["id"] == "two_step")
            .unwrap_or_else(|| panic!("no section on {path}"));

        Card(section["card"].clone())
    }

    /// The value a cookie was last sent with, as the application reads it.
    pub fn holds(&self, name: &str) -> Option<String> {
        self.seen.iter().rev().find_map(|response| response.cookie(name))
    }

    /// Presses a button of one's own section.
    pub async fn press(&mut self, action: &str, values: Value) -> Pressed {
        self.press_at(&format!("{SECTION}/{action}"), values).await
    }

    /// The same with the password typed for it.
    pub async fn press_with_password(&mut self, action: &str, values: Value) -> Pressed {
        self.press_at_with_password(&format!("{SECTION}/{action}"), values)
            .await
    }

    pub async fn press_at(&mut self, url: &str, values: Value) -> Pressed {
        let request = self.app.post(url).json(json!({ "values": values }));

        Pressed::of(self.send(request).await)
    }

    pub async fn press_at_with_password(&mut self, url: &str, values: Value) -> Pressed {
        let password = serde_json::to_string(PASSWORD).unwrap();
        let request = self
            .app
            .post(url)
            .json(json!({ "values": values, "password": password }));

        Pressed::of(self.send(request).await)
    }
}

/// What a press was answered with.
#[derive(Debug)]
pub struct Pressed {
    pub status: u16,
    pub answer: Value,
}

impl Pressed {
    fn of(response: &TestResponse) -> Self {
        let status = response.status().as_u16();

        Self {
            status,
            answer: serde_json::from_str(&response.text()).unwrap_or(Value::Null),
        }
    }

    #[track_caller]
    pub fn card(&self) -> Card {
        assert_eq!(self.status, 200, "{}", self.answer);
        Card(self.answer["card"].clone())
    }

    /// The line above the card.
    #[track_caller]
    pub fn said(&self) -> String {
        assert_eq!(self.status, 200, "{}", self.answer);
        self.answer["notice"]["message"].as_str().unwrap_or_default().to_owned()
    }

    /// Why it was refused.
    #[track_caller]
    pub fn refused(&self) -> String {
        assert_eq!(self.status, 422, "{}", self.answer);
        self.answer.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Card(pub Value);

impl Card {
    fn parts(&self) -> Vec<Value> {
        self.0["parts"].as_array().cloned().unwrap_or_default()
    }

    fn buttons(&self) -> Vec<Value> {
        self.parts()
            .into_iter()
            .flat_map(|part| {
                let mut buttons = part["buttons"].as_array().cloned().unwrap_or_default();
                buttons.extend(part.get("button").cloned());
                buttons
            })
            .collect()
    }

    /// What the button `action` for `way` brings, or for any when `way` is empty.
    pub fn button(&self, action: &str, way: &str) -> Option<Value> {
        self.buttons()
            .into_iter()
            .find(|button| button["action"] == action && (way.is_empty() || button["with"]["way"] == way))
            .map(|button| button["with"].clone())
    }

    pub fn has(&self, action: &str, way: &str) -> bool {
        self.button(action, way).is_some()
    }

    /// The text beside `label`.
    pub fn row(&self, label: &str) -> Option<String> {
        self.parts()
            .iter()
            .find(|part| part["label"] == label && part["text"].is_string())
            .map(|part| part["text"].as_str().unwrap().to_owned())
    }

    /// Every text without a label, joined.
    pub fn text(&self) -> String {
        self.parts()
            .iter()
            .filter(|part| part["label"].is_null())
            .filter_map(|part| part["text"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The codes to write down.
    pub fn codes(&self) -> Vec<String> {
        self.parts()
            .iter()
            .find_map(|part| part["codes"].as_array())
            .into_iter()
            .flatten()
            .map(|code| code.as_str().unwrap().to_owned())
            .collect()
    }

    /// The app's key, as it is written under the picture.
    pub fn key(&self) -> String {
        let text = self.text();
        let after = text.split("in the app instead: ").nth(1).expect("a key");

        after
            .split(' ')
            .take_while(|word| {
                word.len() <= 4
                    && word
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            })
            .collect()
    }
}

/// `values` with `more` in it.
pub fn also(values: &Value, more: &[(&str, &str)]) -> Value {
    let mut values = if values.is_object() { values.clone() } else { json!({}) };
    for (key, value) in more {
        values[*key] = json!(value);
    }

    values
}

/// What the page a form was answered with will say, beside a field or above them all.
pub fn said(response: &TestResponse) -> String {
    ["errors", "admin.code_said"]
        .iter()
        .filter_map(|key| response.session(key))
        .map(ToString::to_string)
        .collect()
}

// ── People who set something up ─────────────────────────────────────────────────────────────

/// What an app with the key `secret` shows `steps` of thirty seconds from now.
pub fn app_shows(secret: &str, steps: i64) -> String {
    let at = laravel::now().timestamp().as_second() + 30 * steps;
    let secret = totp_rs::Secret::try_from_base32(secret).expect("a key");
    let app = totp_rs::Builder::new().with_secret(secret).build().expect("an app");

    app.generate(u64::try_from(at).unwrap()).to_string()
}

/// Sets an app up in a session that is signed in, and gives its key and the backup codes.
pub async fn sets_up_an_app(browser: &mut Browser<'_>) -> (String, Vec<String>) {
    let card = browser.press("start_app", json!({})).await.card();
    let key = card.key();
    let values = also(
        &card.button("confirm_app", "").unwrap(),
        &[("code", &app_shows(&key, 0))],
    );
    let done = browser.press("confirm_app", values).await;

    (key, done.card().codes())
}

/// Sets email up the same way, and gives the backup codes.
pub async fn sets_up_email(browser: &mut Browser<'_>, world: &World) -> Vec<String> {
    world.arrived();
    let card = browser.press("start", json!({ "way": "email" })).await.card();
    let values = also(&card.button("confirm", "email").unwrap(), &[("code", &world.code())]);
    let done = browser.press("confirm", values).await;

    done.card().codes()
}

/// Sets the pager up with `number`, and gives the backup codes.
pub async fn sets_up_a_pager(browser: &mut Browser<'_>, world: &World, number: &str) -> Vec<String> {
    world.arrived();
    let card = browser.press("start", json!({ "way": "pager" })).await.card();
    let send = card.button("send", "pager").expect("a button that sends");
    let card = browser.press("send", also(&send, &[("number", number)])).await.card();
    let confirm = card.button("confirm", "pager").expect("a button that confirms");
    let done = browser
        .press("confirm", also(&confirm, &[("code", &world.code())]))
        .await;

    done.card().codes()
}
