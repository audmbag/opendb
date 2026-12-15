mod account;
mod form;
mod help;
mod inspire;
mod mcp;
mod models;
mod privileges;
mod roles;
mod users;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("inspire").hourly();
}
