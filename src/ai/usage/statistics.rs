//! The usage of the models over a period, summed in the database: by provider and model, by feature, and over time.
//! The days are those of UTC, the time the calls are recorded in.

use std::collections::{BTreeMap, HashMap, HashSet};

use laravel::db::{self, Builder, col};
use laravel::time::civil::Date;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::models::{AiFeature, Provider};

/// Above this many days, the timeline shows one point per month instead of one per day.
const MAX_DAILY_POINTS: i32 = 120;

/// The period shown: a number of days ending today, or the whole history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, laravel::prelude::Enum)]
pub enum Period {
    #[serde(rename = "7")]
    Week,
    #[default]
    #[serde(rename = "30")]
    Month,
    #[serde(rename = "90")]
    Quarter,
    #[serde(rename = "365")]
    Year,
    #[serde(rename = "all")]
    All,
}

impl Period {
    pub fn days(self) -> Option<i32> {
        match self {
            Self::Week => Some(7),
            Self::Month => Some(30),
            Self::Quarter => Some(90),
            Self::Year => Some(365),
            Self::All => None,
        }
    }
}

/// The usage of a model of a provider, as the database sums it.
#[derive(db::FromRow)]
struct ModelRow {
    provider: String,
    model: String,
    requests: i64,
    runs: i64,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_input_tokens: i64,
    cache_write_input_tokens: i64,
    reasoning_tokens: i64,
    failures: i64,
    duration_sum: i64,
    timed_requests: i64,
    first_used_at: String,
    last_used_at: String,
}

#[derive(db::FromRow)]
struct FeatureRow {
    feature: String,
    requests: i64,
    tokens: i64,
}

#[derive(db::FromRow)]
struct DayRow {
    day: String,
    provider: String,
    tokens: i64,
}

/// The sums shown for the whole period, a provider or a model.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    pub requests: i64,
    /// The answers, each made of one or more calls.
    pub runs: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_input_tokens: i64,
    pub cache_write_input_tokens: i64,
    pub reasoning_tokens: i64,
    pub failures: i64,
    /// In milliseconds, `None` when no call answered.
    pub average_duration: Option<i64>,
}

impl Totals {
    fn of<'a>(rows: impl IntoIterator<Item = &'a ModelRow>) -> Self {
        let mut totals = Self::default();
        let (mut duration_sum, mut timed_requests) = (0, 0);

        for row in rows {
            totals.requests += row.requests;
            totals.runs += row.runs;
            totals.input_tokens += row.input_tokens;
            totals.output_tokens += row.output_tokens;
            totals.cache_read_input_tokens += row.cache_read_input_tokens;
            totals.cache_write_input_tokens += row.cache_write_input_tokens;
            totals.reasoning_tokens += row.reasoning_tokens;
            totals.failures += row.failures;
            duration_sum += row.duration_sum;
            timed_requests += row.timed_requests;
        }

        totals.average_duration =
            (timed_requests > 0).then(|| (duration_sum as f64 / timed_requests as f64).round() as i64);

        totals
    }

    fn tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }
}

/// The usage over the period: its totals and those of the period before, by provider and model, by feature, and over
/// time.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn summarize(period: Period) -> laravel::Result<Value> {
    let today = laravel::time::today();
    let days = period.days();
    let from = match days {
        Some(days) => Some(today.checked_sub((days - 1).days())?),
        None => None,
    };

    let models = model_rows(from, None).await?;
    let first = models
        .iter()
        .map(|row| row.first_used_at.as_str())
        .min()
        .and_then(|first| first.get(..10)?.parse::<Date>().ok());
    let start = from.or(first).unwrap_or(today);

    let previous = match (from, days) {
        (Some(from), Some(days)) => Some(Totals::of(
            &model_rows(Some(from.checked_sub(days.days())?), Some(from)).await?,
        )),
        _ => None,
    };
    let providers: HashSet<&str> = models.iter().map(|row| row.provider.as_str()).collect();

    Ok(json!({
        "period": { "days": days, "from": start.to_string(), "to": today.to_string() },
        "totals": with_totals(
            json!({ "providers": providers.len(), "models": models.len() }),
            &Totals::of(&models),
        ),
        "previous": previous,
        "providers": by_provider(&models).await?,
        "features": features(from).await?,
        "timeline": timeline(from, start, today).await?,
    }))
}

/// The calls made from `from`, until `until` excluded.
fn records(from: Option<Date>, until: Option<Date>) -> laravel::Result<Builder> {
    let mut query = db::table("usage_records");

    if let Some(from) = from {
        query = query.filter(col("created_at").ge(start_of(from)?));
    }

    if let Some(until) = until {
        query = query.filter(col("created_at").lt(start_of(until)?));
    }

    Ok(query)
}

fn start_of(date: Date) -> laravel::Result<Timestamp> {
    Ok(date.in_tz("UTC")?.timestamp())
}

