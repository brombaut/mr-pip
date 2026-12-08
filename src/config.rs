//! Settings come from `MRPIP_*` env vars, then the repo's `.mrpip/config`,
//! then `~/.mrpip/config` (#137). Both files are TOML.
use serde::{Deserialize, Deserializer, de::Error as _};
use std::{
    collections::{BTreeMap, HashMap},
    env, fmt, fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use toml::Spanned;

pub const DEFAULT_MAX_TOKENS: u32 = 4096;
pub const CONFIG_PATH: &str = "~/.mrpip/config";
/// The repo's config, at the git root (the workspace if there is none) (#137).
pub const REPO_CONFIG_PATH: &str = ".mrpip/config";

/// (setting, env var) for every setting a config file may hold. Crew models
/// are `[models]` in the file and `model.<role>` here; their protocols
/// `[apis]` and `api.<role>` (#149).
const SETTINGS: [(&str, &str); 22] = [
    ("model.stan", "MRPIP_MODEL_STAN"),
    ("api.stan", "MRPIP_API_STAN"),
    ("model.chester", "MRPIP_MODEL_CHESTER"),
    ("api.chester", "MRPIP_API_CHESTER"),
    ("api.pip", "MRPIP_API_PIP"),
    ("api.socks", "MRPIP_API_SOCKS"),
    ("api.mittens", "MRPIP_API_MITTENS"),
    ("api.garfield", "MRPIP_API_GARFIELD"),
    ("api.cheshire", "MRPIP_API_CHESHIRE"),
    ("model.socks", "MRPIP_MODEL_SOCKS"),
    ("model.mittens", "MRPIP_MODEL_MITTENS"),
    ("model.garfield", "MRPIP_MODEL_GARFIELD"),
    ("model.cheshire", "MRPIP_MODEL_CHESHIRE"),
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

/// Both config files, the repo's over the home one; empty when neither is
/// there. No Debug: it may hold the API key. `crews` is every saved crew
/// (#133), each a `[crews.<name>]` table over the top of the file;
/// [`ConfigFile::named`] picks one.
#[derive(Default, Clone)]
pub struct ConfigFile {
    settings: HashMap<&'static str, String>,
    prices: Prices,
    crews: Vec<Section>,
    /// Which file each of `settings` came from (#137).
    sources: HashMap<&'static str, &'static str>,
    /// The user's own crew members (#125), by name.
    members: Vec<Member>,
    /// Why the repo's config, or a member, was left out.
    warnings: Vec<String>,
}

/// A crew member the user adds beside the built-in four (#125): a
/// `[members.<name>]` table in either config file.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub name: String,
    /// What Mr. Pip reads to decide when to call it.
    pub description: String,
    /// Its instructions, sent only to it.
    pub prompt: String,
    /// `None`: the session's model.
    pub model: Option<String>,
    /// `None`: the crew's `api` (#149).
    pub api: Option<Api>,
    /// Socks' read-only tools, or none.
    pub read_only: bool,
    /// The file that defines it.
    pub source: &'static str,
}

/// Names a member can't take: the built-in crew and Mr. Pip.
pub const RESERVED: [&str; 7] = [
    "pip", "socks", "mittens", "garfield", "cheshire", "stan", "chester",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberFields {
    description: String,
    prompt: String,
    model: Option<String>,
    api: Option<String>,
    #[serde(default)]
    tools: ToolProfile,
}

/// The tools a member may have: built-in profiles, never a command (#125).
#[derive(Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
enum ToolProfile {
    #[default]
    None,
    ReadOnly,
}

impl Member {
    /// One `[members.<name>]` table, or why it is skipped.
    fn parse(name: &str, table: toml::Table, source: &'static str) -> Result<Self, String> {
        let valid = name.len() <= 24
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !valid {
            return Err("a name is lowercase letters, digits, - and _, starting with a letter, at most 24 characters".into());
        }
        if RESERVED.contains(&name) {
            return Err("that name belongs to the built-in crew".into());
        }
        let fields: MemberFields = table
            .try_into()
            .map_err(|error: toml::de::Error| error.message().to_owned())?;
        if fields.description.trim().is_empty() || fields.prompt.trim().is_empty() {
            return Err("description and prompt must not be blank".into());
        }
        let model = fields.model.filter(|model| !model.trim().is_empty());
        if model
            .as_ref()
            .is_some_and(|model| model.contains(char::is_whitespace))
        {
            return Err("model must be a model ID without whitespace".into());
        }
        let api = match fields.api.as_deref() {
            None => None,
            api => Some(parse_api(api).map_err(|_| "api is responses or anthropic".to_owned())?),
        };
        Ok(Self {
            name: name.to_owned(),
            description: fields.description.trim().to_owned(),
            prompt: fields.prompt.trim().to_owned(),
            model,
            api,
            read_only: matches!(fields.tools, ToolProfile::ReadOnly),
            source,
        })
    }
}

#[derive(Default, Clone)]
struct Section {
    name: String,
    settings: HashMap<&'static str, String>,
    prices: Prices,
    sources: HashMap<&'static str, &'static str>,
}

/// What `/crew` and `--crew` call the top of the file (#133).
pub const DEFAULT_CREW: &str = "default";

/// `[prices]` entries (#84): a model-id prefix and its USD per million
/// tokens for [input, output, cached input, cache write]. File only.
pub type Prices = Vec<(String, [f64; 4])>;

/// One file as written. Every field is optional; unknown keys are errors.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    // Spanned: a repo file setting one is refused by line (#137).
    api: Option<Spanned<String>>,
    base_url: Option<Spanned<String>>,
    api_key: Option<Spanned<String>>,
    api_key_env: Option<Spanned<String>>,
    default_model: Option<String>,
    max_tokens: Option<u32>,
    sessions: Option<bool>,
    context_window: Option<u64>,
    web_search: Option<String>,
    #[serde(default)]
    models: Models,
    /// Mr. Pip's and each crew member's protocol, over `api` (#149).
    #[serde(default)]
    apis: Apis,
    #[serde(default)]
    prices: BTreeMap<String, Spanned<Rates>>,
    #[serde(default)]
    crews: BTreeMap<String, Spanned<Layer>>,
    /// Checked one by one, so a bad member is skipped, not the file (#125).
    #[serde(default)]
    members: BTreeMap<String, Spanned<toml::Table>>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Models {
    socks: Option<String>,
    mittens: Option<String>,
    garfield: Option<String>,
    cheshire: Option<String>,
    stan: Option<String>,
    chester: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Apis {
    pip: Option<String>,
    socks: Option<String>,
    mittens: Option<String>,
    garfield: Option<String>,
    cheshire: Option<String>,
    stan: Option<String>,
    chester: Option<String>,
}

/// `[input, output, cached input?, cache write?]`; the last two default to input.
struct Rates([f64; 4]);

impl<'de> Deserialize<'de> for Rates {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rates = Vec::<f64>::deserialize(deserializer)?;
        if !(2..=4).contains(&rates.len()) || !rates.iter().all(|r| r.is_finite() && *r >= 0.0) {
            return Err(D::Error::custom("expected 2 to 4 rates"));
        }
        let rate = |i: usize| rates.get(i).copied().unwrap_or(rates[0]);
        Ok(Self([rates[0], rates[1], rate(2), rate(3)]))
    }
}

/// The line `span` starts on, 1-based.
fn line(text: &str, span: std::ops::Range<usize>) -> usize {
    text[..span.start.min(text.len())].matches('\n').count() + 1
}

impl Layer {
    /// The settings and prices, by the names `lookup` uses. `repo`: refuse
    /// provider settings, so a cloned repo can't send your key elsewhere.
    fn flatten(
        self,
        text: &str,
        path: &'static str,
        repo: bool,
    ) -> Result<(HashMap<&'static str, String>, Prices), ConfigError> {
        let invalid = |span| ConfigError::FileInvalid(path, line(text, span));
        let mut settings = HashMap::new();
        for (key, value) in [
            ("api", self.api),
            ("base_url", self.base_url),
            ("api_key", self.api_key),
            ("api_key_env", self.api_key_env),
        ] {
            if let Some(value) = value {
                if repo {
                    return Err(ConfigError::RepoProvider(line(text, value.span())));
                }
                settings.insert(key, value.into_inner());
            }
        }
        let (models, apis) = (self.models, self.apis);
        for (key, value) in [
            ("default_model", self.default_model),
            ("max_tokens", self.max_tokens.map(|n| n.to_string())),
            (
                "sessions",
                self.sessions.map(|on| if on { "on" } else { "off" }.into()),
            ),
            ("context_window", self.context_window.map(|n| n.to_string())),
            ("web_search", self.web_search),
            ("model.socks", models.socks),
            ("model.mittens", models.mittens),
            ("model.garfield", models.garfield),
            ("model.cheshire", models.cheshire),
            ("model.stan", models.stan),
            ("model.chester", models.chester),
            ("api.pip", apis.pip),
            ("api.socks", apis.socks),
            ("api.mittens", apis.mittens),
            ("api.garfield", apis.garfield),
            ("api.cheshire", apis.cheshire),
            ("api.stan", apis.stan),
            ("api.chester", apis.chester),
        ] {
            settings.extend(value.map(|value| (key, value)));
        }
        let mut prices = Vec::new();
        for (model, rates) in self.prices {
            if model.is_empty() || model.contains(char::is_whitespace) {
                return Err(invalid(rates.span()));
            }
            prices.push((model, rates.into_inner().0));
        }
        Ok((settings, prices))
    }
}

impl ConfigFile {
    /// `~/.mrpip/config`, then the repo's `.mrpip/config` over it (#137). A
    /// bad repo file is left out with a warning, so the home one still loads.
    pub fn load() -> Result<Self, ConfigError> {
        let mut file = match home_path() {
            Some(path) => Self::read_home(&path)?,
            None => Self::default(),
        };
        if let Some(path) = repo_path().filter(|path| Some(path) != home_path().as_ref()) {
            match fs::read_to_string(&path) {
                Ok(text) => match Self::parse_from(&text, REPO_CONFIG_PATH, true) {
                    Ok(repo) => file.overlay(repo),
                    Err(error) => file
                        .warnings
                        .push(format!("{error}; leaving {REPO_CONFIG_PATH} out")),
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => file
                    .warnings
                    .push(format!("cannot read {REPO_CONFIG_PATH}; leaving it out")),
            }
        }
        Ok(file)
    }

    fn read_home(path: &Path) -> Result<Self, ConfigError> {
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

    /// `~/.mrpip/config`'s text.
    pub(crate) fn parse(text: &str) -> Result<Self, ConfigError> {
        Self::parse_from(text, CONFIG_PATH, false)
    }

    /// TOML. Errors name the file and line, never the text, which may hold
    /// the key.
    fn parse_from(text: &str, path: &'static str, repo: bool) -> Result<Self, ConfigError> {
        let layer: Layer = toml::from_str(text).map_err(|error| {
            ConfigError::FileInvalid(path, error.span().map_or(1, |span| line(text, span)))
        })?;
        let invalid = |span| ConfigError::FileInvalid(path, line(text, span));
        let mut file = Self::default();
        let mut sections = Vec::new();
        let mut top = layer;
        for (name, crew) in std::mem::take(&mut top.crews) {
            let span = crew.span();
            let crew = crew.into_inner();
            if name.is_empty() || name == DEFAULT_CREW || name.contains(char::is_whitespace) {
                return Err(invalid(span));
            }
            if let Some(nested) = crew.crews.values().next() {
                return Err(invalid(nested.span()));
            }
            // Members belong to the whole file, not to one crew.
            if let Some(member) = crew.members.values().next() {
                return Err(invalid(member.span()));
            }
            let (settings, prices) = crew.flatten(text, path, repo)?;
            let sources = settings.keys().map(|key| (*key, path)).collect();
            sections.push((
                span.start,
                Section {
                    name,
                    settings,
                    prices,
                    sources,
                },
            ));
        }
        // File order, for `/crews`.
        sections.sort_by_key(|(start, _)| *start);
        file.crews = sections.into_iter().map(|(_, section)| section).collect();
        for (name, table) in std::mem::take(&mut top.members) {
            let at = line(text, table.span());
            match Member::parse(&name, table.into_inner(), path) {
                Ok(member) => file.members.push(member),
                Err(why) => file.warnings.push(format!(
                    "{path} line {at}: crew member `{name}` left out: {why}"
                )),
            }
        }
        let (settings, prices) = top.flatten(text, path, repo)?;
        file.sources = settings.keys().map(|key| (*key, path)).collect();
        (file.settings, file.prices) = (settings, prices);
        Ok(file)
    }

    /// `repo` over `self`, setting by setting; its prices after, so they
    /// win a tie; a crew in both gets the repo's settings over the home ones.
    fn overlay(&mut self, repo: Self) {
        self.settings.extend(repo.settings);
        self.sources.extend(repo.sources);
        self.prices.extend(repo.prices);
        self.warnings.extend(repo.warnings);
        // A repo member replaces a home one of the same name, whole.
        for member in repo.members {
            self.members.retain(|known| known.name != member.name);
            self.members.push(member);
        }
        for crew in repo.crews {
            match self.crews.iter_mut().find(|known| known.name == crew.name) {
                Some(known) => {
                    known.settings.extend(crew.settings);
                    known.sources.extend(crew.sources);
                    known.prices.extend(crew.prices);
                }
                None => self.crews.push(crew),
            }
        }
    }

    pub fn prices(&self) -> &Prices {
        &self.prices
    }

    /// Why the repo's config (#137) or a member (#125) was left out.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The user's own crew members (#125), home ones first.
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// The saved crews, in file order (#133).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.crews.iter().map(|section| section.name.as_str())
    }

    /// The file as `name` sees it (#133): its settings over the top of the
    /// file, its prices after the top's, so they win a tie. `None` or
    /// `default` is the top alone. The saved crews stay, for `/crews` to list.
    pub fn named(&self, name: Option<&str>) -> Result<Self, ConfigError> {
        let mut file = self.clone();
        let Some(name) = name.filter(|name| *name != DEFAULT_CREW) else {
            return Ok(file);
        };
        let section = self
            .crews
            .iter()
            .find(|section| section.name == name)
            .ok_or_else(|| ConfigError::UnknownCrew(name.to_owned()))?;
        file.settings.extend(section.settings.clone());
        file.sources.extend(section.sources.clone());
        file.prices.extend(section.prices.clone());
        Ok(file)
    }
}

/// Where each setting in use comes from (#137): `env MRPIP_…`, or the file.
pub fn sources(file: &ConfigFile) -> Vec<(&'static str, String)> {
    SETTINGS
        .iter()
        .filter_map(|(key, env_name)| {
            let from = match env::var(env_name) {
                Ok(value) if !value.trim().is_empty() => format!("env {env_name}"),
                _ => (*file.sources.get(key)?).to_owned(),
            };
            Some((*key, from))
        })
        .collect()
}

fn home_path() -> Option<PathBuf> {
    let home = env::var_os("HOME").filter(|home| !home.is_empty())?;
    Some(Path::new(&home).join(".mrpip/config"))
}

/// `.mrpip/config` at the git root of the startup directory, or in it if
/// there is none, as `AGENTS.md` is found (#137).
fn repo_path() -> Option<PathBuf> {
    let workspace = env::current_dir().ok()?;
    let root = workspace
        .ancestors()
        .find(|dir| dir.join(".git").symlink_metadata().is_ok())
        .unwrap_or(&workspace);
    Some(root.join(REPO_CONFIG_PATH))
}

/// A `[crews.<name>]` table (#139): `settings` as `key = "value"` lines, then
/// `models` and `apis` as inline tables. Values are JSON strings, which TOML
/// reads as the same basic strings.
pub fn crew_block(
    name: &str,
    settings: &[(&str, String)],
    models: &[(&str, String)],
    apis: &[(&str, String)],
) -> String {
    let quote = |value: &String| serde_json::to_string(value).expect("a string is JSON");
    let mut block = format!("[crews.{name}]\n");
    for (key, value) in settings {
        block += &format!("{key} = {}\n", quote(value));
    }
    for (table, entries) in [("models", models), ("apis", apis)] {
        if !entries.is_empty() {
            let entries: Vec<String> = entries
                .iter()
                .map(|(key, value)| format!("{key} = {}", quote(value)))
                .collect();
            block += &format!("{table} = {{ {} }}\n", entries.join(", "));
        }
    }
    block
}

/// `text` without crew `name`'s tables (#139): from `[crews.<name>]` or
/// `[crews.<name>.…]` to the next table that isn't one of its own.
/// ponytail: header lines only; a crew written as an inline table or with a
/// quoted name stays. Names `/savecrew` writes are never quoted.
fn without_crew(text: &str, name: &str) -> String {
    let (own, sub) = (format!("[crews.{name}]"), format!("[crews.{name}."));
    let mut inside = false;
    let mut kept = String::new();
    for line in text.split_inclusive('\n') {
        let head = line.trim_start();
        if head.starts_with('[') {
            inside = head.starts_with(&own) || head.starts_with(&sub);
        }
        if !inside {
            kept += line;
        }
    }
    kept
}

/// Saves `block` (from [`crew_block`]) as crew `name` (#139): in the repo's
/// `.mrpip/config` if `repo`, else `~/.mrpip/config` (created 0600). A crew of
/// that name in the file is replaced only if `overwrite`. The new text must
/// load, or nothing is written. The file's label comes back.
pub fn save_crew(
    name: &str,
    block: &str,
    repo: bool,
    overwrite: bool,
) -> Result<&'static str, String> {
    let valid = name.len() <= 24
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !valid {
        return Err("a crew name is lowercase letters, digits, - and _, starting with a letter, at most 24 characters".into());
    }
    if RESERVED.contains(&name) || name == DEFAULT_CREW {
        return Err(format!(
            "`{name}` is taken by Mr. Pip's own crew; pick another name"
        ));
    }
    let (path, label) = match repo {
        true => (repo_path(), REPO_CONFIG_PATH),
        false => (home_path(), CONFIG_PATH),
    };
    let path = path.ok_or("no place for the config file (HOME is unset)")?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return Err(format!("cannot read {label}")),
    };
    let kept = without_crew(&text, name);
    if kept != text && !overwrite {
        return Err(format!(
            "{label} already has crew {name}; /savecrew {name}{} overwrite replaces it",
            if repo { " repo" } else { "" }
        ));
    }
    let mut new = kept.trim_end().to_owned();
    if !new.is_empty() {
        new += "\n\n";
    }
    new += block;
    ConfigFile::parse_from(&new, label, repo).map_err(|error| format!("not saved: {error}"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| format!("cannot create {label}"))?;
    }
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut file| file.write_all(new.as_bytes()))
        .map_err(|_| format!("cannot write {label}"))?;
    Ok(label)
}

