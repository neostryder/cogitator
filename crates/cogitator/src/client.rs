//! A small client for the gateway, used by the CLI and the MCP server so they stay thin clients of the one API.

use anyhow::{Context, Result, bail};
use serde_json::Value;

pub struct Gateway {
    base: String,
    key: String,
    http: reqwest::Client,
}

impl Gateway {
    /// `listen` is the address from the config; the key comes from `COGITATOR_KEY` or the file named by `COGITATOR_KEY_FILE`.
    pub fn from_env(listen: &str) -> Result<Self> {
        let key = match std::env::var("COGITATOR_KEY") {
            Ok(k) if !k.trim().is_empty() => k.trim().to_string(),
            _ => {
                let file = std::env::var("COGITATOR_KEY_FILE").context("set COGITATOR_KEY or COGITATOR_KEY_FILE")?;
                std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?.trim().to_string()
            }
        };
        let base = std::env::var("COGITATOR_URL").unwrap_or_else(|_| {
            let host = listen.replacen("0.0.0.0", "127.0.0.1", 1).replacen("[::]", "127.0.0.1", 1);
            format!("http://{host}")
        });
        let http = reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(900)).build()?;
        Ok(Self { base, key, http })
    }

    pub fn new(base: &str, key: &str) -> Result<Self> {
        let http = reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(900)).build()?;
        Ok(Self { base: base.trim_end_matches('/').to_string(), key: key.to_string(), http })
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.finish(self.http.get(format!("{}{path}", self.base)).bearer_auth(&self.key)).await
    }

    /// A file the gateway serves (a finished media job's output), with its content type.
    pub async fn get_bytes(&self, path: &str) -> Result<(Vec<u8>, String)> {
        let resp = self.http.get(format!("{}{path}", self.base)).bearer_auth(&self.key).send().await.context("the Cogitator gateway did not answer")?;
        let status = resp.status();
        let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            bail!("{status}: could not fetch {path}");
        }
        Ok((bytes.to_vec(), content_type))
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.finish(self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.key).json(body)).await
    }

    /// A POST whose answer is a file (generated speech), with its content type.
    pub async fn post_bytes(&self, path: &str, body: &Value) -> Result<(Vec<u8>, String)> {
        let resp = self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.key).json(body).send().await.context("the Cogitator gateway did not answer")?;
        let status = resp.status();
        let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            bail!("{status}: {}", String::from_utf8_lossy(&bytes).chars().take(300).collect::<String>());
        }
        Ok((bytes.to_vec(), content_type))
    }

    pub async fn post_form(&self, path: &str, form: reqwest::multipart::Form) -> Result<Value> {
        self.finish(self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.key).multipart(form)).await
    }

    async fn finish(&self, req: reqwest::RequestBuilder) -> Result<Value> {
        let resp = req.send().await.context("the Cogitator gateway did not answer")?;
        let status = resp.status();
        let served_by = resp.headers().get("x-cogitator-model").and_then(|v| v.to_str().ok()).map(String::from);
        let text = resp.text().await?;
        let mut value: Value = serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.clone()));
        if !status.is_success() {
            let why = value["error"]["message"].as_str().unwrap_or(&text);
            let code = value["error"]["code"].as_str().unwrap_or("error");
            bail!("{status} {code}: {why}");
        }
        if let (Some(m), Some(obj)) = (served_by, value.as_object_mut()) {
            obj.insert("x_cogitator_model".into(), Value::String(m));
        }
        Ok(value)
    }
}
