// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.

//! Requests to an OpenAI-compatible AI provider, made from here rather than the webview.
//!
//! The provider calls used to be `fetch`es in the frontend, which meant the API key had to
//! be handed to the webview - and that any script running there could read it, or send it
//! anywhere, since the page's `connect-src` had to be `*` for providers on any host. Now the
//! key never leaves the backend: [`ai_enhance`] uses the saved configuration as it is, and
//! [`ai_test_connection`] only ever pairs the saved key with the saved endpoint.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::models::AiConfig;
use crate::state::SettingsState;
use crate::uierror::UiError;

/// The preset id the settings store for Apple Intelligence, which has no endpoint and runs
/// on this machine.
const APPLE_INTELLIGENCE_PRESET: &str = "apple-intelligence";

const AI_TIMEOUT: Duration = Duration::from_secs(120);
const AI_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<ChatMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    /// What `max_tokens` is called at OpenAI now. Its newer models refuse the old name, and
    /// most other providers do not know this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u32>,
    stream: bool,
}

impl<'a> ChatRequest<'a> {
    /// `limit` includes what a reasoning model thinks before it answers.
    fn new(
        endpoint: &str,
        model: &'a str,
        system_prompt: &'a str,
        user_content: &'a str,
        limit: u32,
    ) -> Self {
        let renamed = speaks_openai(endpoint);
        Self {
            model,
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: system_prompt,
                },
                ChatMessage {
                    role: "user",
                    content: user_content,
                },
            ],
            temperature: (!fixes_temperature(model)).then_some(0.3),
            max_tokens: (!renamed).then_some(limit),
            max_completion_tokens: renamed.then_some(limit),
            stream: false,
        }
    }

    /// Leave out an optional setting that the provider's refusal names. Whether there was one.
    ///
    /// Which model takes which setting changes with every release and is not something this
    /// app could keep a list of. The provider says it, so it is asked.
    fn drop_refused(&mut self, refusal: &str) -> bool {
        if self.temperature.is_some() && refusal.contains("temperature") {
            self.temperature = None;
            return true;
        }
        let limited = self.max_tokens.is_some() || self.max_completion_tokens.is_some();
        if limited && (refusal.contains("max_tokens") || refusal.contains("max_completion_tokens"))
        {
            self.max_tokens = None;
            self.max_completion_tokens = None;
            return true;
        }
        false
    }
}

/// OpenAI itself, or OpenAI's models at Azure.
fn speaks_openai(endpoint: &str) -> bool {
    let host = provider_host(endpoint);
    host == "api.openai.com"
        || host.ends_with(".openai.azure.com")
        || host.ends_with(".services.ai.azure.com")
}

/// OpenAI's reasoning models, which refuse any temperature but their own. A router puts the
/// maker in front of the name, as in `openai/o3`.
fn fixes_temperature(model: &str) -> bool {
    let name = model.rsplit('/').next().unwrap_or(model);
    let mut letters = name.chars();
    let o_series =
        letters.next() == Some('o') && letters.next().is_some_and(|c| c.is_ascii_digit());
    o_series || name.starts_with("gpt-5")
}

/// Room for an answer to this text: rewriting it takes about as many tokens as it has, and
/// a reasoning model spends some on thinking first.
fn answer_limit(user_content: &str) -> u32 {
    let own = u32::try_from(user_content.chars().count() / 2).unwrap_or(u32::MAX);
    own.saturating_add(4096).min(16_384)
}

/// The text of an answer, unless it was cut off.
fn answer_text(data: &serde_json::Value) -> Result<String, UiError> {
    let choice = &data["choices"][0];
    // Half a text looks like a whole one, and it would take the place of the stash's own.
    if choice["finish_reason"] == "length" {
        return Err(UiError::new(
            "ai.cut_off",
            "The AI provider stopped before the text was finished, because it became too long.",
        ));
    }
    choice["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "No content in API response".into())
}

fn chat_url(endpoint: &str) -> String {
    format!("{}/chat/completions", endpoint.trim_end_matches('/'))
}

/// Whether two endpoints are the same provider, ignoring a trailing slash.
pub fn same_endpoint(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

async fn post_chat(
    endpoint: &str,
    api_key: &str,
    mut request: ChatRequest<'_>,
) -> Result<serde_json::Value, UiError> {
    let client = reqwest::Client::builder()
        .connect_timeout(AI_CONNECT_TIMEOUT)
        .timeout(AI_TIMEOUT)
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))?;

    let response = loop {
        let mut builder = client.post(chat_url(endpoint)).json(&request);
        if !api_key.is_empty() {
            builder = builder.bearer_auth(api_key);
        }
        let response = builder
            .send()
            .await
            .map_err(|e| format!("Could not reach the AI provider: {}", e))?;

        let status = response.status();
        if status.is_success() {
            break response;
        }
        let body = response.text().await.unwrap_or_default();
        // Ends, as each round leaves one setting less to refuse.
        if matches!(status.as_u16(), 400 | 422) && request.drop_refused(&body) {
            continue;
        }
        let snippet: String = body.chars().take(300).collect();
        return Err(format!("{}: {}", status.as_u16(), snippet).into());
    };
    response
        .json()
        .await
        .map_err(|e| format!("The AI provider sent an unreadable answer: {}", e).into())
}

