//! Settings come from `MRPIP_*` env vars, falling back to `~/.mrpip/config`.
use std::{
    collections::HashMap, env, fmt, fs, io::Read, os::unix::fs::PermissionsExt, sync::OnceLock,
};

pub const DEFAULT_MAX_TOKENS: u32 = 4096;
pub const CONFIG_PATH: &str = "~/.mrpip/config";

/// (file key, env var) for every setting the config file may hold.
const SETTINGS: [(&str, &str); 17] = [
    ("router", "MRPIP_ROUTER"),
    ("model.strong", "MRPIP_MODEL_STRONG"),
    ("model.weak", "MRPIP_MODEL_WEAK"),
    ("model.socks", "MRPIP_MODEL_SOCKS"),
    ("model.mittens", "MRPIP_MODEL_MITTENS"),
    ("model.garfield", "MRPIP_MODEL_GARFIELD"),
    ("model.cheshire", "MRPIP_MODEL_CHESHIRE"),
    ("model.summarize", "MRPIP_MODEL_SUMMARIZE"),
    ("api", "MRPIP_API"),
    ("base_url", "MRPIP_BASE_URL"),
    ("api_key", "MRPIP_API_KEY"),
    ("api_key_env", "MRPIP_API_KEY_ENV"),
    ("default_model", "MRPIP_MODEL"),
    ("max_tokens", "MRPIP_MAX_TOKENS"),
    ("sessions", "MRPIP_SESSIONS"),
    ("context_window", "MRPIP_CONTEXT_WINDOW"),
    ("web_search", "MRPIP_WEB_SEARCH"),
];

/// Parsed `~/.mrpip/config`; empty when the file or `$HOME` is absent.
/// No Debug: it may hold the API key. The third field is every named config
/// (#133): a `[name]` line starts one, and its lines override the top of the
/// file. [`ConfigFile::named`] picks one.
#[derive(Default, Clone)]
pub struct ConfigFile(HashMap<&'static str, String>, Prices, Vec<Section>);

#[derive(Default, Clone)]
struct Section {
    name: String,
    settings: HashMap<&'static str, String>,
    prices: Prices,
}

/// What `/config` and `--config` call the top of the file (#133).
pub const DEFAULT_CONFIG: &str = "default";

/// `price.<model>` lines (#84): a model-id prefix and its USD per million
/// tokens for [input, output, cached input, cache write]. File only.
pub type Prices = Vec<(String, [f64; 4])>;

impl ConfigFile {
    pub fn load() -> Result<Self, ConfigError> {
        let Some(path) = path() else {
            return Ok(Self::default());
        };
        let mut file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(_) => return Err(ConfigError::FileUnreadable),
        };
        // Like ssh: a key file others can read or write is refused, not used.
        let mode = file
            .metadata()
            .map_err(|_| ConfigError::FileUnreadable)?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(ConfigError::FilePermissions);
        }
        let mut text = String::new();
        file.read_to_string(&mut text)
            .map_err(|_| ConfigError::FileUnreadable)?;
        Self::parse(&text)
    }

    /// `key = value` lines; `#` comments; values may be wrapped in double quotes.
    /// `[name]` starts a named config (#133); the lines before the first are the default.
    pub(crate) fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut file = Self::default();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let name = name.trim();
                if name.is_empty()
                    || name == DEFAULT_CONFIG
                    || name.contains(char::is_whitespace)
                    || file.2.iter().any(|section| section.name == name)
                {
                    return Err(ConfigError::FileSection(index + 1));
                }
                file.2.push(Section {
                    name: name.to_owned(),
                    ..Section::default()
                });
                continue;
            }
            let (settings, prices) = match file.2.last_mut() {
                Some(section) => (&mut section.settings, &mut section.prices),
                None => (&mut file.0, &mut file.1),
            };
            let (key, value) = line
                .split_once('=')
                .ok_or(ConfigError::FileSyntax(index + 1))?;
            if let Some(model) = key.trim().strip_prefix("price.") {
                prices.push(parse_price(model, value).ok_or(ConfigError::FilePrice(index + 1))?);
                continue;
            }
            let key = SETTINGS
                .iter()
                .map(|(key, _)| *key)
                .chain(std::iter::once("model")) // Legacy alias for default_model.
                .find(|known| *known == key.trim())
                .ok_or(ConfigError::FileUnknownKey(index + 1))?;
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value);
            settings.insert(key, value.to_owned());
        }
        Ok(file)
    }

    pub fn prices(&self) -> &Prices {
        &self.1
    }

    /// The named configs, in file order (#133).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.2.iter().map(|section| section.name.as_str())
    }

    /// The file as `name` sees it (#133): its lines over the top of the file,
    /// its prices after the top's, so they win a tie. `None` or `default` is
    /// the top alone. The named configs stay, for `/config` to list.
    pub fn named(&self, name: Option<&str>) -> Result<Self, ConfigError> {
        let mut file = self.clone();
        let Some(name) = name.filter(|name| *name != DEFAULT_CONFIG) else {
            return Ok(file);
        };
        let section = self
            .2
            .iter()
            .find(|section| section.name == name)
            .ok_or_else(|| ConfigError::UnknownConfig(name.to_owned()))?;
        file.0.extend(section.settings.clone());
        file.1.extend(section.prices.clone());
        Ok(file)
    }
}

