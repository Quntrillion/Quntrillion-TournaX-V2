use crate::auth_middleware::AdminUser;
use crate::error::{bad_request, not_found, Result};
use crate::models::{fetch_user_sql, get_trust_tier, DbUser};
use crate::notify::notify;
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use bcrypt::{hash, DEFAULT_COST};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/admin/dashboard", get(dashboard))
        .route("/admin/players", get(list_players))
        .route("/admin/players/:id/status", patch(update_player_status))
        .route("/admin/players/:id/balance", patch(update_player_balance))
        .route("/admin/players/:id/verify", post(verify_player))
        .route("/admin/players/:id/ban", post(ban_player))
        .route("/admin/players/:id/add-balance", post(add_balance))
        .route("/admin/players/:id/set-balance", post(set_balance))
        .route("/admin/players/:id/early-bird", post(grant_early_bird).delete(revoke_early_bird))
        .route("/admin/players/:id/unban", post(unban_player))
        .route("/admin/players/:id", delete(delete_player))
        .route("/admin/hosts", get(list_hosts))
        .route("/admin/hosts-list", get(hosts_list_detailed))
        .route("/admin/hosts/:id/recommend", patch(toggle_recommend))
        .route("/admin/hosts/:id/status", patch(update_host_status))
        .route("/admin/hosts/:id", delete(delete_host))
        .route("/admin/matches", get(admin_list_matches))
        .route("/admin/matches/:id/escrow", get(match_escrow))
        .route("/admin/matches/:id", delete(delete_match))
        .route("/admin/withdrawals", get(list_withdrawals))
        .route("/admin/withdrawals/:id", patch(update_withdrawal))
        .route("/admin/add-balance-requests", get(list_add_balance))
        .route("/admin/add-balance-requests/:id", patch(update_add_balance))
        .route("/admin/complaints", get(list_complaints))
        .route("/admin/complaints/:id", patch(update_complaint))
        .route("/admin/create-host", post(create_host))
        .route("/admin/create-admin", post(create_admin_user))
        .route("/admin/settings", get(get_settings).put(save_settings))
        .route("/admin/host-applications", get(host_applications))
        .route("/admin/host-applications/:id", patch(update_host_application))
        .route("/admin/esports-applications", get(esports_applications))
        .route("/admin/esports-applications/:id", patch(update_esports_application))
        .route("/admin/platform-earnings", get(platform_earnings).delete(clear_platform_earnings))
        .route("/admin/earnings", get(earnings_analytics))
        .route("/admin/users/:id/trust", patch(adjust_trust))
        .route("/admin/auctions/:id/status", patch(update_auction_status))
        .route("/admin/broadcast", post(broadcast_notification))
        .route("/admin/banned", get(list_banned))
        .route("/admin/referrals", get(list_referrals))
        .route("/admin/early-bird/count", get(early_bird_count))
}

// ─── dashboard ───────────────────────────────────────────────────────────────

