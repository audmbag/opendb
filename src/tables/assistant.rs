//! The AI helpers of the Tables tab. Each one sends the agent only what it needs: the columns for a filter, the profile
//! of the columns to explain a table, the plan of the view to suggest indexes. The quick chat reads the database with
//! the tools of the agent, without changing it.

use serde::Serialize;
use serde_json::{Value, json};

use crate::ai::assistant::{self, AssistantError};
use crate::ai::instructions::language_name;
use crate::ai::tools::Toolbox;
use crate::cloning::schema::{Family, TableSchema};
use crate::models::{AiFeature, Driver, Provider};
use crate::tables::query;
use crate::tables::structure::TableStructure;
use crate::tables::view::{Filter, FilterOperator, Match, TableView};

/// The requests a helper without tools makes at most: its answer, and a second try when it wrote it as a message.
const MAX_STEPS: usize = 2;

/// The filters the agent may suggest at once.
const MAX_FILTERS: usize = 10;

/// The indexes the agent may suggest for a view.
const MAX_INDEXES: usize = 3;

/// The questions to ask next about a table.
const MAX_QUESTIONS: usize = 3;

/// The model the user chose for a helper, and the language of their page.
pub struct Asked<'a> {
    pub provider: &'a Provider,
    pub model: &'a str,
    pub locale: Option<&'a str>,
}

impl Asked<'_> {
    async fn answer(
        &self,
        feature: AiFeature,
        instructions: &str,
        prompt: &str,
        schema: Value,
        toolbox: &mut Toolbox,
    ) -> Result<Value, AssistantError> {
        assistant::structured(
            self.provider,
            self.model,
            feature,
            instructions,
            prompt,
            schema,
            toolbox,
            MAX_STEPS,
        )
        .await
    }
}

/// The filters of the grid matching a sentence of the user, with what they keep.
#[derive(Debug, PartialEq, Serialize)]
pub struct FilterSuggestion {
    pub r#match: Match,
    pub filters: Vec<SuggestedFilter>,
    pub explanation: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct SuggestedFilter {
    pub column: String,
    pub operator: FilterOperator,
    pub value: Option<String>,
}

/// Turn a sentence of the user into filters of the grid. Only columns of the table and operators of the grid come
/// out, checked against the table before being returned.
///
/// # Errors
///
/// When the provider fails, or the agent names an operator or a column the table does not know.
pub async fn suggest_filter(
    asked: &Asked<'_>,
    family: Family,
    table: &TableSchema,
    structure: &TableStructure,
    prompt: &str,
    toolbox: &mut Toolbox,
) -> Result<FilterSuggestion, AssistantError> {
    let instructions = filter_instructions(structure, &laravel::time::today().to_string(), asked.locale);
    let columns: Vec<&str> = structure.columns.iter().map(|column| column.name.as_str()).collect();
    let schema = json!({
        "type": "object",
        "properties": {
            "match": { "type": "string", "enum": ["all", "any"] },
            "conditions": {
                "type": "array",
                "maxItems": MAX_FILTERS,
                "items": {
                    "type": "object",
                    "properties": {
                        "column": { "type": "string", "enum": columns },
                        "operator": { "type": "string", "enum": OPERATORS },
                        "value": { "type": "string", "description": "Empty for is_null and is_not_null." },
                    },
                    "required": ["column", "operator", "value"],
                },
            },
            "explanation": { "type": "string" },
        },
        "required": ["match", "conditions", "explanation"],
    });
    let answer = asked
        .answer(AiFeature::TableFilter, &instructions, prompt, schema, toolbox)
        .await?;

    filter_suggestion(family, table, &answer)
}

/// The operators of the grid, as the agent writes them.
const OPERATORS: [&str; 13] = [
    "=",
    "!=",
    ">",
    ">=",
    "<",
    "<=",
    "contains",
    "not_contains",
    "starts_with",
    "ends_with",
    "in",
    "is_null",
    "is_not_null",
];

/// The filters of the answer, once the statement of the view checked their columns.
fn filter_suggestion(family: Family, table: &TableSchema, answer: &Value) -> Result<FilterSuggestion, AssistantError> {
    let mut filters = Vec::new();

    for condition in items(answer, "conditions").take(MAX_FILTERS) {
        let operator_name = text(condition, "operator");
        let operator: FilterOperator = serde_json::from_value(Value::String(operator_name.clone())).map_err(|_| {
            AssistantError(json!({ "key": "tables.errors.unknown_operator", "params": { "operator": operator_name } }))
        })?;

        filters.push(SuggestedFilter {
            column: text(condition, "column"),
            operator,
            value: operator.needs_value().then(|| text(condition, "value")),
        });
    }

    let suggestion = FilterSuggestion {
        r#match: match answer.get("match").and_then(Value::as_str) {
            Some("any") => Match::Any,
            _ => Match::All,
        },
        filters,
        explanation: text(answer, "explanation"),
    };
    let view = TableView {
        filters: suggestion
            .filters
            .iter()
            .map(|filter| Filter {
                column: filter.column.clone(),
                operator: filter.operator,
                value: filter.value.clone(),
            })
            .collect(),
        r#match: suggestion.r#match,
        sorts: Vec::new(),
        page: 1,
        per_page: 1,
    };

