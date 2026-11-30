use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_LIST_RESULTS: usize = 200;
const MAX_SEARCH_RESULTS: usize = 50;
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024;
const MAX_SEARCH_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SCANNED_ENTRIES: usize = 20_000;
const MAX_TOOL_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_DIFF_BYTES: usize = 24 * 1024;
static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub struct EditProposal {
    pub path: String,
    pub diff: String,
}

pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    pub fn current() -> Result<Self> {
        let current_dir =
            std::env::current_dir().context("could not determine workspace directory")?;
        let current_dir =
            fs::canonicalize(current_dir).context("could not resolve workspace directory")?;
        let root = current_dir
            .ancestors()
            .find(|path| path.join(".git").exists())
            .unwrap_or(&current_dir);
        Self::new(root)
    }

    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root =
            fs::canonicalize(root.as_ref()).context("could not resolve workspace directory")?;
        if !root.is_dir() {
            bail!("workspace root is not a directory");
        }
        Ok(Self { root })
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    fn relative_path(&self, raw_path: &str) -> Result<PathBuf> {
        let path = Path::new(raw_path);
        if path.as_os_str().is_empty()
            || raw_path.len() > 1024
            || raw_path.chars().any(char::is_control)
            || path.is_absolute()
            || path.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            bail!("path must be relative to the workspace and must not contain `..`");
        }
        if path
            .components()
            .any(|component| component.as_os_str().to_str() == Some(".git"))
        {
            bail!("access to `.git` internals is not available to agent tools");
        }
        Ok(self.root.join(path))
    }

    fn existing_path(&self, raw_path: &str) -> Result<PathBuf> {
        let candidate = self.relative_path(raw_path)?;
        let path = fs::canonicalize(&candidate)
            .with_context(|| format!("could not resolve workspace path `{raw_path}`"))?;
        self.ensure_within_workspace(&path, raw_path)?;
        Ok(path)
    }

    fn write_path(&self, raw_path: &str) -> Result<PathBuf> {
        let candidate = self.relative_path(raw_path)?;
        let parent = candidate
            .parent()
            .ok_or_else(|| anyhow!("file path must have a parent directory"))?;
        let canonical_parent = fs::canonicalize(parent)
            .with_context(|| format!("parent directory for `{raw_path}` does not exist"))?;
        self.ensure_within_workspace(&canonical_parent, raw_path)?;
        let filename = candidate
            .file_name()
            .ok_or_else(|| anyhow!("file path must include a filename"))?;
        let path = canonical_parent.join(filename);

        if path.exists() {
            let canonical_path = fs::canonicalize(&path)
                .with_context(|| format!("could not resolve workspace path `{raw_path}`"))?;
            self.ensure_within_workspace(&canonical_path, raw_path)?;
            if !canonical_path.is_file() {
                bail!("`{raw_path}` is not a regular file");
            }
            Ok(canonical_path)
        } else {
            Ok(path)
        }
    }

    fn ensure_within_workspace(&self, path: &Path, original: &str) -> Result<()> {
        if !path.starts_with(&self.root) {
            bail!("`{original}` resolves outside the workspace");
        }
        Ok(())
    }

    fn is_sensitive(&self, path: &Path) -> bool {
        path.strip_prefix(&self.root).ok().map_or(true, |relative| {
            is_sensitive_path(&relative.to_string_lossy())
        })
    }
}