async fn dashboard(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let players = sqlx::query("SELECT id, status, trust_score, trust_tier FROM users WHERE role = 'player'")
        .fetch_all(&state.db)
        .await?;
    let hosts = sqlx::query("SELECT id, email, name, role, game, recommended, COALESCE(host_rating_avg, 0)::float8 as host_rating_avg, host_rating_count, host_badge FROM users WHERE role = 'host'")
        .fetch_all(&state.db)
        .await?;
    let admins = sqlx::query("SELECT id, email, name, role FROM users WHERE role = 'admin'")
        .fetch_all(&state.db)
        .await?;
    let matches = sqlx::query("SELECT id, status, COALESCE(entry_fee, 0)::float8 as entry_fee, filled_slots FROM matches")
        .fetch_all(&state.db)
        .await?;
    let pending_withdrawals = sqlx::query("SELECT id FROM withdrawal_requests WHERE status = 'pending'")
        .fetch_all(&state.db)
        .await?;
    let complaints = sqlx::query("SELECT id FROM complaints").fetch_all(&state.db).await?;

    use sqlx::Row;
    let flagged_players: Vec<Value> = players.iter()
        .filter(|p| p.try_get::<Option<i32>, _>("trust_score").unwrap_or(Some(500)).unwrap_or(500) < 300
            || p.try_get::<Option<String>, _>("status").unwrap_or(None).as_deref() == Some("banned"))
        .map(|p| json!({
            "id": p.try_get::<i32, _>("id").unwrap_or(0),
            "status": p.try_get::<Option<String>, _>("status").unwrap_or(None),
            "trustScore": p.try_get::<Option<i32>, _>("trust_score").unwrap_or(None),
            "trustTier": p.try_get::<Option<String>, _>("trust_tier").unwrap_or(None),
        }))
        .collect();

    let flagged_hosts: Vec<Value> = hosts.iter()
        .filter(|h| h.try_get::<Option<String>, _>("host_badge").unwrap_or(None).as_deref() == Some("Flagged Host"))
        .map(|h| json!({
            "id": h.try_get::<i32, _>("id").unwrap_or(0),
            "email": h.try_get::<Option<String>, _>("email").unwrap_or(None),
            "name": h.try_get::<Option<String>, _>("name").unwrap_or(None),
            "hostBadge": h.try_get::<Option<String>, _>("host_badge").unwrap_or(None),
            "hostRatingAvg": h.try_get::<Option<f64>, _>("host_rating_avg").unwrap_or(None),
            "hostRatingCount": h.try_get::<Option<i32>, _>("host_rating_count").unwrap_or(None),
        }))
        .collect();

    let completed_matches: Vec<_> = matches.iter()
        .filter(|m| m.try_get::<Option<String>, _>("status").unwrap_or(None).as_deref() == Some("completed"))
        .collect();
    let total_revenue: f64 = completed_matches.iter().map(|m| {
        let slots = m.try_get::<i32, _>("filled_slots").unwrap_or(0) as f64;
        let fee = m.try_get::<Option<f64>, _>("entry_fee").unwrap_or(None).unwrap_or(0.0);
        slots * fee
    }).sum();
    let platform_fees = total_revenue * 0.05;

    Ok(Json(json!({
        "totalPlayers": players.len(),
        "activePlayers": players.iter().filter(|p| p.try_get::<Option<String>, _>("status").unwrap_or(None).as_deref() == Some("active")).count(),
        "pendingKyc": players.iter().filter(|p| p.try_get::<Option<String>, _>("status").unwrap_or(None).as_deref() == Some("pending")).count(),
        "hosts": hosts.len(),
        "totalMatches": matches.len(),
        "liveNow": matches.iter().filter(|m| m.try_get::<Option<String>, _>("status").unwrap_or(None).as_deref() == Some("live")).count(),
        "pendingWithdrawals": pending_withdrawals.len(),
        "totalRevenue": total_revenue,
        "platformFees": platform_fees,
        "complaintsCount": complaints.len(),
        "adminList": admins.iter().map(|a| json!({
            "id": a.try_get::<i32, _>("id").unwrap_or(0),
            "email": a.try_get::<Option<String>, _>("email").unwrap_or(None),
            "name": a.try_get::<Option<String>, _>("name").unwrap_or(None),
            "role": a.try_get::<String, _>("role").unwrap_or_default(),
        })).collect::<Vec<_>>(),
        "flaggedPlayers": flagged_players,
        "flaggedHosts": flagged_hosts,
        "hostList": hosts.iter().map(|h| json!({
            "id": h.try_get::<i32, _>("id").unwrap_or(0),
            "email": h.try_get::<Option<String>, _>("email").unwrap_or(None),
            "name": h.try_get::<Option<String>, _>("name").unwrap_or(None),
            "game": h.try_get::<Option<String>, _>("game").unwrap_or(None),
            "recommended": h.try_get::<Option<bool>, _>("recommended").unwrap_or(None),
            "hostRatingAvg": h.try_get::<Option<f64>, _>("host_rating_avg").unwrap_or(None),
            "hostRatingCount": h.try_get::<Option<i32>, _>("host_rating_count").unwrap_or(None),
            "hostBadge": h.try_get::<Option<String>, _>("host_badge").unwrap_or(None),
        })).collect::<Vec<_>>(),
    })))
}

// ─── list_players ─────────────────────────────────────────────────────────────

async fn list_players(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let players = sqlx::query_as::<_, DbUser>(&format!("{} WHERE role = 'player' ORDER BY id DESC", fetch_user_sql()))
        .fetch_all(&state.db)
        .await?;
    Ok(Json(json!(players.iter().map(|p| p.serialize()).collect::<Vec<_>>())))
}

// ─── list_hosts ───────────────────────────────────────────────────────────────

async fn list_hosts(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let hosts = sqlx::query_as::<_, DbUser>(&format!("{} WHERE role = 'host' ORDER BY id DESC", fetch_user_sql()))
        .fetch_all(&state.db)
        .await?;
    Ok(Json(json!(hosts.iter().map(|h| h.serialize()).collect::<Vec<_>>())))
}

