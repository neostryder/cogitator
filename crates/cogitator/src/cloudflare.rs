use cogitator_core::config::CloudflareConfig;
use reqwest::{Client, StatusCode, header};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

type ResultFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, TokenError>> + Send + 'a>>;

pub trait ServiceTokens: Send + Sync {
    fn create<'a>(&'a self, name: &'a str) -> ResultFuture<'a, MintedToken>;
    fn delete<'a>(&'a self, id: &'a str) -> ResultFuture<'a, ()>;
}

#[derive(Deserialize)]
pub struct MintedToken {
    pub id: String,
    #[serde(flatten)]
    pub access: TokenAccess,
}

#[derive(Deserialize, Serialize)]
pub struct TokenAccess {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Debug, thiserror::Error)]
#[error("Cloudflare service token operation failed")]
pub struct TokenError;

pub struct Cloudflare {
    endpoint: String,
    authorization: header::HeaderValue,
    client: Client,
}

#[derive(Deserialize)]
struct Envelope<T> {
    success: bool,
    result: Option<T>,
}

impl Cloudflare {
    pub fn new(config: &CloudflareConfig) -> Result<Self, TokenError> {
        let account = &config.account_id;
        if account.len() != 32 || !account.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(TokenError);
        }
        let token = match (&config.api_token_env, &config.api_token_file) {
            (Some(name), None) => std::env::var(name).map_err(|_| TokenError)?,
            (None, Some(path)) => std::fs::read_to_string(path).map_err(|_| TokenError)?,
            _ => return Err(TokenError),
        };
        if token.trim().is_empty() {
            return Err(TokenError);
        }
        let mut authorization = header::HeaderValue::from_str(&format!("Bearer {}", token.trim()))
            .map_err(|_| TokenError)?;
        authorization.set_sensitive(true);
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| TokenError)?;
        Ok(Self {
            endpoint: format!(
                "https://api.cloudflare.com/client/v4/accounts/{account}/access/service_tokens"
            ),
            authorization,
            client,
        })
    }
}

impl ServiceTokens for Cloudflare {
    fn create<'a>(&'a self, name: &'a str) -> ResultFuture<'a, MintedToken> {
        Box::pin(async move {
            let response = self
                .client
                .post(&self.endpoint)
                .header(header::AUTHORIZATION, self.authorization.clone())
                .json(&serde_json::json!({"name": name}))
                .send()
                .await
                .map_err(|_| TokenError)?;
            let body: Envelope<MintedToken> = response
                .error_for_status()
                .map_err(|_| TokenError)?
                .json()
                .await
                .map_err(|_| TokenError)?;
            body.result
                .filter(|token| {
                    body.success
                        && !token.id.is_empty()
                        && !token.access.client_id.is_empty()
                        && !token.access.client_secret.is_empty()
                })
                .ok_or(TokenError)
        })
    }

    fn delete<'a>(&'a self, id: &'a str) -> ResultFuture<'a, ()> {
        Box::pin(async move {
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                return Err(TokenError);
            }
            let response = self
                .client
                .delete(format!("{}/{id}", self.endpoint))
                .header(header::AUTHORIZATION, self.authorization.clone())
                .send()
                .await
                .map_err(|_| TokenError)?;
            if response.status() == StatusCode::NOT_FOUND {
                return Ok(());
            }
            let body: Envelope<serde_json::Value> = response
                .error_for_status()
                .map_err(|_| TokenError)?
                .json()
                .await
                .map_err(|_| TokenError)?;
            body.success.then_some(()).ok_or(TokenError)
        })
    }
}
