use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::env;

#[derive(Clone, Copy)]
enum Provider {
    Anthropic,
    OpenAi,
}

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

impl Config {
    fn from_env() -> Result<Self> {
        let provider = match env::var("PROVIDER").as_deref() {
            Ok("openai") => Provider::OpenAi,
            _ => Provider::Anthropic,
        };
        let default_endpoint = match provider {
            Provider::Anthropic => "https://api.anthropic.com/v1/messages",
            Provider::OpenAi => "https://api.openai.com/v1/chat/completions",
        };
        Ok(Self {
            provider,
            api_key: env::var("API_KEY").context("API_KEY is not set")?,
            model: env::var("MODEL").context("MODEL is not set")?,
            endpoint: env::var("ENDPOINT").unwrap_or_else(|_| default_endpoint.into()),
        })
    }
}

pub async fn ask_stream(
    messages: &[ChatTurn],
    mut on_text: impl FnMut(&str),
) -> Result<String> {
    let cfg = Config::from_env()?;
    let client = reqwest::Client::new();
    let messages: Vec<Value> = messages
        .iter()
        .map(|message| {
            json!({
                "role": &message.role,
                "content": &message.content,
            })
        })
        .collect();

    let req = match cfg.provider {
        Provider::Anthropic => client
            .post(&cfg.endpoint)
            .header("x-api-key", &cfg.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": cfg.model,
                "max_tokens": 1024,
                "stream": true,
                "messages": messages,
            })),
        Provider::OpenAi => client
            .post(&cfg.endpoint)
            .bearer_auth(&cfg.api_key)
            .json(&json!({
                "model": cfg.model,
                "stream": true,
                "messages": messages,
            })),
    };

    let res = req.send().await?;
    let status = res.status();
    if !status.is_success() {
        bail!("{status}: {}", res.text().await?);
    }

    let mut stream = res.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut full = String::new();

    while let Some(chunk) = stream.next().await {
        buf.extend_from_slice(&chunk?);

        // proses per baris lengkap, sisanya tetap di buffer
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue; // skip "event: ..." dan baris kosong
            };
            let data = data.trim();
            if data == "[DONE]" {
                return Ok(full);
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };

            let piece = match cfg.provider {
                Provider::Anthropic => match v["type"].as_str() {
                    Some("content_block_delta") if v["delta"]["type"] == "text_delta" => {
                        v["delta"]["text"].as_str()
                    }
                    Some("error") => bail!("stream error: {v}"),
                    _ => None,
                },
                Provider::OpenAi => v["choices"][0]["delta"]["content"].as_str(),
            };

            if let Some(t) = piece {
                on_text(t);
                full.push_str(t);
            }
        }
    }
    Ok(full)
}