// ─── hosts_list_detailed ─────────────────────────────────────────────────────

async fn hosts_list_detailed(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let hosts = sqlx::query_as::<_, DbUser>(&format!("{} WHERE role = 'host' ORDER BY id DESC", fetch_user_sql()))
        .fetch_all(&state.db)
        .await?;
    let mut result = Vec::new();
    for h in &hosts {
        let match_count: i64 = sqlx::query("SELECT COUNT(*) as cnt FROM matches WHERE host_id = $1")
            .bind(h.id)
            .fetch_one(&state.db)
            .await
            .and_then(|r| {
                use sqlx::Row;
                r.try_get("cnt")
            })
            .unwrap_or(0);
        result.push(json!({
            "id": h.id,
            "name": h.name,
            "email": h.email,
            "handle": h.handle,
            "avatar": h.avatar.as_deref().unwrap_or("🔥"),
            "game": h.game,
            "status": h.status,
            "recommended": h.recommended.unwrap_or(false),
            "hostBadge": h.host_badge,
            "hostRatingAvg": h.host_rating_avg.unwrap_or(0.0),
            "hostRatingCount": h.host_rating_count.unwrap_or(0),
            "matchCount": match_count,
            "createdAt": Value::Null,
        }));
    }
    Ok(Json(json!(result)))
}

// ─── admin_list_matches ───────────────────────────────────────────────────────

async fn admin_list_matches(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let matches = sqlx::query(
        "SELECT id, code, game, mode, status, filled_slots, slots, COALESCE(entry_fee, 0)::float8 as entry_fee, start_time, host_id FROM matches ORDER BY created_at DESC LIMIT 200",
    )
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    Ok(Json(json!(matches.iter().map(|m| json!({
        "id": m.try_get::<i32, _>("id").unwrap_or(0),
        "code": m.try_get::<Option<String>, _>("code").unwrap_or(None),
        "game": m.try_get::<Option<String>, _>("game").unwrap_or(None),
        "mode": m.try_get::<Option<String>, _>("mode").unwrap_or(None),
        "status": m.try_get::<Option<String>, _>("status").unwrap_or(None),
        "filledSlots": m.try_get::<i32, _>("filled_slots").unwrap_or(0),
        "slots": m.try_get::<i32, _>("slots").unwrap_or(0),
        "entryFee": m.try_get::<Option<f64>, _>("entry_fee").unwrap_or(None),
        "startTime": m.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("start_time").unwrap_or(None).map(|d| d.to_rfc3339()),
        "hostId": m.try_get::<Option<i32>, _>("host_id").unwrap_or(None),
    })).collect::<Vec<_>>())))
}

// ─── update_player_status / verify_player / ban_player ───────────────────────

#[derive(Deserialize)]
struct StatusBody {
    status: Option<String>,
}

