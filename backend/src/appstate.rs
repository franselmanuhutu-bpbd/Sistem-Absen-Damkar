use std::collections::HashMap;
use std::sync::Arc;
use sqlx::PgPool;
use tokio::sync::Mutex;

use crate::{config::Config, services::MiniRedisService};

#[derive(Clone)]
pub struct Appstate {
    pub pool: PgPool,
    pub config: Config,
    pub redis: Option<Arc<MiniRedisService>>,
    pub login_attempts: Arc<Mutex<HashMap<String, Vec<f64>>>>,
}

impl Appstate {
    pub fn new(pool: PgPool, config: Config, redis: Option<Arc<MiniRedisService>>) -> Self {
        Self {
            pool,
            config,
            redis,
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn invalidate_cache(&self, namespaces: &[&str]) {
        if let Some(ref redis) = self.redis {
            redis.invalidate_namespaces(namespaces).await;
        }
    }
}
