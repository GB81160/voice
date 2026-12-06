//! Client HTTP du `llama-server` local (API compatible `OpenAI`).
//!
//! Voice : le client hérité pour les fournisseurs de post-traitement dans le cloud
//! (clés d'API, format Anthropic, listes de modèles) a disparu. Ce client ne parle
//! qu'au serveur que `LlmManager` a lancé sur 127.0.0.1 et refuse tout autre hôte.
//! Le texte dicté est envoyé dans le corps de la requête et n'est jamais journalisé.

use crate::voice::llm::prompt::{ChatMessage, TEMPERATURE};
use crate::voice::llm::LlmError;
use serde::Deserialize;
use std::time::Duration;

/// Se connecter à un serveur sur cette machine est immédiat ou impossible.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// Une sonde de santé plus longue que ceci signifie que le serveur est bloqué.
const HEALTH_TIMEOUT: Duration = Duration::from_millis(500);

/// Client d'une instance de `llama-server`.
#[derive(Clone, Debug)]
pub struct LocalClient {
    http: reqwest::Client,
    base_url: String,
}

impl LocalClient {
    /// Un client pour `base_url`, qui doit être une adresse de bouclage.
    ///
    /// # Errors
    /// Quand `base_url` n'est pas sur cette machine ou que le client HTTP ne peut pas
    /// être construit.
    pub fn new(base_url: &str) -> Result<Self, LlmError> {
        if !is_loopback(base_url) {
            return Err(LlmError::NotLoopback);
        }
        // Pas de proxy : un proxy système verrait sinon les requêtes en bouclage.
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| LlmError::Http(e.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }

    /// Indique si le serveur a chargé son modèle et accepte les requêtes
    /// (`GET /health` répond 200 ; 503 pendant le chargement).
    pub async fn is_healthy(&self) -> bool {
        let url = format!("{}/health", self.base_url);
        match self.http.get(url).timeout(HEALTH_TIMEOUT).send().await {
            Ok(response) => response.status().is_success(),
            Err(_) => false,
        }
    }

    /// Envoie une complétion de chat et renvoie le texte de l'assistant.
    ///
    /// # Errors
    /// En cas d'échec de transport, de statut d'erreur, de réponse tronquée ou vide.
    pub async fn chat(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
    ) -> Result<String, LlmError> {
        let url = format!("{}/v1/chat/completions", self.base_url);
        let response = self
            .http
            .post(url)
            .json(&request_body(messages, max_tokens))
            .send()
            .await
            .map_err(|e| LlmError::Http(e.without_url().to_string()))?;
        let status = response.status();
        if !status.is_success() {
            // Le corps peut citer le prompt : seul le statut est conservé.
            return Err(LlmError::Http(format!("statut HTTP {status}")));
        }
        let body = response
            .text()
            .await
            .map_err(|e| LlmError::Http(e.without_url().to_string()))?;
        parse_response(&body)
    }
}

/// Corps d'une requête de complétion de chat : température basse, pas de
/// raisonnement, pas de streaming, et le préfixe du prompt gardé dans le cache du serveur.
#[must_use]
pub fn request_body(messages: &[ChatMessage], max_tokens: u32) -> serde_json::Value {
    serde_json::json!({
        "messages": messages,
        "temperature": TEMPERATURE,
        "max_tokens": max_tokens,
        "stream": false,
        "cache_prompt": true,
        "chat_template_kwargs": { "enable_thinking": false },
    })
}

#[derive(Deserialize)]
struct CompletionResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: Option<String>,
}

/// Le texte de l'assistant tiré d'une réponse de complétion.
///
/// # Errors
/// Quand le corps n'est pas une complétion, a été coupé à la limite de tokens, ou
/// ne contient aucun texte.
pub fn parse_response(body: &str) -> Result<String, LlmError> {
    let response: CompletionResponse =
        serde_json::from_str(body).map_err(|_| LlmError::BadResponse)?;
    let choice = response.choices.into_iter().next().ok_or(LlmError::Empty)?;
    // Coller une réponse coupée ferait disparaître sans bruit la fin de la dictée.
    if choice.finish_reason.as_deref() == Some("length") {
        return Err(LlmError::Truncated);
    }
    match choice.message.content {
        Some(content) if !content.trim().is_empty() => Ok(content),
        _ => Err(LlmError::Empty),
    }
}