pub fn definitions(provider: crate::core::settings::Provider) -> Vec<Value> {
    let specs = [
        (
            "list_files",
            "List files in a workspace directory. Paths are workspace-relative.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative directory; defaults to the workspace root."},
                    "limit": {"type": "integer", "description": "Maximum paths to return (1-200)."}
                }
            }),
        ),
        (
            "read_file",
            "Read a UTF-8 text file inside the workspace. Line numbers are 1-based and inclusive.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative file path."},
                    "start_line": {"type": "integer", "description": "First line to return."},
                    "end_line": {"type": "integer", "description": "Last line to return."}
                },
                "required": ["path"]
            }),
        ),
        (
            "search_files",
            "Search UTF-8 text files for a literal, case-insensitive string inside the workspace.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Literal text to find."},
                    "path": {"type": "string", "description": "Workspace-relative directory; defaults to the workspace root."},
                    "limit": {"type": "integer", "description": "Maximum matching lines to return (1-50)."}
                },
                "required": ["query"]
            }),
        ),
        (
            "write_file",
            "Propose a complete UTF-8 text file replacement. The user must approve the diff before it is written.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative file path. Parent directories must already exist."},
                    "content": {"type": "string", "description": "The complete proposed file contents."}
                },
                "required": ["path", "content"]
            }),
        ),
    ];

    specs
        .into_iter()
        .map(|(name, description, schema)| match provider {
            crate::core::settings::Provider::Anthropic => json!({
                "name": name,
                "description": description,
                "input_schema": schema
            }),
            crate::core::settings::Provider::OpenAi => json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": description,
                    "parameters": schema
                }
            }),
        })
        .collect()
}

pub fn execute<F>(
    workspace: &Workspace,
    name: &str,
    arguments: &Value,
    mut approve_edit: F,
) -> Result<String>
where
    F: FnMut(EditProposal) -> Result<bool>,
{
    match name {
        "list_files" => list_files(workspace, arguments),
        "read_file" => read_file(workspace, arguments),
        "search_files" => search_files(workspace, arguments),
        "write_file" => write_file(workspace, arguments, &mut approve_edit),
        _ => bail!("unknown tool `{name}`"),
    }
}

fn list_files(workspace: &Workspace, arguments: &Value) -> Result<String> {
    let raw_path = optional_string_argument(arguments, "path")?.unwrap_or("");
    let start = if raw_path.is_empty() {
        workspace.root.clone()
    } else {
        let path = workspace.existing_path(raw_path)?;
        if workspace.is_sensitive(&path) {
            bail!("listing credential-like directories is blocked by workspace tool policy");
        }
        if !path.is_dir() {
            bail!("`{raw_path}` is not a directory");
        }
        path
    };
    let limit = optional_integer_argument(arguments, "limit")?
        .unwrap_or(MAX_LIST_RESULTS as u64)
        .clamp(1, MAX_LIST_RESULTS as u64) as usize;
    let mut files = Vec::new();
    let mut scanned_entries = 0;
    collect_files(
        workspace,
        &start,
        &mut files,
        limit.saturating_add(1),
        0,
        &mut scanned_entries,
    )?;
    files.sort();
    let file_limit_reached = files.len() > limit;
    let scan_limit_reached = scanned_entries >= MAX_SCANNED_ENTRIES;
    files.truncate(limit);

    let mut output = files.join("\n");
    if file_limit_reached {
        output.push_str(&format!("\n... results limited to {limit} files"));
    }
    if scan_limit_reached {
        output.push_str("\n... traversal stopped after 20000 directory entries");
    }
    if output.is_empty() {
        output.push_str("No files found.");
    }
    Ok(cap_output(&output, MAX_TOOL_OUTPUT_BYTES))
}

fn read_file(workspace: &Workspace, arguments: &Value) -> Result<String> {
    let raw_path = required_string_argument(arguments, "path")?;
    if is_sensitive_path(raw_path) {
        bail!("reading credential-like files is blocked by workspace tool policy");
    }
    let path = workspace.existing_path(raw_path)?;
    if workspace.is_sensitive(&path) {
        bail!("reading credential-like files is blocked by workspace tool policy");
    }
    let metadata = fs::metadata(&path).context("could not inspect file")?;
    if !metadata.is_file() {
        bail!("`{raw_path}` is not a regular file");
    }
    if metadata.len() > MAX_FILE_BYTES {
        bail!("`{raw_path}` is larger than the 512 KiB read limit");
    }
    let content = read_text_file(&path, MAX_FILE_BYTES)
        .with_context(|| format!("`{raw_path}` is not a readable UTF-8 text file"))?;
    let lines: Vec<&str> = content.lines().collect();
    let start = optional_integer_argument(arguments, "start_line")?.unwrap_or(1);
    let end =
        optional_integer_argument(arguments, "end_line")?.unwrap_or(lines.len().max(1) as u64);
    if start == 0 || end < start {
        bail!("line range must be 1-based and end_line must not precede start_line");
    }
    let selected = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            let line_number = *index as u64 + 1;
            line_number >= start && line_number <= end
        })
        .map(|(index, line)| format!("{}: {}", index + 1, line))
        .collect::<Vec<_>>()
        .join("\n");
    if selected.len() > 32 * 1024 {
        bail!("requested file range exceeds the 32 KiB tool output limit");
    }
    Ok(if selected.is_empty() {
        format!("`{raw_path}` contains no lines in the requested range.")
    } else {
        selected
    })
}

