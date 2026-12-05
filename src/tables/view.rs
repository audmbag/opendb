//! What the user looks at in a table: the rows matching the filters, in the chosen order, one page at a time.

use laravel::prelude::*;
use laravel::validation::invalid;
use serde::{Deserialize, Serialize};

/// The sizes of a page the grid offers.
pub const PAGE_SIZES: [u32; 4] = [50, 100, 250, 500];

pub const DEFAULT_PER_PAGE: u32 = 100;

const MAX_FILTERS: usize = 20;

const MAX_SORTS: usize = 5;

/// The comparisons a filter may make, the only ones turned into SQL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, Enum)]
pub enum FilterOperator {
    #[serde(rename = "=")]
    Equals,
    #[serde(rename = "!=")]
    NotEquals,
    #[serde(rename = ">")]
    GreaterThan,
    #[serde(rename = ">=")]
    GreaterThanOrEquals,
    #[serde(rename = "<")]
    LessThan,
    #[serde(rename = "<=")]
    LessThanOrEquals,
    #[serde(rename = "contains")]
    Contains,
    #[serde(rename = "not_contains")]
    NotContains,
    #[serde(rename = "starts_with")]
    StartsWith,
    #[serde(rename = "ends_with")]
    EndsWith,
    #[serde(rename = "in")]
    In,
    #[serde(rename = "is_null")]
    IsNull,
    #[serde(rename = "is_not_null")]
    IsNotNull,
}

impl FilterOperator {
    pub fn needs_value(self) -> bool {
        !matches!(self, Self::IsNull | Self::IsNotNull)
    }
}

/// A condition on one column of the table, compared with a value given by the user.
#[laravel::input]
#[derive(Clone, Debug)]
pub struct Filter {
    pub column: String,
    pub operator: FilterOperator,
    #[serde(default)]
    pub value: Option<String>,
}

impl Filter {
    /// The values of an `in` filter, given as a comma separated text.
    pub fn values(&self) -> Vec<String> {
        self.value
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// Whether a row matches every filter or at least one of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum Match {
    #[default]
    All,
    Any,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Asc,
    Desc,
}

#[laravel::input]
#[derive(Clone, Debug)]
pub struct Sort {
    pub column: String,
    #[serde(default)]
    pub direction: Direction,
}

/// The filters, sorts and page of the rows of a table, as the grid sends them.
#[laravel::query]
pub struct TableView {
    #[default]
    pub filters: Vec<Filter>,
    #[default]
    pub r#match: Match,
    #[default]
    pub sorts: Vec<Sort>,
    #[default = 1]
    #[validate(min_value(1))]
    pub page: u32,
    #[default = 100]
    #[serde(rename = "perPage")]
    pub per_page: u32,
}

impl TableView {
    /// The view as the grid may ask for it: a page size it offers, a value for each filter that compares with one,
    /// and no more filters or sorts than it lets the user add.
    pub fn checked(mut self) -> laravel::Result<Self> {
        if self.filters.len() > MAX_FILTERS {
            invalid!(filters => serde_json::json!({ "key": "validation.max.array", "params": { "max": MAX_FILTERS } }).to_string());
        }

        if self.sorts.len() > MAX_SORTS {
            invalid!(sorts => serde_json::json!({ "key": "validation.max.array", "params": { "max": MAX_SORTS } }).to_string());
        }

        for (index, filter) in self.filters.iter().enumerate() {
            if filter.operator.needs_value() && filter.value.is_none() {
                invalid!(format!("filters.{index}.value") => "validation.required");
            }
        }

        if !PAGE_SIZES.contains(&self.per_page) {
            self.per_page = DEFAULT_PER_PAGE;
        }

        Ok(self)
    }

    pub fn offset(&self) -> u64 {
        u64::from(self.page.saturating_sub(1)) * u64::from(self.per_page)
    }
}
