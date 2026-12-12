//! A SELECT the agent wrote for an artifact, wrapped in a subquery to be counted, sorted and paginated without being
//! rewritten.

use serde_json::Value;

use crate::ai::artifacts::ArtifactError;
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::{guards, statement};
use crate::cloning::connection::{Database, quote};
use crate::models::Driver;
use crate::tables::Browser;
use crate::tables::rows::JsonRow;
use crate::tables::view::Direction;

pub struct SelectQuery {
    query: BoundQuery,
    /// The statement as it was written, which the privileges of the user are checked on.
    text: String,
}

impl SelectQuery {
    /// Only a single SELECT that reaches no table hidden from the agent passes, its bindings matching its placeholders.
    pub fn new(
        sql: &str,
        bindings: Option<&Value>,
        hidden_tables: &[String],
        driver: Driver,
    ) -> Result<Self, ArtifactError> {
        let query = BoundQuery::new(sql, bindings).map_err(ArtifactError::Text)?;

        guards::assert_select(&query, driver).map_err(ArtifactError::Text)?;
        guards::assert_query_allowed(sql, hidden_tables).map_err(ArtifactError::Text)?;

        Ok(Self {
            query,
            text: sql.to_owned(),
        })
    }

    /// The query, once the privileges of the user the browser reaches the database for allow it.
    pub fn allowed_by(self, browser: &Browser) -> Result<Self, ArtifactError> {
        browser.assert_query_allowed(&self.text)?;

        Ok(self)
    }

    /// The query of the arguments of a tool call, in `query` and `bindings`.
    pub fn of(arguments: &Value, hidden_tables: &[String], driver: Driver) -> Result<Self, ArtifactError> {
        Self::new(
            arguments["query"].as_str().unwrap_or_default(),
            arguments.get("bindings"),
            hidden_tables,
            driver,
        )
    }

    /// The names of the columns the query gives, even when it gives no row.
    pub async fn columns(&self, database: &mut Database) -> Result<Vec<String>, ArtifactError> {
        statement::columns(database, &self.query)
            .await
            .map_err(ArtifactError::Text)
    }

    pub async fn count(&self, database: &mut Database) -> Result<u64, ArtifactError> {
        let query = self
            .query
            .within("select count(*) as aggregate from (\n", "\n) as opendb_query");
        let read = statement::read_only(database, &query, 1)
            .await
            .map_err(ArtifactError::Text)?;

        Ok(read
            .rows
            .first()
            .and_then(|row| row.get("aggregate"))
            .and_then(|count| count.as_u64().or_else(|| count.as_str()?.parse().ok()))
            .unwrap_or(0))
    }

    /// The rows of the query from the offset, sorted on one of its columns when one is given.
    pub async fn rows(
        &self,
        database: &mut Database,
        limit: usize,
        offset: usize,
        sort: Option<(&str, Direction)>,
    ) -> Result<Vec<JsonRow>, ArtifactError> {
        let mut after = String::from("\n) as opendb_query");

        if let Some((column, direction)) = sort {
            if !self.columns(database).await?.iter().any(|known| known == column) {
                return Err(ArtifactError::message(
                    "database.errors.sort_column",
                    [("column", column.to_owned())],
                ));
            }

            let direction = match direction {
                Direction::Asc => "asc",
                Direction::Desc => "desc",
            };

            after.push_str(&format!(" order by {} {direction}", quote(database.family(), column)));
        }

        after.push_str(&format!(" limit {limit} offset {offset}"));

        let query = self.query.within("select * from (\n", &after);

        Ok(statement::read_only(database, &query, limit)
            .await
            .map_err(ArtifactError::Text)?
            .rows)
    }
}
