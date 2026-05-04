use crate::auth_middleware::AuthUser;
use crate::error::{bad_request, forbidden, not_found, Result};
use crate::models::{fetch_user_sql, DbUser};
use crate::notify::notify;
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    routing::{delete, get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        // Static / prefix routes (matched before wildcard :key)
        .route("/users/explore", get(explore))
        .route("/users/search", get(search_users))
        .route("/users/id/:id", get(get_user_by_id))
        .route("/users/notifications", get(notifications))
        .route("/users/lft", get(list_lft))
        .route("/users/lft/apply", post(apply_lft))
        .route("/users/lft/leave", delete(leave_lft))
        .route("/users/me/lft", post(toggle_lft))
        .route("/users/me/squad", get(my_squad).post(add_squad_member))
        .route("/users/me/squad/:member_id", delete(remove_squad_member))
        .route("/users/me/squad-requests", get(my_squad_requests))
        .route("/users/me/squad-requests/:request_id", put(respond_squad_request))
        .route("/users/me/esports-stats", get(my_esports_stats).put(update_esports_stats))
        .route("/users/me/profile", put(update_full_profile))
        .route("/users/complaints", get(list_complaints).post(submit_complaint))
        .route("/users/profile", put(update_profile))
        .route("/users/esports", post(apply_esports))
        .route("/users/trust-history", get(trust_history))
        // Wildcard :key routes — handle or numeric id, matched after static routes
        .route("/users/:key", get(get_user_by_key))
        .route("/users/:key/follow", post(follow_by_key))
        .route("/users/:key/unfollow", post(unfollow_by_key))
        .route("/users/:key/followers", get(followers_by_key))
        .route("/users/:key/following", get(following_by_key))
        .route("/users/:key/squad", get(squad_by_key))
        .route("/users/:key/squad-request", post(send_squad_request))
        .route("/users/:key/has-played-with", get(has_played_with))
        .route("/users/:key/reviews", get(reviews_by_key).post(submit_review))
        .route("/users/:key/esports-stats", get(esports_stats_by_key))
        .route("/users/:key/h2h", get(h2h))
        // Top-level notification / messaging routes
        .route("/notifications", get(notifications))
        .route("/conversations", get(list_conversations))
        .route("/conversations/:partner_id", get(get_conversation))
        .route("/conversations/:partner_id/read", put(mark_conversation_read))
        .route("/messages", post(send_dm))
        .route("/messages/:id/react", post(react_dm_message))
        .route("/message-requests", get(list_message_requests))
        .route("/message-requests/sent", get(sent_message_requests))
        .route("/message-requests/:from_id/accept", post(accept_message_request))
        .route("/message-requests/:from_id", delete(decline_message_request))
        .route("/complaints", post(submit_general_complaint))
}

// ─── Helper: resolve a user by numeric id OR handle ──────────────────────────

async fn resolve_user(state: &AppState, key: &str) -> Result<DbUser> {
    let sql = fetch_user_sql();
    if let Ok(id) = key.parse::<i32>() {
        sqlx::query_as::<_, DbUser>(&format!("{} WHERE id = $1", sql))
            .bind(id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| not_found("User not found"))
    } else {
        sqlx::query_as::<_, DbUser>(&format!("{} WHERE handle = $1", sql))
            .bind(key)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| not_found("User not found"))
    }
}

// ─── serialize_public_user ────────────────────────────────────────────────────

async fn serialize_public_user(state: &AppState, u: &DbUser, current_user_id: i32) -> Value {
    let is_following = sqlx::query(
        "SELECT id FROM follows WHERE follower_id = $1 AND following_id = $2",
    )
    .bind(current_user_id)
    .bind(u.id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .is_some();

    json!({
        "id": u.id,
        "name": u.name,
        "handle": u.handle,
        "avatar": u.avatar.as_deref().unwrap_or("🔥"),
        "role": u.role,
        "game": u.game,
        "followersCount": u.followers_count.unwrap_or(0),
        "followingCount": u.following_count.unwrap_or(0),
        "hostRatingAvg": u.host_rating_avg.unwrap_or(0.0),
        "hostRatingCount": u.host_rating_count.unwrap_or(0),
        "hostBadge": u.host_badge.as_deref().unwrap_or("New Host"),
        "trustScore": u.trust_score.unwrap_or(500),
        "trustTier": u.trust_tier.as_deref().unwrap_or("Trusted"),
        "elo": u.elo.unwrap_or(1000),
        "eloTier": u.elo_tier.as_deref().unwrap_or("Silver"),
        "bio": u.bio,
        "state": u.state,
        "city": u.city,
        "isFollowing": is_following,
        "recommended": u.recommended.unwrap_or(false),
        "isEsportsPlayer": u.is_esports_player.unwrap_or(false),
        "profileAnimation": u.profile_animation,
        "profileColor": u.profile_color,
        "equippedFrame": u.equipped_frame,
        "equippedBadge": u.equipped_badge,
        "equippedHandleColor": u.equipped_handle_color,
        "tournamentWins": u.tournament_wins.unwrap_or(0),
        "paidMatchesPlayed": u.paid_matches_played.unwrap_or(0),
        "loginStreak": u.login_streak.unwrap_or(0),
        "maxStreak": u.max_streak.unwrap_or(0),
        "ingameRole": u.ingame_role,
        "instagram": u.instagram,
        "discord": u.discord,
        "x": u.x,
        "youtube": u.youtube,
        "twitch": u.twitch,
    })
}

// ─── explore ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ExploreQuery {
    search: Option<String>,
    game: Option<String>,
}

async fn explore(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(q): Query<ExploreQuery>,
) -> Result<Json<Value>> {
    let search = q.search.as_deref().map(|s| format!("%{}%", s));
    let game = q.game.as_deref().unwrap_or("").to_string();

    let mut host_sql = format!("{} WHERE role = 'host'", fetch_user_sql());
    if !game.is_empty() {
        host_sql.push_str(&format!(" AND LOWER(game) = LOWER('{}')", game.replace('\'', "''")));
    }
    if let Some(ref s) = search {
        host_sql.push_str(&format!(
            " AND (LOWER(handle) LIKE LOWER('{}') OR LOWER(name) LIKE LOWER('{}'))",
            s.replace('\'', "''"),
            s.replace('\'', "''")
        ));
    }

    let hosts = sqlx::query_as::<_, DbUser>(&host_sql)
        .fetch_all(&state.db)
        .await?;
    let admins = sqlx::query_as::<_, DbUser>(&format!("{} WHERE role = 'admin'", fetch_user_sql()))
        .fetch_all(&state.db)
        .await?;

    let mut player_sql = format!("{} WHERE role = 'player'", fetch_user_sql());
    if !game.is_empty() {
        player_sql.push_str(&format!(" AND LOWER(game) = LOWER('{}')", game.replace('\'', "''")));
    }
    if let Some(ref s) = search {
        player_sql.push_str(&format!(
            " AND (LOWER(handle) LIKE LOWER('{}') OR LOWER(name) LIKE LOWER('{}'))",
            s.replace('\'', "''"),
            s.replace('\'', "''")
        ));
    }
    let players = sqlx::query_as::<_, DbUser>(&player_sql)
        .fetch_all(&state.db)
        .await?;

    let mut recommended_hosts = Vec::new();
    for u in admins.iter().chain(hosts.iter().take(5)) {
        recommended_hosts.push(serialize_public_user(&state, u, user.id).await);
    }

    let mut most_active_players: Vec<(i64, &DbUser)> = Vec::new();
    for p in &players {
        let row = sqlx::query(
            "SELECT COUNT(*) as cnt FROM match_participants WHERE user_id = $1",
        )
        .bind(p.id)
        .fetch_one(&state.db)
        .await;
        let cnt: i64 = row.ok().and_then(|r| {
            use sqlx::Row;
            r.try_get::<i64, _>("cnt").ok()
        }).unwrap_or(0);
        most_active_players.push((cnt, p));
    }
    most_active_players.sort_by(|a, b| b.0.cmp(&a.0));
    most_active_players.truncate(10);
    let mut active_player_list = Vec::new();
    for (_, p) in &most_active_players {
        active_player_list.push(serialize_public_user(&state, p, user.id).await);
    }

    Ok(Json(json!({
        "recommendedHosts": recommended_hosts,
        "mostActivePlayers": active_player_list,
    })))
}