fn search_files(workspace: &Workspace, arguments: &Value) -> Result<String> {
    let query = required_string_argument(arguments, "query")?;
    if query.is_empty() {
        bail!("search query must not be empty");
    }
    if query.len() > 256 {
        bail!("search query must be no longer than 256 bytes");
    }
    let raw_path = optional_string_argument(arguments, "path")?.unwrap_or("");
    let start = if raw_path.is_empty() {
        workspace.root.clone()
    } else {
        let path = workspace.existing_path(raw_path)?;
        if workspace.is_sensitive(&path) {
            bail!("searching credential-like directories is blocked by workspace tool policy");
        }
        if !path.is_dir() {
            bail!("`{raw_path}` is not a directory");
        }
        path
    };
    let limit = optional_integer_argument(arguments, "limit")?
        .unwrap_or(MAX_SEARCH_RESULTS as u64)
        .clamp(1, MAX_SEARCH_RESULTS as u64) as usize;
    let query_lower = query.to_lowercase();
    let mut files = Vec::new();
    let mut scanned_entries = 0;
    collect_files(workspace, &start, &mut files, 5001, 0, &mut scanned_entries)?;
    let file_limit_reached = files.len() > 5000;
    let scan_limit_reached = scanned_entries >= MAX_SCANNED_ENTRIES;
    files.sort();

    let mut matches = Vec::new();
    let mut skipped = 0;
    let mut skipped_sensitive = 0;
    let mut bytes_scanned = 0_u64;
    let mut byte_limit_reached = false;
    let mut match_limit_reached = false;
    for file in files.iter().take(5000) {
        if is_sensitive_path(file) {
            skipped_sensitive += 1;
            continue;
        }
        let path = workspace.existing_path(file)?;
        if workspace.is_sensitive(&path) {
            skipped_sensitive += 1;
            continue;
        }
        let metadata = fs::metadata(&path).context("could not inspect search result file")?;
        if !metadata.is_file() {
            skipped += 1;
            continue;
        }
        if metadata.len() > MAX_SEARCH_FILE_BYTES {
            skipped += 1;
            continue;
        }
        if bytes_scanned.saturating_add(metadata.len()) > MAX_SEARCH_TOTAL_BYTES {
            byte_limit_reached = true;
            break;
        }
        bytes_scanned += metadata.len();
        let Ok(content) = read_text_file(&path, MAX_SEARCH_FILE_BYTES) else {
            skipped += 1;
            continue;
        };
        for (index, line) in content.lines().enumerate() {
            if line.to_lowercase().contains(&query_lower) {
                matches.push(format!("{file}:{}: {}", index + 1, truncate(line, 400)));
                if matches.len() >= limit {
                    match_limit_reached = true;
                    break;
                }
            }
        }
        if matches.len() >= limit {
            break;
        }
    }

    let mut output = if matches.is_empty() {
        "No matches found.".to_owned()
    } else {
        matches.join("\n")
    };
    if file_limit_reached {
        output.push_str("\n... search limited to the first 5000 workspace files");
    }
    if scan_limit_reached {
        output.push_str("\n... traversal stopped after 20000 directory entries");
    }
    if skipped > 0 {
        output.push_str(&format!(
            "\n... skipped {skipped} binary, unreadable, or >1 MiB files"
        ));
    }
    if skipped_sensitive > 0 {
        output.push_str(&format!(
            "\n... skipped {skipped_sensitive} credential-like files"
        ));
    }
    if byte_limit_reached {
        output.push_str("\n... search limited to 64 MiB of workspace text");
    }
    if match_limit_reached {
        output.push_str(&format!("\n... returned the first {limit} matches"));
    }
    Ok(cap_output(&output, MAX_TOOL_OUTPUT_BYTES))
}