/// The saved AI configuration, if AI is switched on and set up.
///
/// An endpoint-less configuration is fine for Apple Intelligence and not for anything else,
/// so the endpoint and model are checked by the callers that need them.
pub(crate) fn usable_config(
    settings_state: &State<'_, Arc<SettingsState>>,
) -> Result<AiConfig, UiError> {
    let config = settings_state
        .lock_settings()
        .ai_config
        .clone()
        .ok_or("AI configuration is missing")?;
    if !config.enabled {
        return Err("AI configuration is disabled".into());
    }
    if !is_apple_intelligence(&config)
        && (config.endpoint.trim().is_empty() || config.model.trim().is_empty())
    {
        return Err("AI configuration is incomplete".into());
    }
    Ok(config)
}

pub(crate) fn is_apple_intelligence(config: &AiConfig) -> bool {
    config.preset_id.as_deref() == Some(APPLE_INTELLIGENCE_PRESET)
}

/// The host a request goes to, for telling the user where their text is headed. Falls back to
/// the endpoint as written when it is not a URL.
pub(crate) fn provider_host(endpoint: &str) -> String {
    reqwest::Url::parse(endpoint.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_else(|| endpoint.trim().to_string())
}

/// One reply from the saved provider - or from Apple Intelligence, which the webview used to
/// be the only caller of. The backend is the one that holds the key, so this is the single
/// place a request that is not the settings form's own test is made.
pub(crate) async fn complete(
    settings_state: &State<'_, Arc<SettingsState>>,
    system_prompt: &str,
    user_content: &str,
) -> Result<String, UiError> {
    let config = usable_config(settings_state)?;
    if is_apple_intelligence(&config) {
        return crate::utils::apple_intelligence_enhance(
            user_content.to_string(),
            system_prompt.to_string(),
        )
        .await;
    }

    let request = ChatRequest::new(
        &config.endpoint,
        &config.model,
        system_prompt,
        user_content,
        answer_limit(user_content),
    );
    answer_text(&post_chat(&config.endpoint, &config.api_key, request).await?)
}

/// Improve a stash's text with the saved provider. The frontend supplies the prompt and the
/// text; the endpoint, model and key come from the saved settings only.
#[tauri::command]
pub async fn ai_enhance(
    settings_state: State<'_, Arc<SettingsState>>,
    system_prompt: String,
    user_content: String,
) -> Result<String, UiError> {
    let config = usable_config(&settings_state)?;
    // Apple Intelligence is reached through its own command, with no endpoint to post to.
    if is_apple_intelligence(&config) {
        return Err("AI configuration is incomplete".into());
    }
    complete(&settings_state, &system_prompt, &user_content).await
}

/// The settings a connection test runs against: what the form currently shows, which may not
/// be saved yet.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTest {
    pub endpoint: String,
    pub model: String,
    /// A key typed into the form. Empty means "the saved one" - which is only used when the
    /// endpoint is the saved endpoint, so a test can never carry the saved key elsewhere.
    #[serde(default)]
    pub api_key: String,
}