// ─── search_users ─────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

async fn search_users(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Value>> {
    let query = match q.q.as_deref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(q) => q,
        None => return Ok(Json(json!([]))),
    };
    let pattern = format!("%{}%", query.replace('\'', "''"));
    let rows = sqlx::query(
        "SELECT id, name, handle, avatar, role, game FROM users WHERE (LOWER(handle) LIKE LOWER($1) OR LOWER(name) LIKE LOWER($1)) AND id != $2 LIMIT 20",
    )
    .bind(&pattern)
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "handle": r.try_get::<Option<String>, _>("handle").unwrap_or(None),
        "avatar": r.try_get::<Option<String>, _>("avatar").unwrap_or(None),
        "role": r.try_get::<String, _>("role").unwrap_or_default(),
        "game": r.try_get::<Option<String>, _>("game").unwrap_or(None),
    })).collect();

    Ok(Json(json!(result)))
}

// ─── get_user_by_id (simple, lightweight) ────────────────────────────────────

async fn get_user_by_id(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let row = sqlx::query("SELECT id, name, handle, avatar, role, game FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("User not found"))?;
    use sqlx::Row;
    Ok(Json(json!({
        "id": row.try_get::<i32, _>("id").unwrap_or(0),
        "name": row.try_get::<Option<String>, _>("name").unwrap_or(None),
        "handle": row.try_get::<Option<String>, _>("handle").unwrap_or(None),
        "avatar": row.try_get::<Option<String>, _>("avatar").unwrap_or(Some("🔥".into())),
        "role": row.try_get::<String, _>("role").unwrap_or_default(),
        "game": row.try_get::<Option<String>, _>("game").unwrap_or(None),
    })))
}

// ─── get_user_by_key (full public profile) ────────────────────────────────────

async fn get_user_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;

    let is_following = sqlx::query(
        "SELECT id FROM follows WHERE follower_id = $1 AND following_id = $2",
    )
    .bind(user.id)
    .bind(target.id)
    .fetch_optional(&state.db)
    .await?
    .is_some();

    let match_rows = sqlx::query(
        "SELECT id, status FROM matches WHERE host_id = $1",
    )
    .bind(target.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    use sqlx::Row;
    let upcoming: Vec<Value> = match_rows.iter()
        .filter(|r| r.try_get::<String, _>("status").unwrap_or_default() == "upcoming")
        .map(|r| json!({ "id": r.try_get::<i32, _>("id").unwrap_or(0) }))
        .collect();
    let active: Vec<Value> = match_rows.iter()
        .filter(|r| r.try_get::<String, _>("status").unwrap_or_default() == "live")
        .map(|r| json!({ "id": r.try_get::<i32, _>("id").unwrap_or(0) }))
        .collect();

    let (total_matches, match_wins, win_rate_pct) = if target.role == "player" {
        let rows = sqlx::query(
            "SELECT COUNT(*) as total, COUNT(CASE WHEN rank = 1 THEN 1 END) as wins FROM match_participants WHERE user_id = $1",
        )
        .bind(target.id)
        .fetch_one(&state.db)
        .await;
        if let Ok(r) = rows {
            let total: i64 = r.try_get::<i64, _>("total").unwrap_or(0);
            let wins: i64 = r.try_get::<i64, _>("wins").unwrap_or(0);
            let rate = if total > 0 { (wins * 100 / total) as i32 } else { 0 };
            (total as i32, wins as i32, rate)
        } else {
            (0, 0, 0)
        }
    } else {
        (match_rows.len() as i32, 0, 0)
    };

    Ok(Json(json!({
        "id": target.id,
        "name": target.name,
        "handle": target.handle,
        "avatar": target.avatar.as_deref().unwrap_or("🔥"),
        "role": target.role,
        "game": target.game,
        "followersCount": target.followers_count.unwrap_or(0),
        "followingCount": target.following_count.unwrap_or(0),
        "matchesCount": total_matches,
        "matchWins": match_wins,
        "winRatePct": win_rate_pct,
        "tournamentWins": target.tournament_wins.unwrap_or(0),
        "isFollowing": is_following,
        "instagram": target.instagram,
        "discord": target.discord,
        "x": target.x,
        "youtube": target.youtube,
        "twitch": target.twitch,
        "bio": target.bio,
        "ingameRole": target.ingame_role,
        "isEsportsPlayer": target.is_esports_player.unwrap_or(false),
        "profileAnimation": target.profile_animation,
        "profileColor": target.profile_color,
        "equippedFrame": target.equipped_frame,
        "equippedBadge": target.equipped_badge,
        "equippedHandleColor": target.equipped_handle_color,
        "trustScore": target.trust_score.unwrap_or(500),
        "trustTier": target.trust_tier.as_deref().unwrap_or("Trusted"),
        "elo": target.elo.unwrap_or(1000),
        "eloTier": target.elo_tier.as_deref().unwrap_or("Bronze"),
        "gameUid": target.game_uid,
        "gameIgn": target.game_ign,
        "hostRatingAvg": target.host_rating_avg.unwrap_or(0.0),
        "hostRatingCount": target.host_rating_count.unwrap_or(0),
        "hostBadge": target.host_badge.as_deref().unwrap_or("New Host"),
        "paidMatchesPlayed": target.paid_matches_played.unwrap_or(0),
        "state": target.state,
        "loginStreak": target.login_streak.unwrap_or(0),
        "maxStreak": target.max_streak.unwrap_or(0),
        "earlyBird": target.early_bird.unwrap_or(false),
        "upcomingMatches": upcoming,
        "activeMatches": active,
    })))
}

// ─── follow_by_key / unfollow_by_key ─────────────────────────────────────────

async fn follow_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;
    if user.id == target.id {
        return Err(bad_request("Cannot follow yourself"));
    }
    let already = sqlx::query(
        "SELECT id FROM follows WHERE follower_id = $1 AND following_id = $2",
    )
    .bind(user.id)
    .bind(target.id)
    .fetch_optional(&state.db)
    .await?
    .is_some();
    if already {
        return Ok(Json(json!({ "success": true })));
    }
    sqlx::query("INSERT INTO follows (follower_id, following_id) VALUES ($1, $2)")
        .bind(user.id)
        .bind(target.id)
        .execute(&state.db)
        .await?;
    let _ = sqlx::query("UPDATE users SET following_count = following_count + 1 WHERE id = $1")
        .bind(user.id)
        .execute(&state.db)
        .await;
    let _ = sqlx::query("UPDATE users SET followers_count = followers_count + 1 WHERE id = $1")
        .bind(target.id)
        .execute(&state.db)
        .await;
    let follower_name = user.name.as_deref().unwrap_or(user.handle.as_deref().unwrap_or("Someone"));
    let msg = format!("{} started following you! 👀", follower_name);
    let state_clone = state.clone();
    let target_id = target.id;
    let user_id = user.id;
    tokio::spawn(async move {
        notify(
            &state_clone,
            target_id,
            "follow",
            &msg,
            Some(&format!("/users/{}", user_id)),
        )
        .await;
    });
    Ok(Json(json!({ "success": true })))
}