fn write_file<F>(workspace: &Workspace, arguments: &Value, approve_edit: &mut F) -> Result<String>
where
    F: FnMut(EditProposal) -> Result<bool>,
{
    let raw_path = required_string_argument(arguments, "path")?;
    let content = optional_string_argument(arguments, "content")?
        .ok_or_else(|| anyhow!("tool argument `content` must be a string"))?;
    if is_sensitive_path(raw_path) {
        bail!("editing credential-like files is blocked by workspace tool policy");
    }
    if content.len() as u64 > MAX_FILE_BYTES {
        bail!("proposed file exceeds the 512 KiB write limit");
    }
    if content
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        bail!("binary file writes are not supported");
    }

    let path = workspace.write_path(raw_path)?;
    if workspace.is_sensitive(&path) {
        bail!("editing credential-like files is blocked by workspace tool policy");
    }
    let previous = if path.exists() {
        let metadata = fs::metadata(&path).context("could not inspect existing file")?;
        if metadata.len() > MAX_FILE_BYTES {
            bail!("existing file exceeds the 512 KiB edit limit");
        }
        read_text_file(&path, MAX_FILE_BYTES)
            .with_context(|| format!("`{raw_path}` is not a UTF-8 text file"))?
    } else {
        String::new()
    };
    if previous == content {
        return Ok(format!(
            "`{raw_path}` already has the requested contents; no change made."
        ));
    }

    let diff = preview_diff(raw_path, &previous, content);
    if diff.len() > MAX_DIFF_BYTES {
        bail!("change is too large to review safely; split it into smaller file edits");
    }
    if !approve_edit(EditProposal {
        path: raw_path.to_owned(),
        diff,
    })? {
        return Ok(format!("User declined the proposed edit to `{raw_path}`."));
    }

    let approved_path = workspace.write_path(raw_path)?;
    if approved_path != path {
        bail!("`{raw_path}` changed paths while awaiting approval; no edit was applied");
    }
    let (current, permissions) = if approved_path.exists() {
        let metadata = fs::metadata(&approved_path).context("could not recheck existing file")?;
        if metadata.len() > MAX_FILE_BYTES {
            bail!("file grew beyond the 512 KiB edit limit while awaiting approval");
        }
        (
            read_text_file(&approved_path, MAX_FILE_BYTES)
                .with_context(|| format!("`{raw_path}` is no longer a UTF-8 text file"))?,
            Some(metadata.permissions()),
        )
    } else {
        (String::new(), None)
    };
    if current != previous {
        bail!("`{raw_path}` changed while awaiting approval; no edit was applied");
    }

    atomic_write(&approved_path, content.as_bytes(), permissions)?;
    Ok(format!("Updated `{raw_path}` after user approval."))
}

