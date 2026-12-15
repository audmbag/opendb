//! The data of the artifacts the agent displays below its answers: each one is read again from the arguments the agent
//! saved with its tool call, with the tables hidden from the agent still hidden, since an artifact never shows more
//! than the agent may read.

pub mod profile;
pub mod select;
pub mod write_impact;

use serde::Serialize;
use serde_json::{Value as Json, json};

use crate::ai::tools::english::message;
use crate::ai::tools::guards;
use crate::exports::ExportError;
use crate::privileges::Privilege;
use crate::privileges::guard::Denial;
use crate::tables::rows::{self, InspectedRecord, JsonRow};
use crate::tables::view::Direction;
use crate::tables::{Browser, TableError};

pub use profile::TableProfile;
pub use select::SelectQuery;

/// The cards a ShowKpis call may hold, and the formats of their values.
pub const MAX_KPIS: usize = 6;
pub const KPI_FORMATS: [&str; 4] = ["number", "currency", "percent", "duration"];

/// The kinds of chart of ShowChart, and the points it draws at most.
pub const CHART_TYPES: [&str; 4] = ["bar", "line", "area", "pie"];
pub const MAX_POINTS: usize = 500;

/// The rows a CSV of the results holds at most.
pub const MAX_CSV_ROWS: usize = 10_000;

/// The sizes of the pages of the results the page offers.
pub const PAGE_SIZES: [usize; 4] = [10, 25, 50, 100];

/// Why an artifact could not be read.
#[derive(Debug)]
pub enum ArtifactError {
    /// The table of the artifact is not in the database, or is hidden from the agent.
    TableNotFound(String),
    /// A message of opendb, by its key: translated on the page, in English for the agent.
    Message {
        key: &'static str,
        params: Vec<(&'static str, String)>,
    },
    /// What the database or a guard said, as it said it.
    Text(String),
    /// The privileges of the user refuse the query.
    Denied(Denial),
}

impl From<Denial> for ArtifactError {
    fn from(denial: Denial) -> Self {
        Self::Denied(denial)
    }
}

impl From<ExportError> for ArtifactError {
    fn from(error: ExportError) -> Self {
        match error {
            ExportError::Message { key, params } => Self::Message { key, params },
            other => Self::Text(other.english()),
        }
    }
}

impl ArtifactError {
    pub fn message<const N: usize>(key: &'static str, params: [(&'static str, String); N]) -> Self {
        Self::Message {
            key,
            params: params.into(),
        }
    }

    /// The reason in English, for the agent.
    pub fn english(&self) -> String {
        match self {
            Self::TableNotFound(table) => message("database.errors.table_not_found", &[("table", table)]),
            Self::Message { key, params } => {
                let params: Vec<(&str, &str)> = params.iter().map(|(name, value)| (*name, value.as_str())).collect();

                message(key, &params)
            }
            Self::Text(text) => text.clone(),
            Self::Denied(denial) => denial.english(),
        }
    }

    /// The reason for the page: a `{key, params}` it translates, or the text of the database.
    pub fn for_page(&self) -> String {
        match self {
            Self::TableNotFound(table) => {
                json!({ "key": "database.errors.table_not_found", "params": { "table": table } }).to_string()
            }
            Self::Message { key, params } => {
                let params: serde_json::Map<String, Json> = params
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), Json::String(value.clone())))
                    .collect();

                json!({ "key": key, "params": params }).to_string()
            }
            Self::Text(text) => text.clone(),
            Self::Denied(denial) => denial.message(),
        }
    }
}

impl From<TableError> for ArtifactError {
    fn from(error: TableError) -> Self {
        match error {
            TableError::NotFound => Self::TableNotFound(String::new()),
            TableError::InvalidKey { table, columns } => {
                Self::message("database.records.invalid_key", [("table", table), ("columns", columns)])
            }
            TableError::RecordNotFound { table, key } => {
                Self::message("database.records.not_found", [("table", table), ("key", key)])
            }
            TableError::UnknownColumn { column, table } => {
                Self::message("tables.errors.unknown_column", [("column", column), ("table", table)])
            }
            TableError::Connection(error) => Self::Text(error.to_string()),
            TableError::Query(reason) => Self::Text(reason),
            TableError::Denied(denial) => Self::Denied(denial),
        }
    }
}

/// A page of the rows of a ShowQueryResults call.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultsPage {
    pub columns: Vec<String>,
    pub rows: Vec<JsonRow>,
    pub total: u64,
    pub page: usize,
    pub per_page: usize,
}

