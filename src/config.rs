use std::{env, fmt};

pub const DEFAULT_MODEL: &str = "claude-sonnet-4-6";
pub const DEFAULT_MAX_TOKENS: u32 = 4096;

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
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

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
