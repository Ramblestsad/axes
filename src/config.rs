use anyhow::Context;

/// Postgre Config
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostgreConfig {
    pub write_url: String,
    pub read_url: String,
}

/// Redis Config
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedisConfig {
    pub url: String,
}

/// App Config
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppConfig {
    pub pg: PostgreConfig,
    pub redis: RedisConfig,
}

impl AppConfig {
    pub fn new() -> anyhow::Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    fn from_lookup<F>(lookup: F) -> anyhow::Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let write_url = lookup("DATABASE_WRITE_URL").context("DATABASE_WRITE_URL is not set")?;
        let read_url = lookup("DATABASE_READ_URL").context("DATABASE_READ_URL is not set")?;
        let redis_url = lookup("REDIS_URL").context("REDIS_URL is not set")?;

        Ok(Self {
            pg: PostgreConfig { write_url, read_url },
            redis: RedisConfig { url: redis_url },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::AppConfig;

    #[test]
    fn app_config_keeps_read_and_write_databases_separate() {
        let cfg = AppConfig::from_lookup(|key| match key {
            "DATABASE_WRITE_URL" => Some("postgresql://writer:5432/axes".to_string()),
            "DATABASE_READ_URL" => Some("postgresql://reader:5433/axes".to_string()),
            "REDIS_URL" => Some("redis://127.0.0.1:6379".to_string()),
            _ => None,
        })
        .expect("required values should load");

        assert_eq!(cfg.pg.write_url, "postgresql://writer:5432/axes");
        assert_eq!(cfg.pg.read_url, "postgresql://reader:5433/axes");
    }
}