fn path() -> Option<std::path::PathBuf> {
    let home = env::var_os("HOME").filter(|home| !home.is_empty())?;
    Some(std::path::Path::new(&home).join(".mrpip/config"))
}

/// When the file last changed, to reload it between turns (#87); `None`
/// when it is absent.
pub fn modified() -> Option<std::time::SystemTime> {
    fs::metadata(path()?).ok()?.modified().ok()
}

/// `input output [cached [cache_write]]`; cached and cache_write default to input.
fn parse_price(model: &str, value: &str) -> Option<(String, [f64; 4])> {
    let rates: Vec<f64> = value
        .split_whitespace()
        .map(|rate| {
            rate.parse()
                .ok()
                .filter(|rate: &f64| rate.is_finite() && *rate >= 0.0)
        })
        .collect::<Option<_>>()?;
    if model.is_empty() || model.contains(char::is_whitespace) || !(2..=4).contains(&rates.len()) {
        return None;
    }
    let rate = |i: usize| rates.get(i).copied().unwrap_or(rates[0]);
    Some((model.to_owned(), [rates[0], rates[1], rate(2), rate(3)]))
}

/// The env vars `api_key_env` names (#86), in every named config (#133), once
/// `Config::load` has run: a switch can't bring one back.
static KEY_ENV: OnceLock<Vec<String>> = OnceLock::new();

/// Env vars that may hold the API key; every child process runs without them.
pub fn key_env_vars() -> impl Iterator<Item = &'static str> {
    std::iter::once("MRPIP_API_KEY").chain(KEY_ENV.get().into_iter().flatten().map(String::as_str))
}

/// First non-blank value: env var, file key, then legacy file alias (if any).
fn lookup(env: &impl Fn(&str) -> Option<String>, file: &ConfigFile, key: &str) -> Option<String> {
    let env_name = SETTINGS.iter().find(|(name, _)| *name == key).unwrap().1;
    let set = |value: &String| !value.trim().is_empty();
    let in_file = |key| file.0.get(key).cloned().filter(set);
    env(env_name)
        .filter(set)
        .or_else(|| in_file(key))
        .or_else(|| {
            if key == "default_model" {
                in_file("model")
            } else {
                None
            }
        })
}

/// Shared output budget for both inference backends; never includes the raw value in errors.
pub fn max_tokens(file: &ConfigFile) -> Result<u32, ConfigError> {
    match env::var("MRPIP_MAX_TOKENS") {
        Ok(value) => parse_max_tokens(Some(&value)),
        Err(env::VarError::NotPresent) => {
            parse_max_tokens(file.0.get("max_tokens").map(String::as_str))
        }
        Err(env::VarError::NotUnicode(_)) => Err(ConfigError::InvalidMaxTokens),
    }
}

