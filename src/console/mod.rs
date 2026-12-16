mod account;
mod form;
mod help;
mod inspire;
mod installation;
mod mcp;
mod menu;
mod models;
mod privileges;
mod project_settings;
mod roles;
mod settings;
mod users;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("inspire").hourly();
}
