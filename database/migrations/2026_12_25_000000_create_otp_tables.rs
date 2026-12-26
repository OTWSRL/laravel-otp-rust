//! What two-step sign-in keeps. Every person is named by their key in the users table, without a
//! foreign key: that table is the application's, and its name isn't known when these are made.

use laravel::db::Transaction;
use otwdesign_admin::begin_again;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // On MySQL and MariaDB a run that was cut short has left some of these, and this says what to do then.
    let without_a_row = [
        "otp_people",
        "otp_tries",
        "otp_methods",
        "otp_backup_codes",
        "otp_codes",
        "otp_browsers",
    ];
    begin_again(tx, &without_a_row).await?;

    // One row, which is there from the start: what the settings screen saves, as JSON. It is read
    // in the same statement as a person's ways. One that such a run left is taken as it is, and another one is the
    // application's own.
    if !tx.schema().has_columns("otp_settings", ["choices", "mark"]).await? {
        begin_again(tx, &["otp_settings"]).await?;
        tx.schema()
            .create("otp_settings", |table| {
                table.charset("utf8mb4");
                table.id();
                table.text("choices");
                // A random text, another one from when every remembered browser is to be asked again.
                table.string("mark").length(32).nullable();
            })
            .await?;
    }
    let row: Option<i64> = tx.query("SELECT id FROM otp_settings WHERE id = 1").scalar().await?;
    if row.is_none() {
        tx.query("INSERT INTO otp_settings (id, choices) VALUES (1, '{}')")
            .insert()
            .await?;
    }

    // What there is about a person once a code was theirs, beside their ways.
    tx.schema()
        .create("otp_people", |table| {
            table.charset("utf8mb4");
            table.id();
            table.big_integer("user_id").unique();
            // Where the codes go that are sent to the account's own address: the one a code proved, or
            // the one they had when they first needed codes, whatever the account says since. Text,
            // because its length is the application's.
            table.text("address").nullable();
            // Whether a code that was sent there came back.
            table.boolean("reached").default(false);
            // Whether the account's address is one that somebody who manages users typed.
            table.boolean("given").default(false);
            // A random text, another one from when this person's browsers are to be asked again.
            table.string("mark").length(32).nullable();
            // Which set-up they began last: only that one can be finished, and once.
            table.string("begun").length(32).nullable();
            // Changes of their own that were mailed to them, and since when these are counted.
            table.integer("changes").default(0);
            table.timestamp("changes_from").nullable();
            // When they were last told that somebody types wrong codes after their password.
            table.timestamp("told_at").nullable();
        })
        .await?;

    // Wrong codes in a row. A browser the person typed a right code in has a count of its own, and
    // all the others have one together, under the empty name.
    tx.schema()
        .create("otp_tries", |table| {
            table.id();
            table.big_integer("user_id");
            table.string("browser").length(64);
            table.integer("wrong");
            table.timestamp("last_at");
            table.unique(["user_id", "browser"]);
        })
        .await?;

    // The ways a person has set up, each confirmed with a code before it is written here.
    tx.schema()
        .create("otp_methods", |table| {
            // An address may hold any letter, whatever the database's own character set.
            table.charset("utf8mb4");
            table.id();
            table.big_integer("user_id");
            // `app`, or a channel's id.
            table.string("method").length(32);
            // An app's secret, encrypted with the application's key.
            table.text("secret").nullable();
            // Where a channel's codes go, unless that is the account's own address.
            table.string("address").length(191).nullable();
            // The newest step of thirty seconds whose code was used: no code works twice.
            table.big_integer("last_step").nullable();
            table.timestamp("created_at");
            table.unique(["user_id", "method"]);
        })
        .await?;

    tx.schema()
        .create("otp_backup_codes", |table| {
            table.id();
            table.big_integer("user_id");
            table.string("code_hash").length(64);
            table.timestamp("used_at").nullable();
            table.unique(["user_id", "code_hash"]);
        })
        .await?;

    // The codes that were sent. They are kept for a day, for the count of how many went out.
    tx.schema()
        .create("otp_codes", |table| {
            table.id();
            table.big_integer("user_id");
            // `sign_in` or `setup`.
            table.string("purpose").length(16);
            table.string("channel").length(32);
            // A keyed hash of the address, to count what went there.
            table.string("sent_to").length(64);
            table.string("code_hash").length(64);
            // Whether it was asked for in a browser its owner typed a right code in before: those
            // are counted apart, so that nobody else can use them up.
            table.boolean("known").default(false);
            table.integer("tries").default(0);
            table.timestamp("used_at").nullable();
            table.timestamp("expires_at");
            table.timestamp("created_at");
            table.index(["user_id", "created_at"]);
            table.index(["sent_to", "created_at"]);
            table.index(["purpose", "channel", "created_at"]);
            table.index(["created_at"]);
        })
        .await?;

    // The browsers that aren't asked again for a while.
    tx.schema()
        .create("otp_browsers", |table| {
            table.id();
            table.big_integer("user_id");
            table.string("browser_hash").length(64);
            table.timestamp("expires_at");
            table.unique(["user_id", "browser_hash"]);
        })
        .await
}