async fn update_player_status(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<StatusBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    sqlx::query("UPDATE users SET status = $1 WHERE id = $2 AND role = 'player'")
        .bind(&status)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn verify_player(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("UPDATE users SET status = 'active' WHERE id = $1 AND role = 'player'")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn ban_player(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("UPDATE users SET status = 'banned' WHERE id = $1 AND role = 'player'")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn unban_player(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("UPDATE users SET status = 'active' WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn delete_player(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("DELETE FROM users WHERE id = $1 AND role = 'player'")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── balance operations ───────────────────────────────────────────────────────

#[derive(Deserialize)]
struct BalanceBody {
    balance: Option<f64>,
    operation: Option<String>,
    amount: Option<f64>,
}

async fn update_player_balance(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<BalanceBody>,
) -> Result<Json<Value>> {
    let amount = body.balance.ok_or_else(|| bad_request("balance required"))?;
    match body.operation.as_deref() {
        Some("add") => {
            sqlx::query("UPDATE users SET balance = balance + $1 WHERE id = $2")
                .bind(amount).bind(id).execute(&state.db).await?;
        }
        Some("subtract") => {
            sqlx::query("UPDATE users SET balance = GREATEST(0, balance - $1) WHERE id = $2")
                .bind(amount).bind(id).execute(&state.db).await?;
        }
        _ => {
            sqlx::query("UPDATE users SET balance = $1 WHERE id = $2")
                .bind(amount).bind(id).execute(&state.db).await?;
        }
    }
    Ok(Json(json!({ "success": true })))
}

async fn add_balance(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<BalanceBody>,
) -> Result<Json<Value>> {
    let amount = body.amount.or(body.balance).ok_or_else(|| bad_request("amount required"))?;
    sqlx::query("UPDATE users SET balance = balance + $1 WHERE id = $2")
        .bind(amount)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn set_balance(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<BalanceBody>,
) -> Result<Json<Value>> {
    let amount = body.amount.or(body.balance).ok_or_else(|| bad_request("amount required"))?;
    sqlx::query("UPDATE users SET balance = $1 WHERE id = $2")
        .bind(amount)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── host operations ──────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct RecommendBody {
    recommended: Option<bool>,
}

async fn toggle_recommend(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<RecommendBody>,
) -> Result<Json<Value>> {
    let val = body.recommended.unwrap_or(false);
    sqlx::query("UPDATE users SET recommended = $1 WHERE id = $2 AND role = 'host'")
        .bind(val)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn update_host_status(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<StatusBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    sqlx::query("UPDATE users SET status = $1 WHERE id = $2 AND role = 'host'")
        .bind(&status)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn delete_host(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("DELETE FROM users WHERE id = $1 AND role = 'host'")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── match operations ─────────────────────────────────────────────────────────

async fn delete_match(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("DELETE FROM matches WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── withdrawal requests ──────────────────────────────────────────────────────

async fn list_withdrawals(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT w.id, w.user_id, COALESCE(w.amount, 0)::float8 as amount, w.upi_id, w.status, w.created_at, u.name, u.email FROM withdrawal_requests w LEFT JOIN users u ON u.id = w.user_id ORDER BY w.created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    Ok(Json(json!(rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "userId": r.try_get::<Option<i32>, _>("user_id").unwrap_or(None),
        "amount": r.try_get::<Option<f64>, _>("amount").unwrap_or(None),
        "upiId": r.try_get::<Option<String>, _>("upi_id").unwrap_or(None),
        "status": r.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "userName": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "userEmail": r.try_get::<Option<String>, _>("email").unwrap_or(None),
    })).collect::<Vec<_>>())))
}

#[derive(Deserialize)]
struct WithdrawalUpdateBody {
    status: Option<String>,
    note: Option<String>,
}

async fn update_withdrawal(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<WithdrawalUpdateBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    let row = sqlx::query(
        "UPDATE withdrawal_requests SET status = $1 WHERE id = $2 RETURNING user_id, COALESCE(amount, 0)::float8 as amount",
    )
    .bind(&status)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| not_found("Request not found"))?;
    use sqlx::Row;
    let user_id: i32 = row.try_get("user_id").unwrap_or(0);
    let amount: f64 = row.try_get("amount").unwrap_or(0.0);
    if status == "rejected" {
        let _ = sqlx::query("UPDATE users SET balance = balance + $1 WHERE id = $2")
            .bind(amount)
            .bind(user_id)
            .execute(&state.db)
            .await;
    }
    let msg = format!("Your withdrawal request of {} GC has been {}.", amount.floor(), status);
    let state_clone = state.clone();
    tokio::spawn(async move {
        notify(&state_clone, user_id, "withdrawal_update", &msg, Some("/wallet")).await;
    });
    Ok(Json(json!({ "success": true })))
}

// ─── add balance requests ─────────────────────────────────────────────────────

async fn list_add_balance(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT r.id, r.user_id, COALESCE(r.amount, 0)::float8 as amount, r.utr_number, r.receipt_url, r.status, r.created_at, u.name, u.email FROM add_balance_requests r LEFT JOIN users u ON u.id = r.user_id ORDER BY r.created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    Ok(Json(json!(rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "userId": r.try_get::<Option<i32>, _>("user_id").unwrap_or(None),
        "amount": r.try_get::<Option<f64>, _>("amount").unwrap_or(None),
        "utrNumber": r.try_get::<Option<String>, _>("utr_number").unwrap_or(None),
        "receiptUrl": r.try_get::<Option<String>, _>("receipt_url").unwrap_or(None),
        "status": r.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "userName": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "userEmail": r.try_get::<Option<String>, _>("email").unwrap_or(None),
    })).collect::<Vec<_>>())))
}

#[derive(Deserialize)]
struct AddBalanceUpdateBody {
    status: Option<String>,
}

async fn update_add_balance(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<AddBalanceUpdateBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    let row = sqlx::query(
        "UPDATE add_balance_requests SET status = $1 WHERE id = $2 RETURNING user_id, COALESCE(amount, 0)::float8 as amount",
    )
    .bind(&status)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| not_found("Request not found"))?;
    use sqlx::Row;
    let user_id: i32 = row.try_get("user_id").unwrap_or(0);
    let amount: f64 = row.try_get("amount").unwrap_or(0.0);
    if status == "approved" {
        let _ = sqlx::query("UPDATE users SET balance = balance + $1 WHERE id = $2")
            .bind(amount)
            .bind(user_id)
            .execute(&state.db)
            .await;
    }
    let msg = format!("Your add balance request of {} GC has been {}.", amount.floor(), status);
    let state_clone = state.clone();
    tokio::spawn(async move {
        notify(&state_clone, user_id, "balance_update", &msg, Some("/wallet")).await;
    });
    Ok(Json(json!({ "success": true })))
}

// ─── complaints ───────────────────────────────────────────────────────────────

async fn list_complaints(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT c.id, c.complainant_id, c.against_user_id, c.type, c.description, c.status, c.created_at, u1.name as complainant_name, u2.name as against_name FROM complaints c LEFT JOIN users u1 ON u1.id = c.complainant_id LEFT JOIN users u2 ON u2.id = c.against_user_id ORDER BY c.created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    Ok(Json(json!(rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "complainantId": r.try_get::<Option<i32>, _>("complainant_id").unwrap_or(None),
        "againstUserId": r.try_get::<Option<i32>, _>("against_user_id").unwrap_or(None),
        "type": r.try_get::<Option<String>, _>("type").unwrap_or(None),
        "description": r.try_get::<Option<String>, _>("description").unwrap_or(None),
        "status": r.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "complainantName": r.try_get::<Option<String>, _>("complainant_name").unwrap_or(None),
        "againstName": r.try_get::<Option<String>, _>("against_name").unwrap_or(None),
    })).collect::<Vec<_>>())))
}

async fn update_complaint(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<StatusBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    sqlx::query("UPDATE complaints SET status = $1 WHERE id = $2")
        .bind(&status)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── create_host / create_admin_user ─────────────────────────────────────────

#[derive(Deserialize)]
struct CreateHostBody {
    email: Option<String>,
    password: Option<String>,
    name: Option<String>,
    game: Option<String>,
}

async fn create_host(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Json(body): Json<CreateHostBody>,
) -> Result<Json<Value>> {
    let email = body.email.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("Email required"))?;
    let password = body.password.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("Password required"))?;
    let existing = sqlx::query("SELECT id FROM users WHERE LOWER(email) = LOWER($1)")
        .bind(&email)
        .fetch_optional(&state.db)
        .await?;
    if existing.is_some() {
        return Err(bad_request("Email already registered"));
    }
    let pw_hash = hash(&password, DEFAULT_COST).map_err(|e| crate::error::AppError::Internal(anyhow::anyhow!(e)))?;
    let row = sqlx::query(
        "INSERT INTO users (email, password, name, game, role, status, profile_setup, balance) VALUES ($1, $2, $3, $4, 'host', 'active', true, 0) RETURNING id",
    )
    .bind(&email)
    .bind(&pw_hash)
    .bind(body.name.as_deref())
    .bind(body.game.as_deref())
    .fetch_one(&state.db)
    .await?;
    use sqlx::Row;
    let new_id: i32 = row.try_get("id").unwrap_or(0);
    let rc = format!("Tx-host{:0>3}", new_id);
    let _ = sqlx::query("UPDATE users SET referral_code = $1 WHERE id = $2")
        .bind(&rc)
        .bind(new_id)
        .execute(&state.db)
        .await;
    Ok(Json(json!({ "success": true, "id": new_id })))
}

