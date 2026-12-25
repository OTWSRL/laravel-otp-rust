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
}

pub(crate) fn disabled() -> bool {
    laravel::config().section::<OtpConfig>().disabled
}

/// The site's name, as the admin shows it.
pub(crate) fn site() -> String {
    laravel::config().section::<otwdesign_admin::AdminConfig>().name.clone()
}
