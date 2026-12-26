//! What the environment says.

use laravel::config::Section;

/// This package's settings that aren't on its screen. An application overrides them with
/// environment variables or with `config.section_mut::<OtpConfig>()` in `with_config`.
#[derive(Debug, Clone, Section)]
pub struct OtpConfig {
    /// Asks nobody for a code, for as long as it is set: the way back in for whoever can change the
    /// site's environment, when nobody can sign in. Nothing anybody set up is lost.
    #[env("OTP_DISABLED", default = false)]
    pub disabled: bool,

    /// The queue for the mails that tell people about changes to their sign-in, in place of the application's own for
    /// mail. A worker that is told to look there first sends them before all that waits elsewhere.
    #[env("OTP_QUEUE")]
    pub queue: Option<String>,
}

/// The queue for the mails about changes, when they have one.
pub(crate) fn queue() -> Option<String> {
    let queue = laravel::config().section::<OtpConfig>().queue.clone();

    queue.filter(|name| !name.trim().is_empty())
}

pub(crate) fn disabled() -> bool {
    laravel::config().section::<OtpConfig>().disabled
}

/// The site's name, as the admin shows it.
pub(crate) fn site() -> String {
    laravel::config().section::<otwdesign_admin::AdminConfig>().name.clone()
}
