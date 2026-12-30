//! A host application for the tests: its own users table, the admin, this package, a post that
//! keeps the mails, and a pager that keeps the pages.
#![allow(dead_code)]

pub mod log;

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use laravel::auth::{Auth, Authenticatable, RememberToken};
use laravel::config::mail::MailerConfig;
use laravel::db::{self, Builder, Condition, Order};
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::mail::{Email, SentMessage, Transport};
use laravel::model::{self, create, model, update};
use laravel::prelude::Params;
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use laravel::time::ToSpan;
use otwdesign_admin::mail::{Awaited, Line, MailCheck, Private};
use otwdesign_admin::{AdminUser, Field, NewUser, RegistersAdmin, UserChanges, UserColumn};
use otwdesign_otp::{Channel, Message, RegistersOtp};
use serde_json::{Value, json};
use spatie_permission::{HasRoles, PermissionRegistrar};

laravel::db::migrations!(fn migrations = "tests/migrations");

pub const PASSWORD: &str = "correct-horse-battery";
pub const CODE: &str = "/admin/login/code";
/// What the page for a code says to somebody who can't get one.
pub const WHO_HELPS: &str = "Can't get a code? Ask somebody who manages users to reset your two-step sign-in. Whoever runs \
                             the server can do it too, with the command otp:reset.";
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
    /// The application's own mark: its staff isn't on the admin's Users screen, and signs in there.
    pub staff: bool,
}

impl AdminUser for Account {
    fn admin_name(&self) -> String {
        self.name.clone()
    }

    fn admin_email(&self) -> String {
        self.email.clone()
    }

    fn admin_users() -> Builder<Self> {
        Self::query().filter(Self::staff.eq(false))
    }

    async fn admin_create(new: NewUser) -> laravel::Result<Self> {
        create!(Account {
            name: new.name,
            email: new.email,
            password: new.password,
            staff: false,
        })
        .await
    }

    async fn admin_update(mut self, changes: UserChanges) -> laravel::Result<()> {
        update!(self {
            name: changes.name,
            email: changes.email
        })
        .await?;
        if let Some(password) = changes.password {
            update!(self { password: password }).await?;
        }

        Ok(())
    }

    async fn admin_delete(self) -> laravel::Result<()> {
        self.delete().await
    }

    fn admin_search(search: &str) -> Option<Condition> {
        Some(Self::name.contains(search) | Self::email.contains(search))
    }

    fn admin_order(column: UserColumn, _: bool) -> Option<Order> {
        Some(match column {
            UserColumn::Name => Self::name.asc(),
            UserColumn::Email => Self::email.asc(),
        })
    }
}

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
    /// Whether it was marked for nobody else to keep.
    pub private: bool,
    pub awaited: bool,
    /// The line of mails it stands in, by the name the program gave it.
    pub line: Option<&'static str>,
}

impl Arrived {
    /// The six digits in it.
    pub fn code(&self) -> String {
        self.digits().unwrap_or_else(|| panic!("no code in {}", self.text))
    }

    fn digits(&self) -> Option<String> {
        self.text
            .split_whitespace()
            .map(|word| word.trim_end_matches('.'))
            .find(|word| word.len() == 6 && word.bytes().all(|byte| byte.is_ascii_digit()))
            .map(str::to_owned)
    }
}

/// What a mailer answers when it is asked whether its mail reaches people.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Says {
    #[default]
    Yes,
    No,
    Fails,
    Hangs,
}

#[derive(Default)]
pub struct Outside {
    pub arrived: Vec<Arrived>,
    pub mail: Mood,
    pub mail_says: Says,
    pub pager: Mood,
    /// What the pager says when it is asked whether it can send: yes, no, or an error.
    pub pager_ready: Option<bool>,
    /// What somebody saves on the settings screen while the pager is asked that.
    pub meanwhile: Option<Value>,
    /// How many wrong codes are counted for the account with this id, in browsers nobody passed in, once
    /// the pager was asked that this many times more.
    pub guessed_meanwhile: Option<(i64, i64, usize)>,
}

/// Everything outside the application: inboxes and pagers.
#[derive(Clone, Default)]
pub struct World(Arc<Mutex<Outside>>);

impl World {
    pub fn state(&self) -> MutexGuard<'_, Outside> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The messages with a code that arrived since the last look. They are there when the request that
    /// sent them is answered.
    pub fn sent(&self) -> Vec<Arrived> {
        self.taken(true)
    }

