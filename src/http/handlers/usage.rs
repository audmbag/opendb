//! The usage of the models by every agent of opendb, shown in the settings to who holds MANAGE PROVIDERS.

use laravel::http::Json;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::ai::usage::statistics::{self, Period};

#[laravel::query]
pub struct UsageQuery {
    /// The last 30 days, unless another period is asked.
    #[default]
    pub period: Period,
}

/// The usage of each model of each provider over the period, by feature and over time.
pub async fn index(Query(query): Query<UsageQuery>) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({ "data": statistics::summarize(query.period).await? })))
}