fn collect_files(
    workspace: &Workspace,
    directory: &Path,
    output: &mut Vec<String>,
    limit: usize,
    depth: usize,
    scanned_entries: &mut usize,
) -> Result<()> {
    if depth > 16 || output.len() >= limit || *scanned_entries >= MAX_SCANNED_ENTRIES {
        return Ok(());
    }
    let directory = fs::canonicalize(directory).context("could not resolve workspace directory")?;
    if !directory.starts_with(&workspace.root) || workspace.is_sensitive(&directory) {
        return Ok(());
    }
    let entries = fs::read_dir(&directory)
        .with_context(|| format!("could not list workspace directory {}", directory.display()))?;
    for entry in entries {
        if output.len() >= limit || *scanned_entries >= MAX_SCANNED_ENTRIES {
            break;
        }
        *scanned_entries += 1;
        let entry = entry.context("could not read workspace directory entry")?;
        let name = entry.file_name();
        if matches!(
            name.to_str(),
            Some(
                ".git"
                    | ".ssh"
                    | ".aws"
                    | ".azure"
                    | "target"
                    | "node_modules"
                    | "vendor"
                    | "dist"
                    | "build"
                    | ".venv"
            )
        ) {
            continue;
        }
        let file_type = entry
            .file_type()
            .context("could not inspect workspace directory entry")?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_files(workspace, &path, output, limit, depth + 1, scanned_entries)?;
        } else if file_type.is_file() {
            let canonical_path =
                fs::canonicalize(&path).context("could not resolve workspace file")?;
            if !canonical_path.starts_with(&workspace.root)
                || workspace.is_sensitive(&canonical_path)
            {
                continue;
            }
            let relative = canonical_path
                .strip_prefix(&workspace.root)
                .context("workspace file escaped the workspace root")?;
            output.push(relative.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

fn preview_diff(path: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.split('\n').collect();
    let new_lines: Vec<&str> = new.split('\n').collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - suffix - 1] == new_lines[new_lines.len() - suffix - 1]
    {
        suffix += 1;
    }

    let context_start = prefix.saturating_sub(3);
    let mut diff = format!("--- a/{path}\n+++ b/{path}\n@@\n");
    for line in &old_lines[context_start..prefix] {
        append_diff_line(&mut diff, ' ', line);
    }
    for line in &old_lines[prefix..old_lines.len() - suffix] {
        append_diff_line(&mut diff, '-', line);
    }
    for line in &new_lines[prefix..new_lines.len() - suffix] {
        append_diff_line(&mut diff, '+', line);
    }
    for line in &old_lines[old_lines.len() - suffix..] {
        append_diff_line(&mut diff, ' ', line);
    }
    if old.ends_with('\n') != new.ends_with('\n') {
        diff.push_str(&format!(
            "\\ Existing file trailing newline: {}; proposed: {}\n",
            old.ends_with('\n'),
            new.ends_with('\n')
        ));
    }
    diff
}

fn append_diff_line(diff: &mut String, marker: char, line: &str) {
    diff.push(marker);
    for character in line.chars() {
        match character {
            '\t' => diff.push_str("    "),
            character if character.is_control() => {
                diff.push_str(&format!("\\u{{{:04x}}}", character as u32));
            }
            character => diff.push(character),
        }
    }
    diff.push('\n');
}

fn read_text_file(path: &Path, max_bytes: u64) -> Result<String> {
    let file = File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let mut content = String::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_string(&mut content)
        .with_context(|| format!("{} is not valid UTF-8 text", path.display()))?;
    if content.len() as u64 > max_bytes {
        bail!("{} exceeds the {max_bytes}-byte read limit", path.display());
    }
    Ok(content)
}

fn atomic_write(
    path: &Path,
    contents: &[u8],
    permissions: Option<std::fs::Permissions>,
) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("file path has no parent directory"))?;
    let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary_path = parent.join(format!(".vybe-agent-{}-{sequence}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .with_context(|| format!("could not create temporary file in {}", parent.display()))?;
    let result = (|| -> Result<()> {
        file.write_all(contents)
            .context("could not write proposed file contents")?;
        file.sync_all()
            .context("could not flush proposed file contents")?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)
                .context("could not preserve file permissions")?;
        }
        fs::rename(&temporary_path, path).context("could not apply approved file change")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

fn optional_string_argument<'a>(arguments: &'a Value, name: &str) -> Result<Option<&'a str>> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        _ => bail!("tool argument `{name}` must be a string"),
    }
}

fn required_string_argument<'a>(arguments: &'a Value, name: &str) -> Result<&'a str> {
    optional_string_argument(arguments, name)?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("tool argument `{name}` must be a non-empty string"))
}

fn optional_integer_argument(arguments: &Value, name: &str) -> Result<Option<u64>> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| anyhow!("tool argument `{name}` must be a non-negative integer")),
    }
}