/// Indique si `url` désigne cette machine.
#[must_use]
pub fn is_loopback(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn messages() -> Vec<ChatMessage> {
        crate::voice::llm::prompt::command_messages("écris bonjour", None, &[])
    }

    #[test]
    fn only_loopback_urls_are_accepted() {
        assert!(is_loopback("http://127.0.0.1:8080"));
        assert!(is_loopback("http://[::1]:8080"));
        assert!(is_loopback("http://localhost:1"));
        assert!(!is_loopback("http://192.168.1.2:8080"));
        assert!(!is_loopback("https://api.openai.com/v1"));
        assert!(!is_loopback("http://127.0.0.1.example.com"));
        assert!(!is_loopback("pas une url"));
        assert!(matches!(
            LocalClient::new("https://api.openai.com"),
            Err(LlmError::NotLoopback)
        ));
    }

    #[test]
    fn the_request_turns_reasoning_off_at_low_temperature() {
        let body = request_body(&messages(), 128);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["stream"], false);
        assert_eq!(body["max_tokens"], 128);
        let temperature = body["temperature"].as_f64().unwrap();
        assert!((temperature - 0.1).abs() < 1e-6);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
    }

    #[test]
    fn a_completion_is_parsed() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"Bonjour."},"finish_reason":"stop"}]}"#;
        assert_eq!(parse_response(body).unwrap(), "Bonjour.");
    }

    #[test]
    fn truncated_empty_and_malformed_answers_are_errors() {
        let cut = r#"{"choices":[{"message":{"content":"Bonj"},"finish_reason":"length"}]}"#;
        assert!(matches!(parse_response(cut), Err(LlmError::Truncated)));
        let blank = r#"{"choices":[{"message":{"content":"  "},"finish_reason":"stop"}]}"#;
        assert!(matches!(parse_response(blank), Err(LlmError::Empty)));
        assert!(matches!(
            parse_response(r#"{"choices":[]}"#),
            Err(LlmError::Empty)
        ));
        assert!(matches!(
            parse_response("<html>"),
            Err(LlmError::BadResponse)
        ));
    }

    /// Répond à une requête HTTP avec `status` et `body`.
    fn serve_once(status: &'static str, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 16384];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        format!("http://{address}")
    }

    #[test]
    fn a_chat_round_trip_returns_the_text() {
        let url = serve_once(
            "200 OK",
            r#"{"choices":[{"message":{"content":"Salut."},"finish_reason":"stop"}]}"#,
        );
        let client = LocalClient::new(&url).unwrap();
        let text = tauri::async_runtime::block_on(client.chat(&messages(), 64)).unwrap();
        assert_eq!(text, "Salut.");
    }

    #[test]
    fn an_error_status_does_not_leak_the_body() {
        let url = serve_once("500 Internal Server Error", r#"{"error":"texte dicté"}"#);
        let client = LocalClient::new(&url).unwrap();
        let error = tauri::async_runtime::block_on(client.chat(&messages(), 64)).unwrap_err();
        assert!(!error.to_string().contains("texte dicté"));
    }

    #[test]
    fn health_follows_the_status_code() {
        let ok = LocalClient::new(&serve_once("200 OK", r#"{"status":"ok"}"#)).unwrap();
        assert!(tauri::async_runtime::block_on(ok.is_healthy()));
        let loading =
            LocalClient::new(&serve_once("503 Service Unavailable", r#"{"error":{}}"#)).unwrap();
        assert!(!tauri::async_runtime::block_on(loading.is_healthy()));
        // Rien n'écoute sur le port 1.
        let closed = LocalClient::new("http://127.0.0.1:1").unwrap();
        assert!(!tauri::async_runtime::block_on(closed.is_healthy()));
    }
}
