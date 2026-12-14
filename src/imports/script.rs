//! The statements of a SQL script run one after the other, as the import mode says to handle a failure.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::file;
use crate::ai::tools::statement;
use crate::cloning::schema::Family;
use crate::query_console::admin;
use crate::query_console::splitter::{self, Splitter};
use crate::tables::Browser;

/// The statements a dump uses to frame its own transaction: in a transaction of the import, they would end it early.
static TRANSACTION_CONTROL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:BEGIN(?:\s+(?:TRANSACTION|WORK|DEFERRED|IMMEDIATE|EXCLUSIVE))?|START\s+TRANSACTION|COMMIT(?:\s+WORK)?|END(?:\s+TRANSACTION)?|ROLLBACK(?:\s+WORK)?)\s*$",
    )
    .expect("the pattern is valid")
});

/// The characters of a failed statement shown, at most.
const EXCERPT_LENGTH: usize = 300;

/// The failures reported, at most: the others are only counted.
const REPORTED_FAILURES: usize = 50;

/// What happens to a script when one of its statements fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportMode {
    /// All the statements are kept, or none. MySQL and MariaDB commit each change of structure at once, which cannot be
    /// undone.
    Transaction,
    /// The statements before the failing one are kept, the following ones are not run.
    Stop,
    /// Every statement is run, the failing ones are reported.
    Continue,
}

impl ImportMode {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "transaction" => Some(Self::Transaction),
            "stop" => Some(Self::Stop),
            "continue" => Some(Self::Continue),
            _ => None,
        }
    }
}

/// A statement that failed, numbered from 1 in the script, with the words of the database or a `{key, params}`.
#[derive(Debug, Serialize)]
pub struct Failure {
    pub index: usize,
    pub statement: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct ScriptReport {
    pub statements: usize,
    pub executed: usize,
    /// The statements framing the transaction of a dump, left out of the transaction of the import.
    pub skipped: usize,
    pub failed: usize,
    pub failures: Vec<Failure>,
    /// Whether what the statements did is kept: not when the transaction of the import was rolled back.
    pub kept: bool,
    /// How long the script ran, in milliseconds.
    pub duration: u64,
}

/// The statements of a script, typed in the form or read from a file while they run: only the statement being read is
/// kept in memory, whatever the size of the file.
pub enum Statements {
    Typed(std::vec::IntoIter<String>),
    File {
        pieces: mpsc::Receiver<Result<String, String>>,
        /// None once the file is read whole.
        splitter: Option<Splitter>,
        ready: VecDeque<String>,
    },
}

impl Statements {
    pub fn typed(sql: &str, family: Family) -> Self {
        Statements::Typed(splitter::split(sql, family).into_iter())
    }

    /// The statements of the uploaded file, unpacked and read on a thread of its own, a piece ahead of those running.
    pub fn file(path: PathBuf, name: String, family: Family) -> Self {
        let (sender, pieces) = mpsc::channel(1);

        tokio::task::spawn_blocking(move || {
            let read = file::read_text(&path, &name, "sql", |piece| sender.blocking_send(Ok(piece)).is_ok());

            if let Err(message) = read {
                let _ = sender.blocking_send(Err(message));
            }
        });

        Statements::File {
            pieces,
            splitter: Some(Splitter::new(family)),
            ready: VecDeque::new(),
        }
    }