pub async fn results(
    browser: &mut Browser,
    arguments: &Json,
    hidden_tables: &[String],
    page: usize,
    per_page: usize,
    sort: Option<(&str, Direction)>,
) -> Result<ResultsPage, ArtifactError> {
    let query = SelectQuery::of(arguments, hidden_tables, browser.database.driver())?.allowed_by(browser)?;
    let database = &mut browser.database;

    Ok(ResultsPage {
        columns: query.columns(database).await?,
        rows: query
            .rows(database, per_page, (page.max(1) - 1) * per_page, sort)
            .await?,
        total: query.count(database).await?,
        page,
        per_page,
    })
}

/// The rows of a ShowQueryResults call as CSV, its columns on the first line: the first ones when there are too many.
pub async fn csv(
    browser: &mut Browser,
    arguments: &Json,
    hidden_tables: &[String],
    sort: Option<(&str, Direction)>,
) -> Result<String, ArtifactError> {
    let query = SelectQuery::of(arguments, hidden_tables, browser.database.driver())?.allowed_by(browser)?;
    let database = &mut browser.database;
    let columns = query.columns(database).await?;
    let rows = query.rows(database, MAX_CSV_ROWS, 0, sort).await?;

    let mut csv = csv_line(columns.iter().map(String::as_str));

    for row in &rows {
        csv.push_str(&csv_row(&columns, row));
    }

    Ok(csv)
}

/// A row of a query as a line of CSV, its cells in the order of the columns.
pub(crate) fn csv_row(columns: &[String], row: &JsonRow) -> String {
    let cells: Vec<String> = columns
        .iter()
        .map(|column| match row.get(column) {
            None | Some(Json::Null) => String::new(),
            Some(Json::String(text)) => text.clone(),
            Some(other) => other.to_string(),
        })
        .collect();

    csv_line(cells.iter().map(String::as_str))
}

/// A line of CSV: a cell holding a comma, a quote or a line break is quoted, its quotes doubled.
pub(crate) fn csv_line<'a>(cells: impl Iterator<Item = &'a str>) -> String {
    let cells: Vec<String> = cells
        .map(|cell| {
            if cell.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", cell.replace('"', "\"\""))
            } else {
                cell.to_owned()
            }
        })
        .collect();

    format!("{}\n", cells.join(","))
}

