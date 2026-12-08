//! Minimal blocking client for the Ollama HTTP API. Every call runs on a worker thread.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub type Res<T> = Result<T, String>;

#[derive(Clone, Debug, Default)]
pub struct ModelInfo {
    pub name: String,
    pub size: u64,
    pub family: String,
    pub params: String,
    pub quant: String,
}

#[derive(Clone, Debug, Default)]
pub struct Loaded {
    pub name: String,
    pub size: u64,
    pub size_vram: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ShowInfo {
    pub capabilities: Vec<String>,
    pub context_length: u64,
    pub parameters: String,
}

impl ShowInfo {
    pub fn has(&self, cap: &str) -> bool {
        self.capabilities.iter().any(|c| c == cap)
    }
}

#[derive(Clone)]
pub struct Client {
    base: String,
    agent: ureq::Agent,
}

fn map_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v["error"].as_str().map(String::from))
                .unwrap_or(body);
            format!("Ollama error {code}: {msg}")
        }
        ureq::Error::Transport(t) => format!("Cannot reach Ollama: {t}"),
    }
}

pub fn gb(bytes: u64) -> String {
    let g = bytes as f64 / 1_073_741_824.0;
    if g >= 1.0 {
        format!("{g:.1} GB")
    } else {
        format!("{:.0} MB", bytes as f64 / 1_048_576.0)
    }
}

impl Client {
    pub fn new(base: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .build();
        Self { base: base.trim_end_matches('/').to_string(), agent }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn get_json(&self, path: &str) -> Res<Value> {
        self.agent
            .get(&self.url(path))
            .timeout(Duration::from_secs(10))
            .call()
            .map_err(map_err)?
            .into_json()
            .map_err(|e| e.to_string())
    }

    fn post_json(&self, path: &str, body: &Value, timeout: Duration) -> Res<Value> {
        self.agent
            .post(&self.url(path))
            .timeout(timeout)
            .send_json(body)
            .map_err(map_err)?
            .into_json()
            .map_err(|e| e.to_string())
    }

    pub fn version(&self) -> Res<String> {
        let v = self.get_json("/api/version")?;
        Ok(v["version"].as_str().unwrap_or("?").to_string())
    }

    pub fn tags(&self) -> Res<Vec<ModelInfo>> {
        let v = self.get_json("/api/tags")?;
        let mut out: Vec<ModelInfo> = v["models"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| ModelInfo {
                        name: m["name"].as_str().unwrap_or("").to_string(),
                        size: m["size"].as_u64().unwrap_or(0),
                        family: m["details"]["family"].as_str().unwrap_or("").to_string(),
                        params: m["details"]["parameter_size"].as_str().unwrap_or("").to_string(),
                        quant: m["details"]["quantization_level"].as_str().unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub fn ps(&self) -> Res<Vec<Loaded>> {
        let v = self.get_json("/api/ps")?;
        Ok(v["models"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| Loaded {
                        name: m["name"].as_str().unwrap_or("").to_string(),
                        size: m["size"].as_u64().unwrap_or(0),
                        size_vram: m["size_vram"].as_u64().unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn show(&self, model: &str) -> Res<ShowInfo> {
        let v = self.post_json("/api/show", &json!({ "model": model }), Duration::from_secs(15))?;
        let capabilities = v["capabilities"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let context_length = v["model_info"]
            .as_object()
            .and_then(|o| {
                o.iter()
                    .find(|(k, _)| k.ends_with(".context_length"))
                    .and_then(|(_, v)| v.as_u64())
            })
            .unwrap_or(0);
        Ok(ShowInfo {
            capabilities,
            context_length,
            parameters: v["parameters"].as_str().unwrap_or("").to_string(),
        })
    }

    /// Asks Ollama to drop the model from memory right away.
    pub fn unload(&self, model: &str) -> Res<()> {
        self.post_json(
            "/api/generate",
            &json!({ "model": model, "keep_alive": 0 }),
            Duration::from_secs(30),
        )
        .map(|_| ())
    }

    pub fn delete(&self, model: &str) -> Res<()> {
        self.agent
            .delete(&self.url("/api/delete"))
            .timeout(Duration::from_secs(30))
            .send_json(json!({ "model": model }))
            .map_err(map_err)?;
        Ok(())
    }

    /// Streams pull progress as (status, completed, total).
    pub fn pull(
        &self,
        model: &str,
        cancel: &AtomicBool,
        mut on: impl FnMut(&str, u64, u64),
    ) -> Res<()> {
        let resp = self
            .agent
            .post(&self.url("/api/pull"))
            .send_json(json!({ "model": model, "stream": true }))
            .map_err(map_err)?;
        for line in BufReader::new(resp.into_reader()).lines() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Pull cancelled".into());
            }
            let line = line.map_err(|e| format!("Pull interrupted: {e}"))?;
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            if let Some(e) = v["error"].as_str() {
                return Err(e.to_string());
            }
            on(
                v["status"].as_str().unwrap_or(""),
                v["completed"].as_u64().unwrap_or(0),
                v["total"].as_u64().unwrap_or(0),
            );
        }
        Ok(())
    }

    /// Streams `/api/chat`, calling `on` for every NDJSON chunk. Dropping the
    /// connection on cancel makes Ollama stop generating.
    pub fn chat_stream(
        &self,
        body: &Value,
        cancel: &AtomicBool,
        mut on: impl FnMut(&Value),
    ) -> Res<()> {
        let resp = self
            .agent
            .post(&self.url("/api/chat"))
            .send_json(body)
            .map_err(map_err)?;
        for line in BufReader::new(resp.into_reader()).lines() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let line = line.map_err(|e| format!("Stream interrupted: {e}"))?;
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            if let Some(e) = v["error"].as_str() {
                return Err(format!("Ollama: {e}"));
            }
            on(&v);
            if v["done"].as_bool() == Some(true) {
                break;
            }
        }
        Ok(())
    }

    pub fn chat_once(&self, body: &Value) -> Res<String> {
        let v = self.post_json("/api/chat", body, Duration::from_secs(600))?;
        Ok(v["message"]["content"].as_str().unwrap_or("").trim().to_string())
    }
}
