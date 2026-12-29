use laravel::console::{Console, command};
use laravel::model::create;
use otwdesign_admin::capability::{ADMINISTRATOR, EDITOR, SUBSCRIBER};
use spatie_permission::HasRoles;

use crate::models::Account;

/// Create the test accounts, with the password in E2E_PASSWORD: administrators and editors for
/// each browser the tests run in, a subscriber, and as many editors more as `crowd` says.
#[command("e2e:seed")]
async fn seed(#[arg(long, default_value_t = 0)] crowd: u32, console: &mut Console) -> laravel::Result<()> {
    let password = std::env::var("E2E_PASSWORD")
        .ok()
        .filter(|password| !password.is_empty())
        .ok_or_else(|| laravel::Error::msg("Set E2E_PASSWORD to the password the test accounts should have"))?;

    otwdesign_admin::install().await?;
    let mut people = vec![(
        "Sue Subscriber".to_owned(),
        "subscriber@example.test".to_owned(),
        SUBSCRIBER,
    )];
    for browser in ["chromium", "firefox", "webkit"] {
        for (name, role) in [
            ("Ada Admin", ADMINISTRATOR),
            ("Bo Admin", ADMINISTRATOR),
            ("Ivy Admin", ADMINISTRATOR),
            ("Eve Editor", EDITOR),
            ("Art Editor", EDITOR),
            ("Lou Editor", EDITOR),
        ] {
            let first = name.split(' ').next().unwrap_or(name).to_lowercase();
            people.push((name.to_owned(), format!("{first}-{browser}@example.test"), role));
        }
    }
    people.extend((1..=crowd).map(|nth| (format!("Crowd {nth}"), format!("crowd{nth}@example.test"), EDITOR)));
    for (name, email, role) in people {
        let account = create!(Account {
            name: name,
            email: email,
            password: password.as_str(),
            staff: role == ADMINISTRATOR
        })
        .await?;
        account.assign_role(role).await?;
    }
    console.line("Created the test accounts");

    Ok(())
}