async fn unfollow_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;
    let deleted = sqlx::query(
        "DELETE FROM follows WHERE follower_id = $1 AND following_id = $2",
    )
    .bind(user.id)
    .bind(target.id)
    .execute(&state.db)
    .await?
    .rows_affected();
    if deleted > 0 {
        let _ = sqlx::query("UPDATE users SET following_count = GREATEST(0, following_count - 1) WHERE id = $1")
            .bind(user.id)
            .execute(&state.db)
            .await;
        let _ = sqlx::query("UPDATE users SET followers_count = GREATEST(0, followers_count - 1) WHERE id = $1")
            .bind(target.id)
            .execute(&state.db)
            .await;
    }
    Ok(Json(json!({ "success": true })))
}

// ─── followers_by_key / following_by_key ─────────────────────────────────────

async fn followers_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;
    let rows = sqlx::query(
        "SELECT u.id, u.name, u.handle, u.avatar, u.role FROM follows f LEFT JOIN users u ON u.id = f.follower_id WHERE f.following_id = $1",
    )
    .bind(target.id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "handle": r.try_get::<Option<String>, _>("handle").unwrap_or(None),
        "avatar": r.try_get::<Option<String>, _>("avatar").unwrap_or(Some("🔥".into())),
        "role": r.try_get::<Option<String>, _>("role").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

async fn following_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;
    let rows = sqlx::query(
        "SELECT u.id, u.name, u.handle, u.avatar, u.role FROM follows f LEFT JOIN users u ON u.id = f.following_id WHERE f.follower_id = $1",
    )
    .bind(target.id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "handle": r.try_get::<Option<String>, _>("handle").unwrap_or(None),
        "avatar": r.try_get::<Option<String>, _>("avatar").unwrap_or(Some("🔥".into())),
        "role": r.try_get::<Option<String>, _>("role").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

// ─── squad_by_key ─────────────────────────────────────────────────────────────

async fn squad_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;
    let rows = sqlx::query(
        "SELECT id, name, uid, ign, game, role, is_igl, is_backup, linked_user_id FROM squad_members WHERE user_id = $1",
    )
    .bind(target.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "uid": r.try_get::<Option<String>, _>("uid").unwrap_or(None),
        "ign": r.try_get::<Option<String>, _>("ign").unwrap_or(None),
        "game": r.try_get::<Option<String>, _>("game").unwrap_or(None),
        "role": r.try_get::<Option<String>, _>("role").unwrap_or(None),
        "isIgl": r.try_get::<Option<bool>, _>("is_igl").unwrap_or(Some(false)).unwrap_or(false),
        "isBackup": r.try_get::<Option<bool>, _>("is_backup").unwrap_or(Some(false)).unwrap_or(false),
        "linkedUserId": r.try_get::<Option<i32>, _>("linked_user_id").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

// ─── reviews_by_key / submit_review ──────────────────────────────────────────

async fn reviews_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;
    let rows = sqlx::query(
        "SELECT hr.id, hr.rating, hr.comment, hr.created_at, hr.reviewer_id, u.name as reviewer_name, u.handle as reviewer_handle, u.avatar as reviewer_avatar FROM host_reviews hr LEFT JOIN users u ON u.id = hr.reviewer_id WHERE hr.host_id = $1 ORDER BY hr.created_at DESC LIMIT 50",
    )
    .bind(target.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    let reviews: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "rating": r.try_get::<i32, _>("rating").unwrap_or(0),
        "comment": r.try_get::<Option<String>, _>("comment").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "reviewerName": r.try_get::<Option<String>, _>("reviewer_name").unwrap_or(None),
        "reviewerHandle": r.try_get::<Option<String>, _>("reviewer_handle").unwrap_or(None),
        "reviewerAvatar": r.try_get::<Option<String>, _>("reviewer_avatar").unwrap_or(None),
    })).collect();
    let avg_rating = if reviews.is_empty() {
        Value::Null
    } else {
        let sum: f64 = rows.iter()
            .map(|r| r.try_get::<i32, _>("rating").unwrap_or(0) as f64)
            .sum();
        json!(sum / reviews.len() as f64)
    };
    Ok(Json(json!({ "reviews": reviews, "avgRating": avg_rating, "count": reviews.len() })))
}

#[derive(Deserialize)]
struct SubmitReviewBody {
    rating: Option<i32>,
    comment: Option<String>,
    #[serde(rename = "matchId")]
    match_id: Option<i32>,
}