    /// The code of the one message with one that arrived since the last look.
    pub fn code(&self) -> String {
        let sent = self.sent();
        assert_eq!(sent.len(), 1, "one message: {sent:?}");

        sent[0].code()
    }

    /// The `many` mails without a code that arrive since the last look: what people are told of. They go
    /// out beside the answer to the request, so they are waited for; and a moment longer, for one too
    /// many.
    pub async fn told(&self, many: usize) -> Vec<Arrived> {
        let notices = || self.state().arrived.iter().filter(|one| one.digits().is_none()).count();
        for _ in 0..500 {
            if notices() >= many {
                break;
            }
            laravel::task::sleep(20.milliseconds()).await;
        }
        laravel::task::sleep(50.milliseconds()).await;
        let told = self.taken(false);
        assert_eq!(told.len(), many, "{told:?}");

        told
    }

    /// The subject of the one such mail.
    pub async fn told_of(&self) -> String {
        self.told(1).await.remove(0).subject
    }

    fn taken(&self, with_a_code: bool) -> Vec<Arrived> {
        let mut state = self.state();
        let (taken, left) = std::mem::take(&mut state.arrived)
            .into_iter()
            .partition(|one| one.digits().is_some() == with_a_code);
        state.arrived = left;

        taken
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
        let line = Line::known_of(email).await;
        let to = email.to()[0].email().to_owned();
        let text = email.text().unwrap_or_default().to_owned();
        send_in_a(mood, &format!("a mail to {to}: {text}")).await?;
        self.0.state().arrived.push(Arrived {
            by: "email",
            to,
            subject: email.subject().to_owned(),
            text,
            private: Private::marks(email),
            awaited: Awaited::marks(email),
            line,
        });

        Ok(SentMessage::new("post"))
    }
}

/// What the package that brings the mailer tells the admin of it, once `mail_says` was set.
struct Asked(World);

impl MailCheck for Asked {
    async fn reaches_people(&self) -> laravel::Result<bool> {
        let says = self.0.state().mail_says;
        match says {
            Says::Yes => Ok(true),
            Says::No => Ok(false),
            Says::Fails => Err(laravel::Error::msg("the mailer's own settings can't be read")),
            Says::Hangs => std::future::pending().await,
        }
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
        let (meanwhile, guessed) = {
            let mut state = self.0.state();
            if let Some((.., asked)) = &mut state.guessed_meanwhile {
                *asked = asked.saturating_sub(1);
            }

            (
                state.meanwhile.take(),
                state.guessed_meanwhile.take_if(|(.., asked)| *asked == 0),
            )
        };
        if let Some(choices) = meanwhile {
            settings(&choices).await?;
        }
        if let Some((user, wrong, _)) = guessed {
            let row = db::values! { user_id: user, browser: "", wrong: wrong, last_at: laravel::now().timestamp() };
            db::table("otp_tries")
                .upsert(row, ["user_id", "browser"], ["wrong", "last_at"])
                .await?;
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
            private: false,
            awaited: false,
            line: None,
        });

        Ok(())
    }
}

/// A channel that sends to the account's own address, in a form of its service's.
pub struct Chat(pub World);

impl Channel for Chat {
    fn id(&self) -> &str {
        "chat"
    }

    fn label(&self) -> &str {
        "Chat"
    }

    fn address(&self, typed: &str) -> Result<String, String> {
        let (name, _) = typed.split_once('@').ok_or("That is no address.")?;

        Ok(format!("{name}@chat.example.net"))
    }

    async fn send(&self, to: &str, message: &Message) -> laravel::Result<()> {
        self.0.state().arrived.push(Arrived {
            by: "chat",
            to: to.to_owned(),
            subject: format!("{:?}", message.purpose()),
            text: message.text(),
            private: false,
            awaited: false,
            line: None,
        });

        Ok(())
    }
}

// ── The application ─────────────────────────────────────────────────────────────────────────

/// Says that this test leaves something out on the database it runs on, and why: on the error stream, and in the list
/// that `./test-all.sh` shows at its end.
pub fn left_out(why: &str) {
    let test = std::thread::current();
    let test = test.name().unwrap_or("a test");
    let line = format!("Left out on {}: {test}: {why}\n", database().0);
    // Not by `eprintln!`, of which nothing is seen when the test passes.
    let _ = std::io::stderr().write_all(line.as_bytes());
    if let Some(list) = std::env::var_os("OTP_TEST_LEFT_OUT") {
        let list = OpenOptions::new().create(true).append(true).open(list);
        list.and_then(|mut list| list.write_all(line.as_bytes())).unwrap();
    }
}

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

