use std::sync::Arc;

use anyhow::{Context, ensure};
use axum::{
    Json,
    extract::FromRequestParts,
    http::{StatusCode, request::Parts},
};
use axum_extra::{
    TypedHeader,
    headers::{Authorization, authorization::Bearer},
};
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

#[derive(Clone)]
pub struct Keys {
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl Keys {
    pub fn from_env() -> anyhow::Result<Arc<Self>> {
        Self::new(&std::env::var("JWT_SECRET").context("JWT_SECRET is required")?)
    }

    pub fn new(secret: &str) -> anyhow::Result<Arc<Self>> {
        ensure!(secret.trim().len() >= 32, "JWT_SECRET must be at least 32 bytes");
        Ok(Arc::new(Self {
            encoding: EncodingKey::from_secret(secret.as_bytes())?,
            decoding: DecodingKey::from_secret(secret.as_bytes())?,
        }))
    }

    pub fn issue(&self, sub: String) -> jsonwebtoken::errors::Result<String> {
        let exp = (OffsetDateTime::now_utc() + Duration::hours(1)).unix_timestamp();
        encode(&Header::default(), &Claims { sub, exp }, &self.encoding)
    }

    pub fn verify(&self, token: &str) -> Option<Claims> {
        decode::<Claims>(token, &self.decoding, &Validation::default())
            .ok()
            .map(|t| t.claims)
            .filter(|c| !c.sub.trim().is_empty())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub exp: i64,
}

impl<S: Send + Sync> FromRequestParts<S> for Claims {
    type Rejection = (StatusCode, Json<serde_json::Value>);

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let bearer = TypedHeader::<Authorization<Bearer>>::from_request_parts(parts, state)
            .await
            .ok();
        parts
            .extensions
            .get::<Arc<Keys>>()
            .and_then(|keys| keys.verify(bearer.as_ref()?.token()))
            .ok_or_else(|| {
                (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error":"Invalid token"})))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::Keys;
    use jsonwebtoken::{Algorithm, decode_header};

    #[test]
    fn hs256_tokens_verify_only_with_the_shared_secret() {
        let secret = "a".repeat(32);
        let issuer = Keys::new(&secret).unwrap();
        let verifier = Keys::new(&secret).unwrap();
        let other = Keys::new(&"b".repeat(32)).unwrap();
        let token = issuer.issue("alice".into()).unwrap();

        assert_eq!(decode_header(&token).unwrap().alg, Algorithm::HS256);
        assert_eq!(verifier.verify(&token).unwrap().sub, "alice");
        assert!(other.verify(&token).is_none());
    }
}
