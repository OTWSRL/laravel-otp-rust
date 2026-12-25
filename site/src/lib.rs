//! A small application that hosts the admin and its two-step sign-in: users, a session guard, a
//! sign-in page of its own, a channel of its own beside the package's email, and a mailer that
//! writes to a file, for whoever runs it on their machine.

mod app;
mod console;
pub mod models;
pub mod outbox;
pub mod pager;

pub use app::configure;
