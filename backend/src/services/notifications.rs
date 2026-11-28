use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::config::Config;
use crate::db::query;

#[derive(Debug, Clone)]
pub struct StoredSubscription {
    pub id: String,
    pub user_id: Option<String>,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub user_agent: Option<String>,
}

pub async fn save_push_subscription(
    pool: &PgPool,
    user_id: Option<&str>,
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    user_agent: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let ua = user_agent.unwrap_or("");
    let existing = query("SELECT id FROM public.push_subscriptions WHERE endpoint = $1 LIMIT 1;")
        .bind(endpoint)
        .fetch_optional(pool)
        .await?;

    let id = if let Some(row) = existing {
        let existing_id: String = row.get(0);
        query(
            "UPDATE public.push_subscriptions
             SET user_id = $1, p256dh = $2, auth = $3, user_agent = $4, updated_at = NOW()
             WHERE id = $5;",
        )
        .bind(user_id)
        .bind(p256dh)
        .bind(auth)
        .bind(ua)
        .bind(&existing_id)
        .execute(pool)
        .await?;
        existing_id
    } else {
        let new_id = Uuid::new_v4().to_string();
        query(
            "INSERT INTO public.push_subscriptions
             (id, user_id, endpoint, p256dh, auth, user_agent, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW());",
        )
        .bind(&new_id)
        .bind(user_id)
        .bind(endpoint)
        .bind(p256dh)
        .bind(auth)
        .bind(ua)
        .execute(pool)
        .await?;
        new_id
    };

    Ok(json!({
        "id": id,
        "user_id": user_id,
        "endpoint": endpoint,
    }))
}