/// Whether to save sessions under ~/.mrpip/sessions: `on` (default) or `off`.
pub fn sessions_enabled(file: &ConfigFile) -> Result<bool, ConfigError> {
    match lookup(&|name| env::var(name).ok(), file, "sessions").as_deref() {
        Some("on") | None => Ok(true),
        Some("off") => Ok(false),
        Some(_) => Err(ConfigError::InvalidSessions),
    }
}

/// One setting as `lookup` resolves it: env var first, then the file. A
/// crew or summarize model may name a router tier (#85): `model.socks = weak`
/// is whatever `model.weak` is (unset if that is).
pub fn setting(file: &ConfigFile, key: &str) -> Option<String> {
    let env = |name: &str| env::var(name).ok();
    let value = lookup(&env, file, key)?;
    let tier = key.starts_with("model.") && !matches!(key, "model.strong" | "model.weak");
    match value.as_str() {
        "strong" | "weak" if tier => lookup(&env, file, &format!("model.{value}")),
        _ => Some(value),
    }
}

/// `router = auto` (#85): the strong and weak models, both required, on the
/// responses API. `off` (default): no router.
pub fn router(file: &ConfigFile) -> Result<Option<crate::router::Router>, ConfigError> {
    match setting(file, "router").as_deref() {
        None | Some("off") => Ok(None),
        Some("auto") => {
            let tier =
                |key| setting(file, key).filter(|model| !model.contains(char::is_whitespace));
            match (api(file)?, tier("model.strong"), tier("model.weak")) {
                (Api::Responses, Some(strong), Some(weak)) => {
                    Ok(Some(crate::router::Router::new(strong, weak)))
                }
                _ => Err(ConfigError::InvalidRouter),
            }
        }
        Some(_) => Err(ConfigError::InvalidRouter),
    }
}

/// The model for a crew member or for `/compact` (#76): `model.socks`,
/// `model.mittens`, `model.garfield`, `model.cheshire`, `model.summarize`.
/// Unset means the session's `model`.
pub fn role_model(file: &ConfigFile, role: &str) -> Option<String> {
    setting(file, &format!("model.{role}"))
}

/// Web search: `off` (default), `local` (our own `web_search` tool, any
/// provider, #59) or `hosted` (the provider's tool, #54; only some run it).
pub fn web_search(file: &ConfigFile) -> Result<&'static str, ConfigError> {
    match lookup(&|name| env::var(name).ok(), file, "web_search").as_deref() {
        Some("off") | None => Ok("off"),
        Some("local") => Ok("local"),
        Some("hosted") => Ok("hosted"),
        Some(_) => Err(ConfigError::InvalidWebSearch),
    }
}

/// The model's context window in tokens, for `/usage` (#47); optional.
pub fn context_window(file: &ConfigFile) -> Result<Option<u64>, ConfigError> {
    parse_context_window(lookup(&|name| env::var(name).ok(), file, "context_window").as_deref())
}

