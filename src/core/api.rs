use crate::core::{
    settings::{Provider, Settings},
    tools::{self, EditProposal, Workspace},
};
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const MAX_TOOL_ROUNDS: usize = 6;
const MAX_TOOL_CALLS_PER_RESPONSE: usize = 8;
const MAX_TOOL_OUTPUT_PER_TURN: usize = 128 * 1024;
const SYSTEM_PROMPT: &str = "You are a coding agent working only in the user's current workspace. Inspect relevant files before proposing changes. Use list_files, read_file, and search_files to understand the code. Credential-like files are intentionally blocked. Use write_file only for necessary edits; the user must approve each diff. Never claim an edit succeeded unless the tool confirms it. There is no shell or command-execution tool.";

struct Config {
    provider: Provider,
    api_key: String,
    model: String,
    endpoint: String,
}

pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

struct ToolCall {
    id: String,
    name: String,
    arguments: Value,
}

struct ModelResponse {
    text: String,
    tool_calls: Vec<ToolCall>,
    assistant_message: Value,
}

#[derive(Default)]
struct PendingToolCall {
    id: String,
    name: String,
    arguments: String,
}

impl Config {
    fn load() -> Result<Self> {
        let settings = Settings::load()?;
        if settings.model.trim().is_empty() {
            bail!("model is not configured; set it in Settings or provide MODEL");
        }
        let endpoint = settings.endpoint().to_owned();
        Ok(Self {
            provider: settings.provider,
            api_key: Settings::api_key()?,
            model: settings.model,
            endpoint,
        })
    }
}

pub async fn ask_agent(
    turns: &[ChatTurn],
    mut on_text: impl FnMut(&str),
    mut on_activity: impl FnMut(&str),
    mut approve_edit: impl FnMut(EditProposal) -> Result<bool>,
) -> Result<String> {
    let cfg = Config::load()?;
    let client = reqwest::Client::new();
    let workspace = Workspace::current()?;
    let mut messages: Vec<Value> = turns
        .iter()
        .map(|turn| {
            json!({
                "role": &turn.role,
                "content": &turn.content,
            })
        })
        .collect();
    let mut complete = String::new();
    let mut tool_rounds = 0;
    let mut remaining_tool_output = MAX_TOOL_OUTPUT_PER_TURN;

    loop {
        let response = send_request(&cfg, &client, &messages, &mut on_text).await?;
        complete.push_str(&response.text);
        if response.tool_calls.is_empty() {
            return Ok(complete);
        }
        if response.tool_calls.len() > MAX_TOOL_CALLS_PER_RESPONSE {
            bail!("agent requested more than {MAX_TOOL_CALLS_PER_RESPONSE} tools in one response");
        }
        if tool_rounds >= MAX_TOOL_ROUNDS {
            bail!("agent reached the maximum of {MAX_TOOL_ROUNDS} tool rounds");
        }
        tool_rounds += 1;
        messages.push(response.assistant_message);

        let mut tool_results = Vec::with_capacity(response.tool_calls.len());
        for call in response.tool_calls {
            on_activity(&tool_activity(&call));
            let result = if remaining_tool_output == 0 {
                "Tool output limit reached; this tool was not executed.".to_owned()
            } else {
                let result = match tools::execute(
                    &workspace,
                    &call.name,
                    &call.arguments,
                    &mut approve_edit,
                ) {
                    Ok(result) => result,
                    Err(error) => {
                        on_activity(&format!("Tool failed: {error:#}"));
                        format!("Tool error: {error:#}")
                    }
                };
                let result = cap_tool_result(result, remaining_tool_output);
                remaining_tool_output = remaining_tool_output.saturating_sub(result.len());
                result
            };
            tool_results.push((call.id, result));
        }
        append_tool_results(cfg.provider, &mut messages, tool_results);
    }
}

fn cap_tool_result(result: String, max_bytes: usize) -> String {
    if result.len() <= max_bytes {
        return result;
    }
    let suffix = "\n... total agent tool output limit reached";
    if max_bytes <= suffix.len() {
        let mut output = String::new();
        for character in result.chars() {
            if output.len() + character.len_utf8() > max_bytes {
                break;
            }
            output.push(character);
        }
        return output;
    }
    let mut output = String::new();
    for character in result.chars() {
        if output.len() + character.len_utf8() + suffix.len() > max_bytes {
            break;
        }
        output.push(character);
    }
    output.push_str(suffix);
    output
}