async fn submit_review(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
    Json(body): Json<SubmitReviewBody>,
) -> Result<Json<Value>> {
    let rating = body.rating.ok_or_else(|| bad_request("rating required"))?;
    if rating < 1 || rating > 5 {
        return Err(bad_request("Rating must be 1-5"));
    }
    let host = resolve_user(&state, &key).await?;
    if host.id == user.id {
        return Err(bad_request("Cannot review yourself"));
    }
    let existing = sqlx::query(
        "SELECT id FROM host_reviews WHERE reviewer_id = $1 AND host_id = $2",
    )
    .bind(user.id)
    .bind(host.id)
    .fetch_optional(&state.db)
    .await?;
    if existing.is_some() {
        return Err(bad_request("Already reviewed this host"));
    }
    let match_id = body.match_id.unwrap_or(0);
    sqlx::query(
        "INSERT INTO host_reviews (match_id, reviewer_id, host_id, rating, comment) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(match_id)
    .bind(user.id)
    .bind(host.id)
    .bind(rating)
    .bind(body.comment.as_deref())
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── esports_stats_by_key ─────────────────────────────────────────────────────

async fn esports_stats_by_key(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let target = resolve_user(&state, &key).await?;
    let rows = sqlx::query("SELECT game, stats FROM esports_stats WHERE user_id = $1")
        .bind(target.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "game": r.try_get::<Option<String>, _>("game").unwrap_or(None),
        "stats": r.try_get::<Option<Value>, _>("stats").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

// ─── h2h ─────────────────────────────────────────────────────────────────────

async fn h2h(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let me = sqlx::query_as::<_, DbUser>(&format!("{} WHERE id = $1", fetch_user_sql()))
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    let them = resolve_user(&state, &key).await?;

    async fn build_stats(state: &AppState, u: &DbUser) -> Value {
        use sqlx::Row;
        let row = sqlx::query(
            "SELECT COUNT(*) as total, COUNT(CASE WHEN rank = 1 THEN 1 END) as wins FROM match_participants WHERE user_id = $1",
        )
        .bind(u.id)
        .fetch_one(&state.db)
        .await;
        let (total, wins) = row.map(|r| {
            let t = r.try_get::<i64, _>("total").unwrap_or(0);
            let w = r.try_get::<i64, _>("wins").unwrap_or(0);
            (t, w)
        }).unwrap_or((0, 0));
        let win_rate = if total > 0 { (wins * 100 / total) as i32 } else { 0 };
        json!({
            "id": u.id,
            "name": u.name,
            "handle": u.handle,
            "avatar": u.avatar.as_deref().unwrap_or("🔥"),
            "game": u.game,
            "tournamentWins": u.tournament_wins.unwrap_or(0),
            "trustScore": u.trust_score.unwrap_or(500),
            "trustTier": u.trust_tier.as_deref().unwrap_or("Trusted"),
            "paidMatchesPlayed": u.paid_matches_played.unwrap_or(0),
            "matchesPlayed": total,
            "matchWins": wins,
            "winRatePct": win_rate,
            "isEsportsPlayer": u.is_esports_player.unwrap_or(false),
        })
    }

    let me_stats = build_stats(&state, &me).await;
    let them_stats = build_stats(&state, &them).await;
    Ok(Json(json!({ "me": me_stats, "them": them_stats })))
}

// ─── has_played_with ─────────────────────────────────────────────────────────

async fn has_played_with(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
) -> Result<Json<Value>> {
    let host = resolve_user(&state, &key).await?;
    let hosted = sqlx::query("SELECT id FROM matches WHERE host_id = $1")
        .bind(host.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    if hosted.is_empty() {
        return Ok(Json(json!({ "hasPlayed": false })));
    }
    use sqlx::Row;
    let ids: Vec<i32> = hosted.iter()
        .filter_map(|r| r.try_get::<i32, _>("id").ok())
        .collect();
    let id_list = ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let participated = sqlx::query(&format!(
        "SELECT id FROM match_participants WHERE user_id = $1 AND match_id IN ({}) LIMIT 1",
        id_list
    ))
    .bind(user.id)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);
    Ok(Json(json!({ "hasPlayed": participated.is_some() })))
}

// ─── send_squad_request ──────────────────────────────────────────────────────

#[derive(Deserialize)]
struct SquadRequestBody {
    game: Option<String>,
    role: Option<String>,
    uid: Option<String>,
    ign: Option<String>,
    #[serde(rename = "isBackup")]
    is_backup: Option<bool>,
}

async fn send_squad_request(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
    Json(body): Json<SquadRequestBody>,
) -> Result<Json<Value>> {
    let game = body.game.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("game required"))?;
    let target = resolve_user(&state, &key).await?;
    if target.id == user.id {
        return Err(bad_request("Cannot invite yourself"));
    }
    let existing = sqlx::query(
        "SELECT id FROM squad_requests WHERE from_user_id = $1 AND to_user_id = $2 AND status = 'pending'",
    )
    .bind(user.id)
    .bind(target.id)
    .fetch_optional(&state.db)
    .await?;
    if existing.is_some() {
        return Err(bad_request("Already sent a pending invite to this player"));
    }
    sqlx::query(
        "INSERT INTO squad_requests (from_user_id, to_user_id, game, role, uid, ign, is_backup, status) VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending')",
    )
    .bind(user.id)
    .bind(target.id)
    .bind(&game)
    .bind(body.role.as_deref())
    .bind(body.uid.as_deref())
    .bind(body.ign.as_deref())
    .bind(body.is_backup.unwrap_or(false))
    .execute(&state.db)
    .await?;
    let msg = format!(
        "{} invited you to their {} squad!",
        user.name.as_deref().unwrap_or(user.handle.as_deref().unwrap_or("Someone")),
        game
    );
    let state_clone = state.clone();
    let target_id = target.id;
    tokio::spawn(async move {
        notify(&state_clone, target_id, "squad_invite", &msg, Some("/notifications")).await;
    });
    Ok(Json(json!({ "success": true })))
}

// ─── my_squad / add_squad_member / remove_squad_member ───────────────────────

async fn my_squad(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT id, name, uid, ign, game, role, is_igl, is_backup, linked_user_id FROM squad_members WHERE user_id = $1",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "uid": r.try_get::<Option<String>, _>("uid").unwrap_or(None),
        "ign": r.try_get::<Option<String>, _>("ign").unwrap_or(None),
        "game": r.try_get::<Option<String>, _>("game").unwrap_or(None),
        "role": r.try_get::<Option<String>, _>("role").unwrap_or(None),
        "isIgl": r.try_get::<Option<bool>, _>("is_igl").unwrap_or(Some(false)).unwrap_or(false),
        "isBackup": r.try_get::<Option<bool>, _>("is_backup").unwrap_or(Some(false)).unwrap_or(false),
        "linkedUserId": r.try_get::<Option<i32>, _>("linked_user_id").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

#[derive(Deserialize)]
struct AddSquadMemberBody {
    name: Option<String>,
    uid: Option<String>,
    ign: Option<String>,
    game: Option<String>,
    role: Option<String>,
    #[serde(rename = "isIgl")]
    is_igl: Option<bool>,
    #[serde(rename = "isBackup")]
    is_backup: Option<bool>,
    #[serde(rename = "linkedUserId")]
    linked_user_id: Option<i32>,
}

async fn add_squad_member(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<AddSquadMemberBody>,
) -> Result<Json<Value>> {
    let game = body.game.as_deref().unwrap_or("").to_string();
    let is_backup = body.is_backup.unwrap_or(false);
    use sqlx::Row;
    let existing = sqlx::query(
        "SELECT id, is_backup FROM squad_members WHERE user_id = $1 AND game = $2",
    )
    .bind(user.id)
    .bind(&game)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    let main_count = existing.iter().filter(|r| !r.try_get::<bool, _>("is_backup").unwrap_or(false)).count();
    let backup_count = existing.iter().filter(|r| r.try_get::<bool, _>("is_backup").unwrap_or(false)).count();
    if is_backup && backup_count >= 2 {
        return Err(bad_request("Maximum 2 backup members allowed."));
    }
    if !is_backup && main_count >= 4 {
        return Err(bad_request("Maximum 4 main members allowed."));
    }
    let name = body.name.as_deref().unwrap_or("Player").to_string();
    let uid = body.uid.as_deref().unwrap_or("—").to_string();
    let row = sqlx::query(
        "INSERT INTO squad_members (user_id, name, uid, ign, game, role, is_igl, is_backup, linked_user_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    )
    .bind(user.id)
    .bind(&name)
    .bind(&uid)
    .bind(body.ign.as_deref())
    .bind(if game.is_empty() { None } else { Some(game.as_str()) })
    .bind(body.role.as_deref())
    .bind(body.is_igl.unwrap_or(false))
    .bind(is_backup)
    .bind(body.linked_user_id)
    .fetch_one(&state.db)
    .await?;
    let id: i32 = row.try_get("id").unwrap_or(0);
    Ok(Json(json!({
        "id": id, "name": name, "uid": uid,
        "ign": body.ign, "game": body.game,
        "role": body.role, "isIgl": body.is_igl.unwrap_or(false),
        "isBackup": is_backup, "linkedUserId": body.linked_user_id,
    })))
}

async fn remove_squad_member(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(member_id): Path<i32>,
) -> Result<Json<Value>> {
    let existing = sqlx::query(
        "SELECT id FROM squad_members WHERE id = $1 AND user_id = $2",
    )
    .bind(member_id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?;
    if existing.is_none() {
        return Err(not_found("Squad member not found"));
    }
    sqlx::query("DELETE FROM squad_members WHERE id = $1")
        .bind(member_id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── my_squad_requests / respond_squad_request ───────────────────────────────

async fn my_squad_requests(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT sr.id, sr.game, sr.role, sr.is_backup, sr.status, sr.created_at, sr.from_user_id, u.name as from_name, u.handle as from_handle, u.avatar as from_avatar FROM squad_requests sr LEFT JOIN users u ON u.id = sr.from_user_id WHERE sr.to_user_id = $1 AND sr.status = 'pending'",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "game": r.try_get::<Option<String>, _>("game").unwrap_or(None),
        "role": r.try_get::<Option<String>, _>("role").unwrap_or(None),
        "isBackup": r.try_get::<Option<bool>, _>("is_backup").unwrap_or(Some(false)).unwrap_or(false),
        "status": r.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "fromUserId": r.try_get::<Option<i32>, _>("from_user_id").unwrap_or(None),
        "fromName": r.try_get::<Option<String>, _>("from_name").unwrap_or(None),
        "fromHandle": r.try_get::<Option<String>, _>("from_handle").unwrap_or(None),
        "fromAvatar": r.try_get::<Option<String>, _>("from_avatar").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

#[derive(Deserialize)]
struct SquadRequestActionBody {
    action: Option<String>,
}

async fn respond_squad_request(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(request_id): Path<i32>,
    Json(body): Json<SquadRequestActionBody>,
) -> Result<Json<Value>> {
    let action = body.action.as_deref().ok_or_else(|| bad_request("action required"))?;
    if !["accept", "reject"].contains(&action) {
        return Err(bad_request("Action must be accept or reject"));
    }
    let req_row = sqlx::query(
        "SELECT id, from_user_id, game, role, is_backup, uid, ign FROM squad_requests WHERE id = $1 AND to_user_id = $2",
    )
    .bind(request_id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| not_found("Request not found"))?;
    let new_status = if action == "accept" { "accepted" } else { "rejected" };
    sqlx::query("UPDATE squad_requests SET status = $1 WHERE id = $2")
        .bind(new_status)
        .bind(request_id)
        .execute(&state.db)
        .await?;
    use sqlx::Row;
    if action == "accept" {
        let from_user_id: i32 = req_row.try_get("from_user_id").unwrap_or(0);
        let game: Option<String> = req_row.try_get("game").unwrap_or(None);
        let role: Option<String> = req_row.try_get("role").unwrap_or(None);
        let is_backup: bool = req_row.try_get("is_backup").unwrap_or(false);
        let uid: Option<String> = req_row.try_get("uid").unwrap_or(None);
        let ign: Option<String> = req_row.try_get("ign").unwrap_or(None);
        let name = user.name.as_deref().unwrap_or(user.handle.as_deref().unwrap_or("Player"));
        let _ = sqlx::query(
            "INSERT INTO squad_members (user_id, name, uid, ign, game, role, is_igl, is_backup, linked_user_id) VALUES ($1, $2, $3, $4, $5, $6, false, $7, $8)",
        )
        .bind(from_user_id)
        .bind(name)
        .bind(uid.as_deref().unwrap_or("—"))
        .bind(ign.as_deref())
        .bind(game.as_deref())
        .bind(role.as_deref())
        .bind(is_backup)
        .bind(user.id)
        .execute(&state.db)
        .await;
        let accept_msg = format!("{} accepted your squad invite!", name);
        let state_clone = state.clone();
        tokio::spawn(async move {
            notify(&state_clone, from_user_id, "squad_accepted", &accept_msg, Some("/notifications")).await;
        });
    }
    Ok(Json(json!({ "success": true })))
}

// ─── my_esports_stats / update_esports_stats ─────────────────────────────────

async fn my_esports_stats(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query("SELECT game, stats FROM esports_stats WHERE user_id = $1")
        .bind(user.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "game": r.try_get::<Option<String>, _>("game").unwrap_or(None),
        "stats": r.try_get::<Option<Value>, _>("stats").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

#[derive(Deserialize)]
struct UpdateEsportsStatsBody {
    game: Option<String>,
    stats: Option<Value>,
}

async fn update_esports_stats(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<UpdateEsportsStatsBody>,
) -> Result<Json<Value>> {
    let game = body.game.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("game required"))?;
    let stats = body.stats.unwrap_or(json!({}));
    sqlx::query(
        "INSERT INTO esports_stats (user_id, game, stats) VALUES ($1, $2, $3) ON CONFLICT (user_id, game) DO UPDATE SET stats = $3",
    )
    .bind(user.id)
    .bind(&game)
    .bind(&stats)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── toggle_lft ───────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ToggleLftBody {
    #[serde(rename = "isLFT")]
    is_lft: Option<bool>,
    #[serde(rename = "lftRole")]
    lft_role: Option<String>,
}

async fn toggle_lft(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<ToggleLftBody>,
) -> Result<Json<Value>> {
    let is_lft = body.is_lft.unwrap_or(false);
    sqlx::query("UPDATE users SET is_lft = $1, lft_role = $2 WHERE id = $3")
        .bind(is_lft)
        .bind(body.lft_role.as_deref())
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "isLFT": is_lft, "lftRole": body.lft_role })))
}

// ─── update_full_profile ─────────────────────────────────────────────────────

#[derive(Deserialize)]
struct UpdateFullProfileBody {
    name: Option<String>,
    handle: Option<String>,
    avatar: Option<String>,
    instagram: Option<String>,
    discord: Option<String>,
    x: Option<String>,
    youtube: Option<String>,
    twitch: Option<String>,
    game: Option<String>,
    #[serde(rename = "gameUid")]
    game_uid: Option<String>,
    bio: Option<String>,
    #[serde(rename = "ingameRole")]
    ingame_role: Option<String>,
    #[serde(rename = "profileAnimation")]
    profile_animation: Option<String>,
    #[serde(rename = "profileColor")]
    profile_color: Option<String>,
    state: Option<String>,
    #[serde(rename = "isEsportsPlayer")]
    is_esports_player: Option<bool>,
}

async fn update_full_profile(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<UpdateFullProfileBody>,
) -> Result<Json<Value>> {
    // Direct update with COALESCE to only set provided fields
    sqlx::query(
        "UPDATE users SET
            name = COALESCE($1, name),
            handle = COALESCE($2, handle),
            avatar = COALESCE($3, avatar),
            instagram = $4,
            discord = $5,
            x = $6,
            bio = $7,
            state = $8,
            profile_animation = $9,
            profile_color = $10,
            game = COALESCE($11, game),
            game_uid = COALESCE($12, game_uid),
            ingame_role = $13,
            youtube = $14,
            twitch = $15
        WHERE id = $16",
    )
    .bind(body.name.as_deref())
    .bind(body.handle.as_deref())
    .bind(body.avatar.as_deref())
    .bind(body.instagram.as_deref())
    .bind(body.discord.as_deref())
    .bind(body.x.as_deref())
    .bind(body.bio.as_deref())
    .bind(body.state.as_deref())
    .bind(body.profile_animation.as_deref())
    .bind(body.profile_color.as_deref())
    .bind(body.game.as_deref())
    .bind(body.game_uid.as_deref())
    .bind(body.ingame_role.as_deref())
    .bind(body.youtube.as_deref())
    .bind(body.twitch.as_deref())
    .bind(user.id)
    .execute(&state.db)
    .await?;
    let updated = sqlx::query_as::<_, DbUser>(&format!("{} WHERE id = $1", fetch_user_sql()))
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(updated.serialize()))
}

// ─── notifications ────────────────────────────────────────────────────────────

async fn notifications(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT id, type, message, read, link, created_at FROM notifications WHERE user_id = $1 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|n| json!({
        "id": n.try_get::<i32, _>("id").unwrap_or(0),
        "type": n.try_get::<Option<String>, _>("type").unwrap_or(None),
        "message": n.try_get::<Option<String>, _>("message").unwrap_or(None),
        "read": n.try_get::<Option<bool>, _>("read").unwrap_or(Some(false)).unwrap_or(false),
        "link": n.try_get::<Option<String>, _>("link").unwrap_or(None),
        "createdAt": n.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
    })).collect();
    Ok(Json(json!(result)))
}

// ─── list_lft ─────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct LftQuery {
    game: Option<String>,
}

async fn list_lft(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(q): Query<LftQuery>,
) -> Result<Json<Value>> {
    let game_filter = q.game.as_deref().unwrap_or("");
    let sql = if game_filter.is_empty() {
        format!(
            "{} WHERE is_lft = true AND role = 'player' ORDER BY elo DESC NULLS LAST LIMIT 20",
            fetch_user_sql()
        )
    } else {
        format!(
            "{} WHERE is_lft = true AND role = 'player' AND LOWER(game) = LOWER('{}') ORDER BY elo DESC NULLS LAST LIMIT 20",
            fetch_user_sql(),
            game_filter.replace('\'', "''")
        )
    };
    let rows = sqlx::query_as::<_, DbUser>(&sql)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    let mut result = Vec::new();
    for u in &rows {
        result.push(serialize_public_user(&state, u, user.id).await);
    }
    Ok(Json(json!(result)))
}

// ─── apply_lft / leave_lft ───────────────────────────────────────────────────

#[derive(Deserialize)]
struct ApplyLftBody {
    #[serde(rename = "ingameRole")]
    ingame_role: Option<String>,
}

async fn apply_lft(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<ApplyLftBody>,
) -> Result<Json<Value>> {
    if !user.is_esports_player.unwrap_or(false) {
        return Err(forbidden("Only esports-verified players can apply for LFT"));
    }
    let role = body.ingame_role.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("ingameRole required"))?;
    sqlx::query("UPDATE users SET ingame_role = $1 WHERE id = $2")
        .bind(&role)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

async fn leave_lft(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    sqlx::query("UPDATE users SET ingame_role = NULL WHERE id = $1")
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── list_complaints / submit_complaint ──────────────────────────────────────

async fn list_complaints(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT id, against_user_id, type, description, status, created_at FROM complaints WHERE complainant_id = $1 ORDER BY created_at DESC",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|c| json!({
        "id": c.try_get::<i32, _>("id").unwrap_or(0),
        "againstUserId": c.try_get::<Option<i32>, _>("against_user_id").unwrap_or(None),
        "type": c.try_get::<Option<String>, _>("type").unwrap_or(None),
        "description": c.try_get::<Option<String>, _>("description").unwrap_or(None),
        "status": c.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": c.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
    })).collect();
    Ok(Json(json!(result)))
}

#[derive(Deserialize)]
struct ComplaintBody {
    #[serde(rename = "againstUserId")]
    against_user_id: Option<i32>,
    #[serde(rename = "type")]
    complaint_type: Option<String>,
    description: Option<String>,
    #[serde(rename = "matchId")]
    match_id: Option<i32>,
}

async fn submit_complaint(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<ComplaintBody>,
) -> Result<Json<Value>> {
    let against = body.against_user_id.ok_or_else(|| bad_request("againstUserId required"))?;
    let ctype = body.complaint_type.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("type required"))?;
    let desc = body.description.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("description required"))?;
    if user.id == against {
        return Err(bad_request("Cannot complain against yourself"));
    }
    sqlx::query(
        "INSERT INTO complaints (complainant_id, against_user_id, type, description, match_id, status) VALUES ($1, $2, $3, $4, $5, 'pending')",
    )
    .bind(user.id)
    .bind(against)
    .bind(&ctype)
    .bind(&desc)
    .bind(body.match_id)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "success": true, "message": "Complaint submitted" })))
}