#[derive(Deserialize)]
struct CreateAdminBody {
    email: Option<String>,
    password: Option<String>,
    name: Option<String>,
}

async fn create_admin_user(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Json(body): Json<CreateAdminBody>,
) -> Result<Json<Value>> {
    let email = body.email.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("Email required"))?;
    let password = body.password.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("Password required"))?;
    let existing = sqlx::query("SELECT id FROM users WHERE LOWER(email) = LOWER($1)")
        .bind(&email)
        .fetch_optional(&state.db)
        .await?;
    if existing.is_some() {
        return Err(bad_request("Email already registered"));
    }
    let pw_hash = hash(&password, DEFAULT_COST).map_err(|e| crate::error::AppError::Internal(anyhow::anyhow!(e)))?;
    let row = sqlx::query(
        "INSERT INTO users (email, password, name, role, status, profile_setup, balance) VALUES ($1, $2, $3, 'admin', 'active', true, 0) RETURNING id",
    )
    .bind(&email)
    .bind(&pw_hash)
    .bind(body.name.as_deref())
    .fetch_one(&state.db)
    .await?;
    use sqlx::Row;
    let new_id: i32 = row.try_get("id").unwrap_or(0);
    Ok(Json(json!({ "success": true, "id": new_id })))
}

// ─── settings ─────────────────────────────────────────────────────────────────

