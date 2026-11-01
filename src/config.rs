use std::{env, fmt};

pub const DEFAULT_MAX_TOKENS: u32 = 4096;

/// Shared output budget for both inference backends; never includes the raw value in errors.
pub fn max_tokens_from_env() -> Result<u32, ConfigError> {
    match env::var("HEY_BEN_MAX_TOKENS") {
        Ok(value) => parse_max_tokens(Some(&value)),
        Err(env::VarError::NotPresent) => parse_max_tokens(None),
        Err(env::VarError::NotUnicode(_)) => Err(ConfigError::InvalidMaxTokens),
    }
}

fn parse_max_tokens(value: Option<&str>) -> Result<u32, ConfigError> {
    let Some(value) = value else {
        return Ok(DEFAULT_MAX_TOKENS);
    };
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ConfigError::InvalidMaxTokens);
    }
    value
        .parse::<u32>()
        .ok()
        .filter(|tokens| *tokens > 0)
        .ok_or(ConfigError::InvalidMaxTokens)
}

/// Wire protocol, not provider: any server speaking one of these works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Anthropic,
    Responses,
}

/// Credentials deliberately have no Debug implementation.
pub struct Config {
    pub api: Api,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_vars(|name| env::var(name).ok())
    }

    // Keep validation independent of process-wide environment mutation in tests.
    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let set = |name| var(name).filter(|value: &String| !value.trim().is_empty());
        let api = match set("HEY_BEN_API").as_deref() {
            Some("anthropic") => Api::Anthropic,
            Some("responses") => Api::Responses,
            Some(_) => return Err(ConfigError::InvalidApi),
            None => return Err(ConfigError::Missing("HEY_BEN_API")),
        };
        let base_url = set("HEY_BEN_BASE_URL").ok_or(ConfigError::Missing("HEY_BEN_BASE_URL"))?;
        let api_key = set("HEY_BEN_API_KEY").ok_or(ConfigError::Missing("HEY_BEN_API_KEY"))?;
        let model = set("HEY_BEN_MODEL").ok_or(ConfigError::Missing("HEY_BEN_MODEL"))?;
        if model.chars().any(char::is_whitespace) {
            return Err(ConfigError::InvalidModel);
        }
        Ok(Self {
            api,
            base_url,
            api_key,
            model,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    InvalidApi,
    InvalidModel,
    InvalidMaxTokens,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(name) => write!(
                f,
                "set {name}; hey-ben needs HEY_BEN_API (anthropic or responses), HEY_BEN_BASE_URL, HEY_BEN_API_KEY, and HEY_BEN_MODEL (or use --opencode)"
            ),
            Self::InvalidApi => f.write_str("HEY_BEN_API must be `anthropic` or `responses`"),
            Self::InvalidModel => {
                f.write_str("HEY_BEN_MODEL must be a non-empty model ID without whitespace")
            }
            Self::InvalidMaxTokens => {
                f.write_str("HEY_BEN_MAX_TOKENS must be an integer from 1 to 4294967295 (digits only); the provider may impose a lower limit")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_budget_defaults_and_validates_without_environment_mutation() {
        assert_eq!(parse_max_tokens(None), Ok(DEFAULT_MAX_TOKENS));
        for (value, expected) in [("1", 1), ("8192", 8192), ("4294967295", u32::MAX)] {
            assert_eq!(parse_max_tokens(Some(value)), Ok(expected));
        }
        for value in [
            "",
            " ",
            "0",
            "-1",
            "+1",
            "1.5",
            " 8192",
            "8192\n",
            "4294967296",
            "secret",
        ] {
            assert_eq!(
                parse_max_tokens(Some(value)),
                Err(ConfigError::InvalidMaxTokens)
            );
        }
        assert!(!ConfigError::InvalidMaxTokens.to_string().contains("secret"));
    }

    fn vars(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::from_vars(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    const FULL: [(&str, &str); 4] = [
        ("HEY_BEN_API", "responses"),
        ("HEY_BEN_BASE_URL", "http://127.0.0.1:8787/v1"),
        ("HEY_BEN_API_KEY", "test-key"),
        ("HEY_BEN_MODEL", "test-model"),
    ];

    #[test]
    fn complete_config_is_preserved() {
        let config = vars(&FULL).unwrap();
        assert_eq!(config.api, Api::Responses);
        assert_eq!(config.base_url, "http://127.0.0.1:8787/v1");
        assert_eq!(config.api_key, "test-key");
        assert_eq!(config.model, "test-model");
        let mut anthropic = FULL;
        anthropic[0].1 = "anthropic";
        assert_eq!(vars(&anthropic).unwrap().api, Api::Anthropic);
    }

    #[test]
    fn missing_or_blank_settings_are_named() {
        for index in 0..FULL.len() {
            for value in [None, Some(" \n\t")] {
                let mut pairs = FULL.to_vec();
                match value {
                    Some(value) => pairs[index].1 = value,
                    None => {
                        pairs.remove(index);
                    }
                }
                assert_eq!(
                    vars(&pairs).err(),
                    Some(ConfigError::Missing(FULL[index].0))
                );
            }
        }
    }

    #[test]
    fn invalid_api_and_model_are_rejected_without_echoing_values() {
        let mut pairs = FULL;
        pairs[0].1 = "openai-secret";
        assert_eq!(vars(&pairs).err(), Some(ConfigError::InvalidApi));
        assert!(
            !ConfigError::InvalidApi
                .to_string()
                .contains("openai-secret")
        );
        let mut pairs = FULL;
        pairs[3].1 = "model with spaces";
        assert_eq!(vars(&pairs).err(), Some(ConfigError::InvalidModel));
    }
}
