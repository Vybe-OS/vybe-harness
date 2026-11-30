use anyhow::{anyhow, bail, Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::core::tools::Workspace;

const SESSION_VERSION: u32 = 1;
static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Deserialize, Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ChatSession {
    version: u32,
    pub id: String,
    pub title: String,
    workspace: PathBuf,
    pub created_at: u64,
    pub updated_at: u64,
    pub messages: Vec<ChatMessage>,
}

pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
}

#[derive(Clone)]
pub struct SessionStore {
    directory: PathBuf,
    workspace: PathBuf,
}

impl SessionStore {
    pub fn current() -> Result<Self> {
        let directories = ProjectDirs::from("com", "Vybe OS", "vybe-harness")
            .ok_or_else(|| anyhow!("could not determine the user data directory"))?;
        let workspace = Workspace::current()?.root_path().to_path_buf();
        Ok(Self {
            directory: directories.data_local_dir().join("sessions"),
            workspace,
        })
    }

    pub fn create(&self, messages: Vec<ChatMessage>) -> Result<ChatSession> {
        let timestamp = timestamp_millis()?;
        let id = format!(
            "{timestamp:x}-{:x}-{:x}",
            std::process::id(),
            TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        Ok(ChatSession {
            version: SESSION_VERSION,
            id,
            title: session_title(&messages),
            workspace: self.workspace.clone(),
            created_at: timestamp,
            updated_at: timestamp,
            messages,
        })
    }

    pub fn list(&self) -> Result<Vec<SessionSummary>> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("could not list sessions in {}", self.directory.display())
                });
            }
        };

        let mut sessions = Vec::new();
        for entry in entries {
            let entry = entry.context("could not read a session directory entry")?;
            let path = entry.path();
            if !entry
                .file_type()
                .context("could not inspect a session directory entry")?
                .is_file()
                || path.extension().and_then(|extension| extension.to_str()) != Some("json")
            {
                continue;
            }
            let contents =
                fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
            let session: ChatSession = serde_json::from_slice(&contents)
                .with_context(|| format!("could not parse {}", path.display()))?;
            self.validate_session(&session)?;
            if path.file_stem().and_then(|stem| stem.to_str()) != Some(session.id.as_str()) {
                bail!("session ID does not match file {}", path.display());
            }
            if session.workspace == self.workspace {
                sessions.push(SessionSummary {
                    id: session.id,
                    title: session.title,
                    updated_at: session.updated_at,
                });
            }
        }
        sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        Ok(sessions)
    }

    pub fn load(&self, id: &str) -> Result<ChatSession> {
        let path = self.session_path(id)?;
        let contents = fs::read(&path)
            .with_context(|| format!("could not read session file {}", path.display()))?;
        let session: ChatSession = serde_json::from_slice(&contents)
            .with_context(|| format!("could not parse session file {}", path.display()))?;
        self.validate_session(&session)?;
        if session.id != id {
            bail!("session ID does not match its file");
        }
        if session.workspace != self.workspace {
            bail!("session belongs to a different workspace");
        }
        Ok(session)
    }

    pub fn save(&self, session: &mut ChatSession) -> Result<()> {
        self.validate_session(session)?;
        if session.workspace != self.workspace {
            bail!("session belongs to a different workspace");
        }
        session.updated_at = timestamp_millis()?;
        session.title = session_title(&session.messages);
        fs::create_dir_all(&self.directory).with_context(|| {
            format!(
                "could not create session directory {}",
                self.directory.display()
            )
        })?;

        let path = self.session_path(&session.id)?;
        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary_path = self.directory.join(format!(
            ".{}-{}-{sequence}.tmp",
            session.id,
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary_path)
            .with_context(|| {
                format!(
                    "could not create temporary session file {}",
                    temporary_path.display()
                )
            })?;
        let result = (|| -> Result<()> {
            serde_json::to_writer(&mut file, session).context("could not encode session")?;
            file.write_all(b"\n")
                .context("could not finish writing session")?;
            file.sync_all().context("could not flush session data")?;
            fs::rename(&temporary_path, &path)
                .with_context(|| format!("could not save session file {}", path.display()))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary_path);
        }
        result
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let path = self.session_path(id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => {
                Err(error).with_context(|| format!("could not delete {}", path.display()))
            }
        }
    }

    fn validate_session(&self, session: &ChatSession) -> Result<()> {
        if session.version != SESSION_VERSION {
            bail!("unsupported session version {}", session.version);
        }
        self.session_path(&session.id)?;
        Ok(())
    }

    fn session_path(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty()
            || !id
                .chars()
                .all(|character| character.is_ascii_hexdigit() || character == '-')
        {
            bail!("invalid session id");
        }
        Ok(self.directory.join(format!("{id}.json")))
    }
}

fn timestamp_millis() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the Unix epoch")?
        .as_millis()
        .try_into()
        .context("system timestamp exceeds the supported range")
}

fn session_title(messages: &[ChatMessage]) -> String {
    let Some(prompt) = messages
        .iter()
        .find(|message| message.role == "user")
        .map(|message| {
            message
                .content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
    else {
        return "New session".to_owned();
    };
    let mut title: String = prompt.chars().take(48).collect();
    if prompt.chars().count() > 48 {
        title.push_str("...");
    }
    if title.is_empty() {
        "New session".to_owned()
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    use super::{ChatMessage, SessionStore};
    use std::{fs, path::PathBuf, time::SystemTime};

    fn temporary_store() -> (SessionStore, PathBuf) {
        let timestamp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "vybe-harness-session-store-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("temporary session directory");
        let store = SessionStore {
            directory: directory.join("sessions"),
            workspace: directory.clone(),
        };
        (store, directory)
    }

    #[test]
    fn sessions_can_be_created_listed_loaded_and_deleted() {
        let (store, root) = temporary_store();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: "Build a session menu".into(),
        }];
        let mut session = store.create(messages).expect("new session");
        store.save(&mut session).expect("save session");

        let summaries = store.list().expect("list sessions");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].title, "Build a session menu");
        assert_eq!(
            store
                .load(&session.id)
                .expect("load session")
                .messages
                .len(),
            1
        );
        let other_workspace = SessionStore {
            directory: store.directory.clone(),
            workspace: root.join("other-workspace"),
        };
        assert!(other_workspace
            .list()
            .expect("list other workspace")
            .is_empty());
        assert!(other_workspace.load(&session.id).is_err());

        store.delete(&session.id).expect("delete session");
        assert!(store.list().expect("list after deletion").is_empty());
        fs::remove_dir_all(root).expect("remove temporary directory");
    }
}