// ─── submit_general_complaint (POST /complaints) ─────────────────────────────

#[derive(Deserialize)]
struct GeneralComplaintBody {
    subject: Option<String>,
    description: Option<String>,
    #[serde(rename = "hostHandle")]
    host_handle: Option<String>,
    #[serde(rename = "imageUrl")]
    image_url: Option<String>,
}

async fn submit_general_complaint(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<GeneralComplaintBody>,
) -> Result<Json<Value>> {
    let subject = body.subject.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("subject required"))?;
    let desc = body.description.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("description required"))?;
    sqlx::query(
        "INSERT INTO complaints (complainant_id, type, description, status) VALUES ($1, $2, $3, 'pending')",
    )
    .bind(user.id)
    .bind(&subject)
    .bind(&desc)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── update_profile (existing, simpler version) ──────────────────────────────

#[derive(Deserialize)]
struct UpdateProfileBody {
    bio: Option<String>,
    state: Option<String>,
    city: Option<String>,
    instagram: Option<String>,
    discord: Option<String>,
    x: Option<String>,
    youtube: Option<String>,
    twitch: Option<String>,
    #[serde(rename = "profileColor")]
    profile_color: Option<String>,
    #[serde(rename = "gameIgn")]
    game_ign: Option<String>,
}

async fn update_profile(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<UpdateProfileBody>,
) -> Result<Json<Value>> {
    sqlx::query(
        "UPDATE users SET bio = $1, state = $2, city = $3, instagram = $4, discord = $5, x = $6, youtube = $7, twitch = $8, profile_color = $9, game_ign = $10 WHERE id = $11",
    )
    .bind(body.bio.as_deref())
    .bind(body.state.as_deref())
    .bind(body.city.as_deref())
    .bind(body.instagram.as_deref())
    .bind(body.discord.as_deref())
    .bind(body.x.as_deref())
    .bind(body.youtube.as_deref())
    .bind(body.twitch.as_deref())
    .bind(body.profile_color.as_deref())
    .bind(body.game_ign.as_deref())
    .bind(user.id)
    .execute(&state.db)
    .await?;
    let updated = sqlx::query_as::<_, DbUser>(&format!("{} WHERE id = $1", fetch_user_sql()))
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(updated.serialize()))
}

