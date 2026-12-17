use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AiMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AiChatRequest {
    pub provider: String,
    pub api_key: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub messages: Vec<AiMessage>,
    #[serde(default)]
    pub proxy_url: String,
    #[serde(default)]
    pub proxy_token: String,
}

pub fn resolve_endpoint_and_model(req: &AiChatRequest) -> Result<(String, String, bool)> {
    let key = req.api_key.trim();
    if key.is_empty() {
        return Err(anyhow!("API-ключ не задан"));
    }
    let provider = req.provider.trim().to_ascii_lowercase();
    let custom_model = req.model.trim();
    let custom_url = req.base_url.trim().trim_end_matches('/');

    match provider.as_str() {
        "gemini" => {
            let model = if custom_model.is_empty() {
                "gemini-2.5-flash".to_string()
            } else {
                custom_model.to_string()
            };
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
                model, key
            );
            Ok((url, model, true))
        }
        "openai" => {
            let model = if custom_model.is_empty() {
                "gpt-4o-mini".to_string()
            } else {
                custom_model.to_string()
            };
            let base = if custom_url.is_empty() {
                "https://api.openai.com/v1"
            } else {
                custom_url
            };
            Ok((format!("{base}/chat/completions"), model, false))
        }
        "openrouter" => {
            let model = if custom_model.is_empty() {
                "google/gemini-2.5-flash".to_string()
            } else {
                custom_model.to_string()
            };
            let base = if custom_url.is_empty() {
                "https://openrouter.ai/api/v1"
            } else {
                custom_url
            };
            Ok((format!("{base}/chat/completions"), model, false))
        }
        "groq" => {
            let model = if custom_model.is_empty() {
                "llama-3.3-70b-versatile".to_string()
            } else {
                custom_model.to_string()
            };
            let base = if custom_url.is_empty() {
                "https://api.groq.com/openai/v1"
            } else {
                custom_url
            };
            Ok((format!("{base}/chat/completions"), model, false))
        }
        "deepseek" => {
            let model = if custom_model.is_empty() {
                "deepseek-chat".to_string()
            } else {
                custom_model.to_string()
            };
            let base = if custom_url.is_empty() {
                "https://api.deepseek.com"
            } else {
                custom_url
            };
            Ok((format!("{base}/chat/completions"), model, false))
        }
        "custom" => {
            if custom_url.is_empty() {
                return Err(anyhow!("Для Custom-провайдера нужно указать Base URL"));
            }
            let model = if custom_model.is_empty() {
                "gpt-4o-mini".to_string()
            } else {
                custom_model.to_string()
            };
            let url = if custom_url.ends_with("/chat/completions") {
                custom_url.to_string()
            } else {
                format!("{custom_url}/chat/completions")
            };
            Ok((url, model, false))
        }
        _ => Err(anyhow!("Неизвестный провайдер: {}", req.provider)),
    }
}

pub fn build_gemini_body(req: &AiChatRequest) -> Value {
    let contents: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = if m.role == "assistant" || m.role == "model" {
                "model"
            } else {
                "user"
            };
            json!({
                "role": role,
                "parts": [{ "text": m.content }]
            })
        })
        .collect();

    let mut body = json!({
        "contents": contents,
        "generationConfig": {
            "temperature": 0.4
        }
    });
    if !req.system_prompt.trim().is_empty() {
        body["systemInstruction"] = json!({
            "parts": [{ "text": req.system_prompt }]
        });
    }
    body
}

pub fn build_openai_body(req: &AiChatRequest, model: &str) -> Value {
    let mut messages = Vec::new();
    if !req.system_prompt.trim().is_empty() {
        messages.push(json!({
            "role": "system",
            "content": req.system_prompt
        }));
    }
    for m in &req.messages {
        let role = if m.role == "assistant" {
            "assistant"
        } else {
            "user"
        };
        messages.push(json!({
            "role": role,
            "content": m.content
        }));
    }
    json!({
        "model": model,
        "messages": messages,
        "temperature": 0.4
    })
}

pub fn parse_gemini_reply(val: &Value) -> Result<String> {
    if let Some(err_msg) = val
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
    {
        return Err(anyhow!("Gemini API: {err_msg}"));
    }
    let text = val
        .get("candidates")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();

    if text.trim().is_empty() {
        return Err(anyhow!("Пустой ответ от Gemini API"));
    }
    Ok(text)
}