async fn get_settings(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(&state.db)
        .await?;
    use sqlx::Row;
    let settings: serde_json::Map<String, Value> = rows.into_iter()
        .map(|r| {
            let k: String = r.try_get("key").unwrap_or_default();
            let v: String = r.try_get("value").unwrap_or_default();
            (k, serde_json::from_str(&v).unwrap_or(json!(v)))
        })
        .collect();
    Ok(Json(json!(settings)))
}

async fn save_settings(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    if let Some(obj) = body.as_object() {
        for (key, val) in obj {
            let val_str = val.to_string();
            let _ = sqlx::query("INSERT INTO settings (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = $2")
                .bind(key)
                .bind(&val_str)
                .execute(&state.db)
                .await;
        }
    }
    Ok(Json(json!({ "success": true })))
}

// ─── host_applications ───────────────────────────────────────────────────────

async fn host_applications(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT ha.id, ha.user_id, ha.status, ha.created_at, u.name, u.email, u.game FROM host_applications ha LEFT JOIN users u ON u.id = ha.user_id ORDER BY ha.created_at DESC",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    Ok(Json(json!(rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "userId": r.try_get::<Option<i32>, _>("user_id").unwrap_or(None),
        "status": r.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "userName": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "userEmail": r.try_get::<Option<String>, _>("email").unwrap_or(None),
        "userGame": r.try_get::<Option<String>, _>("game").unwrap_or(None),
    })).collect::<Vec<_>>())))
}

async fn update_host_application(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<StatusBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    let row = sqlx::query("UPDATE host_applications SET status = $1 WHERE id = $2 RETURNING user_id")
        .bind(&status)
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Application not found"))?;
    use sqlx::Row;
    let user_id: i32 = row.try_get("user_id").unwrap_or(0);
    if status == "approved" {
        let _ = sqlx::query("UPDATE users SET role = 'host', status = 'active', profile_setup = true WHERE id = $1")
            .bind(user_id)
            .execute(&state.db)
            .await;
    }
    Ok(Json(json!({ "success": true })))
}

// ─── esports_applications ─────────────────────────────────────────────────────

async fn esports_applications(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT es.id, es.user_id, es.game_ign, es.verification_screenshot, es.status, es.created_at, u.name, u.email FROM esports_stats es LEFT JOIN users u ON u.id = es.user_id WHERE es.status = 'pending' ORDER BY es.created_at DESC",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    Ok(Json(json!(rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "userId": r.try_get::<Option<i32>, _>("user_id").unwrap_or(None),
        "gameIgn": r.try_get::<Option<String>, _>("game_ign").unwrap_or(None),
        "screenshotUrl": r.try_get::<Option<String>, _>("verification_screenshot").unwrap_or(None),
        "status": r.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "userName": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "userEmail": r.try_get::<Option<String>, _>("email").unwrap_or(None),
    })).collect::<Vec<_>>())))
}

async fn update_esports_application(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<StatusBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    let row = sqlx::query("UPDATE esports_stats SET status = $1 WHERE id = $2 RETURNING user_id")
        .bind(&status)
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Application not found"))?;
    use sqlx::Row;
    let user_id: i32 = row.try_get("user_id").unwrap_or(0);
    if status == "approved" {
        let _ = sqlx::query("UPDATE users SET is_esports_player = true WHERE id = $1")
            .bind(user_id)
            .execute(&state.db)
            .await;
    }
    Ok(Json(json!({ "success": true })))
}

// ─── platform_earnings ────────────────────────────────────────────────────────