// ─── apply_esports ────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct EsportsApplyBody {
    #[serde(rename = "gameIgn")]
    game_ign: Option<String>,
    #[serde(rename = "screenshotUrl")]
    screenshot_url: Option<String>,
}

async fn apply_esports(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<EsportsApplyBody>,
) -> Result<Json<Value>> {
    let game_ign = body.game_ign.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("gameIgn required"))?;
    let screenshot_url = body.screenshot_url.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("screenshotUrl required"))?;
    sqlx::query(
        "INSERT INTO esports_stats (user_id, game_ign, verification_screenshot, status) VALUES ($1, $2, $3, 'pending') ON CONFLICT (user_id) DO UPDATE SET game_ign = $2, verification_screenshot = $3, status = 'pending'",
    )
    .bind(user.id)
    .bind(&game_ign)
    .bind(&screenshot_url)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "success": true, "message": "Application submitted for review" })))
}

// ─── trust_history ────────────────────────────────────────────────────────────

async fn trust_history(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT id, event_type, point_change, reason, created_at FROM trust_score_events WHERE user_id = $1 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|e| json!({
        "id": e.try_get::<i32, _>("id").unwrap_or(0),
        "eventType": e.try_get::<Option<String>, _>("event_type").unwrap_or(None),
        "pointChange": e.try_get::<Option<i32>, _>("point_change").unwrap_or(None),
        "reason": e.try_get::<Option<String>, _>("reason").unwrap_or(None),
        "createdAt": e.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
    })).collect();
    Ok(Json(json!(result)))
}