/// The usage of each model of each provider, the most tokens first.
async fn model_rows(from: Option<Date>, until: Option<Date>) -> laravel::Result<Vec<ModelRow>> {
    let mut rows: Vec<ModelRow> = records(from, until)?
        .select(["provider", "model"])
        .add_select([
            db::raw!("COUNT(*)").alias("requests"),
            db::raw!("COUNT(DISTINCT invocation_id)").alias("runs"),
            db::raw!("COALESCE(SUM(input_tokens), 0)").alias("input_tokens"),
            db::raw!("COALESCE(SUM(output_tokens), 0)").alias("output_tokens"),
            db::raw!("COALESCE(SUM(cache_read_input_tokens), 0)").alias("cache_read_input_tokens"),
            db::raw!("COALESCE(SUM(cache_write_input_tokens), 0)").alias("cache_write_input_tokens"),
            db::raw!("COALESCE(SUM(reasoning_tokens), 0)").alias("reasoning_tokens"),
            db::raw!("COALESCE(SUM(CASE WHEN failed THEN 1 ELSE 0 END), 0)").alias("failures"),
            db::raw!("COALESCE(SUM(CASE WHEN NOT failed THEN duration END), 0)").alias("duration_sum"),
            db::raw!("COUNT(CASE WHEN NOT failed THEN duration END)").alias("timed_requests"),
            db::raw!("MIN(created_at)").alias("first_used_at"),
            db::raw!("MAX(created_at)").alias("last_used_at"),
        ])
        .group_by(["provider", "model"])
        .get()
        .await?;

    rows.sort_by_key(|row| std::cmp::Reverse(row.input_tokens + row.output_tokens));

    Ok(rows)
}

/// The providers used, each with its name, its icon and the usage of its models, the most tokens first. A provider
/// removed since keeps its id as its name.
async fn by_provider(models: &[ModelRow]) -> laravel::Result<Vec<Value>> {
    let known: HashMap<String, Provider> = Provider::query()
        .get()
        .await?
        .into_iter()
        .map(|provider| (provider.id.clone(), provider))
        .collect();
    let mut grouped: Vec<(&str, Vec<&ModelRow>)> = Vec::new();

    for row in models {
        match grouped.iter_mut().find(|(id, _)| *id == row.provider) {
            Some((_, rows)) => rows.push(row),
            None => grouped.push((&row.provider, vec![row])),
        }
    }

    grouped.sort_by_key(|(_, rows)| std::cmp::Reverse(Totals::of(rows.iter().copied()).tokens()));

    Ok(grouped
        .into_iter()
        .map(|(id, rows)| {
            let provider = known.get(id);
            let label_of = |model: &str| {
                provider
                    .and_then(|provider| provider.listed_models().iter().find(|listed| listed.id == model))
                    .map_or_else(|| model.to_owned(), |listed| listed.label.clone())
            };
            let models: Vec<Value> = rows
                .iter()
                .map(|row| {
                    with_totals(
                        json!({ "id": row.model, "label": label_of(&row.model), "last_used_at": row.last_used_at }),
                        &Totals::of([*row]),
                    )
                })
                .collect();
            let last_used_at = rows.iter().map(|row| row.last_used_at.as_str()).max();

            with_totals(
                json!({
                    "id": id,
                    "label": provider.map_or(id, |provider| provider.label.as_str()),
                    "icon": provider.map_or_else(|| "/assets/providers/custom.svg".to_owned(), Provider::icon),
                    "last_used_at": last_used_at,
                    "models": models,
                }),
                &Totals::of(rows.iter().copied()),
            )
        })
        .collect())
}

fn with_totals(mut value: Value, totals: &Totals) -> Value {
    if let (Some(object), Value::Object(sums)) = (value.as_object_mut(), json!(totals)) {
        object.extend(sums);
    }

    value
}

/// The usage of each feature of opendb, the most tokens first.
async fn features(from: Option<Date>) -> laravel::Result<Vec<Value>> {
    let mut rows: Vec<FeatureRow> = records(from, None)?
        .select(["feature"])
        .add_select([
            db::raw!("COUNT(*)").alias("requests"),
            db::raw!("COALESCE(SUM(input_tokens + output_tokens), 0)").alias("tokens"),
        ])
        .group_by(["feature"])
        .get()
        .await?;

    rows.sort_by_key(|row| std::cmp::Reverse(row.tokens));

    Ok(rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.feature,
                "feature": AiFeature::key_of(&row.feature),
                "requests": row.requests,
                "tokens": row.tokens,
            })
        })
        .collect())
}

/// The tokens used by each provider on each day of the period, or each month of a long one, without gaps.
async fn timeline(from: Option<Date>, start: Date, end: Date) -> laravel::Result<Value> {
    let monthly = start.until(end)?.get_days() + 1 > MAX_DAILY_POINTS;
    let bucket_of = |day: &str| {
        if monthly {
            day.get(..7).unwrap_or(day).to_owned()
        } else {
            day.to_owned()
        }
    };

    let mut points: BTreeMap<String, (i64, BTreeMap<String, i64>)> = BTreeMap::new();
    let mut date = if monthly { start.first_of_month() } else { start };

    while date <= end {
        points.insert(bucket_of(&date.to_string()), (0, BTreeMap::new()));
        date = date.checked_add(if monthly { 1.month() } else { 1.day() })?;
    }

    let rows: Vec<DayRow> = records(from, None)?
        .select(["provider"])
        .add_select([
            db::raw!("DATE(created_at)").alias("day"),
            db::raw!("COALESCE(SUM(input_tokens + output_tokens), 0)").alias("tokens"),
        ])
        .group_by([db::raw!("DATE(created_at)"), db::raw!("provider")])
        .get()
        .await?;

    for row in rows {
        if let Some((total, providers)) = points.get_mut(&bucket_of(&row.day)) {
            *total += row.tokens;
            *providers.entry(row.provider).or_default() += row.tokens;
        }
    }

    Ok(json!({
        "bucket": if monthly { "month" } else { "day" },
        "points": points
            .into_iter()
            .map(|(date, (total, providers))| json!({ "date": date, "total": total, "providers": providers }))
            .collect::<Vec<Value>>(),
    }))
}