async fn platform_earnings(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT id, match_code, COALESCE(amount, 0)::float8 as amount, created_at FROM platform_earnings ORDER BY created_at DESC LIMIT 200",
    )
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let total: f64 = rows.iter().map(|r| r.try_get::<Option<f64>, _>("amount").unwrap_or(None).unwrap_or(0.0)).sum();
    Ok(Json(json!({
        "total": total,
        "records": rows.iter().map(|r| json!({
            "id": r.try_get::<i32, _>("id").unwrap_or(0),
            "matchCode": r.try_get::<Option<String>, _>("match_code").unwrap_or(None),
            "amount": r.try_get::<Option<f64>, _>("amount").unwrap_or(None),
            "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        })).collect::<Vec<_>>(),
    })))
}

async fn clear_platform_earnings(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    sqlx::query("DELETE FROM platform_earnings")
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── earnings_analytics ───────────────────────────────────────────────────────

async fn earnings_analytics(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let total_row = sqlx::query(
        "SELECT COALESCE(SUM(amount), 0)::float8 as total FROM platform_earnings",
    )
    .fetch_one(&state.db)
    .await?;
    use sqlx::Row;
    let total: f64 = total_row.try_get("total").unwrap_or(0.0);

    let monthly = sqlx::query(
        "SELECT DATE_TRUNC('month', created_at) as month, COALESCE(SUM(amount), 0)::float8 as revenue FROM platform_earnings GROUP BY month ORDER BY month DESC LIMIT 12",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let monthly_data: Vec<Value> = monthly.iter().map(|r| json!({
        "month": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("month").unwrap_or(None).map(|d| d.to_rfc3339()),
        "revenue": r.try_get::<Option<f64>, _>("revenue").unwrap_or(None).unwrap_or(0.0),
    })).collect();

    Ok(Json(json!({ "total": total, "monthly": monthly_data })))
}

// ─── trust adjustment ─────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct TrustAdjustBody {
    delta: Option<i32>,
    reason: Option<String>,
}

async fn adjust_trust(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<TrustAdjustBody>,
) -> Result<Json<Value>> {
    let delta = body.delta.ok_or_else(|| bad_request("delta required"))?;
    let reason = body.reason.as_deref().unwrap_or("Admin adjustment").to_string();
    let row = sqlx::query(
        "UPDATE users SET trust_score = GREATEST(0, LEAST(1000, trust_score + $1)) WHERE id = $2 RETURNING trust_score",
    )
    .bind(delta)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| not_found("User not found"))?;
    use sqlx::Row;
    let new_score: i32 = row.try_get("trust_score").unwrap_or(500);
    let tier = get_trust_tier(new_score);
    let _ = sqlx::query("UPDATE users SET trust_tier = $1 WHERE id = $2")
        .bind(tier)
        .bind(id)
        .execute(&state.db)
        .await;
    let _ = sqlx::query(
        "INSERT INTO trust_score_events (user_id, event_type, point_change, reason) VALUES ($1, 'admin_adjustment', $2, $3)",
    )
    .bind(id)
    .bind(delta)
    .bind(&reason)
    .execute(&state.db)
    .await;
    Ok(Json(json!({ "success": true, "newTrustScore": new_score, "trustTier": tier })))
}

// ─── match_escrow ─────────────────────────────────────────────────────────────

async fn match_escrow(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let txs = sqlx::query(
        "SELECT id, user_id, type, COALESCE(amount, 0)::float8 as amount, created_at FROM match_escrow_transactions WHERE match_id = $1 ORDER BY created_at ASC",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    Ok(Json(json!(txs.iter().map(|t| json!({
        "id": t.try_get::<i32, _>("id").unwrap_or(0),
        "userId": t.try_get::<Option<i32>, _>("user_id").unwrap_or(None),
        "type": t.try_get::<Option<String>, _>("type").unwrap_or(None),
        "amount": t.try_get::<Option<f64>, _>("amount").unwrap_or(None),
        "createdAt": t.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
    })).collect::<Vec<_>>())))
}

// ─── update_auction_status ────────────────────────────────────────────────────

async fn update_auction_status(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
    Json(body): Json<StatusBody>,
) -> Result<Json<Value>> {
    let status = body.status.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("status required"))?;
    sqlx::query("UPDATE auctions SET status = $1 WHERE id = $2")
        .bind(&status)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── broadcast_notification ──────────────────────────────────────────────────

#[derive(Deserialize)]
struct BroadcastBody {
    message: Option<String>,
    #[serde(rename = "targetRole")]
    target_role: Option<String>,
    link: Option<String>,
}

async fn broadcast_notification(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Json(body): Json<BroadcastBody>,
) -> Result<Json<Value>> {
    let message = body.message.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("message required"))?;
    let target_role = body.target_role.as_deref().unwrap_or("all");
    let link = body.link.as_deref();
    let user_ids: Vec<i32> = if target_role == "all" {
        sqlx::query("SELECT id FROM users")
            .fetch_all(&state.db)
            .await?
            .iter()
            .map(|r| {
                use sqlx::Row;
                r.try_get::<i32, _>("id").unwrap_or(0)
            })
            .collect()
    } else {
        sqlx::query("SELECT id FROM users WHERE role = $1")
            .bind(target_role)
            .fetch_all(&state.db)
            .await?
            .iter()
            .map(|r| {
                use sqlx::Row;
                r.try_get::<i32, _>("id").unwrap_or(0)
            })
            .collect()
    };
    let count = user_ids.len();
    for uid in user_ids {
        let state_clone = state.clone();
        let msg_clone = message.clone();
        let link_clone = link.map(|s| s.to_string());
        tokio::spawn(async move {
            notify(&state_clone, uid, "broadcast", &msg_clone, link_clone.as_deref()).await;
        });
    }
    Ok(Json(json!({ "success": true, "sentTo": count })))
}

// ─── list_banned ─────────────────────────────────────────────────────────────

async fn list_banned(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let banned = sqlx::query_as::<_, DbUser>(&format!("{} WHERE status = 'banned' ORDER BY id DESC", fetch_user_sql()))
        .fetch_all(&state.db)
        .await?;
    Ok(Json(json!(banned.iter().map(|u| json!({
        "id": u.id, "name": u.name, "email": u.email, "handle": u.handle,
        "avatar": u.avatar.as_deref().unwrap_or("🔥"), "role": u.role,
        "trustScore": u.trust_score.unwrap_or(500),
    })).collect::<Vec<_>>())))
}

// ─── list_referrals ──────────────────────────────────────────────────────────

async fn list_referrals(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT r.id, r.referrer_id, r.referred_id, r.completed, r.referrer_rewarded, r.created_at, u1.name as referrer_name, u1.handle as referrer_handle, u2.name as referred_name, u2.handle as referred_handle FROM referrals r LEFT JOIN users u1 ON u1.id = r.referrer_id LEFT JOIN users u2 ON u2.id = r.referred_id ORDER BY r.created_at DESC",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    Ok(Json(json!(rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "referrerId": r.try_get::<Option<i32>, _>("referrer_id").unwrap_or(None),
        "referredId": r.try_get::<Option<i32>, _>("referred_id").unwrap_or(None),
        "referrerName": r.try_get::<Option<String>, _>("referrer_name").unwrap_or(None),
        "referrerHandle": r.try_get::<Option<String>, _>("referrer_handle").unwrap_or(None),
        "referredName": r.try_get::<Option<String>, _>("referred_name").unwrap_or(None),
        "referredHandle": r.try_get::<Option<String>, _>("referred_handle").unwrap_or(None),
        "completed": r.try_get::<Option<bool>, _>("completed").unwrap_or(None),
        "referrerRewarded": r.try_get::<Option<bool>, _>("referrer_rewarded").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
    })).collect::<Vec<_>>())))
}