#[tauri::command]
pub async fn ai_test_connection(
    settings_state: State<'_, Arc<SettingsState>>,
    test: ConnectionTest,
) -> Result<(), UiError> {
    if test.endpoint.trim().is_empty() || test.model.trim().is_empty() {
        return Err("Configuration is incomplete".into());
    }
    let api_key = if test.api_key.is_empty() {
        let saved = settings_state.lock_settings().ai_config.clone();
        match saved {
            Some(saved) if same_endpoint(&saved.endpoint, &test.endpoint) => saved.api_key,
            _ => String::new(),
        }
    } else {
        test.api_key
    };

    // The same request an enhancement makes, so a test that passes means one will work.
    let question = "Say \"OK\" to confirm the connection works.";
    let request = ChatRequest::new(
        &test.endpoint,
        &test.model,
        "You are a connection tester.",
        question,
        answer_limit(question),
    );
    post_chat(&test.endpoint, &api_key, request)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_compare_without_a_trailing_slash() {
        assert!(same_endpoint(
            "https://api.openai.com/v1/",
            "https://api.openai.com/v1"
        ));
        assert!(!same_endpoint(
            "https://api.openai.com/v1",
            "https://evil.example/v1"
        ));
    }

    #[test]
    fn the_provider_host_is_what_the_user_is_told() {
        assert_eq!(provider_host("https://api.openai.com/v1"), "api.openai.com");
        assert_eq!(provider_host(" http://localhost:11434/v1/ "), "localhost");
        assert_eq!(provider_host("not a url"), "not a url");
    }

    #[test]
    fn only_the_apple_preset_runs_on_device() {
        let mut config = AiConfig {
            enabled: true,
            endpoint: String::new(),
            api_key: String::new(),
            model: String::new(),
            preset_id: Some("apple-intelligence".to_string()),
            has_api_key: false,
        };
        assert!(is_apple_intelligence(&config));
        config.preset_id = Some("openai".to_string());
        assert!(!is_apple_intelligence(&config));
        config.preset_id = None;
        assert!(!is_apple_intelligence(&config));
    }

    fn body(endpoint: &str, model: &str) -> serde_json::Value {
        serde_json::to_value(ChatRequest::new(endpoint, model, "s", "u", 100)).unwrap()
    }

    #[test]
    fn openai_is_told_the_limit_by_its_new_name() {
        for endpoint in [
            "https://api.openai.com/v1",
            "https://mine.openai.azure.com/openai/v1",
        ] {
            let sent = body(endpoint, "gpt-4o");
            assert_eq!(sent["max_completion_tokens"], 100);
            assert!(sent.get("max_tokens").is_none());
        }
        let sent = body("http://localhost:11434/v1", "llama3");
        assert_eq!(sent["max_tokens"], 100);
        assert!(sent.get("max_completion_tokens").is_none());
    }

    #[test]
    fn a_reasoning_model_gets_no_temperature() {
        for model in ["o3", "o4-mini", "gpt-5.1", "openai/o3"] {
            assert!(body("https://x.example", model)
                .get("temperature")
                .is_none());
        }
        for model in ["gpt-4o", "olmo", "opus", "llama3"] {
            assert!(body("https://x.example", model)
                .get("temperature")
                .is_some());
        }
    }

    #[test]
    fn a_setting_the_provider_refuses_is_left_out_once() {
        let mut request = ChatRequest::new("https://x.example", "m", "s", "u", 100);
        assert!(!request.drop_refused("model not found"));
        assert!(request.drop_refused("Unsupported parameter: 'max_tokens'"));
        assert!(!request.drop_refused("Unsupported parameter: 'max_tokens'"));
        assert!(request.drop_refused("temperature does not support 0.3"));
        assert!(!request.drop_refused("temperature does not support 0.3"));
    }

    #[test]
    fn an_answer_that_was_cut_off_is_an_error() {
        let answer = |reason: &str| {
            serde_json::json!({ "choices": [{
                "finish_reason": reason,
                "message": { "content": "half a sen" },
            }]})
        };
        assert_eq!(answer_text(&answer("stop")).unwrap(), "half a sen");
        assert_eq!(
            answer_text(&answer("length")).unwrap_err().code,
            "ai.cut_off"
        );
        assert!(answer_text(&serde_json::json!({})).is_err());
    }

    #[test]
    fn a_long_text_gets_room_for_a_long_answer() {
        assert_eq!(answer_limit(""), 4096);
        assert_eq!(answer_limit(&"x".repeat(10_000)), 9096);
        assert_eq!(answer_limit(&"x".repeat(1_000_000)), 16_384);
    }

    #[test]
    fn the_chat_url_is_built_once() {
        assert_eq!(
            chat_url("http://localhost:11434/v1/"),
            "http://localhost:11434/v1/chat/completions"
        );
    }
}
