use std::{env, fmt};

pub const DEFAULT_MODEL: &str = "claude-sonnet-4-6";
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

/// Credentials deliberately have no Debug implementation.
pub struct Config {
    pub api_key: String,
    pub model: String,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let mut config = Self::from_api_key(env::var("ANTHROPIC_API_KEY").ok())?;
        match env::var("ANTHROPIC_MODEL") {
            Ok(model) => config.set_model(model)?,
            Err(env::VarError::NotPresent) => {}
            Err(env::VarError::NotUnicode(_)) => return Err(ConfigError::InvalidModel),
        }
        Ok(config)
    }

    // Keep validation independent of process-wide environment mutation in tests.
    pub fn from_api_key(api_key: Option<String>) -> Result<Self, ConfigError> {
        let api_key = api_key
            .filter(|key| !key.trim().is_empty())
            .ok_or(ConfigError::MissingApiKey)?;
        Ok(Self {
            api_key,
            model: DEFAULT_MODEL.into(),
        })
    }

    fn set_model(&mut self, model: String) -> Result<(), ConfigError> {
        if model.trim().is_empty() || model.chars().any(char::is_whitespace) {
            return Err(ConfigError::InvalidModel);
        }
        self.model = model;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigError {
    MissingApiKey,
    InvalidModel,
    InvalidMaxTokens,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingApiKey => {
                f.write_str("set ANTHROPIC_API_KEY to a non-empty Anthropic API key")
            }
            Self::InvalidModel => {
                f.write_str("ANTHROPIC_MODEL must be a non-empty model ID without whitespace")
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

    #[test]
    fn missing_or_blank_key_is_rejected() {
        for key in [None, Some(String::new()), Some(" \n\t".into())] {
            assert!(matches!(
                Config::from_api_key(key),
                Err(ConfigError::MissingApiKey)
            ));
        }
    }

    #[test]
    fn key_is_preserved() {
        let config = Config::from_api_key(Some("test-key".into())).unwrap();
        assert_eq!(config.api_key, "test-key");
        assert_eq!(config.model, DEFAULT_MODEL);
    }

    #[test]
    fn model_override_is_validated() {
        let mut config = Config::from_api_key(Some("test-key".into())).unwrap();
        for invalid in ["", " \t", "model with spaces", "model\n"] {
            assert_eq!(
                config.set_model(invalid.into()),
                Err(ConfigError::InvalidModel)
            );
            assert_eq!(config.model, DEFAULT_MODEL);
        }
        config.set_model("test-model".into()).unwrap();
        assert_eq!(config.model, "test-model");
    }
}