fn tool_activity(call: &ToolCall) -> String {
    let action = match call.name.as_str() {
        "list_files" => "Listing files",
        "read_file" => "Reading file",
        "search_files" => "Searching workspace",
        "write_file" => "Preparing file edit",
        _ => "Running tool",
    };
    let path = call.arguments["path"]
        .as_str()
        .map(|path| {
            path.chars()
                .filter(|character| !character.is_control())
                .take(100)
                .collect::<String>()
        })
        .unwrap_or_default();
    if path.is_empty() {
        action.to_owned()
    } else {
        format!("{action}: {path}")
    }
}

fn append_tool_results(
    provider: Provider,
    messages: &mut Vec<Value>,
    results: Vec<(String, String)>,
) {
    match provider {
        Provider::Anthropic => messages.push(json!({
            "role": "user",
            "content": results
                .into_iter()
                .map(|(id, result)| json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": result,
                }))
                .collect::<Vec<_>>(),
        })),
        Provider::OpenAi => {
            messages.extend(results.into_iter().map(|(id, result)| {
                json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": result,
                })
            }));
        }
    }
}

async fn send_request<F>(
    cfg: &Config,
    client: &reqwest::Client,
    messages: &[Value],
    on_text: &mut F,
) -> Result<ModelResponse>
where
    F: FnMut(&str),
{
    let tool_definitions = tools::definitions(cfg.provider);
    let mut openai_messages = vec![json!({
        "role": "system",
        "content": SYSTEM_PROMPT,
    })];
    openai_messages.extend_from_slice(messages);
    let req = match cfg.provider {
        Provider::Anthropic => client
            .post(&cfg.endpoint)
            .header("x-api-key", &cfg.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": cfg.model,
                "max_tokens": 4096,
                "stream": true,
                "system": SYSTEM_PROMPT,
                "tools": tool_definitions,
                "messages": messages,
            })),
        Provider::OpenAi => client
            .post(&cfg.endpoint)
            .bearer_auth(&cfg.api_key)
            .json(&json!({
                "model": cfg.model,
                "stream": true,
                "tools": tool_definitions,
                "messages": openai_messages,
            })),
    };

    let response = req.send().await?;
    let status = response.status();
    if !status.is_success() {
        bail!("{status}: {}", response.text().await?);
    }

    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    let mut text = String::new();
    let mut anthropic_calls = BTreeMap::<u64, PendingToolCall>::new();
    let mut openai_calls = BTreeMap::<u64, PendingToolCall>::new();
    let mut ended = false;

    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk?);
        while let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = buffer.drain(..=position).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                ended = true;
                break;
            }
            let event: Value = serde_json::from_str(data)
                .context("provider returned invalid JSON in its event stream")?;

            match cfg.provider {
                Provider::Anthropic => {
                    process_anthropic_event(&event, &mut text, &mut anthropic_calls, on_text)?
                }
                Provider::OpenAi => {
                    process_openai_event(&event, &mut text, &mut openai_calls, on_text)
                }
            }
        }
        if ended {
            break;
        }
    }

    match cfg.provider {
        Provider::Anthropic => build_anthropic_response(text, anthropic_calls),
        Provider::OpenAi => build_openai_response(text, openai_calls),
    }
}