    /// The next statement, none at the end of the script.
    ///
    /// # Errors
    ///
    /// When the file can no longer be read, as a `{key, params}`.
    pub async fn next(&mut self) -> Result<Option<String>, String> {
        let (pieces, splitter, ready) = match self {
            Statements::Typed(statements) => return Ok(statements.next()),
            Statements::File {
                pieces,
                splitter,
                ready,
            } => (pieces, splitter, ready),
        };

        loop {
            if let Some(statement) = ready.pop_front() {
                return Ok(Some(statement));
            }

            let Some(reading) = splitter.as_mut() else {
                return Ok(None);
            };

            match pieces.recv().await {
                Some(Ok(piece)) => ready.extend(reading.push(&piece)),
                Some(Err(message)) => return Err(message),
                None => ready.extend(splitter.take().map(Splitter::finish).unwrap_or_default()),
            }
        }
    }
}

/// Run the statements of the script one after the other. Each one is first checked like in the console: the privileges
/// of the user, and the commands kept for the administration. After a failure that stops the script, the statements
/// left are only counted.
///
/// # Errors
///
/// When the transaction of the import can't begin or be committed, with the words of the database; or when the file
/// can no longer be read, as a `{key, params}`: the transaction of the import is then rolled back.
pub async fn run(browser: &mut Browser, statements: &mut Statements, mode: ImportMode) -> Result<ScriptReport, String> {
    let started = Instant::now();
    let in_transaction = mode == ImportMode::Transaction;
    let mut report = ScriptReport {
        statements: 0,
        executed: 0,
        skipped: 0,
        failed: 0,
        failures: Vec::new(),
        kept: true,
        duration: 0,
    };

    if in_transaction {
        let begin = match browser.database.family() {
            Family::Mysql => "START TRANSACTION",
            Family::Postgres | Family::Sqlite => "BEGIN",
        };

        browser
            .database
            .execute(begin)
            .await
            .map_err(|error| statement::error_message(&error))?;
    }

    let mut stopped = false;
    let read = loop {
        let text = match statements.next().await {
            Ok(Some(text)) => text,
            Ok(None) => break Ok(()),
            Err(message) => break Err(message),
        };

        report.statements += 1;

        if stopped {
            continue;
        }

        if in_transaction && TRANSACTION_CONTROL.is_match(&text) {
            report.skipped += 1;

            continue;
        }

        let ran = match check(browser, &text) {
            Ok(()) => browser
                .database
                .execute(&text)
                .await
                .map_err(|error| statement::error_message(&error)),
            Err(message) => Err(message),
        };

        match ran {
            Ok(()) => report.executed += 1,
            Err(message) => {
                report.failed += 1;

                if report.failures.len() < REPORTED_FAILURES {
                    report.failures.push(Failure {
                        index: report.statements,
                        statement: excerpt(&text),
                        message,
                    });
                }

                stopped = mode != ImportMode::Continue;
            }
        }
    };

    if in_transaction {
        if report.failed > 0 || read.is_err() {
            // A statement that ended the transaction itself, a change of structure on MySQL, leaves nothing to undo.
            let _ = browser.database.execute("ROLLBACK").await;
            report.kept = false;
        } else {
            browser
                .database
                .execute("COMMIT")
                .await
                .map_err(|error| statement::error_message(&error))?;
        }
    }

    read?;
    report.duration = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(report)
}

/// The refusal of the statement by the privileges of the user or the guard of the administration, if any.
fn check(browser: &Browser, text: &str) -> Result<(), String> {
    browser.assert_query_allowed(text).map_err(|denial| denial.message())?;

    match admin::refusal(text) {
        Some(refusal) => Err(refusal),
        None => Ok(()),
    }
}

/// The beginning of the statement, ended by `…` when it is longer.
fn excerpt(text: &str) -> String {
    match text.char_indices().nth(EXCERPT_LENGTH - 1) {
        Some((end, _)) if text.chars().count() > EXCERPT_LENGTH => format!("{}…", &text[..end]),
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_statements_framing_a_transaction_are_recognized() {
        for text in [
            "BEGIN",
            "begin transaction",
            "START TRANSACTION",
            "COMMIT",
            "commit work",
            "END",
            "ROLLBACK",
        ] {
            assert!(TRANSACTION_CONTROL.is_match(text), "{text}");
        }

        for text in ["BEGIN NOT ATOMIC SELECT 1; END", "COMMIT AND CHAIN x", "select 'begin'"] {
            assert!(!TRANSACTION_CONTROL.is_match(text), "{text}");
        }
    }

    #[test]
    fn a_long_statement_is_cut() {
        assert_eq!(excerpt("select 1"), "select 1");
        assert_eq!(excerpt(&"é".repeat(300)), "é".repeat(300));
        assert_eq!(excerpt(&"é".repeat(301)), format!("{}…", "é".repeat(299)));
    }
}