    // The statement of the view checks every column against the table.
    query::all(family, table, &view).map_err(|error| match error {
        crate::tables::TableError::UnknownColumn { column, table } => AssistantError(
            json!({ "key": "tables.errors.unknown_column", "params": { "column": column, "table": table } }),
        ),
        other => AssistantError(json!({ "key": other.to_string() })),
    })?;

    Ok(suggestion)
}

fn filter_instructions(structure: &TableStructure, today: &str, locale: Option<&str>) -> String {
    let columns: Vec<String> = structure
        .columns
        .iter()
        .map(|column| {
            let mut line = format!("- {} : {} ({})", column.name, column.kind, column.db_type);

            if column.nullable {
                line.push_str(", can be NULL");
            }

            if let Some(options) = &column.options {
                line.push_str(&format!(", possible values: {}", options.join(", ")));
            }

            if let Some(reference) = &column.references {
                line.push_str(&format!(", references {}.{}", reference.table, reference.column));
            }

            line
        })
        .collect();
    let table = &structure.name;
    let language = language_name(locale);

    format!(
        "You turn a request of the user, written in natural language, into filters on the table \"{table}\" of a database client.
Today is {today}.

Columns of the table:
{columns}

Available operators:
- = != > >= < <=: comparison with a value
- contains, not_contains, starts_with, ends_with: text search, ignoring the case
- in: the value is a comma-separated list
- is_null, is_not_null: without a value (leave it empty)

Rules:
- Only use the listed columns and operators. Do not guess a column that does not exist.
- Write the dates in the YYYY-MM-DD format and the dates with a time in the YYYY-MM-DD HH:MM:SS format.
  A period becomes two filters (>= start and < end) combined with match = all.
- Write the booleans 1 or 0.
- match = all when every condition must be true, any when a single one is enough. You cannot mix both.
- If the request cannot be expressed with these filters (join, aggregate, computation), return an empty list
  and explain why in explanation, suggesting to ask it in the chat.
- explanation is one short sentence, in {language}, that describes the filter without repeating the technical names of the operators.",
        columns = columns.join("\n"),
    )
}

/// What a table holds and what looks wrong in its data, according to the agent.
#[derive(Debug, PartialEq, Serialize)]
pub struct TableInsights {
    pub summary: String,
    pub columns: Vec<ColumnMeaning>,
    pub anomalies: Vec<Anomaly>,
    pub questions: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ColumnMeaning {
    pub name: String,
    pub meaning: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Anomaly {
    pub column: Option<String>,
    pub issue: String,
    pub severity: &'static str,
}

/// Explain what the table holds and point at what looks wrong in its data, from its structure and the profile of its
/// columns.
///
/// # Errors
///
/// When the provider fails, or the agent gives no answer.
pub async fn explain(
    asked: &Asked<'_>,
    structure: &TableStructure,
    profile: &Value,
    toolbox: &mut Toolbox,
) -> Result<TableInsights, AssistantError> {
    let columns: Vec<&str> = structure.columns.iter().map(|column| column.name.as_str()).collect();
    let schema = json!({
        "type": "object",
        "properties": {
            "summary": { "type": "string" },
            "columns": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "enum": columns },
                        "meaning": { "type": "string" },
                    },
                    "required": ["name", "meaning"],
                },
            },
            "anomalies": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "column": { "type": "string", "description": "The column concerned, empty for the whole table." },
                        "issue": { "type": "string" },
                        "severity": { "type": "string", "enum": ["info", "warning"] },
                    },
                    "required": ["column", "issue", "severity"],
                },
            },
            "questions": { "type": "array", "maxItems": MAX_QUESTIONS, "items": { "type": "string" } },
        },
        "required": ["summary", "columns", "anomalies", "questions"],
    });
    let context = json!({ "table": structure, "profile": profile });
    let answer = asked
        .answer(
            AiFeature::TableInsights,
            &insights_instructions(&structure.name, asked.locale),
            &context.to_string(),
            schema,
            toolbox,
        )
        .await?;

    Ok(insights(&answer, &columns))
}