// ─── Conversations / DM messages ─────────────────────────────────────────────

async fn list_conversations(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT DISTINCT CASE WHEN from_user_id = $1 THEN to_user_id ELSE from_user_id END as partner_id FROM messages WHERE from_user_id = $1 OR to_user_id = $1",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    let mut conversations = Vec::new();
    for row in &rows {
        let partner_id: i32 = row.try_get("partner_id").unwrap_or(0);
        let partner = sqlx::query(
            "SELECT id, name, handle, avatar, role FROM users WHERE id = $1",
        )
        .bind(partner_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
        if partner.is_none() { continue; }
        let partner = partner.unwrap();
        let last_msg = sqlx::query(
            "SELECT content, created_at, from_user_id FROM messages WHERE (from_user_id = $1 AND to_user_id = $2) OR (from_user_id = $2 AND to_user_id = $1) ORDER BY created_at DESC LIMIT 1",
        )
        .bind(user.id)
        .bind(partner_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);
        let unread_count_row = sqlx::query(
            "SELECT COUNT(*) as cnt FROM messages WHERE from_user_id = $1 AND to_user_id = $2 AND read = false",
        )
        .bind(partner_id)
        .bind(user.id)
        .fetch_one(&state.db)
        .await;
        let unread: i64 = unread_count_row.ok().and_then(|r| r.try_get("cnt").ok()).unwrap_or(0);
        conversations.push(json!({
            "userId": partner.try_get::<i32, _>("id").unwrap_or(0),
            "name": partner.try_get::<Option<String>, _>("name").unwrap_or(None),
            "handle": partner.try_get::<Option<String>, _>("handle").unwrap_or(None),
            "avatar": partner.try_get::<Option<String>, _>("avatar").unwrap_or(Some("🔥".into())),
            "role": partner.try_get::<Option<String>, _>("role").unwrap_or(None),
            "lastMessage": last_msg.as_ref().and_then(|r| r.try_get::<Option<String>, _>("content").ok()).flatten(),
            "lastMessageAt": last_msg.as_ref().and_then(|r| r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").ok()).flatten().map(|d| d.to_rfc3339()),
            "unreadCount": unread,
        }));
    }
    Ok(Json(json!(conversations)))
}

async fn get_conversation(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(partner_id): Path<i32>,
) -> Result<Json<Value>> {
    let _partner = sqlx::query("SELECT id FROM users WHERE id = $1")
        .bind(partner_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("User not found"))?;
    let rows = sqlx::query(
        "SELECT id, from_user_id, to_user_id, content, created_at, read FROM messages WHERE (from_user_id = $1 AND to_user_id = $2) OR (from_user_id = $2 AND to_user_id = $1) ORDER BY created_at ASC",
    )
    .bind(user.id)
    .bind(partner_id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|m| {
        let msg_id: i32 = m.try_get("id").unwrap_or(0);
        json!({
            "id": msg_id,
            "fromUserId": m.try_get::<i32, _>("from_user_id").unwrap_or(0),
            "toUserId": m.try_get::<i32, _>("to_user_id").unwrap_or(0),
            "content": m.try_get::<Option<String>, _>("content").unwrap_or(None),
            "createdAt": m.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
            "read": m.try_get::<Option<bool>, _>("read").unwrap_or(Some(false)).unwrap_or(false),
            "reactions": json!({}),
        })
    }).collect();
    Ok(Json(json!(result)))
}

async fn mark_conversation_read(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(partner_id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query(
        "UPDATE messages SET read = true WHERE from_user_id = $1 AND to_user_id = $2",
    )
    .bind(partner_id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "success": true })))
}

#[derive(Deserialize)]
struct SendDmBody {
    #[serde(rename = "toUserId")]
    to_user_id: Option<i32>,
    content: Option<String>,
}

