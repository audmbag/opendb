use app::models::{Provider, User};
use laravel::http::client;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_providers_of_opendb_are_listed_without_their_key(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.get("/providers")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("data.0.id", "anthropic")
        .assert_json_path("data.1.label", "OpenAI")
        .assert_json_path("data.8.api_url", "http://localhost:11434")
        .assert_json_path("data.8.is_connected", false)
        .assert_json_missing_path("data.0.api_key");

    Ok(())
}

#[laravel::test]
async fn a_provider_is_connected_with_the_models_its_api_lists(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let http = client::fake().with(
        "api.anthropic.com/v1/models*",
        json!({
            "data": [
                { "id": "claude-sonnet-5-5", "display_name": "Claude Sonnet 5.5", "max_input_tokens": 1000000 },
                { "id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5", "capabilities": { "image_input": { "supported": false } } },
            ],
            "has_more": false,
            "last_id": "claude-haiku-5-5",
        }),
    );

    app.patch("/providers/anthropic")
        .acting_as(&user)
        .json(json!({ "api_key": " sk-ant-key " }))
        .await
        .assert_ok()
        .assert_json_path("message.key", "settings.providers.messages.connected")
        .assert_json_path("message.params.provider", "Anthropic");

    http.assert_sent(|request| {
        request.header("x-api-key") == Some("sk-ant-key") && request.header("anthropic-version").is_some()
    });

    let provider = Provider::query().find_or_fail("anthropic".to_string()).await?;

    assert!(provider.is_connected());
    assert_eq!(provider.secret_key(), "sk-ant-key");
    assert_eq!(provider.listed_models()[0].id, "claude-haiku-5-5");
    assert_eq!(provider.listed_models()[0].modalities, ["text"]);
    assert_eq!(provider.listed_models()[1].context_window, Some(1_000_000));
    assert!(provider.listed_models().iter().all(|model| !model.active));

    Ok(())
}

#[laravel::test]
async fn a_refused_key_is_an_error_of_its_field(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let _http = client::fake().with("api.openai.com/*", client::response().status(401));

    app.patch("/providers/openai")
        .acting_as(&user)
        .json(json!({ "api_key": "sk-wrong" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["api_key"]);

    assert!(
        !Provider::query()
            .find_or_fail("openai".to_string())
            .await?
            .is_connected()
    );

    Ok(())
}

#[laravel::test]
async fn open_router_checks_the_key_its_public_list_would_accept(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let _http = client::fake()
        .with("openrouter.ai/api/v1/key", client::response().status(401))
        .with(
            "openrouter.ai/api/v1/models",
            json!({ "data": [{ "id": "openrouter/auto" }] }),
        );

    app.patch("/providers/openrouter")
        .acting_as(&user)
        .json(json!({ "api_key": "sk-or-wrong" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["api_key"]);

    Ok(())
}

#[laravel::test]
async fn a_model_is_offered_in_the_chat_and_stays_so_once_reconnected(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let _http = client::fake().with(
        "localhost:11434/api/tags",
        json!({ "models": [{ "name": "qwen3:8b", "model": "qwen3:8b" }, { "name": "llama4", "model": "llama4" }] }),
    );

    app.patch("/providers/ollama")
        .acting_as(&user)
        .json(json!({}))
        .await
        .assert_ok();

    app.post("/providers/toggle-model/ollama?modelId=qwen3%3A8b")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("status", true);

    app.patch("/providers/ollama")
        .acting_as(&user)
        .json(json!({}))
        .await
        .assert_ok();

    let provider = Provider::query().find_or_fail("ollama".to_string()).await?;
    let active: Vec<&str> = provider
        .listed_models()
        .iter()
        .filter(|model| model.active)
        .map(|model| model.id.as_str())
        .collect();

    assert_eq!(active, ["qwen3:8b"]);
    assert_eq!(provider.secret_key(), "");

    app.post("/providers/toggle-model/ollama?modelId=unknown")
        .acting_as(&user)
        .json(json!({}))
        .await
        .assert_unprocessable();

    Ok(())
}

#[laravel::test]
async fn a_provider_of_the_user_is_added_then_removed_once_disconnected(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.post("/providers")
        .acting_as(&user)
        .json(json!({
            "id": "mistral",
            "label": "Mon fournisseur",
            "api_url": "not an url",
            "api_key": "",
            "models": [],
        }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["id", "api_url", "api_key", "models"]);

    app.post("/providers")
        .acting_as(&user)
        .json(json!({
            "id": "local-ai",
            "label": "Local AI",
            "api_url": "https://ai.example.com/v1/",
            "api_key": "secret",
            "models": [{ "id": "phi-5", "label": "" }, { "id": "phi-5", "label": "Phi" }],
        }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["models.1.id"]);

    app.post("/providers")
        .acting_as(&user)
        .json(json!({
            "id": "local-ai",
            "label": "Local AI",
            "api_url": "https://ai.example.com/v1/",
            "api_key": "secret",
            "models": [{ "id": "phi-5", "label": "" }],
        }))
        .await
        .assert_ok();

    let provider = Provider::query().find_or_fail("local-ai".to_string()).await?;

    assert!(provider.is_connected() && provider.custom_openai_compatible);
    assert_eq!(provider.base_url(), "https://ai.example.com/v1");
    assert_eq!(provider.listed_models()[0].label, "phi-5");
    assert!(provider.listed_models()[0].active);

    app.delete("/providers/local-ai").acting_as(&user).await.assert_ok();
    app.delete("/providers/anthropic").acting_as(&user).await.assert_ok();

    assert!(Provider::query().find("local-ai".to_string()).await?.is_none());
    assert!(Provider::query().find("anthropic".to_string()).await?.is_some());

    Ok(())
}