/// The insights of the answer, without the columns the table does not have.
fn insights(answer: &Value, columns: &[&str]) -> TableInsights {
    TableInsights {
        summary: text(answer, "summary"),
        columns: items(answer, "columns")
            .filter(|column| columns.contains(&text(column, "name").as_str()))
            .map(|column| ColumnMeaning {
                name: text(column, "name"),
                meaning: text(column, "meaning"),
            })
            .filter(|column| !column.meaning.is_empty())
            .collect(),
        anomalies: items(answer, "anomalies")
            .map(|anomaly| Anomaly {
                column: Some(text(anomaly, "column")).filter(|column| columns.contains(&column.as_str())),
                issue: text(anomaly, "issue"),
                severity: match anomaly.get("severity").and_then(Value::as_str) {
                    Some("warning") => "warning",
                    _ => "info",
                },
            })
            .filter(|anomaly| !anomaly.issue.is_empty())
            .collect(),
        questions: items(answer, "questions")
            .filter_map(|question| question.as_str().map(str::trim).map(str::to_owned))
            .filter(|question| !question.is_empty())
            .take(MAX_QUESTIONS)
            .collect(),
    }
}

fn insights_instructions(table: &str, locale: Option<&str>) -> String {
    let language = language_name(locale);

    format!(
        "You are a data analyst. You are given the structure of the table \"{table}\" and the profile of its columns,
computed on a sample of its rows: rate of NULL, number of distinct values, minimum, maximum, lengths and frequent values.

Answer in {language}, concretely and briefly:
- summary: two or three sentences about what the table contains and its role in the database, from its columns and its relations.
- columns: the meaning of each column whose name is not obvious, in a few words. Leave out the obvious columns like id, created_at or updated_at.
- anomalies: what deserves attention in the data, with the figures of the profile. For example, a column almost always NULL,
  a column unique in practice without a unique index, values out of the expected order of magnitude, a column never used,
  or mixed formats. Do not invent anything the profile does not show. If there is nothing to report, return an empty list.
  severity is warning for a probable problem, info for a simple remark.
- questions: two or three precise questions that would be useful to ask next about this table to the SQL assistant."
    )
}

/// The indexes that would speed up the view, with the alerts of its plan and the statement analyzed.
#[derive(Debug, PartialEq, Serialize)]
pub struct IndexSuggestions {
    pub indexes: Vec<SuggestedIndex>,
    pub note: String,
    pub alerts: Vec<Value>,
    pub query: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct SuggestedIndex {
    pub statement: String,
    pub columns: Vec<String>,
    pub reason: String,
    pub impact: &'static str,
}

/// The view of a table, as its indexes are judged: its statement, the rows of the table and the summary of its plan.
pub struct PlannedView<'a> {
    pub driver: Driver,
    pub table: &'a str,
    pub query: &'a str,
    pub estimated_rows: i64,
    pub plan: &'a Value,
}