/// The name of the CSV file of a ShowQueryResults call, after its title.
pub fn csv_file_name(arguments: &Json) -> String {
    use laravel::str::Str;

    let title = arguments["title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or("results");
    let slug = title.slug();

    format!("{}.csv", if slug.is_empty() { "results".to_owned() } else { slug })
}

/// A card of a ShowKpis call, with its value or the error that prevents it: the other cards are shown all the same.
#[derive(Debug, Serialize)]
pub struct KpiCard {
    pub label: String,
    pub format: String,
    pub currency: Option<String>,
    pub unit: Option<String>,
    pub value: Json,
    pub error: Option<String>,
}

/// The ISO 4217 code of the currency of a card, None when it is missing or malformed.
pub fn currency_of(kpi: &Json) -> Option<String> {
    let currency = kpi["currency"].as_str()?.trim().to_uppercase();

    (currency.len() == 3 && currency.chars().all(|character| character.is_ascii_uppercase())).then_some(currency)
}

/// The cards of the arguments of a ShowKpis call.
pub fn kpis_of(arguments: &Json) -> Vec<Json> {
    match &arguments["kpis"] {
        Json::Array(kpis) => kpis.clone(),
        Json::Object(kpis) => kpis.values().cloned().collect(),
        // Some models send the array as its JSON.
        Json::String(text) => serde_json::from_str::<Vec<Json>>(text).unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub async fn kpis(browser: &mut Browser, arguments: &Json, hidden_tables: &[String]) -> Vec<KpiCard> {
    let mut cards = Vec::new();

    for kpi in kpis_of(arguments) {
        let format = kpi["format"]
            .as_str()
            .filter(|format| KPI_FORMATS.contains(format))
            .unwrap_or("number");
        let mut card = KpiCard {
            label: kpi["label"].as_str().unwrap_or_default().to_owned(),
            format: format.to_owned(),
            currency: currency_of(&kpi),
            unit: kpi["unit"].as_str().map(str::to_owned),
            value: Json::Null,
            error: None,
        };

        let value = match SelectQuery::of(&kpi, hidden_tables, browser.database.driver())
            .and_then(|query| query.allowed_by(browser))
        {
            Ok(query) => query.rows(&mut browser.database, 2, 0, None).await,
            Err(error) => Err(error),
        };

        match value {
            Ok(rows) if rows.len() == 1 && rows[0].len() == 1 => {
                card.value = rows[0].values().next().cloned().unwrap_or(Json::Null);
            }
            Ok(_) => card.error = Some(json!({ "key": "ai.artifacts.single_value" }).to_string()),
            Err(error) => card.error = Some(error.for_page()),
        }

        cards.push(card);
    }

    cards
}

/// The points of a ShowChart call, the first ones when there are too many.
#[derive(Debug, Serialize)]
pub struct ChartPoints {
    pub rows: Vec<JsonRow>,
    pub truncated: bool,
}

pub async fn chart(
    browser: &mut Browser,
    arguments: &Json,
    hidden_tables: &[String],
) -> Result<ChartPoints, ArtifactError> {
    let query = SelectQuery::of(arguments, hidden_tables, browser.database.driver())?.allowed_by(browser)?;
    let mut rows = query.rows(&mut browser.database, MAX_POINTS + 1, 0, None).await?;
    let truncated = rows.len() > MAX_POINTS;

    rows.truncate(MAX_POINTS);

    Ok(ChartPoints { rows, truncated })
}

/// The table of a ProfileTable or ShowRecord call, which the agent may read.
pub fn visible_table<'a>(
    browser: &'a Browser,
    name: &str,
    hidden_tables: &[String],
) -> Result<&'a crate::cloning::schema::TableSchema, ArtifactError> {
    guards::assert_table_allowed(name, hidden_tables).map_err(ArtifactError::Text)?;

    if browser.is_out_of_reach(name) {
        return Err(ArtifactError::TableNotFound(name.to_owned()));
    }

    let table = browser
        .schema
        .table(name)
        .ok_or_else(|| ArtifactError::TableNotFound(name.to_owned()))?;

    browser.access.require(Privilege::Select, Some(&table.name))?;

    Ok(table)
}

pub async fn profile(
    browser: &mut Browser,
    arguments: &Json,
    hidden_tables: &[String],
) -> Result<TableProfile, ArtifactError> {
    let name = arguments["tableName"].as_str().unwrap_or_default();
    let table = visible_table(browser, name, hidden_tables)?.clone();

    profile::profile(&mut browser.database, &table).await
}

/// The row of a ShowRecord call, or the one of a related table the user went to.
pub async fn record(
    browser: &mut Browser,
    arguments: &Json,
    hidden_tables: &[String],
    related: Option<(&str, &JsonRow)>,
) -> Result<InspectedRecord, ArtifactError> {
    let key_of_call = record_key(arguments);
    let (table, key) = match related {
        Some((table, key)) => (table, key),
        None => (arguments["tableName"].as_str().unwrap_or_default(), &key_of_call),
    };

    visible_table(browser, table, hidden_tables)?;

    rows::record(browser, table, key, hidden_tables)
        .await
        .map_err(|error| match error {
            TableError::NotFound => ArtifactError::TableNotFound(table.to_owned()),
            error => error.into(),
        })
}

/// The key of the row of a ShowRecord call, which some models send as its JSON.
pub fn record_key(arguments: &Json) -> JsonRow {
    match &arguments["key"] {
        Json::Object(key) => key.clone(),
        Json::String(text) => serde_json::from_str(text).unwrap_or_default(),
        _ => JsonRow::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_holding_a_separator_is_quoted() {
        assert_eq!(
            csv_line(["a", "b,c", "say \"hi\"", "two\nlines"].into_iter()),
            "a,\"b,c\",\"say \"\"hi\"\"\",\"two\nlines\"\n"
        );
    }

    #[test]
    fn only_an_iso_code_is_a_currency() {
        assert_eq!(currency_of(&json!({ "currency": " eur " })), Some("EUR".to_owned()));
        assert_eq!(currency_of(&json!({ "currency": "euro" })), None);
        assert_eq!(currency_of(&json!({ "currency": "€" })), None);
        assert_eq!(currency_of(&json!({})), None);
    }

    #[test]
    fn the_file_is_named_after_the_title() {
        assert_eq!(
            csv_file_name(&json!({ "title": "Orders of the week" })),
            "orders-of-the-week.csv"
        );
        assert_eq!(csv_file_name(&json!({})), "results.csv");
    }
}