/// What the application's own page about one's account takes.
#[laravel::input]
struct Changed {
    email: Option<String>,
}

/// That page: whoever is signed in there changes the address of their account, and is asked for no code.
async fn own_profile(auth: Auth<Account>, request: laravel::prelude::Request) -> laravel::Result<&'static str> {
    let email = request.parse::<Changed>()?.email.unwrap_or_default();
    let mut account = auth.user().await?.expect("somebody who is signed in");
    update!(account { email: email }).await?;

    Ok("Changed.")
}

/// The same page as the README has it: it asks whether the session passed the second step, and then writes
/// with a query, which tells this package nothing.
async fn own_profile_that_asks(
    auth: Auth<Account>,
    request: laravel::prelude::Request,
) -> laravel::Result<laravel::prelude::Response> {
    let Some(me) = auth.user().await? else {
        laravel::abort!(403)
    };
    if !otwdesign_admin::has_passed_sign_in_step(&request, &me).await? {
        return Ok(Redirect::to("/admin/login/code").into_response());
    }
    let email = request.parse::<Changed>()?.email.unwrap_or_default();
    db::table("accounts")
        .filter(db::col("id").eq(me.id))
        .update(db::values! { email: email })
        .await?;

    Ok("Changed.".into_response())
}

/// What a package changes, asked right before it as the admin's README says.
async fn of_a_package(request: laravel::prelude::Request) -> laravel::Result<&'static str> {
    let Some(access) = otwdesign_admin::Access::of(&request) else {
        laravel::abort!(403)
    };
    access.now::<Account>().await?;

    Ok("Changed.")
}

/// A host whose mails go to `world`, with the admin and nothing of this package.
pub fn without(world: &World) -> ApplicationBuilder {
    host(world, &database().1).refresh_database()
}

fn in_production(world: &World, url: &str) -> ApplicationBuilder {
    host(world, url)
        .with_env("APP_ENV", "staging")
        .with_env("APP_DEBUG", "false")
}

/// The same on the database at `url`, with nothing of a test's own around what it does there.
fn host(world: &World, url: &str) -> ApplicationBuilder {
    let (connection, _) = database();
    let world = world.clone();

    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", &connection)
        .with_env("DATABASE_URL", url)
        .with_env("ADMIN_NAME", "Acme")
        .with_env("MAIL_MAILER", "post")
        .with_env("QUEUE_CONNECTION", "sync")
        .with_config(|config, _| {
            config.mail.add_mailer("post", MailerConfig::custom("post"));
        })
        .with_migrations(migrations())
        .with_auth(|auth, _| {
            auth.session::<model::Users<Account>>();
        })
        .with_providers(|providers| {
            providers.add(otwdesign_admin::service_provider::<Account>());
        })
        .with_services(move |app| {
            app.admin().mail_driver("post", Asked(world.clone()));
            app.mail().extend("post", move |_, _| {
                let world = world.clone();
                async move { Ok(Post(world)) }
            });
        })
        .with_services(|app| {
            app.admin().routes(|route| {
                route.post("/of-a-package", of_a_package);
            });
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/own-sign-in/{id}", own_sign_in);
                route.post("/own-profile", own_profile);
                route.post("/own-profile-that-asks", own_profile_that_asks);
            });
        })
}

/// The same with this package.
pub fn with(world: &World) -> ApplicationBuilder {
    with_this_package(without(world))
}

fn with_this_package(host: ApplicationBuilder) -> ApplicationBuilder {
    host.with_providers(|providers| {
        providers.add(otwdesign_otp::service_provider::<Account>());
    })
}

/// A database that only one test uses, for what the framework's own copies aren't for: tables that are made and dropped,
/// which on MySQL and MariaDB ends the transaction a test runs in, or a connection that breaks.
pub struct Own {
    there: Application,
    name: &'static str,
    /// Where it is, as `scheme://user@host:port/name`.
    pub url: String,
}