/// Suggest the indexes that would speed up the view, from the plan of its query. The indexes are never created.
///
/// # Errors
///
/// When the provider fails, or the agent gives no answer.
pub async fn suggest_indexes(
    asked: &Asked<'_>,
    view: &PlannedView<'_>,
    toolbox: &mut Toolbox,
) -> Result<IndexSuggestions, AssistantError> {
    let schema = json!({
        "type": "object",
        "properties": {
            "indexes": {
                "type": "array",
                "maxItems": MAX_INDEXES,
                "items": {
                    "type": "object",
                    "properties": {
                        "statement": { "type": "string" },
                        "columns": { "type": "array", "items": { "type": "string" } },
                        "reason": { "type": "string" },
                        "impact": { "type": "string", "enum": ["high", "medium", "low"] },
                    },
                    "required": ["statement", "columns", "reason", "impact"],
                },
            },
            "note": { "type": "string" },
        },
        "required": ["indexes", "note"],
    });
    let context = json!({
        "query": view.query,
        "estimatedRows": view.estimated_rows,
        "steps": view.plan.get("steps").cloned().unwrap_or_default(),
        "alerts": view.plan.get("alerts").cloned().unwrap_or_default(),
        "existingIndexes": view.plan.get("existingIndexes").cloned().unwrap_or_default(),
    });
    let answer = asked
        .answer(
            AiFeature::TableIndexes,
            &indexes_instructions(view.driver, view.table, asked.locale),
            &context.to_string(),
            schema,
            toolbox,
        )
        .await?;

    Ok(index_suggestions(&answer, view))
}

