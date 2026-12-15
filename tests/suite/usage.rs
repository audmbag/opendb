use app::models::{AiFeature, Conversation, DriverConfig, Project, UsageRecord, User};
use app::privileges::{self, Grantee, Privilege};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::Value;

use crate::support::fake_model::{FakeModel, MODEL, Script};

/// A call to a model, recorded at `at`.
struct Call {
    provider: &'static str,
    model: &'static str,
    feature: AiFeature,
    run: &'static str,
    tokens: (i64, i64),
    cache_read: i64,
    duration: i64,
    failed: bool,
    at: &'static str,
}

impl Default for Call {
    fn default() -> Self {
        Self {
            provider: "fake",
            model: MODEL,
            feature: AiFeature::Conversation,
            run: "run-1",
            tokens: (0, 0),
            cache_read: 0,
            duration: 1000,
            failed: false,
            at: "2026-06-15T10:00:00Z",
        }
    }
}

async fn record(call: Call) -> laravel::Result<UsageRecord> {
    create!(UsageRecord {
        provider: call.provider,
        model: call.model,
        feature: call.feature,
        invocation_id: Some(call.run.to_string()),
        input_tokens: call.tokens.0,
        output_tokens: call.tokens.1,
        cache_read_input_tokens: call.cache_read,
        cache_write_input_tokens: 0,
        reasoning_tokens: 0,
        duration: Some(call.duration),
        failed: call.failed,
        created_at: call.at.parse::<Timestamp>()?,
    })
    .await
}

async fn statistics(app: &Application, user: &User, period: &str) -> Value {
    let response = app
        .get(format!("/settings/usage?period={period}"))
        .acting_as(user)
        .await;
    response.assert_ok();

    response.json()["data"].clone()
}

#[laravel::test]
async fn the_usage_of_a_period_is_summed_by_provider_feature_and_day(app: Application) -> laravel::Result<()> {
    app.travel_to("2026-06-15T12:00:00Z".parse::<Timestamp>()?);
    FakeModel::start(Script::default()).await.provider().await?;
    let user = User::factory().root().create().await?;

    record(Call {
        tokens: (100, 20),
        cache_read: 40,
        duration: 1000,
        ..Call::default()
    })
    .await?;
    record(Call {
        tokens: (200, 30),
        duration: 3000,
        at: "2026-06-14T08:00:00Z",
        ..Call::default()
    })
    .await?;
    record(Call {
        model: "other-model",
        feature: AiFeature::QueryWriter,
        run: "run-2",
        tokens: (10, 5),
        duration: 9000,
        failed: true,
        at: "2026-06-09T00:30:00Z",
        ..Call::default()
    })
    .await?;
    record(Call {
        provider: "gone",
        model: "model-x",
        feature: AiFeature::SchemaDesign,
        run: "run-3",
        tokens: (40, 10),
        at: "2026-06-12T23:59:00Z",
        ..Call::default()
    })
    .await?;
    // The period before, then a call older still.
    record(Call {
        run: "run-4",
        tokens: (1000, 0),
        at: "2026-06-05T10:00:00Z",
        ..Call::default()
    })
    .await?;
    record(Call {
        run: "run-5",
        tokens: (5000, 0),
        at: "2026-05-01T10:00:00Z",
        ..Call::default()
    })
    .await?;

    let data = statistics(&app, &user, "7").await;

    assert_eq!(
        data["period"],
        json!({ "days": 7, "from": "2026-06-09", "to": "2026-06-15" })
    );
    assert_eq!(
        data["totals"],
        json!({
            "requests": 4, "runs": 3, "input_tokens": 350, "output_tokens": 65, "cache_read_input_tokens": 40,
            "cache_write_input_tokens": 0, "reasoning_tokens": 0, "failures": 1, "average_duration": 1667,
            "providers": 2, "models": 3,
        })
    );
    assert_eq!(data["previous"]["input_tokens"], 1000);
    assert_eq!(data["previous"]["requests"], 1);

    assert_eq!(data["providers"][0]["id"], "fake");
    assert_eq!(data["providers"][0]["label"], "Fake");
    assert_eq!(data["providers"][0]["requests"], 3);
    assert_eq!(data["providers"][0]["average_duration"], 2000);
    assert_eq!(data["providers"][0]["last_used_at"], "2026-06-15T10:00:00+00:00");
    assert_eq!(data["providers"][0]["models"][0]["label"], "Fake model");
    assert_eq!(data["providers"][0]["models"][0]["input_tokens"], 300);
    assert_eq!(data["providers"][0]["models"][1]["id"], "other-model");
    assert_eq!(data["providers"][0]["models"][1]["label"], "other-model");
    assert_eq!(data["providers"][0]["models"][1]["average_duration"], Value::Null);
    // A provider removed since keeps its id as its name.
    assert_eq!(data["providers"][1]["label"], "gone");
    assert_eq!(data["providers"][1]["icon"], "/assets/providers/custom.svg");

    assert_eq!(
        data["features"],
        json!([
            { "id": "conversation", "feature": "conversation", "requests": 2, "tokens": 350 },
            { "id": "schema_design", "feature": "schema_design", "requests": 1, "tokens": 50 },
            { "id": "query_writer", "feature": "query_writer", "requests": 1, "tokens": 15 },
        ])
    );

    assert_eq!(data["timeline"]["bucket"], "day");
    let points = data["timeline"]["points"].as_array().cloned().unwrap_or_default();
    assert_eq!(points.len(), 7);
    assert_eq!(
        points[0],
        json!({ "date": "2026-06-09", "total": 15, "providers": { "fake": 15 } })
    );
    assert_eq!(points[1], json!({ "date": "2026-06-10", "total": 0, "providers": {} }));
    assert_eq!(
        points[3],
        json!({ "date": "2026-06-12", "total": 50, "providers": { "gone": 50 } })
    );
    assert_eq!(
        points[6],
        json!({ "date": "2026-06-15", "total": 120, "providers": { "fake": 120 } })
    );

    Ok(())
}

