//! Read the user's selected inference route, without starting an OpenCode agent.
//! Discovery goes through the CLI so it reuses OpenCode's server/auth context.
use crate::api::ApiError;
use serde::Deserialize;
use std::{process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

/// No Debug implementation: the discovered route can contain a credential.
pub struct OpenCodeConfig {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
}

impl OpenCodeConfig {
    pub async fn discover() -> Result<Self, ApiError> {
        let mut command = Command::new("opencode");
        command
            .args(["api", "get", "/api/model/default"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let output = timeout(Duration::from_secs(15), command.output())
            .await
            .map_err(|_| ApiError::Configuration("OpenCode model discovery timed out"))?
            .map_err(|_| {
                ApiError::Configuration(
                    "cannot run opencode; install it and make it available on PATH",
                )
            })?;
        if !output.status.success() {
            return Err(ApiError::Configuration(
                "OpenCode model discovery failed; check `opencode api get /api/model/default`",
            ));
        }
        Self::from_json(&output.stdout)
    }

    fn from_json(json: &[u8]) -> Result<Self, ApiError> {
        let envelope: ModelEnvelope =
            serde_json::from_slice(json).map_err(ApiError::MalformedResponse)?;
        let model = envelope.data;
        if !matches!(
            model.package.as_str(),
            "@opencode/ai/providers/openai/responses"
                | "@opencode/ai/providers/openai-compatible/responses"
        ) {
            return Err(ApiError::Configuration(
                "--opencode currently requires a default model using the OpenAI Responses API",
            ));
        }
        if model.model_id.is_empty() || model.model_id.chars().any(char::is_whitespace) {
            return Err(ApiError::Configuration(
                "OpenCode returned an invalid model ID",
            ));
        }
        let base_url = model
            .settings
            .base_url
            .filter(|url| !url.trim().is_empty())
            .ok_or(ApiError::Configuration(
                "OpenCode's default model must provide settings.baseURL",
            ))?;
        let api_key = model.settings.api_key.filter(|key| !key.trim().is_empty())
            .ok_or(ApiError::Configuration("OpenCode's default model must provide settings.apiKey; OAuth routes are not supported by --opencode"))?;
        Ok(Self {
            api_key,
            base_url,
            model: model.model_id,
        })
    }
}

#[derive(Deserialize)]
struct ModelEnvelope {
    data: ConfiguredModel,
}

#[derive(Deserialize)]
struct ConfiguredModel {
    #[serde(rename = "modelID")]
    model_id: String,
    package: String,
    settings: Settings,
}

#[derive(Deserialize)]
struct Settings {
    #[serde(rename = "apiKey")]
    api_key: Option<String>,
    #[serde(rename = "baseURL")]
    base_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> serde_json::Value {
        json!({"data": {
            "id": "display-alias", "modelID": "wire-model", "providerID": "router",
            "package": "@opencode/ai/providers/openai/responses",
            "settings": {"apiKey": "test-secret", "baseURL": "http://127.0.0.1:8787/v1"}
        }})
    }

    #[test]
    fn selected_route_uses_wire_model_not_display_alias() {
        let config = OpenCodeConfig::from_json(&serde_json::to_vec(&fixture()).unwrap()).unwrap();
        assert_eq!(config.model, "wire-model");
        assert_eq!(config.base_url, "http://127.0.0.1:8787/v1");
        assert_eq!(config.api_key, "test-secret");
    }

    #[test]
    fn unsupported_packages_and_incomplete_routes_fail_without_exposing_credentials() {
        let cases = [
            ("/data/package", json!("@opencode/ai/providers/anthropic")),
            ("/data/modelID", json!("")),
            ("/data/modelID", json!("invalid model")),
            ("/data/settings/apiKey", json!(null)),
            ("/data/settings/apiKey", json!(" ")),
            ("/data/settings/baseURL", json!(null)),
            ("/data/settings/baseURL", json!("")),
        ];
        for (path, value) in cases {
            let mut invalid = fixture();
            *invalid.pointer_mut(path).unwrap() = value;
            let error = OpenCodeConfig::from_json(&serde_json::to_vec(&invalid).unwrap())
                .err()
                .unwrap();
            assert!(matches!(error, ApiError::Configuration(_)));
            assert!(!error.to_string().contains("test-secret"));
        }
    }

    #[test]
    fn malformed_discovery_is_recoverable() {
        assert!(matches!(
            OpenCodeConfig::from_json(b"not json"),
            Err(ApiError::MalformedResponse(_))
        ));
        assert!(matches!(
            OpenCodeConfig::from_json(b"{}"),
            Err(ApiError::MalformedResponse(_))
        ));
    }
}
