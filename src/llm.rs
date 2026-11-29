//! Client pour un serveur local compatible OpenAI (llama.cpp `llama-server`, LM Studio, Ollama…).
//! Streaming SSE + appels d'outils.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

static CALL_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Chiffres renvoyés par le serveur à la fin d'une réponse.
#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    /// Tokens de la requête (= place occupée dans le contexte)
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Vitesse de génération (tokens/s), si le serveur la donne (llama.cpp)
    pub tokens_per_sec: Option<f64>,
}

pub struct ChatResult {
    pub content: String,
    pub calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
}

/// Estimation grossière du nombre de tokens (≈ 3 caractères par token en français / code).
pub fn estimate_tokens(messages: &[ChatMessage]) -> u64 {
    let chars: usize = messages
        .iter()
        .map(|m| match m {
            ChatMessage::System(c) | ChatMessage::User(c) => c.len(),
            ChatMessage::Assistant { content, tool_calls } => {
                content.len() + tool_calls.iter().map(|t| t.name.len() + t.arguments.len() + 20).sum::<usize>()
            }
            ChatMessage::Tool { content, .. } => content.len(),
            // une image compte pour ≈ 800 tokens, pas pour la taille de son base64
            ChatMessage::UserMedia { text, images } => text.len() + images.len() * 2400,
        } + 8)
        .sum();
    (chars / 3) as u64
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ChatMessage {
    System(String),
    User(String),
    /// Message utilisateur avec images (URL data:image/...;base64,...)
    UserMedia {
        text: String,
        images: Vec<String>,
    },
    Assistant {
        content: String,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        call_id: String,
        content: String,
    },
}

impl ChatMessage {
    /// Texte d'un message utilisateur (avec ou sans images).
    pub fn user_text(&self) -> Option<&str> {
        match self {
            ChatMessage::User(t) => Some(t),
            ChatMessage::UserMedia { text, .. } => Some(text),
            _ => None,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            ChatMessage::System(c) => json!({"role": "system", "content": c}),
            ChatMessage::User(c) => json!({"role": "user", "content": c}),
            ChatMessage::UserMedia { text, images } => {
                let mut parts = vec![json!({"type": "text", "text": text})];
                for url in images {
                    parts.push(json!({"type": "image_url", "image_url": {"url": url}}));
                }
                json!({"role": "user", "content": parts})
            }
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                let mut v = json!({"role": "assistant", "content": content});
                if !tool_calls.is_empty() {
                    v["tool_calls"] = tool_calls
                        .iter()
                        .map(|t| {
                            json!({
                                "id": t.id,
                                "type": "function",
                                "function": {"name": t.name, "arguments": t.arguments}
                            })
                        })
                        .collect();
                }
                v
            }
            ChatMessage::Tool { call_id, content } => {
                json!({"role": "tool", "tool_call_id": call_id, "content": content})
            }
        }
    }
}

