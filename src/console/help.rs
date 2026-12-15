//! The commands of opendb, listed without those of Laravel Rust, in the language of the system.

use std::collections::BTreeMap;

use laravel::console::{Console, command, escape_markup};

use crate::lang::Locale;

/// The name of the application drawn in large letters.
const BANNER: [&str; 6] = [
    "  ██████╗  ██████╗  ███████╗ ███╗   ██╗ ██████╗  ██████╗ ",
    " ██╔═══██╗ ██╔══██╗ ██╔════╝ ████╗  ██║ ██╔══██╗ ██╔══██╗",
    " ██║   ██║ ██████╔╝ █████╗   ██╔██╗ ██║ ██║  ██║ ██████╔╝",
    " ██║   ██║ ██╔═══╝  ██╔══╝   ██║╚██╗██║ ██║  ██║ ██╔══██╗",
    " ╚██████╔╝ ██║      ███████╗ ██║ ╚████║ ██████╔╝ ██████╔╝",
    "  ╚═════╝  ╚═╝      ╚══════╝ ╚═╝  ╚═══╝ ╚═════╝  ╚═════╝ ",
];

/// The grey of each line of the banner, from dark to white, as in the application.
const GRADIENT: [&str; 6] = ["#626262", "#808080", "#9e9e9e", "#bcbcbc", "#dadada", "#eeeeee"];

/// List the commands of the application, without those of Laravel.
#[command("app:help")]
pub async fn help(console: &mut Console) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let commands = commands_of_opendb(locale);
    let width = commands
        .keys()
        .map(|name| name.chars().count())
        .max()
        .unwrap_or_default()
        + 2;

    console.new_line();

    for (line, grey) in BANNER.iter().zip(GRADIENT) {
        console.markup(format!("<fg={grey}>{line}</>"));
    }

    let version = env!("CARGO_PKG_VERSION");
    let banner_width = BANNER[0].chars().count();

    console.markup(format!("<fg=gray>{version:>banner_width$}</>"));
    console.new_line();
    console.markup(format!(
        "<fg=yellow>{}</>",
        escape_markup(locale.message("console.help.usage", &[]))
    ));
    console.line(format!("  {}", locale.message("console.help.usage_line", &[])));
    console.new_line();
    console.markup(format!(
        "<fg=yellow>{}</>",
        escape_markup(locale.message("console.help.available_commands", &[]))
    ));

    let mut namespace = None;

    for (name, description) in &commands {
        let current = name.split_once(':').map(|(namespace, _)| namespace);

        if current != namespace {
            if let Some(current) = current {
                console.markup(format!(" <fg=yellow>{current}</>"));
            }

            namespace = current;
        }

        console.markup(format!("  <fg=green>{name:width$}</>{}", escape_markup(description)));
    }

    console.new_line();
    console.line(locale.message("console.help.details", &[]));

    Ok(0)
}

/// The visible commands opendb has a description for, by name, with their description.
fn commands_of_opendb(locale: Locale) -> BTreeMap<String, String> {
    laravel::console::commands()
        .get_subcommands()
        .filter(|command| !command.is_hide_set())
        .filter_map(|command| {
            let name = command.get_name().to_owned();
            let key = format!("console.commands.{}.description", name.replace([':', '-'], "_"));
            let description = locale.message(&key, &[]);

            (description != key && name != "help").then_some((name, description))
        })
        .collect()
}
