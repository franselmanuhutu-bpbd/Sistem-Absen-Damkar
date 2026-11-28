use std::env;
use std::fs;
use std::io::Cursor;
use std::path::Path;

pub const STATUSES: [&str; 6] = ["HDR", "OFF", "SKT", "TK", "IZN", "DL"];

pub const ALLOWED_ROLES: [&str; 6] = [
    "admin", "operator", "viewer", "komandan", "kasubid", "staff",
];

pub const KASUBID_POSITIONS: [(&str, &str); 2] =
    [("KASUBID1", "Kasubid 1"), ("KASUBID2", "Kasubid 2")];

pub const DEFAULT_ALLOWED_ORIGINS: [&str; 7] = [
    "http://localhost:3000",
    "http://bpbdmimika.id",
    "https://bpbdmimika.id",
    "https://sistem-absen-damkar.vercel.app",
    "http://tauri.localhost",
    "https://tauri.localhost",
    "tauri://localhost",
];

pub fn status_label(code: &str) -> &'static str {
    match code {
        "HDR" => "Hadir",
        "OFF" => "Off",
        "SKT" => "Sakit",
        "TK" => "Tanpa Keterangan",
        "IZN" => "Izin",
        "DL" => "Dinas Luar",
        _ => "-",
    }
}

pub fn status_hex(code: &str) -> &'static str {
    match code {
        "HDR" => "16A34A",
        "OFF" => "64748B",
        "SKT" => "2563EB",
        "TK" => "DC2626",
        "IZN" => "D97706",
        "DL" => "9333EA",
        _ => "FFFFFF",
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub database_url: String,
    pub jwt_secret: String,
    pub mini_redis_enabled: bool,
    pub backup_dir: String,
    pub vapid_public_key: String,
    pub vapid_private_key: String,
    pub vapid_claim_email: String,
    pub cache_ttl_dashboard: u64,
    pub cache_ttl_org_structure: u64,
    pub cache_ttl_calendar: u64,
    pub cache_ttl_recap: u64,
    pub cache_ttl_roster: u64,
    pub allowed_origins: Vec<String>,
}

fn clean_val(v: String) -> String {
    let trimmed = v.trim().trim_matches('"').trim_matches('\'').trim();
    let without_comment = if let Some(idx) = trimmed.find('#') {
        trimmed[..idx].trim()
    } else {
        trimmed
    };
    without_comment.to_string()
}

pub(crate) fn get_clean_env(key: &str) -> Option<String> {
    env::var(key).ok().map(clean_val).filter(|s| !s.is_empty())
}

fn load_env_file(path: &Path) -> Result<(), String> {
    let content = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let mut normalized = String::with_capacity(content.len());

    for line in content.lines() {
        normalized.push_str(line);
        normalized.push('\n');
    }

    dotenvy::from_read(Cursor::new(normalized)).map_err(|error| error.to_string())
}

impl Config {
    pub fn load() -> Self {
        for candidate in &["../.env", ".env"] {
            let path = Path::new(candidate);
            if path.exists() {
                if let Err(error) = load_env_file(path) {
                    tracing::warn!("Failed to load env file {}: {error}", path.display());
                }
            }
        }

        let database_url = Self::resolve_database_url();
        let port = get_clean_env("PORT")
            .and_then(|p| p.parse().ok())
            .unwrap_or(8000);
        let jwt_secret = get_clean_env("JWT_SECRET").unwrap_or_else(|| {
            "default-secret-key-bpbd-mimika-replace-in-production".to_string()
        });
        let mini_redis_enabled = get_clean_env("MINI_REDIS_ENABLED")
            .map(|v| !matches!(v.to_lowercase().as_str(), "false" | "0" | "no"))
            .unwrap_or(true);
        let backup_dir = get_clean_env("BACKUP_DIR").unwrap_or_else(|| "./backups".to_string());

        let vapid_public_key = get_clean_env("VAPID_PUBLIC_KEY").unwrap_or_else(|| {
            "BOqmEeXmOiAZZQHYR015T2DClxPb6HDHqD-ZRenoLxwhYgWrwKS9MzCOAbLJGRNwFp-t0HzTaotkwyEYS_yA9M8".to_string()
        });
        let vapid_private_key = get_clean_env("VAPID_PRIVATE_KEY")
            .unwrap_or_else(|| "ziQlouKeqqHfwbkhlJNQkyT_OMMDwO9o3p7J-_dT5NI".to_string());
        let vapid_claim_email = get_clean_env("VAPID_CLAIM_EMAIL")
            .unwrap_or_else(|| "mailto:fransel.manuhutu@gmail.com".to_string());

        let cache_ttl_dashboard = get_clean_env("CACHE_TTL_DASHBOARD")
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        let cache_ttl_org_structure = get_clean_env("CACHE_TTL_ORG_STRUCTURE")
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);
        let cache_ttl_calendar = get_clean_env("CACHE_TTL_CALENDAR")
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);
        let cache_ttl_recap = get_clean_env("CACHE_TTL_RECAP")
            .and_then(|v| v.parse().ok())
            .unwrap_or(180);
        let cache_ttl_roster = get_clean_env("CACHE_TTL_ROSTER")
            .and_then(|v| v.parse().ok())
            .unwrap_or(120);

        let allowed_origins = get_clean_env("CORS_ALLOWED_ORIGINS")
            .map(|raw| {
                raw.split(',')
                    .map(|item| item.trim().trim_end_matches('/').to_string())
                    .filter(|item| !item.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|list| !list.is_empty())
            .unwrap_or_else(|| {
                DEFAULT_ALLOWED_ORIGINS
                    .iter()
                    .map(|origin| (*origin).to_string())
                    .collect()
            });

        Self {
            port,
            database_url,
            jwt_secret,
            mini_redis_enabled,
            backup_dir,
            vapid_public_key,
            vapid_private_key,
            vapid_claim_email,
            cache_ttl_dashboard,
            cache_ttl_org_structure,
            cache_ttl_calendar,
            cache_ttl_recap,
            cache_ttl_roster,
            allowed_origins,
        }
    }

    fn resolve_database_url() -> String {
        if let Some(url) =
            get_clean_env("POSTGRESQL_DATABASE_URL").or_else(|| get_clean_env("DATABASE_URL"))
        {
            if url.starts_with("postgres://") || url.starts_with("postgresql://") {
                return url;
            }
        }

        let user = get_clean_env("POSTGRESQL_USERNAME").unwrap_or_else(|| "postgres".to_string());
        let pwd = get_clean_env("POSTGRESQL_PASSWORD").unwrap_or_default();
        let host = get_clean_env("POSTGRESQL_HOST").unwrap_or_else(|| "localhost".to_string());
        let port = get_clean_env("POSTGRESQL_PORT").unwrap_or_else(|| "5432".to_string());
        let db = get_clean_env("POSTGRESQL_DATABASE").unwrap_or_else(|| "postgres".to_string());

        format!("postgres://{user}:{pwd}@{host}:{port}/{db}")
    }
}