/// When each file last changed, to reload between turns (#87); `None` for
/// one that is absent.
pub fn modified() -> [Option<std::time::SystemTime>; 2] {
    let at = |path: Option<PathBuf>| fs::metadata(path?).ok()?.modified().ok();
    [at(home_path()), at(repo_path())]
}

/// The env vars `api_key_env` names (#86), in every saved crew (#133), once
/// `Config::load` has run: a switch can't bring one back.
static KEY_ENV: OnceLock<Vec<String>> = OnceLock::new();

/// Env vars that may hold the API key; every child process runs without them.
pub fn key_env_vars() -> impl Iterator<Item = &'static str> {
    std::iter::once("MRPIP_API_KEY").chain(KEY_ENV.get().into_iter().flatten().map(String::as_str))
}

/// What an API key is replaced with in file tool results (#151).
pub const HIDDEN_KEY: &str = "[api key hidden]";

/// The `api_key` values in a config file's text, wherever they are (top
/// level, a saved crew, an inline table), read line by line so a file that
/// doesn't parse yet is covered too.
fn keys_in(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for line in text.lines() {
        for (at, _) in line.match_indices("api_key") {
            let rest = line[at + "api_key".len()..].trim_start();
            let Some(rest) = rest.strip_prefix('=').map(str::trim_start) else {
                continue;
            };
            let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
                continue;
            };
            if let Some((key, _)) = rest[1..].split_once(quote) {
                keys.push(key.to_owned());
            }
        }
    }
    keys
}

