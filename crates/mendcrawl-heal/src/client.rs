use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::json;

const ANTHROPIC_API_URL: &str = "https://api.anthropic.com/v1/messages";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MODEL: &str = "claude-sonnet-5";

/// Default cost estimate, in USD per million tokens. These are placeholders,
/// not a pricing guarantee — override with `MENDCRAWL_LLM_INPUT_COST_PER_1M`
/// / `MENDCRAWL_LLM_OUTPUT_COST_PER_1M` to match your actual plan, since
/// list prices change and vary by model.
const DEFAULT_INPUT_COST_PER_1M_USD: f64 = 3.0;
const DEFAULT_OUTPUT_COST_PER_1M_USD: f64 = 15.0;

/// Thin client for the Claude Messages API, used only to propose selector
/// repairs — never for the extraction itself. Cheap to clone: `reqwest::Client`
/// is itself a handle around a shared connection pool.
#[derive(Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    api_key: String,
    model: String,
}

/// The text of an LLM response plus its token usage, so callers can track
/// spend without a second API round-trip.
#[derive(Debug, Clone)]
pub struct Completion {
    pub text: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

impl Completion {
    /// Rough cost estimate for this single completion, in USD. Uses
    /// `MENDCRAWL_LLM_INPUT_COST_PER_1M` / `MENDCRAWL_LLM_OUTPUT_COST_PER_1M`
    /// if set, otherwise a placeholder default — see the constants above.
    pub fn estimated_cost_usd(&self) -> f64 {
        let input_rate = env_f64(
            "MENDCRAWL_LLM_INPUT_COST_PER_1M",
            DEFAULT_INPUT_COST_PER_1M_USD,
        );
        let output_rate = env_f64(
            "MENDCRAWL_LLM_OUTPUT_COST_PER_1M",
            DEFAULT_OUTPUT_COST_PER_1M_USD,
        );
        (self.input_tokens as f64 / 1_000_000.0) * input_rate
            + (self.output_tokens as f64 / 1_000_000.0) * output_rate
    }
}

fn env_f64(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[derive(Deserialize)]
struct MessagesResponse {
    content: Vec<ContentBlock>,
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    input_tokens: u32,
    #[serde(default)]
    output_tokens: u32,
}

impl LlmClient {
    /// Builds a client reading `ANTHROPIC_API_KEY` from the environment.
    /// Never hardcode the key — this is the only place it should be read.
    pub fn from_env() -> Result<Self> {
        let api_key = std::env::var("ANTHROPIC_API_KEY")
            .context("ANTHROPIC_API_KEY environment variable is not set")?;
        Ok(Self {
            http: reqwest::Client::new(),
            api_key,
            model: std::env::var("MENDCRAWL_LLM_MODEL")
                .unwrap_or_else(|_| DEFAULT_MODEL.to_string()),
        })
    }

    /// Sends `prompt` as a single user message and returns the response text
    /// along with its token usage.
    pub async fn complete(&self, prompt: &str) -> Result<Completion> {
        let body = json!({
            "model": self.model,
            "max_tokens": 1024,
            "messages": [
                { "role": "user", "content": prompt }
            ]
        });

        let resp = self
            .http
            .post(ANTHROPIC_API_URL)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .context("request to Anthropic API failed")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("Anthropic API returned {status}: {text}");
        }

        let parsed: MessagesResponse = resp
            .json()
            .await
            .context("failed to parse Anthropic response")?;
        let text = parsed
            .content
            .into_iter()
            .map(|b| b.text)
            .collect::<Vec<_>>()
            .join("");

        Ok(Completion {
            text,
            input_tokens: parsed.usage.input_tokens,
            output_tokens: parsed.usage.output_tokens,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_cost_from_default_rates() {
        std::env::remove_var("MENDCRAWL_LLM_INPUT_COST_PER_1M");
        std::env::remove_var("MENDCRAWL_LLM_OUTPUT_COST_PER_1M");
        let completion = Completion {
            text: String::new(),
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
        };
        let cost = completion.estimated_cost_usd();
        assert!(
            (cost - (DEFAULT_INPUT_COST_PER_1M_USD + DEFAULT_OUTPUT_COST_PER_1M_USD)).abs() < 1e-9
        );
    }
}