async fn send_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<SendDmBody>,
) -> Result<Json<Value>> {
    let to_user_id = body.to_user_id.ok_or_else(|| bad_request("toUserId required"))?;
    let content = body.content.as_deref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        .ok_or_else(|| bad_request("content required"))?;
    if user.id == to_user_id {
        return Err(bad_request("Cannot message yourself"));
    }
    let target = sqlx::query("SELECT id, role FROM users WHERE id = $1")
        .bind(to_user_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("User not found"))?;
    use sqlx::Row;
    let target_role: String = target.try_get("role").unwrap_or_default();
    if user.role == "player" && target_role == "admin" {
        return Err(forbidden("You are not allowed to message this user"));
    }
    let existing_req = sqlx::query(
        "SELECT id, status, from_user_id FROM message_requests WHERE (from_user_id = $1 AND to_user_id = $2) OR (from_user_id = $2 AND to_user_id = $1)",
    )
    .bind(user.id)
    .bind(to_user_id)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);
    if let Some(ref req) = existing_req {
        let status: String = req.try_get("status").unwrap_or_default();
        let from_id: i32 = req.try_get("from_user_id").unwrap_or(0);
        if status == "declined" {
            return Err(forbidden("This user has declined your message request"));
        }
        if status == "pending" && from_id == user.id {
            return Err(forbidden("Your message request is still pending"));
        }
    }
    let existing_msgs = sqlx::query(
        "SELECT id FROM messages WHERE (from_user_id = $1 AND to_user_id = $2) OR (from_user_id = $2 AND to_user_id = $1) LIMIT 1",
    )
    .bind(user.id)
    .bind(to_user_id)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);
    if existing_req.is_none() && existing_msgs.is_none() {
        sqlx::query(
            "INSERT INTO message_requests (from_user_id, to_user_id, first_message, status) VALUES ($1, $2, $3, 'pending')",
        )
        .bind(user.id)
        .bind(to_user_id)
        .bind(&content)
        .execute(&state.db)
        .await?;
        return Ok(Json(json!({ "success": true, "isRequest": true })));
    }
    let row = sqlx::query(
        "INSERT INTO messages (from_user_id, to_user_id, content) VALUES ($1, $2, $3) RETURNING id, created_at",
    )
    .bind(user.id)
    .bind(to_user_id)
    .bind(&content)
    .fetch_one(&state.db)
    .await?;
    let msg_id: i32 = row.try_get("id").unwrap_or(0);
    state.emit_to_user(to_user_id, "dm:message", json!({
        "id": msg_id,
        "fromUserId": user.id,
        "toUserId": to_user_id,
        "content": content,
        "read": false,
        "reactions": {},
    }));
    Ok(Json(json!({ "success": true, "isRequest": false })))
}

#[derive(Deserialize)]
struct ReactDmBody {
    emoji: Option<String>,
}

async fn react_dm_message(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
    Json(body): Json<ReactDmBody>,
) -> Result<Json<Value>> {
    let emoji = body.emoji.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("emoji required"))?;
    let existing = sqlx::query(
        "SELECT id FROM message_reactions WHERE message_id = $1 AND user_id = $2 AND emoji = $3",
    )
    .bind(id)
    .bind(user.id)
    .bind(&emoji)
    .fetch_optional(&state.db)
    .await?;
    if existing.is_some() {
        sqlx::query(
            "DELETE FROM message_reactions WHERE message_id = $1 AND user_id = $2 AND emoji = $3",
        )
        .bind(id)
        .bind(user.id)
        .bind(&emoji)
        .execute(&state.db)
        .await?;
        Ok(Json(json!({ "action": "removed" })))
    } else {
        sqlx::query(
            "INSERT INTO message_reactions (message_id, user_id, emoji) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(user.id)
        .bind(&emoji)
        .execute(&state.db)
        .await?;
        Ok(Json(json!({ "action": "added" })))
    }
}

// ─── Message requests ─────────────────────────────────────────────────────────

async fn list_message_requests(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT mr.id, mr.from_user_id, mr.first_message, mr.created_at, u.name, u.handle, u.avatar, u.role FROM message_requests mr LEFT JOIN users u ON u.id = mr.from_user_id WHERE mr.to_user_id = $1 AND mr.status = 'pending'",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "fromUserId": r.try_get::<Option<i32>, _>("from_user_id").unwrap_or(None),
        "firstMessage": r.try_get::<Option<String>, _>("first_message").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "sender": {
            "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
            "handle": r.try_get::<Option<String>, _>("handle").unwrap_or(None),
            "avatar": r.try_get::<Option<String>, _>("avatar").unwrap_or(None),
            "role": r.try_get::<Option<String>, _>("role").unwrap_or(None),
        },
    })).collect();
    Ok(Json(json!(result)))
}

async fn sent_message_requests(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT mr.id, mr.to_user_id, mr.first_message, mr.status, mr.created_at, u.name, u.handle, u.avatar, u.role FROM message_requests mr LEFT JOIN users u ON u.id = mr.to_user_id WHERE mr.from_user_id = $1",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    use sqlx::Row;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "toUserId": r.try_get::<Option<i32>, _>("to_user_id").unwrap_or(None),
        "firstMessage": r.try_get::<Option<String>, _>("first_message").unwrap_or(None),
        "status": r.try_get::<Option<String>, _>("status").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "recipient": {
            "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
            "handle": r.try_get::<Option<String>, _>("handle").unwrap_or(None),
            "avatar": r.try_get::<Option<String>, _>("avatar").unwrap_or(None),
            "role": r.try_get::<Option<String>, _>("role").unwrap_or(None),
        },
    })).collect();
    Ok(Json(json!(result)))
}

async fn accept_message_request(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(from_id): Path<i32>,
) -> Result<Json<Value>> {
    let req = sqlx::query(
        "SELECT id, first_message FROM message_requests WHERE from_user_id = $1 AND to_user_id = $2 AND status = 'pending'",
    )
    .bind(from_id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| not_found("Request not found"))?;
    use sqlx::Row;
    let req_id: i32 = req.try_get("id").unwrap_or(0);
    let first_msg: Option<String> = req.try_get("first_message").unwrap_or(None);
    sqlx::query("UPDATE message_requests SET status = 'accepted' WHERE id = $1")
        .bind(req_id)
        .execute(&state.db)
        .await?;
    if let Some(content) = first_msg {
        let row = sqlx::query(
            "INSERT INTO messages (from_user_id, to_user_id, content) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(from_id)
        .bind(user.id)
        .bind(&content)
        .fetch_one(&state.db)
        .await?;
        let msg_id: i32 = row.try_get("id").unwrap_or(0);
        state.emit_to_user(from_id, "dm:message", json!({
            "id": msg_id,
            "fromUserId": from_id,
            "toUserId": user.id,
            "content": content,
            "read": false,
            "reactions": {},
        }));
        state.emit_to_user(from_id, "request:accepted", json!({ "by": user.id }));
    }
    Ok(Json(json!({ "success": true })))
}

async fn decline_message_request(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(from_id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query(
        "UPDATE message_requests SET status = 'declined' WHERE from_user_id = $1 AND to_user_id = $2",
    )
    .bind(from_id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    Ok(Json(json!({ "success": true })))
}