pub fn parse_openai_reply(val: &Value) -> Result<String> {
    if let Some(err_msg) = val
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
    {
        return Err(anyhow!("API: {err_msg}"));
    }
    let text = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();

    if text.trim().is_empty() {
        return Err(anyhow!("Пустой ответ от API"));
    }
    Ok(text)
}

pub fn execute_ai_chat(req: &AiChatRequest) -> Result<String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Failed to create tokio runtime")?;

    let proxy_base = req.proxy_url.trim().trim_end_matches('/');
    let proxy_tok = req.proxy_token.trim();
    if !proxy_base.is_empty() && !proxy_tok.is_empty() {
        let proxy_endpoint = format!("{proxy_base}/api/v1/ai/proxy");
        let proxy_res: Result<String> = rt.block_on(async {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(65))
                .build()?;
            let resp = client
                .post(&proxy_endpoint)
                .header("Authorization", format!("Bearer {proxy_tok}"))
                .json(req)
                .send()
                .await?;
            let status = resp.status();
            let val: Value = resp
                .json()
                .await
                .with_context(|| format!("Proxy HTTP {status}: невалидный JSON"))?;
            if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                let reply = val
                    .get("reply")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                return Ok(reply);
            }
            let err_msg = val
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("Неизвестная ошибка прокси");
            Err(anyhow!("{err_msg}"))
        });
        return proxy_res;
    }

    let (url, model, is_gemini) = resolve_endpoint_and_model(req)?;
    rt.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()?;

        let mut builder = client.post(&url).header("Content-Type", "application/json");
        let body = if is_gemini {
            build_gemini_body(req)
        } else {
            builder = builder.header("Authorization", format!("Bearer {}", req.api_key.trim()));
            build_openai_body(req, &model)
        };

        let resp = builder.json(&body).send().await?;
        let status = resp.status();
        let val: Value = resp
            .json()
            .await
            .with_context(|| format!("HTTP {status}: невалидный JSON от ИИ-сервера"))?;

        if !status.is_success() {
            if is_gemini {
                parse_gemini_reply(&val)?;
            } else {
                parse_openai_reply(&val)?;
            }
            return Err(anyhow!("HTTP {status}"));
        }

        if is_gemini {
            parse_gemini_reply(&val)
        } else {
            parse_openai_reply(&val)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_all_supported_providers() {
        let base = AiChatRequest {
            provider: "gemini".into(),
            api_key: "secret".into(),
            base_url: "".into(),
            model: "".into(),
            system_prompt: "sys".into(),
            messages: vec![AiMessage {
                role: "user".into(),
                content: "hi".into(),
            }],
            proxy_url: "".into(),
            proxy_token: "".into(),
        };
        let (url, model, is_gem) = resolve_endpoint_and_model(&base).unwrap();
        assert!(is_gem);
        assert_eq!(model, "gemini-2.5-flash");
        assert!(url.contains("gemini-2.5-flash:generateContent?key=secret"));

        for (prov, expected_url, expected_model) in [
            ("openai", "https://api.openai.com/v1/chat/completions", "gpt-4o-mini"),
            ("openrouter", "https://openrouter.ai/api/v1/chat/completions", "google/gemini-2.5-flash"),
            ("groq", "https://api.groq.com/openai/v1/chat/completions", "llama-3.3-70b-versatile"),
            ("deepseek", "https://api.deepseek.com/chat/completions", "deepseek-chat"),
        ] {
            let mut r = base.clone();
            r.provider = prov.into();
            let (u, m, g) = resolve_endpoint_and_model(&r).unwrap();
            assert!(!g);
            assert_eq!(u, expected_url);
            assert_eq!(m, expected_model);
        }

        let mut custom = base.clone();
        custom.provider = "custom".into();
        custom.base_url = "https://my.proxy/v1/".into();
        custom.model = "my-model".into();
        let (u, m, g) = resolve_endpoint_and_model(&custom).unwrap();
        assert!(!g);
        assert_eq!(u, "https://my.proxy/v1/chat/completions");
        assert_eq!(m, "my-model");
    }

    #[test]
    fn parses_gemini_and_openai_replies() {
        let g = json!({
            "candidates": [{
                "content": { "parts": [{ "text": "Привет! " }, { "text": "Готово." }] }
            }]
        });
        assert_eq!(parse_gemini_reply(&g).unwrap(), "Привет! Готово.");

        let o = json!({
            "choices": [{
                "message": { "content": "Анализ завершён" }
            }]
        });
        assert_eq!(parse_openai_reply(&o).unwrap(), "Анализ завершён");

        let err = json!({ "error": { "message": "Invalid API key" } });
        assert!(parse_openai_reply(&err).unwrap_err().to_string().contains("Invalid API key"));
    }

    fn req(provider: &str, api_key: &str, base_url: &str, model: &str) -> AiChatRequest {
        AiChatRequest {
            provider: provider.into(),
            api_key: api_key.into(),
            base_url: base_url.into(),
            model: model.into(),
            system_prompt: String::new(),
            messages: Vec::new(),
            proxy_url: String::new(),
            proxy_token: String::new(),
        }
    }

    #[test]
    fn rejects_missing_api_key() {
        for key in ["", "   ", "\n\t"] {
            let r = req("openai", key, "", "");
            let err = resolve_endpoint_and_model(&r).unwrap_err();
            assert!(err.to_string().contains("API-ключ не задан"), "key={key:?}");
        }
    }

    #[test]
    fn rejects_unknown_provider() {
        let r = req("anthropic", "k", "", "");
        let err = resolve_endpoint_and_model(&r).unwrap_err();
        assert!(err.to_string().contains("anthropic"));
    }

    #[test]
    fn custom_provider_requires_base_url() {
        let r = req("custom", "k", "  ", "");
        let err = resolve_endpoint_and_model(&r).unwrap_err();
        assert!(err.to_string().contains("Base URL"));
    }

    #[test]
    fn custom_provider_keeps_existing_chat_completions_suffix() {
        let mut r = req("custom", "k", "https://x.dev/api/chat/completions", "");
        r.base_url = format!("{}/", r.base_url);
        let (url, _, _) = resolve_endpoint_and_model(&r).unwrap();
        assert_eq!(url, "https://x.dev/api/chat/completions");
        assert!(!url.ends_with("/chat/completions/chat/completions"));
    }

    #[test]
    fn provider_and_fields_are_trimmed_and_case_insensitive() {
        let mut r = req("  OPENAI  ", "  k  ", " https://proxy.example/v1/ ", " gpt-9 ");
        r.provider = format!(" {}", r.provider);
        let (url, model, _) = resolve_endpoint_and_model(&r).unwrap();
        assert_eq!(url, "https://proxy.example/v1/chat/completions");
        assert_eq!(model, "gpt-9");
    }

    #[test]
    fn gemini_url_embeds_trimmed_key_and_custom_model() {
        let r = req("gemini", " k1 ", "", " gemini-3-pro ");
        let (url, model, is_gem) = resolve_endpoint_and_model(&r).unwrap();
        assert!(is_gem);
        assert_eq!(model, "gemini-3-pro");
        assert!(url.ends_with("/models/gemini-3-pro:generateContent?key=k1"));
        assert!(!url.contains(' '));
    }

    #[test]
    fn openai_custom_base_url_trailing_slash_is_normalized() {
        let r = req("openai", "k", "https://host//", "");
        let (url, _, _) = resolve_endpoint_and_model(&r).unwrap();
        assert_eq!(url, "https://host/chat/completions");
    }

    #[test]
    fn serde_defaults_fill_optional_fields() {
        let raw = r#"{"provider":"openai","api_key":"k"}"#;
        let r: AiChatRequest = serde_json::from_str(raw).unwrap();
        assert_eq!(r.provider, "openai");
        assert_eq!(r.api_key, "k");
        assert!(r.base_url.is_empty());
        assert!(r.model.is_empty());
        assert!(r.system_prompt.is_empty());
        assert!(r.messages.is_empty());
        assert!(r.proxy_url.is_empty());
        assert!(r.proxy_token.is_empty());

        let full: AiChatRequest = serde_json::from_str(
            r#"{"provider":"p","api_key":"k","base_url":"b","model":"m","system_prompt":"s","messages":[{"role":"user","content":"c"}],"proxy_url":"pu","proxy_token":"pt"}"#,
        )
        .unwrap();
        assert_eq!(full.base_url, "b");
        assert_eq!(full.model, "m");
        assert_eq!(full.system_prompt, "s");
        assert_eq!(full.messages.len(), 1);
        assert_eq!(full.proxy_url, "pu");
        assert_eq!(full.proxy_token, "pt");
        assert_eq!(full.messages[0].role, "user");
        assert_eq!(full.messages[0].content, "c");

        // Round-trip serialization keeps AiMessage fields.
        let msg = AiMessage { role: "assistant".into(), content: "ok".into() };
        let v = serde_json::to_value(&msg).unwrap();
        assert_eq!(v, json!({"role":"assistant","content":"ok"}));
    }

    #[test]
    fn gemini_body_maps_roles_and_system_instruction() {
        let mut r = req("gemini", "k", "", "");
        r.system_prompt = "  be terse  ".into();
        r.messages = vec![
            AiMessage { role: "assistant".into(), content: "a".into() },
            AiMessage { role: "model".into(), content: "b".into() },
            AiMessage { role: "user".into(), content: "c".into() },
            AiMessage { role: "tool".into(), content: "d".into() },
        ];
        let body = build_gemini_body(&r);
        let contents = body["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 4);
        assert_eq!(contents[0]["role"], "model");
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[2]["role"], "user");
        assert_eq!(contents[3]["role"], "user");
        assert_eq!(contents[3]["parts"][0]["text"], "d");
        assert_eq!(body["generationConfig"]["temperature"], 0.4);
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "  be terse  ");
    }

    #[test]
    fn gemini_body_omits_system_instruction_when_blank() {
        let mut r = req("gemini", "k", "", "");
        r.system_prompt = "   ".into();
        let body = build_gemini_body(&r);
        assert!(body.get("systemInstruction").is_none());
    }

    #[test]
    fn openai_body_maps_roles_and_system_prompt() {
        let mut r = req("openai", "k", "", "");
        r.system_prompt = "sys".into();
        r.messages = vec![
            AiMessage { role: "assistant".into(), content: "a".into() },
            AiMessage { role: "unknown".into(), content: "b".into() },
        ];
        let body = build_openai_body(&r, "m1");
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(body["model"], "m1");
        assert_eq!(body["temperature"], 0.4);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0], json!({"role":"system","content":"sys"}));
        assert_eq!(msgs[1], json!({"role":"assistant","content":"a"}));
        assert_eq!(msgs[2], json!({"role":"user","content":"b"}));
    }

    #[test]
    fn openai_body_no_system_role_when_prompt_blank() {
        let r = req("openai", "k", "", "");
        let body = build_openai_body(&r, "m");
        assert!(body["messages"].as_array().unwrap().is_empty());
    }

    #[test]
    fn gemini_error_and_empty_reply_paths() {
        let err = json!({"error": {"message": "quota exceeded"}});
        let e = parse_gemini_reply(&err).unwrap_err();
        assert!(e.to_string().contains("Gemini API: quota exceeded"));

        let no_candidates = json!({"promptFeedback": {"blockReason": "SAFETY"}});
        assert!(parse_gemini_reply(&no_candidates).is_err());

        let empty_text = json!({"candidates":[{"content":{"parts":[{"text":"  "}]}}]});
        assert!(parse_gemini_reply(&empty_text).is_err());

        let non_string_parts = json!({"candidates":[{"content":{"parts":[{"inlineData":{"x":1}}]}}]});
        assert!(parse_gemini_reply(&non_string_parts).is_err());

        let empty_candidates = json!({"candidates": []});
        assert!(parse_gemini_reply(&empty_candidates).is_err());
    }

    #[test]
    fn openai_error_and_empty_reply_paths() {
        let err = json!({"error": {"message": "bad key"}});
        let e = parse_openai_reply(&err).unwrap_err();
        assert!(e.to_string().contains("API: bad key"));

        let empty_choices = json!({"choices": []});
        assert!(parse_openai_reply(&empty_choices).is_err());

        let null_content = json!({"choices":[{"message":{"content": null}}]});
        assert!(parse_openai_reply(&null_content).is_err());

        let blank = json!({"choices":[{"message":{"content":" \n "}}]});
        assert!(parse_openai_reply(&blank).is_err());

        // Error object without a message falls through to the empty-reply error.
        let err_no_msg = json!({"error": {"code": 401}});
        assert!(parse_openai_reply(&err_no_msg).is_err());
    }

    #[test]
    fn gemini_prefers_error_over_candidates() {
        let both = json!({
            "error": {"message": "boom"},
            "candidates": [{"content": {"parts": [{"text": "text"}]}}]
        });
        assert!(parse_gemini_reply(&both).unwrap_err().to_string().contains("boom"));
    }
}