pub enum StreamEvent<'a> {
    Text(&'a str),
    Reasoning(&'a str),
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::blocking::Client,
    base_url: String,
    model: String,
    api_key: String,
    temperature: f32,
}

impl Client {
    pub fn new(base_url: &str, model: &str, api_key: &str, temperature: f32) -> Self {
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Option::<Duration>::None)
            .build()
            .expect("client HTTP");
        Self {
            http,
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            model: model.trim().to_string(),
            api_key: api_key.trim().to_string(),
            temperature,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path)
    }

    fn auth(&self, rb: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        if self.api_key.is_empty() {
            rb
        } else {
            rb.bearer_auth(&self.api_key)
        }
    }

    /// Liste les modèles exposés par le serveur (`GET /models`).
    pub fn list_models(&self) -> Result<Vec<String>, String> {
        let resp = self
            .auth(self.http.get(self.url("models")))
            .timeout(Duration::from_secs(10))
            .send()
            .map_err(|e| format!("Connexion impossible à {} : {e}", self.base_url))?;
        if !resp.status().is_success() {
            return Err(format!("Le serveur a répondu {}", resp.status()));
        }
        let v: Value = resp.json().map_err(|e| format!("Réponse invalide : {e}"))?;
        Ok(v["data"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| m["id"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Envoie la conversation et lit la réponse en streaming.
    /// Renvoie le texte complet et les appels d'outils demandés par le modèle.
    pub fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &Value,
        stop: &AtomicBool,
        on: &mut dyn FnMut(StreamEvent),
    ) -> Result<ChatResult, String> {
        let mut body = json!({
            "messages": messages.iter().map(|m| m.to_json()).collect::<Vec<_>>(),
            "stream": true,
            "stream_options": {"include_usage": true},
            "temperature": self.temperature,
        });
        if tools.as_array().is_some_and(|a| !a.is_empty()) {
            body["tools"] = tools.clone();
            body["tool_choice"] = json!("auto");
        }
        if !self.model.is_empty() {
            body["model"] = json!(self.model);
        }

        let resp = self
            .auth(self.http.post(self.url("chat/completions")).json(&body))
            .send()
            .map_err(|e| {
                format!(
                    "Impossible de joindre le serveur du modèle ({}). Est-il lancé ?\n{e}",
                    self.base_url
                )
            })?;
        if !resp.status().is_success() {
            let st = resp.status();
            let t = resp.text().unwrap_or_default();
            return Err(format!("Erreur du serveur ({st}) : {t}"));
        }

        let reader = BufReader::new(resp);
        let mut content = String::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut usage: Option<Usage> = None;

        for line in reader.lines() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let line = line.map_err(|e| format!("Flux interrompu : {e}"))?;
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(err) = v.get("error") {
                return Err(format!("Erreur du modèle : {err}"));
            }
            // Statistiques (dernier morceau : "usage" standard, "timings" propre à llama.cpp)
            if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                let us = usage.get_or_insert_with(Usage::default);
                us.prompt_tokens = u["prompt_tokens"].as_u64().unwrap_or(us.prompt_tokens);
                us.completion_tokens = u["completion_tokens"].as_u64().unwrap_or(us.completion_tokens);
            }
            if let Some(t) = v.get("timings").filter(|t| t.is_object()) {
                let us = usage.get_or_insert_with(Usage::default);
                if let Some(tps) = t["predicted_per_second"].as_f64() {
                    us.tokens_per_sec = Some(tps);
                }
                if us.prompt_tokens == 0 {
                    let cached = t["cache_n"].as_u64().unwrap_or(0);
                    us.prompt_tokens = t["prompt_n"].as_u64().unwrap_or(0) + cached;
                }
            }
            let Some(delta) = v["choices"][0].get("delta") else {
                continue;
            };

            if let Some(t) = delta["content"].as_str() {
                if !t.is_empty() {
                    content.push_str(t);
                    on(StreamEvent::Text(t));
                }
            }
            for key in ["reasoning_content", "reasoning"] {
                if let Some(t) = delta[key].as_str() {
                    if !t.is_empty() {
                        on(StreamEvent::Reasoning(t));
                    }
                }
            }
            if let Some(tcs) = delta["tool_calls"].as_array() {
                for tc in tcs {
                    let has_id = tc["id"].as_str().is_some_and(|s| !s.is_empty());
                    let idx = match tc["index"].as_u64() {
                        Some(i) => i as usize,
                        None if has_id || calls.is_empty() => calls.len(),
                        None => calls.len() - 1,
                    };
                    while calls.len() <= idx {
                        calls.push(ToolCall {
                            id: String::new(),
                            name: String::new(),
                            arguments: String::new(),
                        });
                    }
                    let c = &mut calls[idx];
                    if has_id {
                        c.id = tc["id"].as_str().unwrap().to_string();
                    }
                    if let Some(n) = tc["function"]["name"].as_str() {
                        c.name.push_str(n);
                    }
                    match &tc["function"]["arguments"] {
                        Value::String(a) => c.arguments.push_str(a),
                        Value::Object(_) => c.arguments = tc["function"]["arguments"].to_string(),
                        _ => {}
                    }
                }
            }
        }

        calls.retain(|c| !c.name.is_empty());
        for c in &mut calls {
            if c.id.is_empty() {
                c.id = format!("call_{}", CALL_COUNTER.fetch_add(1, Ordering::Relaxed));
            }
        }
        Ok(ChatResult { content, calls, usage })
    }

    /// Réponse complète sans outils (utilisée pour résumer la conversation).
    pub fn complete(&self, messages: &[ChatMessage], stop: &AtomicBool) -> Result<String, String> {
        let r = self.chat_stream(messages, &json!([]), stop, &mut |_| {})?;
        let text = r.content;
        // Retirer un éventuel bloc de réflexion
        Ok(match text.find("</think>") {
            Some(i) if text.trim_start().starts_with("<think>") => text[i + 8..].trim().to_string(),
            _ => text.trim().to_string(),
        })
    }
}