pub async fn delete_push_subscription(
    pool: &PgPool,
    endpoint: &str,
    user_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    if let Some(uid) = user_id {
        query("DELETE FROM public.push_subscriptions WHERE endpoint = $1 AND user_id = $2;")
            .bind(endpoint)
            .bind(uid)
            .execute(pool)
            .await?;
    } else {
        query("DELETE FROM public.push_subscriptions WHERE endpoint = $1;")
            .bind(endpoint)
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn get_push_subscriptions(
    pool: &PgPool,
    user_id: Option<&str>,
    role: Option<&str>,
) -> Vec<StoredSubscription> {
    let rows = match (user_id, role) {
        (Some(uid), Some(r)) => query(
            "SELECT ps.id, ps.user_id, ps.endpoint, ps.p256dh, ps.auth, ps.user_agent
             FROM public.push_subscriptions ps
             JOIN public.users u ON u.id = ps.user_id
             WHERE ps.user_id = $1 AND u.role = $2 AND u.status = 'ACTIVE';",
        )
        .bind(uid)
        .bind(r)
        .fetch_all(pool)
        .await
        .unwrap_or_default(),
        (Some(uid), None) => query(
            "SELECT id, user_id, endpoint, p256dh, auth, user_agent
             FROM public.push_subscriptions
             WHERE user_id = $1;",
        )
        .bind(uid)
        .fetch_all(pool)
        .await
        .unwrap_or_default(),
        (None, Some(r)) => query(
            "SELECT ps.id, ps.user_id, ps.endpoint, ps.p256dh, ps.auth, ps.user_agent
             FROM public.push_subscriptions ps
             JOIN public.users u ON u.id = ps.user_id
             WHERE u.role = $1 AND u.status = 'ACTIVE';",
        )
        .bind(r)
        .fetch_all(pool)
        .await
        .unwrap_or_default(),
        (None, None) => query(
            "SELECT id, user_id, endpoint, p256dh, auth, user_agent
             FROM public.push_subscriptions;",
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default(),
    };

    rows.into_iter()
        .map(|r| StoredSubscription {
            id: r.get(0),
            user_id: r.get(1),
            endpoint: r.get(2),
            p256dh: r.get(3),
            auth: r.get(4),
            user_agent: r.get(5),
        })
        .collect()
}

pub async fn get_database_backup_status(pool: &PgPool, threshold_days: i64) -> Value {
    let row = query(
        "SELECT timestamp
         FROM public.audit_logs
         WHERE action = 'Backup database'
         ORDER BY timestamp DESC
         LIMIT 1;",
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let mut last_backup_time: Option<String> = None;
    let mut days_since_backup: Option<i64> = None;

    if let Some(r) = row {
        let ts: Option<DateTime<Utc>> = r.get(0);
        if let Some(dt) = ts {
            last_backup_time = Some(dt.to_rfc3339());
            let delta = Utc::now().signed_duration_since(dt);
            days_since_backup = Some(delta.num_days().max(0));
        }
    }

    let is_due = days_since_backup.is_none_or(|d| d >= threshold_days);
    let admin_subs = get_push_subscriptions(pool, None, Some("admin")).await;

    json!({
        "last_backup_time": last_backup_time,
        "days_since_backup": days_since_backup,
        "is_backup_due": is_due,
        "threshold_days": threshold_days,
        "admin_subscribers_count": admin_subs.len(),
    })
}

async fn dispatch_single_push(
    client: &reqwest::Client,
    config: &Config,
    sub: &StoredSubscription,
    payload: &Value,
) -> Result<(), Option<u16>> {
    use base64ct::{Base64UrlUnpadded, Encoding};
    use web_push_native::jwt_simple::algorithms::ES256KeyPair;
    use web_push_native::{Auth, WebPushBuilder};

    let priv_bytes = Base64UrlUnpadded::decode_vec(&config.vapid_private_key).map_err(|_| None)?;
    let key_pair = ES256KeyPair::from_bytes(&priv_bytes).map_err(|_| None)?;
    let ua_pub_bytes = Base64UrlUnpadded::decode_vec(&sub.p256dh).map_err(|_| None)?;
    let ua_pub = web_push_native::p256::PublicKey::from_sec1_bytes(&ua_pub_bytes).map_err(|_| None)?;
    let auth_bytes = Base64UrlUnpadded::decode_vec(&sub.auth).map_err(|_| None)?;
    if auth_bytes.len() != 16 {
        return Err(None);
    }
    let ua_auth = Auth::clone_from_slice(&auth_bytes);

    let endpoint_uri = sub.endpoint.parse().map_err(|_| None)?;
    let builder = WebPushBuilder::new(endpoint_uri, ua_pub, ua_auth)
        .with_vapid(&key_pair, &config.vapid_claim_email);

    let body_bytes = serde_json::to_vec(payload).map_err(|_| None)?;
    let req = builder.build(body_bytes).map_err(|_| None)?;

    let (parts, body) = req.into_parts();
    let url = parts.uri.to_string();
    let mut reqwest_builder = client.post(url).body(body);
    for (name, val) in parts.headers.iter() {
        if let Ok(v) = val.to_str() {
            reqwest_builder = reqwest_builder.header(name.as_str(), v);
        }
    }

    let resp = reqwest_builder.send().await.map_err(|_| None)?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(Some(resp.status().as_u16()))
    }
}

pub async fn send_push_notification(
    pool: &PgPool,
    config: &Config,
    user_id: Option<&str>,
    role: Option<&str>,
    title: &str,
    body: &str,
    url: &str,
    tag: &str,
    data: Option<Value>,
) -> (usize, usize) {
    let subs = get_push_subscriptions(pool, user_id, role).await;
    if subs.is_empty() {
        return (0, 0);
    }

    let payload = json!({
        "title": title,
        "body": body,
        "url": url,
        "tag": tag,
        "icon": "/favicon.ico",
        "data": data.unwrap_or_else(|| json!({ "url": url })),
        "timestamp": Utc::now().to_rfc3339(),
    });

    let client = reqwest::Client::new();
    let mut delivered = 0usize;

    for sub in &subs {
        match dispatch_single_push(&client, config, sub, &payload).await {
            Ok(()) => delivered += 1,
            Err(Some(code)) if matches!(code, 401 | 404 | 410) => {
                let _ = delete_push_subscription(pool, &sub.endpoint, None).await;
            }
            Err(code) => {
                tracing::warn!(
                    "[PUSH] Failed sending to {}...: {:?}",
                    &sub.endpoint[..sub.endpoint.len().min(35)],
                    code
                );
            }
        }
    }

    (delivered, subs.len())
}

pub async fn send_database_backup_reminder(
    pool: &PgPool,
    config: &Config,
    force: bool,
    threshold_days: i64,
) -> Value {
    let status = get_database_backup_status(pool, threshold_days).await;
    let is_due = status["is_backup_due"].as_bool().unwrap_or(true);
    let days = status["days_since_backup"].as_i64();

    if !is_due && !force {
        return json!({
            "status": "skipped",
            "message": format!(
                "Backup masih aman ({} hari yang lalu, batas {threshold_days} hari).",
                days.unwrap_or(0)
            ),
            "delivered": 0,
            "total_admin_subscribers": status["admin_subscribers_count"],
            "backup_status": status,
        });
    }

    let (title, body) = match days {
        None => (
            "⚠️ Pengingat: Backup Database DAMKAR Diperlukan".to_string(),
            "Database DAMKAR Mimika belum tercatat pernah dibackup. Silakan lakukan backup data sekarang.".to_string(),
        ),
        Some(d) => (
            "⚠️ Pengingat Backup Database DAMKAR".to_string(),
            format!("Sudah {d} hari sejak backup terakhir. Amankan data absensi dan pegawai DAMKAR Mimika sekarang."),
        ),
    };

    let (delivered, total) = send_push_notification(
        pool,
        config,
        None,
        Some("admin"),
        &title,
        &body,
        "/laporan",
        "db-backup-reminder",
        Some(json!({ "action": "backup", "url": "/laporan" })),
    )
    .await;

    let result_status = if delivered > 0 {
        "success"
    } else if total == 0 {
        "no_subscribers"
    } else {
        "delivery_failed"
    };

    json!({
        "status": result_status,
        "message": format!("Pengingat backup terkirim ke {delivered} dari {total} perangkat admin."),
        "delivered": delivered,
        "total_admin_subscribers": total,
        "backup_status": status,
    })
}