fn parse_context_window(value: Option<&str>) -> Result<Option<u64>, ConfigError> {
    value
        .map(|value| {
            value
                .parse::<u64>()
                .ok()
                .filter(|tokens| *tokens > 0 && value.bytes().all(|byte| byte.is_ascii_digit()))
                .ok_or(ConfigError::InvalidContextWindow)
        })
        .transpose()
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

/// The `api` setting alone, so tools (on by default for responses) can be
/// set up before the other settings are checked.
pub fn api(file: &ConfigFile) -> Result<Api, ConfigError> {
    parse_api(lookup(&|name| env::var(name).ok(), file, "api").as_deref())
}

fn parse_api(value: Option<&str>) -> Result<Api, ConfigError> {
    match value {
        Some("anthropic") => Ok(Api::Anthropic),
        Some("responses") | None => Ok(Api::Responses),
        Some(_) => Err(ConfigError::InvalidApi),
    }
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
    pub default_model: String,
}

impl Config {
    pub fn load(file: &ConfigFile) -> Result<Self, ConfigError> {
        let env = |name: &str| env::var(name).ok();
        let names = lookup(&env, file, "api_key_env").into_iter().chain(
            file.2
                .iter()
                .filter_map(|section| section.settings.get("api_key_env").cloned()),
        );
        let _ = KEY_ENV.set(names.collect());
        Self::from_sources(env, file)
    }

    // Keep validation independent of process-wide environment mutation in tests.
    fn from_sources(
        env: impl Fn(&str) -> Option<String>,
        file: &ConfigFile,
    ) -> Result<Self, ConfigError> {
        let get = |key| lookup(&env, file, key);
        let api = parse_api(get("api").as_deref())?;
        let base_url = get("base_url").ok_or(ConfigError::Missing("base_url"))?;
        let api_key = api_key(&env, file)?;
        // With the router on, `default_model` is optional: it starts on strong (#85).
        let default_model = get("default_model")
            .or_else(|| (get("router").as_deref() == Some("auto")).then(|| get("model.strong"))?)
            .ok_or(ConfigError::Missing("default_model"))?;
        if default_model.chars().any(char::is_whitespace) {
            return Err(ConfigError::InvalidModel);
        }
        Ok(Self {
            api,
            base_url,
            api_key,
            default_model,
        })
    }
}

/// Every check startup makes, so a switch (#133) fails before it starts.
pub fn check(file: &ConfigFile) -> Result<(), ConfigError> {
    max_tokens(file)?;
    sessions_enabled(file)?;
    context_window(file)?;
    web_search(file)?;
    router(file)?;
    Config::from_sources(|name| env::var(name).ok(), file).map(drop)
}

/// `MRPIP_API_KEY`, then `api_key`, then the env var `api_key_env` names (#86).
fn api_key(
    env: &impl Fn(&str) -> Option<String>,
    file: &ConfigFile,
) -> Result<String, ConfigError> {
    let key_env = lookup(env, file, "api_key_env");
    let in_file = |key| {
        file.0
            .get(key)
            .is_some_and(|value: &String| !value.trim().is_empty())
    };
    if in_file("api_key") && in_file("api_key_env") {
        return Err(ConfigError::KeyAndKeyEnv);
    }
    if let Some(key) = lookup(env, file, "api_key") {
        return Ok(key);
    }
    let Some(name) = key_env else {
        return Err(ConfigError::Missing("api_key"));
    };
    env(&name)
        .filter(|key| !key.trim().is_empty())
        .ok_or(ConfigError::KeyEnvUnset(name))
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// The config-file key of a required setting.
    Missing(&'static str),
    /// The env var `api_key_env` names is unset or blank.
    KeyEnvUnset(String),
    KeyAndKeyEnv,
    InvalidApi,
    InvalidModel,
    InvalidMaxTokens,
    InvalidSessions,
    InvalidContextWindow,
    InvalidWebSearch,
    InvalidRouter,
    FileUnreadable,
    FilePermissions,
    FileSyntax(usize),
    FileUnknownKey(usize),
    FilePrice(usize),
    /// A bad `[name]` line (#133).
    FileSection(usize),
    UnknownConfig(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(key) => {
                let env_name = SETTINGS.iter().find(|(name, _)| name == key).unwrap().1;
                write!(
                    f,
                    "set {env_name} or `{key}` in {CONFIG_PATH}; mrpip needs base_url, an API key and a default_model (optional with router = auto); api defaults to responses"
                )
            }
            Self::KeyEnvUnset(name) => write!(
                f,
                "api_key_env names {name}, but {name} is unset or blank; export your API key as {name}"
            ),
            Self::KeyAndKeyEnv => write!(
                f,
                "{CONFIG_PATH} sets both api_key and api_key_env; keep one"
            ),
            Self::InvalidApi => write!(
                f,
                "api (MRPIP_API or {CONFIG_PATH}) must be `anthropic` or `responses`"
            ),
            Self::InvalidModel => write!(
                f,
                "default_model (MRPIP_MODEL or {CONFIG_PATH}) must be a non-empty model ID without whitespace"
            ),
            Self::InvalidMaxTokens => write!(
                f,
                "MRPIP_MAX_TOKENS (or max_tokens in {CONFIG_PATH}) must be an integer from 1 to 4294967295 (digits only); the provider may impose a lower limit"
            ),
            Self::InvalidSessions => write!(
                f,
                "sessions (MRPIP_SESSIONS or {CONFIG_PATH}) must be `on` or `off`"
            ),
            Self::InvalidContextWindow => write!(
                f,
                "context_window (MRPIP_CONTEXT_WINDOW or {CONFIG_PATH}) must be a positive number of tokens (digits only)"
            ),
            Self::InvalidWebSearch => write!(
                f,
                "web_search (MRPIP_WEB_SEARCH or {CONFIG_PATH}) must be `local`, `hosted` or `off`"
            ),
            Self::InvalidRouter => write!(
                f,
                "router (MRPIP_ROUTER or {CONFIG_PATH}) must be `off` or `auto`; auto needs model.strong and model.weak (model IDs without whitespace) and api = responses"
            ),
            Self::FileUnreadable => write!(f, "cannot read {CONFIG_PATH}"),
            Self::FilePermissions => write!(
                f,
                "{CONFIG_PATH} holds your API key but other users can access it; run `chmod 600 {CONFIG_PATH}`"
            ),
            Self::FileSyntax(line) => {
                write!(f, "{CONFIG_PATH} line {line}: expected `key = value`")
            }
            Self::FileUnknownKey(line) => write!(
                f,
                "{CONFIG_PATH} line {line}: unknown setting; expected api, base_url, api_key, api_key_env, default_model, model.<socks|mittens|garfield|cheshire|summarize|strong|weak>, router, max_tokens, sessions, context_window, web_search or price.<model>"
            ),
            Self::FilePrice(line) => write!(
                f,
                "{CONFIG_PATH} line {line}: expected `price.<model> = <input> <output> [<cached input> [<cache write>]]` in USD per million tokens"
            ),
            Self::FileSection(line) => write!(
                f,
                "{CONFIG_PATH} line {line}: expected `[name]`: a name without spaces, not `{DEFAULT_CONFIG}`, used once"
            ),
            Self::UnknownConfig(name) => write!(
                f,
                "{CONFIG_PATH} has no `[{name}]` config; /config lists them"
            ),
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

    fn load(env: &[(&str, &str)], file: &str) -> Result<Config, ConfigError> {
        let file = ConfigFile::parse(file).unwrap();
        Config::from_sources(
            |name| {
                env.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            },
            &file,
        )
    }

    const FULL: [(&str, &str); 4] = [
        ("MRPIP_API", "responses"),
        ("MRPIP_BASE_URL", "http://127.0.0.1:8787/v1"),
        ("MRPIP_API_KEY", "test-key"),
        ("MRPIP_MODEL", "test-model"),
    ];

    #[test]
    fn complete_config_is_preserved() {
        let config = load(&FULL, "").unwrap();
        assert_eq!(config.api, Api::Responses);
        assert_eq!(config.base_url, "http://127.0.0.1:8787/v1");
        assert_eq!(config.api_key, "test-key");
        assert_eq!(config.default_model, "test-model");
        let mut anthropic = FULL;
        anthropic[0].1 = "anthropic";
        assert_eq!(load(&anthropic, "").unwrap().api, Api::Anthropic);
    }

    #[test]
    fn api_defaults_to_responses() {
        assert_eq!(load(&FULL[1..], "").unwrap().api, Api::Responses);
        let mut blank = FULL;
        blank[0].1 = " ";
        assert_eq!(load(&blank, "").unwrap().api, Api::Responses);
    }

    #[test]
    fn missing_or_blank_settings_are_named_with_env_and_file() {
        for (index, key) in [(1, "base_url"), (2, "api_key"), (3, "default_model")] {
            for value in [None, Some(" \n\t")] {
                let mut pairs = FULL.to_vec();
                match value {
                    Some(value) => pairs[index].1 = value,
                    None => {
                        pairs.remove(index);
                    }
                }
                let error = load(&pairs, "").err().unwrap();
                assert_eq!(error, ConfigError::Missing(key));
                let message = error.to_string();
                assert!(message.contains(&format!("set {}", FULL[index].0)));
                assert!(message.contains(&format!("`{key}` in ~/.mrpip/config")));
            }
        }
    }

    #[test]
    fn file_fills_settings_and_env_overrides_it() {
        let file = "# mrpip settings\n\napi = \"anthropic\"\nbase_url = http://file/v1\n  api_key=\"file-key\"  \ndefault_model = \"file-model\"\n";
        let config = load(&[], file).unwrap();
        assert_eq!(config.api, Api::Anthropic);
        assert_eq!(config.base_url, "http://file/v1");
        assert_eq!(config.api_key, "file-key");
        assert_eq!(config.default_model, "file-model");
        let config = load(&FULL, file).unwrap();
        assert_eq!(config.api, Api::Responses);
        assert_eq!(config.api_key, "test-key");
        assert_eq!(config.default_model, "test-model");
        // A blank env var falls back to the file instead of hiding it.
        let config = load(&[("MRPIP_MODEL", " ")], file).unwrap();
        assert_eq!(config.default_model, "file-model");
        // A blank file value is still missing.
        assert_eq!(
            load(&[], "base_url = x\napi_key = k\ndefault_model = \"\"").err(),
            Some(ConfigError::Missing("default_model"))
        );
    }

    #[test]
    fn legacy_model_key_is_a_fallback_to_default_model_and_env() {
        let base = "base_url = x\napi_key = k\n";
        for settings in ["model = legacy\n", "model = legacy\ndefault_model = \"\"\n"] {
            let file = format!("{base}{settings}");
            assert_eq!(load(&[], &file).unwrap().default_model, "legacy");
            assert_eq!(load(&FULL, &file).unwrap().default_model, "test-model");
        }
        for settings in [
            "model = legacy\ndefault_model = preferred\n",
            "default_model = preferred\nmodel = legacy\n",
        ] {
            let file = format!("{base}{settings}");
            assert_eq!(load(&[], &file).unwrap().default_model, "preferred");
        }
    }

    #[test]
    fn router_supplies_default_model_when_unset() {
        let file =
            "base_url = x\napi_key = k\nrouter = auto\nmodel.strong = big\nmodel.weak = small\n";
        assert_eq!(load(&[], file).unwrap().default_model, "big");
        let file = format!("{file}default_model = explicit\n");
        assert_eq!(load(&[], &file).unwrap().default_model, "explicit");
    }

    #[test]
    fn api_key_env_names_the_var_holding_the_key() {
        let file = "base_url = x\ndefault_model = m\napi_key_env = MY_KEY\n";
        assert_eq!(load(&[("MY_KEY", "k")], file).unwrap().api_key, "k");
        // MRPIP_API_KEY still wins.
        let env = [("MY_KEY", "k"), ("MRPIP_API_KEY", "direct")];
        assert_eq!(load(&env, file).unwrap().api_key, "direct");
        for env in [&[][..], &[("MY_KEY", " ")]] {
            let error = load(env, file).err().unwrap();
            assert_eq!(error, ConfigError::KeyEnvUnset("MY_KEY".into()));
            assert!(error.to_string().contains("MY_KEY"));
        }
        assert_eq!(
            load(&[("MY_KEY", "k")], &format!("{file}api_key = k2\n")).err(),
            Some(ConfigError::KeyAndKeyEnv)
        );
        // The env var form works without a file entry.
        let env = [("MRPIP_API_KEY_ENV", "MY_KEY"), ("MY_KEY", "k")];
        assert_eq!(
            load(&env, "base_url = x\ndefault_model = m")
                .unwrap()
                .api_key,
            "k"
        );
    }

    #[test]
    fn bad_file_lines_are_reported_by_number_without_echoing_them() {
        for (text, error) in [
            (
                "default_model = m\nsk-secret-key",
                ConfigError::FileSyntax(2),
            ),
            ("\nsk-secret = key", ConfigError::FileUnknownKey(2)),
            ("API_KEY = sk-secret", ConfigError::FileUnknownKey(1)),
        ] {
            assert_eq!(ConfigFile::parse(text).err(), Some(error));
        }
        for error in [ConfigError::FileSyntax(2), ConfigError::FileUnknownKey(2)] {
            assert!(!error.to_string().contains("secret"));
        }
    }

    #[test]
    fn invalid_api_and_model_are_rejected_without_echoing_values() {
        let mut pairs = FULL;
        pairs[0].1 = "openai-secret";
        assert_eq!(load(&pairs, "").err(), Some(ConfigError::InvalidApi));
        assert!(
            !ConfigError::InvalidApi
                .to_string()
                .contains("openai-secret")
        );
        let mut pairs = FULL;
        pairs[3].1 = "model with spaces";
        assert_eq!(load(&pairs, "").err(), Some(ConfigError::InvalidModel));
    }

    #[test]
    fn named_configs_override_the_top_of_the_file() {
        let text = "base_url = a\napi_key = k\ndefault_model = m\nprice.m = 1 2\n\
            [hard]\ndefault_model = big\nbase_url = b\nprice.m = 3 4\n[other]\n";
        let file = ConfigFile::parse(text).unwrap();
        assert_eq!(file.names().collect::<Vec<_>>(), ["hard", "other"]);
        let hard = file.named(Some("hard")).unwrap();
        let config = Config::from_sources(|_| None, &hard).unwrap();
        assert_eq!(
            (config.default_model.as_str(), config.base_url.as_str()),
            ("big", "b")
        );
        assert_eq!(config.api_key, "k");
        // The section's price is last, so it wins the tie on `m`.
        assert_eq!(hard.prices().last().unwrap().1[0], 3.0);
        for name in [None, Some("default")] {
            let top = file.named(name).unwrap();
            assert_eq!(
                Config::from_sources(|_| None, &top).unwrap().default_model,
                "m"
            );
        }
        assert_eq!(
            file.named(Some("nope")).err(),
            Some(ConfigError::UnknownConfig("nope".into()))
        );
        for bad in ["[]\n", "[default]\n", "[a b]\n", "[x]\n[x]\n"] {
            assert!(matches!(
                ConfigFile::parse(bad).err(),
                Some(ConfigError::FileSection(_))
            ));
        }
    }

    #[test]
    fn price_lines_parse_with_defaults_and_bad_ones_name_the_line() {
        let file =
            ConfigFile::parse("price.gpt-5 = 1.25 10\nprice.claude = 3 15 0.3 3.75\n").unwrap();
        assert_eq!(
            file.prices(),
            &vec![
                ("gpt-5".to_owned(), [1.25, 10.0, 1.25, 1.25]),
                ("claude".to_owned(), [3.0, 15.0, 0.3, 3.75])
            ]
        );
        for bad in [
            "price. = 1 2",
            "price.m = 1",
            "price.m = 1 2 3 4 5",
            "price.m = 1 -2",
            "price.m = 1 x",
            "price.m = 1 NaN",
        ] {
            assert_eq!(
                ConfigFile::parse(bad).err(),
                Some(ConfigError::FilePrice(1)),
                "{bad}"
            );
        }
    }

    #[test]
    fn context_window_is_optional_and_positive() {
        assert_eq!(parse_context_window(None), Ok(None));
        assert_eq!(parse_context_window(Some("128000")), Ok(Some(128_000)));
        for bad in ["0", "+5", "1e5", "lots"] {
            assert_eq!(
                parse_context_window(Some(bad)),
                Err(ConfigError::InvalidContextWindow),
                "{bad}"
            );
        }
    }

    #[test]
    fn router_needs_both_tiers_and_roles_can_name_a_tier() {
        let file = |text: &str| ConfigFile::parse(text).unwrap();
        assert_eq!(router(&file("")), Ok(None));
        assert_eq!(router(&file("router = off\n")), Ok(None));
        let on = file(
            "router = auto\nmodel.strong = big\nmodel.weak = small\nmodel.socks = weak\nmodel.cheshire = other\n",
        );
        let found = router(&on).unwrap().unwrap();
        assert_eq!(
            (&*found.strong, &*found.weak, found.auto),
            ("big", "small", true)
        );
        assert_eq!(role_model(&on, "socks").as_deref(), Some("small"));
        assert_eq!(role_model(&on, "cheshire").as_deref(), Some("other"));
        for text in [
            "router = auto\nmodel.strong = big\n",
            "router = sometimes\n",
            "router = auto\napi = anthropic\nmodel.strong = a\nmodel.weak = b\n",
        ] {
            assert_eq!(
                router(&file(text)),
                Err(ConfigError::InvalidRouter),
                "{text}"
            );
        }
    }
}
