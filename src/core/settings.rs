use anyhow::{anyhow, bail, Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{env, fs, path::PathBuf};

const KEYRING_SERVICE: &str = "vybe-harness";
const KEYRING_USER: &str = "api-key";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    OpenAi,
}

impl Provider {
    pub fn from_name(name: &str) -> Result<Self> {
        match name.to_ascii_lowercase().as_str() {
            "anthropic" => Ok(Self::Anthropic),
            "openai" => Ok(Self::OpenAi),
            _ => bail!("unsupported provider {name:?}; expected `anthropic` or `openai`"),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Anthropic => Self::OpenAi,
            Self::OpenAi => Self::Anthropic,
        }
    }

    pub fn default_endpoint(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com/v1/messages",
            Self::OpenAi => "https://api.openai.com/v1/chat/completions",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub provider: Provider,
    pub model: String,
    pub endpoint: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: Provider::Anthropic,
            model: String::new(),
            endpoint: String::new(),
        }
    }
}

impl Settings {
    pub fn load() -> Result<Self> {
        let path = settings_path()?;
        let mut settings = match fs::read(&path) {
            Ok(contents) => serde_json::from_slice(&contents)
                .with_context(|| format!("failed to parse settings at {}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to read settings at {}", path.display()));
            }
        };

        if let Some(provider) = env_override("PROVIDER")? {
            settings.provider = Provider::from_name(&provider)?;
        }
        if let Some(model) = env_override("MODEL")? {
            settings.model = model;
        }
        if let Some(endpoint) = env_override("ENDPOINT")? {
            settings.endpoint = endpoint;
        }
        Ok(settings)
    }

    pub fn save(&self) -> Result<()> {
        let path = settings_path()?;
        let directory = path
            .parent()
            .ok_or_else(|| anyhow!("settings path has no parent directory"))?;
        fs::create_dir_all(directory).with_context(|| {
            format!(
                "failed to create settings directory {}",
                directory.display()
            )
        })?;

        let temporary_path = path.with_extension("json.tmp");
        let contents = serde_json::to_vec_pretty(self).context("failed to encode settings")?;
        fs::write(&temporary_path, contents)
            .with_context(|| format!("failed to write settings to {}", temporary_path.display()))?;
        fs::rename(&temporary_path, &path)
            .with_context(|| format!("failed to save settings to {}", path.display()))
    }

    pub fn endpoint(&self) -> &str {
        if self.endpoint.is_empty() {
            self.provider.default_endpoint()
        } else {
            &self.endpoint
        }
    }

    pub fn api_key() -> Result<String> {
        match env::var("API_KEY") {
            Ok(api_key) => Ok(api_key),
            Err(env::VarError::NotPresent) => {
                let entry = keyring_entry()?;
                entry
                    .get_password()
                    .context("API key is not configured; enter one in Settings or set API_KEY")
            }
            Err(error) => Err(error).context("API_KEY is not valid Unicode"),
        }
    }

    pub fn save_api_key(api_key: &str) -> Result<()> {
        keyring_entry()?
            .set_password(api_key)
            .context("failed to store API key in the system credential store")
    }

    pub fn delete_api_key() -> Result<()> {
        match keyring_entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => {
                Err(error).context("failed to remove API key from the system credential store")
            }
        }
    }
}

fn settings_path() -> Result<PathBuf> {
    let directories = ProjectDirs::from("com", "Vybe OS", "vybe-harness")
        .ok_or_else(|| anyhow!("could not determine the user config directory"))?;
    Ok(directories.config_dir().join("settings.json"))
}

fn keyring_entry() -> Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .context("could not access the system credential store")
}

fn env_override(name: &str) -> Result<Option<String>> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("{name} is not valid Unicode")),
    }
}