fn index_suggestions(answer: &Value, view: &PlannedView<'_>) -> IndexSuggestions {
    IndexSuggestions {
        indexes: items(answer, "indexes")
            .map(|index| SuggestedIndex {
                statement: text(index, "statement"),
                columns: items(index, "columns")
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                reason: text(index, "reason"),
                impact: match index.get("impact").and_then(Value::as_str) {
                    Some("high") => "high",
                    Some("medium") => "medium",
                    _ => "low",
                },
            })
            .filter(|index| !index.statement.is_empty())
            .take(MAX_INDEXES)
            .collect(),
        note: text(answer, "note"),
        alerts: view
            .plan
            .get("alerts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        query: view.query.to_owned(),
    }
}

fn indexes_instructions(driver: Driver, table: &str, locale: Option<&str>) -> String {
    let engine = driver.name();
    let language = language_name(locale);

    format!(
        "You are an expert in the performance of {engine} databases. You are given the query that shows a view of the table \"{table}\"
(its filters and its sort), the summary of its execution plan, the detected alerts and the indexes that already exist.

Answer in {language}:
- indexes: the indexes that would really speed up this query, from the most useful to the least useful, three at most.
  statement is the complete CREATE INDEX statement, valid for {engine}, with an explicit name
  and its keywords in UPPERCASE.
  Do not propose one that duplicates an existing index or that starts with the same columns. Put first in the index
  the columns filtered by equality, then those of the comparisons, then those of the sort.
  impact is high when the plan scans a whole large table or sorts without an index, medium or low otherwise.
  reason explains in one sentence what the index avoids in the plan.
- note: one sentence about the current plan. If the query is already efficient or the table is too small for an index to matter,
  say so and return an empty list of indexes."
    )
}

/// The instructions of the quick chat about a table: its structure, and the statement of the rows the user looks at.
pub fn chat_instructions(driver: Driver, structure: &TableStructure, view: &str, locale: Option<&str>) -> String {
    let engine = driver.name();
    let table = &structure.name;
    let definition = serde_json::to_string(structure).unwrap_or_default();
    let language = language_name(locale);

    format!(
        "You are the SQL assistant of a {engine} database. The user is looking at the table \"{table}\" in the table explorer
and asks you a quick question about it, in a small panel next to the data.

Structure of the table:
{definition}

Query of the rows they have before their eyes, with its filters and its sort:
{view}

Rules:
- Answer in {language}, briefly and directly: a few sentences, a small list or a small Markdown table.
- \"These rows\", \"the displayed rows\" or \"my selection\" mean the result of the query above.
- To answer with figures, run a read query with the provided tool rather than guessing them. Always limit the rows read.
- You cannot change anything in the database. If the user asks for a change, give them the query to run in a ```sql block
  and tell them they can run it from the SQL console or the chat.
- Show the SQL query used when it helps to understand the answer.
- Always write the SQL keywords, types and functions in UPPERCASE (SELECT, FROM, WHERE, COUNT…)."
    )
}

/// The items of a list of the answer, none when the model left it out.
fn items<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    value.get(name).and_then(Value::as_array).into_iter().flatten()
}

/// A text of the answer, trimmed: a number the model wrote is taken as its text.
fn text(value: &Value, name: &str) -> String {
    match value.get(name) {
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloning::schema::{ColumnSchema, Kind};

    fn orders() -> TableSchema {
        let column = |name: &str, kind: Kind| ColumnSchema {
            name: name.to_owned(),
            kind,
            native: "text".to_owned(),
            nullable: true,
            default: None,
            auto_increment: false,
            on_update_current_timestamp: false,
            generated: None,
            labels: Vec::new(),
        };

        TableSchema {
            name: "orders".to_owned(),
            columns: vec![column("id", Kind::BigInt), column("paid_at", Kind::Text)],
            primary_key: vec!["id".to_owned()],
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
            checks: Vec::new(),
        }
    }

    #[test]
    fn a_suggested_filter_keeps_the_operators_and_columns_of_the_table() {
        let answer = json!({
            "match": "any",
            "conditions": [
                { "column": "id", "operator": ">=", "value": 10 },
                { "column": "paid_at", "operator": "is_null", "value": "ignored" },
            ],
            "explanation": " Orders from 10, or unpaid. ",
        });

        assert_eq!(
            filter_suggestion(Family::Postgres, &orders(), &answer).unwrap(),
            FilterSuggestion {
                r#match: Match::Any,
                filters: vec![
                    SuggestedFilter {
                        column: "id".to_owned(),
                        operator: FilterOperator::GreaterThanOrEquals,
                        value: Some("10".to_owned()),
                    },
                    SuggestedFilter {
                        column: "paid_at".to_owned(),
                        operator: FilterOperator::IsNull,
                        value: None,
                    },
                ],
                explanation: "Orders from 10, or unpaid.".to_owned(),
            }
        );

        let unknown_operator = json!({ "conditions": [{ "column": "id", "operator": "between", "value": "1" }] });
        let error = filter_suggestion(Family::Postgres, &orders(), &unknown_operator).unwrap_err();

        assert_eq!(error.0["key"], "tables.errors.unknown_operator");
        assert_eq!(error.0["params"]["operator"], "between");

        let unknown_column = json!({ "conditions": [{ "column": "price", "operator": "=", "value": "1" }] });
        let error = filter_suggestion(Family::Postgres, &orders(), &unknown_column).unwrap_err();

        assert_eq!(error.0["key"], "tables.errors.unknown_column");
        assert_eq!(error.0["params"]["column"], "price");
    }

    #[test]
    fn the_insights_leave_out_the_columns_the_table_does_not_have() {
        let answer = json!({
            "summary": "The orders.",
            "columns": [{ "name": "paid_at", "meaning": "When paid" }, { "name": "price", "meaning": "Invented" }],
            "anomalies": [
                { "column": "paid_at", "issue": "Often empty", "severity": "warning" },
                { "column": "", "issue": "Few rows", "severity": "other" },
                { "column": "id", "issue": "", "severity": "info" },
            ],
            "questions": ["One?", "Two?", " ", "Three?", "Four?"],
        });
        let insights = insights(&answer, &["id", "paid_at"]);

        assert_eq!(
            insights.columns,
            vec![ColumnMeaning {
                name: "paid_at".to_owned(),
                meaning: "When paid".to_owned(),
            }]
        );
        assert_eq!(
            insights.anomalies,
            vec![
                Anomaly {
                    column: Some("paid_at".to_owned()),
                    issue: "Often empty".to_owned(),
                    severity: "warning",
                },
                Anomaly {
                    column: None,
                    issue: "Few rows".to_owned(),
                    severity: "info",
                },
            ]
        );
        assert_eq!(insights.questions, ["One?", "Two?", "Three?"]);
    }

    #[test]
    fn the_suggested_indexes_come_with_the_alerts_of_the_plan() {
        let plan = json!({ "alerts": [{ "code": "full_scan", "severity": "danger" }] });
        let view = PlannedView {
            driver: Driver::Pgsql,
            table: "orders",
            query: "select * from orders",
            estimated_rows: 10,
            plan: &plan,
        };
        let answer = json!({
            "indexes": [
                { "statement": "CREATE INDEX a ON orders (id)", "columns": ["id"], "reason": "r", "impact": "huge" },
                { "statement": "", "columns": [], "reason": "", "impact": "high" },
            ],
            "note": "n",
        });
        let suggestions = index_suggestions(&answer, &view);

        assert_eq!(suggestions.indexes.len(), 1);
        assert_eq!(suggestions.indexes[0].impact, "low");
        assert_eq!(
            suggestions.alerts,
            vec![json!({ "code": "full_scan", "severity": "danger" })]
        );
        assert_eq!(suggestions.query, "select * from orders");
    }
}