// ─── early_bird ──────────────────────────────────────────────────────────────

const EARLY_BIRD_LIMIT: i64 = 100;

async fn early_bird_count(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
) -> Result<Json<Value>> {
    let row = sqlx::query("SELECT COUNT(*) as cnt FROM users WHERE early_bird = true")
        .fetch_one(&state.db)
        .await?;
    use sqlx::Row;
    let count: i64 = row.try_get("cnt").unwrap_or(0);
    Ok(Json(json!({
        "count": count,
        "limit": EARLY_BIRD_LIMIT,
        "remaining": EARLY_BIRD_LIMIT - count,
    })))
}

async fn grant_early_bird(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let row = sqlx::query("SELECT COUNT(*) as cnt FROM users WHERE early_bird = true")
        .fetch_one(&state.db)
        .await?;
    use sqlx::Row;
    let count: i64 = row.try_get("cnt").unwrap_or(0);
    if count >= EARLY_BIRD_LIMIT {
        return Err(bad_request(&format!("Early Bird limit of {} has been reached", EARLY_BIRD_LIMIT)));
    }
    sqlx::query("UPDATE users SET early_bird = true WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn revoke_early_bird(
    State(state): State<Arc<AppState>>,
    _admin: AdminUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("UPDATE users SET early_bird = false WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}