fn process_anthropic_event(
    event: &Value,
    text: &mut String,
    calls: &mut BTreeMap<u64, PendingToolCall>,
    on_text: &mut impl FnMut(&str),
) -> Result<()> {
    match event["type"].as_str() {
        Some("content_block_start")
            if event["content_block"]["type"].as_str() == Some("tool_use") =>
        {
            let index = event["index"].as_u64().unwrap_or_default();
            let input = &event["content_block"]["input"];
            let arguments = if input.as_object().is_some_and(|object| !object.is_empty()) {
                serde_json::to_string(input)?
            } else {
                String::new()
            };
            calls.insert(
                index,
                PendingToolCall {
                    id: event["content_block"]["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    name: event["content_block"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    arguments,
                },
            );
        }
        Some("content_block_delta") => match event["delta"]["type"].as_str() {
            Some("text_delta") => {
                if let Some(piece) = event["delta"]["text"].as_str() {
                    on_text(piece);
                    text.push_str(piece);
                }
            }
            Some("input_json_delta") => {
                let index = event["index"].as_u64().unwrap_or_default();
                if let Some(call) = calls.get_mut(&index) {
                    if let Some(partial_json) = event["delta"]["partial_json"].as_str() {
                        call.arguments.push_str(partial_json);
                    }
                }
            }
            _ => {}
        },
        Some("error") => bail!("Anthropic stream error: {event}"),
        _ => {}
    }
    Ok(())
}

fn process_openai_event(
    event: &Value,
    text: &mut String,
    calls: &mut BTreeMap<u64, PendingToolCall>,
    on_text: &mut impl FnMut(&str),
) {
    let delta = &event["choices"][0]["delta"];
    if let Some(piece) = delta["content"].as_str() {
        on_text(piece);
        text.push_str(piece);
    }
    if let Some(chunks) = delta["tool_calls"].as_array() {
        for chunk in chunks {
            let index = chunk["index"].as_u64().unwrap_or_default();
            let call = calls.entry(index).or_default();
            if let Some(id) = chunk["id"].as_str() {
                call.id.push_str(id);
            }
            if let Some(name) = chunk["function"]["name"].as_str() {
                call.name.push_str(name);
            }
            if let Some(arguments) = chunk["function"]["arguments"].as_str() {
                call.arguments.push_str(arguments);
            }
        }
    }
}

fn build_anthropic_response(
    text: String,
    calls: BTreeMap<u64, PendingToolCall>,
) -> Result<ModelResponse> {
    let tool_calls = parse_tool_calls(calls)?;
    if text.is_empty() && tool_calls.is_empty() {
        bail!("provider returned an empty response");
    }
    let mut content = Vec::new();
    if !text.is_empty() {
        content.push(json!({"type": "text", "text": text.clone()}));
    }
    for call in &tool_calls {
        content.push(json!({
            "type": "tool_use",
            "id": &call.id,
            "name": &call.name,
            "input": &call.arguments,
        }));
    }
    Ok(ModelResponse {
        text: content
            .iter()
            .find(|block| block["type"] == "text")
            .and_then(|block| block["text"].as_str())
            .unwrap_or_default()
            .to_owned(),
        tool_calls,
        assistant_message: json!({"role": "assistant", "content": content}),
    })
}

fn build_openai_response(
    text: String,
    calls: BTreeMap<u64, PendingToolCall>,
) -> Result<ModelResponse> {
    let tool_calls = parse_tool_calls(calls)?;
    if text.is_empty() && tool_calls.is_empty() {
        bail!("provider returned an empty response");
    }
    let openai_calls: Vec<Value> = tool_calls
        .iter()
        .map(|call| {
            json!({
                "id": &call.id,
                "type": "function",
                "function": {
                    "name": &call.name,
                    "arguments": call.arguments.to_string(),
                }
            })
        })
        .collect();
    let assistant_message = if openai_calls.is_empty() {
        json!({"role": "assistant", "content": text.clone()})
    } else {
        json!({
            "role": "assistant",
            "content": if text.is_empty() {
                Value::Null
            } else {
                json!(text.clone())
            },
            "tool_calls": openai_calls,
        })
    };
    Ok(ModelResponse {
        text,
        tool_calls,
        assistant_message,
    })
}

fn parse_tool_calls(calls: BTreeMap<u64, PendingToolCall>) -> Result<Vec<ToolCall>> {
    calls
        .into_values()
        .map(|call| {
            if call.id.is_empty() || call.name.is_empty() {
                bail!("model returned a tool call without an id or name");
            }
            let arguments: Value = if call.arguments.is_empty() {
                json!({})
            } else {
                serde_json::from_str(&call.arguments)
                    .with_context(|| format!("invalid arguments for tool `{}`", call.name))?
            };
            Ok(ToolCall {
                id: call.id,
                name: call.name,
                arguments,
            })
        })
        .collect()
}
