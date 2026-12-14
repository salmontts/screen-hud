//! OpenAI-compatible vision chat completion with SSE streaming.
//! Works with OpenAI, OpenRouter, LM Studio, vLLM and Ollama's /v1 endpoint.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc::Sender;

use crate::config::LlmConfig;
use crate::events::StreamEvent;

#[derive(Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    cfg: LlmConfig,
    api_key: Option<String>,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
}
#[derive(Deserialize, Default)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    /// Ollama puts thinking tokens here; vLLM/DeepSeek use `reasoning_content`.
    #[serde(default, alias = "reasoning_content")]
    reasoning: Option<String>,
}

impl LlmClient {
    pub fn new(cfg: LlmConfig) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            // Total timeout also bounds the stream; generous on purpose (local models are slow).
            .timeout(Duration::from_secs(cfg.request_timeout_secs))
            .build()?;
        let api_key = cfg.resolved_api_key();
        Ok(Self { http, cfg, api_key })
    }

    /// Streams the answer into `tx`. Returns when the stream ends, errors, or the
    /// receiver is dropped (that's how cancellation propagates: the orchestrator
    /// aborts the task, the response body drops, the TCP connection closes).
    pub async fn stream_explain(&self, image_data_url: &str, tx: Sender<StreamEvent>) -> Result<()> {
        let url = format!("{}/chat/completions", self.cfg.base_url.trim_end_matches('/'));

        let mut body = json!({
            "model": self.cfg.model,
            "stream": true,
            "max_tokens": self.cfg.max_tokens,
            "temperature": self.cfg.temperature,
            "messages": [
                { "role": "system", "content": self.cfg.system_prompt.trim() },
                { "role": "user", "content": [
                    { "type": "text", "text": self.cfg.user_prompt },
                    { "type": "image_url", "image_url": { "url": image_data_url } }
                ]}
            ]
        });

        if let Some(effort) = &self.cfg.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }

        let mut req = self.http.post(&url).json(&body).header("Accept", "text/event-stream");
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            bail!("{status}: {}", text.chars().take(400).collect::<String>());
        }

        let mut events = resp.bytes_stream().eventsource();
        while let Some(ev) = events.next().await {
            let ev = ev.context("SSE stream")?;
            let data = ev.data.trim();
            if data == "[DONE]" {
                break;
            }
            if data.is_empty() {
                continue;
            }
            // Some servers interleave keep-alives / non-JSON lines; skip instead of dying.
            let Ok(chunk) = serde_json::from_str::<Chunk>(data) else { continue };
            for c in chunk.choices {
                if let Some(r) = c.delta.reasoning.filter(|t| !t.is_empty())
                    && tx.send(StreamEvent::Thinking(r.len())).await.is_err()
                {
                    return Ok(());
                }
                if let Some(text) = c.delta.content.filter(|t| !t.is_empty())
                    && tx.send(StreamEvent::Chunk(text)).await.is_err()
                {
                    return Ok(()); // receiver gone -> cancelled
                }
            }
        }
        let _ = tx.send(StreamEvent::Done).await;
        Ok(())
    }
}