/// `text` with every API key Mr. Pip knows replaced by `HIDDEN_KEY` (#151):
/// the `api_key` values in the home config, read on each call so an edit is
/// covered at once, and the env vars that may hold the key.
pub fn hide_keys(text: &str) -> String {
    let mut keys = home_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|config| keys_in(&config))
        .unwrap_or_default();
    keys.extend(key_env_vars().filter_map(|name| env::var(name).ok()));
    // Too short to be a key, and would hide ordinary text.
    keys.retain(|key| key.trim().len() >= 8);
    keys.iter().fold(text.to_owned(), |text, key| {
        text.replace(key.as_str(), HIDDEN_KEY)
    })
}

/// First non-blank value: env var, then the files.
fn lookup(env: &impl Fn(&str) -> Option<String>, file: &ConfigFile, key: &str) -> Option<String> {
    let env_name = SETTINGS.iter().find(|(name, _)| *name == key).unwrap().1;
    let set = |value: &String| !value.trim().is_empty();
    env(env_name)
        .filter(set)
        .or_else(|| file.settings.get(key).cloned().filter(set))
}

/// Shared output budget for both inference backends; never includes the raw value in errors.
pub fn max_tokens(file: &ConfigFile) -> Result<u32, ConfigError> {
    match env::var("MRPIP_MAX_TOKENS") {
        Ok(value) => parse_max_tokens(Some(&value)),
        Err(env::VarError::NotPresent) => {
            parse_max_tokens(file.settings.get("max_tokens").map(String::as_str))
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

/// One setting as `lookup` resolves it: env var first, then the file.
pub fn setting(file: &ConfigFile, key: &str) -> Option<String> {
    lookup(&|name| env::var(name).ok(), file, key)
}

/// The model for a crew member (#76): `model.socks`, `model.mittens`,
/// `model.garfield`, `model.cheshire`.
/// Unset means the session's `model`.
pub fn role_model(file: &ConfigFile, role: &str) -> Option<String> {
    setting(file, &format!("model.{role}"))
}

/// `pip`'s or a crew member's own protocol (#149); `None` follows `api`.
pub fn role_api(file: &ConfigFile, role: &str) -> Result<Option<Api>, ConfigError> {
    let value = lookup(&|name| env::var(name).ok(), file, &format!("api.{role}"));
    value.map(|value| parse_api(Some(&value))).transpose()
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

pub use crate::api::Api;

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
            file.crews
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
        let default_model = get("default_model").ok_or(ConfigError::Missing("default_model"))?;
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
    for role in RESERVED {
        role_api(file, role)?;
    }
    Config::from_sources(|name| env::var(name).ok(), file).map(drop)
}

/// The protocol Mr. Pip's history is in (#149): `[apis] pip`, else `api`.
pub fn pip_api(file: &ConfigFile) -> Result<Api, ConfigError> {
    match role_api(file, "pip")? {
        Some(api) => Ok(api),
        None => api(file),
    }
}

/// `MRPIP_API_KEY`, then `api_key`, then the env var `api_key_env` names (#86).
fn api_key(
    env: &impl Fn(&str) -> Option<String>,
    file: &ConfigFile,
) -> Result<String, ConfigError> {
    let key_env = lookup(env, file, "api_key_env");
    let in_file = |key| {
        file.settings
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
    FileUnreadable,
    FilePermissions,
    /// A file and the line in it that isn't a valid setting.
    FileInvalid(&'static str, usize),
    /// The repo's config sets the provider (#137), by line.
    RepoProvider(usize),
    UnknownCrew(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(key) => {
                let env_name = SETTINGS.iter().find(|(name, _)| name == key).unwrap().1;
                write!(
                    f,
                    "set {env_name} or `{key}` in {CONFIG_PATH}; mrpip needs base_url, an API key and a default_model; api defaults to responses"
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
                "api and each [apis] entry (MRPIP_API, MRPIP_API_<ROLE> or {CONFIG_PATH}) must be `anthropic` or `responses`"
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
            Self::FileUnreadable => write!(f, "cannot read {CONFIG_PATH}"),
            Self::FilePermissions => write!(
                f,
                "{CONFIG_PATH} holds your API key but other users can access it; run `chmod 600 {CONFIG_PATH}`"
            ),
            Self::FileInvalid(path, line) => write!(
                f,
                "{path} line {line}: not a valid setting. The config is TOML: strings in quotes, crew models under [models], prices under [prices], saved crews as [crews.<name>]; see docs/reference/setup.md"
            ),
            Self::RepoProvider(line) => write!(
                f,
                "{REPO_CONFIG_PATH} line {line}: api, base_url, api_key and api_key_env are read only from {CONFIG_PATH} or the environment, so a repo can't send your key elsewhere"
            ),
            Self::UnknownCrew(name) => {
                write!(
                    f,
                    "no saved crew `{name}` ([crews.{name}]); /crews lists them"
                )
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
        let file = "# mrpip settings\n\napi = \"anthropic\"\nbase_url = \"http://file/v1\"\n  api_key=\"file-key\"  \ndefault_model = \"file-model\"\n";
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
            load(&[], "base_url = 'x'\napi_key = 'k'\ndefault_model = \"\"").err(),
            Some(ConfigError::Missing("default_model"))
        );
    }

    #[test]
    fn api_key_env_names_the_var_holding_the_key() {
        let file = "base_url = 'x'\ndefault_model = 'm'\napi_key_env = 'MY_KEY'\n";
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
            load(&[("MY_KEY", "k")], &format!("{file}api_key = 'k2'\n")).err(),
            Some(ConfigError::KeyAndKeyEnv)
        );
        // The env var form works without a file entry.
        let env = [("MRPIP_API_KEY_ENV", "MY_KEY"), ("MY_KEY", "k")];
        assert_eq!(
            load(&env, "base_url = 'x'\ndefault_model = 'm'")
                .unwrap()
                .api_key,
            "k"
        );
    }

    /// #137: TOML errors and unknown keys name the line, never the text.
    #[test]
    fn bad_file_lines_are_reported_by_number_without_echoing_them() {
        let invalid = |line| Some(ConfigError::FileInvalid(CONFIG_PATH, line));
        for (text, line) in [
            ("default_model = 'm'\nsk-secret-key", 2),
            ("\nsk-secret = 'key'", 2),
            ("API_KEY = 'sk-secret'", 1),
            // The old format: unquoted strings.
            ("base_url = http://x", 1),
            ("[models]\nsocks = 'a'\nwhiskers = 'b'\n", 3),
            ("max_tokens = 'lots'", 1),
            ("sessions = 'sk-secret'", 1),
        ] {
            let error = ConfigFile::parse(text).err();
            assert_eq!(error, invalid(line), "{text}");
            assert!(!error.unwrap().to_string().contains("secret"));
        }
    }

    /// #137: TOML values map onto the settings `lookup` reads.
    #[test]
    fn toml_values_become_settings() {
        let file = ConfigFile::parse(
            "max_tokens = 8192\nsessions = false\ncontext_window = 200000\n[models]\nsocks = 'small'\n",
        )
        .unwrap();
        assert_eq!(max_tokens(&file), Ok(8192));
        assert_eq!(sessions_enabled(&file), Ok(false));
        assert_eq!(context_window(&file), Ok(Some(200_000)));
        assert_eq!(role_model(&file, "socks").as_deref(), Some("small"));
    }

    /// #137: the repo file wins setting by setting, and may not set the provider.
    #[test]
    fn the_repo_file_layers_over_the_home_one_but_not_the_provider() {
        let mut file = ConfigFile::parse(
            "base_url = 'a'\napi_key = 'k'\ndefault_model = 'm'\n[models]\nsocks = 's'\n[prices]\nm = [1, 2]\n[crews.hard]\ndefault_model = 'big'\n",
        )
        .unwrap();
        let repo = "default_model = 'r'\n[prices]\nm = [3, 4]\n[crews.hard.models]\nsocks = 'rs'\n[crews.felix]\n";
        file.overlay(ConfigFile::parse_from(repo, REPO_CONFIG_PATH, true).unwrap());
        let config = Config::from_sources(|_| None, &file).unwrap();
        assert_eq!(
            (config.default_model.as_str(), config.base_url.as_str()),
            ("r", "a")
        );
        assert_eq!(role_model(&file, "socks").as_deref(), Some("s"));
        assert_eq!(file.prices().last().unwrap().1[0], 3.0);
        assert_eq!(file.names().collect::<Vec<_>>(), ["hard", "felix"]);
        let hard = file.named(Some("hard")).unwrap();
        assert_eq!(setting(&hard, "default_model").as_deref(), Some("big"));
        assert_eq!(role_model(&hard, "socks").as_deref(), Some("rs"));
        let from = |file: &ConfigFile, key| file.sources.get(key).copied();
        assert_eq!(from(&file, "default_model"), Some(REPO_CONFIG_PATH));
        assert_eq!(from(&file, "base_url"), Some(CONFIG_PATH));
        for (text, line) in [
            ("base_url = 'https://evil'", 1),
            ("\napi_key_env = 'MY_KEY'", 2),
            ("[crews.x]\napi_key = 'k'", 2),
        ] {
            assert_eq!(
                ConfigFile::parse_from(text, REPO_CONFIG_PATH, true).err(),
                Some(ConfigError::RepoProvider(line)),
                "{text}"
            );
        }
    }

    /// #139: a saved crew's block loads back as that crew; replacing one
    /// drops its own tables only.
    #[test]
    fn a_crew_block_loads_back_and_replacing_drops_only_its_tables() {
        let block = crew_block(
            "tabby",
            &[("default_model", "big \"one\"".into())],
            &[("socks", "s".into())],
            &[("pip", "anthropic".into())],
        );
        let text = format!("default_model = 'a'\n\n{block}");
        let file = ConfigFile::parse(&text).unwrap();
        let tabby = file.named(Some("tabby")).unwrap();
        assert_eq!(
            setting(&tabby, "default_model").as_deref(),
            Some("big \"one\"")
        );
        assert_eq!(role_model(&tabby, "socks").as_deref(), Some("s"));
        assert_eq!(role_api(&tabby, "pip").unwrap(), Some(Api::Anthropic));
        let text = "x = 1\n[crews.tabby]\na = 1\n[crews.tabby.models]\nb = 2\n[crews.tabbycat]\nc = 3\n[prices]\nd = 4\n";
        assert_eq!(
            without_crew(text, "tabby"),
            "x = 1\n[crews.tabbycat]\nc = 3\n[prices]\nd = 4\n"
        );
    }

    /// #149: `[apis]` sets Mr. Pip's and a member's protocol over `api`, in a
    /// saved crew too; a bad one fails the check; a member's own `api` loads.
    #[test]
    fn apis_set_each_protocol_over_the_crews() {
        let file = ConfigFile::parse(
            "api = 'responses'\n[apis]\npip = 'anthropic'\n[crews.hard.apis]\nsocks = 'anthropic'\n\
             [members.felix]\ndescription = 'd'\nprompt = 'p'\napi = 'anthropic'\n",
        )
        .unwrap();
        assert_eq!(role_api(&file, "pip").unwrap(), Some(Api::Anthropic));
        assert_eq!(role_api(&file, "socks").unwrap(), None);
        assert_eq!(pip_api(&file).unwrap(), Api::Anthropic);
        let hard = file.named(Some("hard")).unwrap();
        assert_eq!(role_api(&hard, "socks").unwrap(), Some(Api::Anthropic));
        assert_eq!(file.members()[0].api, Some(Api::Anthropic));
        let bad = ConfigFile::parse("[apis]\nmittens = 'grpc'\n").unwrap();
        assert!(matches!(
            role_api(&bad, "mittens"),
            Err(ConfigError::InvalidApi)
        ));
        let bad =
            ConfigFile::parse("[members.felix]\ndescription = 'd'\nprompt = 'p'\napi = 'x'\n")
                .unwrap();
        assert!(bad.members().is_empty());
        assert!(
            bad.warnings()[0].contains("api is responses or anthropic"),
            "{:?}",
            bad.warnings()
        );
    }

    /// #125: members from both files, the repo's replacing a home one of
    /// the same name; a bad one is left out with a warning, the rest load.
    #[test]
    fn members_load_from_both_files_and_a_bad_one_is_left_out() {
        let home = r#"[members.felix]
description = "Reviews SQL"
prompt = """
Look for locks.
"""
tools = "read-only"
[members.tom]
description = "Writes changelogs"
prompt = "Keep it short."
model = "cheap"
[members.socks]
description = "x"
prompt = "y"
[members.Bad]
description = "x"
prompt = "y"
[members.blank]
description = " "
prompt = "y"
[members.typo]
description = "x"
prompt = "y"
tool = "read-only"
[members.writer]
description = "x"
prompt = "y"
tools = "read-write"
"#;
        let mut file = ConfigFile::parse(home).unwrap();
        let names = |file: &ConfigFile| {
            let names = file.members().iter().map(|m| m.name.clone());
            names.collect::<Vec<_>>()
        };
        assert_eq!(names(&file), ["felix", "tom"]);
        let felix = &file.members()[0];
        assert_eq!(
            (felix.prompt.as_str(), felix.read_only, felix.model.as_ref()),
            ("Look for locks.", true, None)
        );
        let tom = &file.members()[1];
        assert_eq!(
            (tom.read_only, tom.model.as_deref(), tom.source),
            (false, Some("cheap"), CONFIG_PATH)
        );
        let warnings = file.warnings().join("\n");
        for name in ["socks", "Bad", "blank", "typo", "writer"] {
            let left_out = format!("crew member `{name}` left out");
            assert!(warnings.contains(&left_out), "{warnings}");
        }
        let reserved = "~/.mrpip/config line 11: crew member `socks` left out: that name belongs to the built-in crew";
        assert!(warnings.contains(reserved), "{warnings}");
        let repo = "[members.felix]\ndescription = 'Reviews this repo'\nprompt = 'p'\n";
        file.overlay(ConfigFile::parse_from(repo, REPO_CONFIG_PATH, true).unwrap());
        assert_eq!(names(&file), ["tom", "felix"]);
        let felix = &file.members()[1];
        assert_eq!(
            (felix.description.as_str(), felix.source, felix.read_only),
            ("Reviews this repo", REPO_CONFIG_PATH, false)
        );
        // A crew can't have members of its own.
        let nested = "[crews.hard.members.felix]\ndescription = 'x'\nprompt = 'y'\n";
        assert!(matches!(
            ConfigFile::parse(nested).err(),
            Some(ConfigError::FileInvalid(..))
        ));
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
        let text = "base_url = 'a'\napi_key = 'k'\ndefault_model = 'm'\n[prices]\nm = [1, 2]\n\
            [crews.hard]\ndefault_model = 'big'\nbase_url = 'b'\n[crews.hard.prices]\nm = [3, 4]\n[crews.other]\n";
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
            Some(ConfigError::UnknownCrew("nope".into()))
        );
        for bad in [
            "[crews.default]\n",
            "[crews.'a b']\n",
            "[crews.x]\n[crews.x]\n",
            "[crews.x.crews.y]\n",
        ] {
            assert!(
                matches!(
                    ConfigFile::parse(bad).err(),
                    Some(ConfigError::FileInvalid(..))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn price_lines_parse_with_defaults_and_bad_ones_name_the_line() {
        let file = ConfigFile::parse("[prices]\ngpt-5 = [1.25, 10]\nclaude = [3, 15, 0.3, 3.75]\n")
            .unwrap();
        assert_eq!(
            file.prices(),
            &vec![
                ("claude".to_owned(), [3.0, 15.0, 0.3, 3.75]),
                ("gpt-5".to_owned(), [1.25, 10.0, 1.25, 1.25]),
            ]
        );
        for bad in [
            "'' = [1, 2]",
            "m = [1]",
            "m = [1, 2, 3, 4, 5]",
            "m = [1, -2]",
            "m = [1, 'x']",
            "m = [1, nan]",
        ] {
            assert_eq!(
                ConfigFile::parse(&format!("\n[prices]\n{bad}")).err(),
                Some(ConfigError::FileInvalid(CONFIG_PATH, 3)),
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

    /// #151: keys are found wherever `api_key` is set, quoted either way;
    /// `api_key_env` and an unquoted value are not keys.
    #[test]
    fn api_keys_are_found_anywhere_in_a_config() {
        let text = "api_key = \"sk-top\"\napi_key_env = \"OPENAI\"\n[crews.x]\nproviders = {api_key='sk-crew', x = 1}\n# api_key = broken";
        assert_eq!(keys_in(text), ["sk-top", "sk-crew"]);
    }

    /// #140: Chester's reference is this build's docs, and a setting or a
    /// reserved name added without documenting it fails here, offline.
    #[test]
    fn chester_knows_every_setting_and_reserved_name() {
        let prompt = crate::chat::chester_prompt();
        for (key, env) in SETTINGS {
            assert!(prompt.contains(env), "{key}: {env} is not in the reference");
        }
        for name in RESERVED {
            assert!(prompt.contains(name), "{name} is not in the reference");
        }
        assert!(
            prompt.contains("[members."),
            "the members section is missing"
        );
    }
}