fn truncate(value: &str, max_chars: usize) -> String {
    let mut result: String = value.chars().take(max_chars).collect();
    if value.chars().count() > max_chars {
        result.push_str("...");
    }
    result
}

fn cap_output(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let suffix = "\n... output truncated";
    let mut output = String::new();
    for character in value.chars() {
        if output.len() + character.len_utf8() + suffix.len() > max_bytes {
            break;
        }
        output.push(character);
    }
    output.push_str(suffix);
    output
}

fn is_sensitive_path(raw_path: &str) -> bool {
    let Some(filename) = Path::new(raw_path)
        .file_name()
        .and_then(|name| name.to_str())
    else {
        return false;
    };
    let filename = filename.to_ascii_lowercase();
    let sensitive_directory = Path::new(raw_path).components().any(|component| {
        matches!(
            component
                .as_os_str()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str(),
            ".git" | ".ssh" | ".aws" | ".azure"
        )
    });
    let is_env_file = filename == ".env"
        || (filename.starts_with(".env.")
            && !matches!(
                filename.as_str(),
                ".env.example" | ".env.sample" | ".env.template"
            ))
        || filename.ends_with(".env");
    is_env_file
        || sensitive_directory
        || matches!(
            filename.as_str(),
            ".npmrc"
                | ".pypirc"
                | ".netrc"
                | ".dockercfg"
                | "credentials"
                | "credentials.json"
                | "kubeconfig"
        )
        || filename.ends_with(".pem")
        || filename.ends_with(".key")
        || filename.ends_with(".p12")
        || filename.ends_with(".pfx")
        || filename == "id_rsa"
        || filename.starts_with("id_rsa.")
        || filename == "id_ed25519"
        || filename.starts_with("id_ed25519.")
}

#[cfg(test)]
mod tests {
    use super::{execute, is_sensitive_path, preview_diff, Workspace};
    use serde_json::json;
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temporary_workspace() -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "vybe-harness-tools-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temporary workspace");
        path
    }

    #[test]
    fn workspace_paths_reject_absolute_and_parent_traversal() {
        let workspace = Workspace {
            root: std::env::current_dir().expect("working directory"),
        };

        assert!(workspace.relative_path("../outside").is_err());
        assert!(workspace.relative_path("/etc/passwd").is_err());
        assert!(workspace.relative_path(".git/config").is_err());
    }

    #[test]
    fn edit_preview_contains_added_and_removed_lines() {
        let diff = preview_diff("src/main.rs", "let old = 1;\n", "let new = 2;\n");

        assert!(diff.contains("-let old = 1;"));
        assert!(diff.contains("+let new = 2;"));
    }

    #[test]
    fn credential_like_files_are_not_read_or_written_by_tools() {
        assert!(is_sensitive_path(".env"));
        assert!(is_sensitive_path("config/prod.env"));
        assert!(!is_sensitive_path(".env.example"));
    }

    #[test]
    fn write_file_does_not_change_content_without_approval() {
        let root = temporary_workspace();
        let file = root.join("src.rs");
        fs::write(&file, "before\n").expect("seed file");
        let workspace = Workspace::new(&root).expect("workspace");
        let result = execute(
            &workspace,
            "write_file",
            &json!({"path": "src.rs", "content": "after\n"}),
            |_| Ok(false),
        )
        .expect("declined tool result");

        assert!(result.contains("declined"));
        assert_eq!(fs::read_to_string(&file).expect("read file"), "before\n");
        fs::remove_dir_all(root).expect("clean temporary workspace");
    }

    #[test]
    fn write_file_applies_content_after_approval() {
        let root = temporary_workspace();
        let file = root.join("src.rs");
        fs::write(&file, "before\n").expect("seed file");
        let workspace = Workspace::new(&root).expect("workspace");
        let result = execute(
            &workspace,
            "write_file",
            &json!({"path": "src.rs", "content": "after\n"}),
            |_| Ok(true),
        )
        .expect("approved tool result");

        assert!(result.contains("Updated"));
        assert_eq!(fs::read_to_string(&file).expect("read file"), "after\n");
        fs::remove_dir_all(root).expect("clean temporary workspace");
    }
}