impl Own {
    pub async fn new(world: &World, name: &'static str) -> laravel::Result<Self> {
        let (connection, url) = database();
        let there = host(world, &url).create();
        let url = if connection == "sqlite" {
            let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.sqlite"));
            let _ = std::fs::remove_file(&file);

            format!("sqlite://{}?mode=rwc", file.display())
        } else {
            let (server, _) = url.rsplit_once('/').expect("the address names a database");

            format!("{server}/{name}")
        };
        let own = Self { there, name, url };
        own.run("drop database if exists").await?;
        own.run("create database").await?;

        Ok(own)
    }

    async fn run(&self, sql: &str) -> laravel::Result<()> {
        if database().0 == "sqlite" {
            return Ok(());
        }
        let sql = db::AssertSqlSafe(format!("{sql} {}", self.name));

        self.there
            .scope(async || db::default_connection()?.query(sql).unprepared().await.map(drop))
            .await
    }

    /// The host with this package, on it or on what stands in front of it at `url`.
    pub fn app(world: &World, url: &str) -> Application {
        with_this_package(host(world, url)).create()
    }

    /// Two copies of the site, which know nothing of each other but the database and the key.
    #[allow(dead_code)]
    pub fn copies(world: &World, url: &str) -> [Application; 2] {
        let key = laravel::crypt::Encrypter::generate_key(laravel::crypt::Cipher::Aes256Cbc);

        [(); 2].map(|()| with_this_package(host(world, url)).with_env("APP_KEY", &key).create())
    }

    /// The same as it is served: in the environment `testing` a change of the admin's is a part of a test's transaction,
    /// and with `APP_DEBUG` people are shown more of an error than its status.
    pub fn served(world: &World, url: &str) -> Application {
        with_this_package(in_production(world, url)).create()
    }

    /// And with no more than `connections` to its database.
    #[allow(dead_code)]
    pub fn served_with(world: &World, url: &str, connections: &str) -> Application {
        with_this_package(in_production(world, url).with_env("DB_MAX_CONNECTIONS", connections)).create()
    }

    /// Takes it away, once `app` has let go of it.
    pub async fn drop(self, app: &Application) -> laravel::Result<()> {
        app.scope(async || {
            db::manager().shutdown().await;

            Ok::<_, laravel::Error>(())
        })
        .await?;

        self.run("drop database if exists").await
    }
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

/// The settings as they are stored.
pub async fn stored() -> laravel::Result<Value> {
    let choices: String = db::table("otp_settings").value("choices").await?.expect("the settings");

    Ok(serde_json::from_str(&choices)?)
}

/// Saves the settings screen, as it stands but for `changes`, with the password typed for it.
pub async fn saves<'b>(browser: &'b mut Browser<'_>, changes: &[(&str, &str)]) -> &'b TestResponse {
    saves_with(browser, changes, PASSWORD).await
}

pub async fn saves_with<'b>(
    browser: &'b mut Browser<'_>,
    changes: &[(&str, &str)],
    password: &str,
) -> &'b TestResponse {
    let page = browser.page(SETTINGS).await;
    let options = &page["props"]["options"];
    let mut values = options["values"].clone();
    for (key, value) in changes {
        values[*key] = json!(value);
    }
    let mut form = vec![
        ("seen".to_owned(), options["seen"].as_str().unwrap().to_owned()),
        ("password".to_owned(), serde_json::to_string(password).unwrap()),
    ];
    form.extend(
        values
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (format!("values[{key}]"), value.as_str().unwrap().to_owned())),
    );

    browser.put(SETTINGS, &form).await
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
///
/// The time stops here: a code that a test takes for the one that is used by now would be the next one, had thirty seconds
/// begun meanwhile.
pub async fn sets_up_an_app(browser: &mut Browser<'_>) -> (String, Vec<String>) {
    browser.app.freeze_time();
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
    world.sent();
    let card = browser.press("start", json!({ "way": "email" })).await.card();
    let values = also(&card.button("confirm", "email").unwrap(), &[("code", &world.code())]);
    let done = browser.press("confirm", values).await;

    done.card().codes()
}

/// Sets the pager up with `number`, and gives the backup codes.
pub async fn sets_up_a_pager(browser: &mut Browser<'_>, world: &World, number: &str) -> Vec<String> {
    world.sent();
    let card = browser.press("start", json!({ "way": "pager" })).await.card();
    let send = card.button("send", "pager").expect("a button that sends");
    let card = browser.press("send", also(&send, &[("number", number)])).await.card();
    let confirm = card.button("confirm", "pager").expect("a button that confirms");
    let done = browser
        .press("confirm", also(&confirm, &[("code", &world.code())]))
        .await;

    done.card().codes()
}