#[laravel::test]
async fn the_whole_history_starts_at_the_first_call_and_shows_months_when_long(
    app: Application,
) -> laravel::Result<()> {
    app.travel_to("2026-06-15T12:00:00Z".parse::<Timestamp>()?);
    let user = User::factory().root().create().await?;

    record(Call {
        tokens: (5000, 0),
        at: "2025-11-20T10:00:00Z",
        ..Call::default()
    })
    .await?;
    record(Call {
        tokens: (100, 20),
        ..Call::default()
    })
    .await?;

    let data = statistics(&app, &user, "all").await;

    assert_eq!(
        data["period"],
        json!({ "days": null, "from": "2025-11-20", "to": "2026-06-15" })
    );
    assert_eq!(data["previous"], Value::Null);
    assert_eq!(data["totals"]["input_tokens"], 5100);
    assert_eq!(data["timeline"]["bucket"], "month");
    let points = data["timeline"]["points"].as_array().cloned().unwrap_or_default();
    assert_eq!(points.len(), 8);
    assert_eq!(
        points[0],
        json!({ "date": "2025-11", "total": 5000, "providers": { "fake": 5000 } })
    );
    assert_eq!(
        points[7],
        json!({ "date": "2026-06", "total": 120, "providers": { "fake": 120 } })
    );

    // An unknown period is the last 30 days; nothing used is an empty summary.
    let data = statistics(&app, &user, "12").await;
    assert_eq!(data["period"]["days"], 30);
    assert_eq!(data["totals"]["requests"], 1);

    app.travel_to("2027-06-15T12:00:00Z".parse::<Timestamp>()?);
    let data = statistics(&app, &user, "30").await;
    assert_eq!(data["totals"]["requests"], 0);
    assert_eq!(data["totals"]["average_duration"], Value::Null);
    assert_eq!(data["providers"], json!([]));
    assert_eq!(data["timeline"]["points"].as_array().map(Vec::len), Some(30));

    Ok(())
}

#[laravel::test]
async fn every_call_of_the_chat_is_recorded_with_its_feature(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        text: vec!["Bonjour"],
        title: "Salutations",
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: None::<String>,
    })
    .await?;

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({
            "messages": [{ "id": "m", "role": "user", "parts": [{ "type": "text", "text": "Salut" }] }],
            "provider": "fake",
            "model": MODEL,
        }))
        .await
        .assert_ok();

    let records = UsageRecord::query().get().await?;
    let answer = records
        .iter()
        .find(|record| record.feature == AiFeature::Conversation)
        .expect("the answer is recorded");

    assert_eq!((answer.provider.as_str(), answer.model.as_str()), ("fake", MODEL));
    assert_eq!((answer.input_tokens, answer.output_tokens), (12, 3));
    assert!(!answer.failed);
    assert!(answer.invocation_id.is_some());
    assert!(answer.duration.is_some());

    Ok(())
}

#[laravel::test]
async fn a_call_the_provider_fails_is_recorded_as_failed(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        failure: Some((429, r#"{"error":{"message":"Too many requests"}}"#)),
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: Some("Ventes".to_string()),
    })
    .await?;

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({
            "messages": [{ "id": "m", "role": "user", "parts": [{ "type": "text", "text": "Salut" }] }],
            "provider": "fake",
            "model": MODEL,
        }))
        .await
        .assert_ok();

    let records = UsageRecord::query().get().await?;

    assert_eq!(records.len(), 1);
    assert!(records[0].failed);
    assert_eq!((records[0].input_tokens, records[0].output_tokens), (0, 0));

    Ok(())
}

#[laravel::test]
async fn only_who_manages_the_models_sees_their_usage(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/settings/usage").acting_as(&user).await.assert_forbidden();

    privileges::grant(
        None,
        &Grantee::User(user.clone()),
        &[Privilege::ManageProviders],
        None,
        None,
        false,
    )
    .await
    .map_err(|error| laravel::Error::msg(format!("{error:?}")))?;

    app.get("/settings/usage").acting_as(&user).await.assert_ok();

    Ok(())
}
