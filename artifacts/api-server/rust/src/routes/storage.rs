use crate::auth_middleware::AuthUser;
use crate::error::{bad_request, AppError, Result};
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::{Multipart, Path, State},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/storage/upload", post(upload))
        .route("/storage/delete", post(delete_object))
        .route("/storage/uploads/request-url", post(request_upload_url))
        .route("/storage/uploads/file", post(upload_file))
        .route("/storage/public-objects/*file_path", get(serve_public_object))
        .route("/storage/objects/*path", get(serve_object))
}

// ─── upload (existing, multipart) ────────────────────────────────────────────

async fn upload(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    mut multipart: Multipart,
) -> Result<Json<Value>> {
    let mut file_bytes: Option<Bytes> = None;
    let mut file_name = String::from("upload");
    let mut mime_type = String::from("application/octet-stream");
    let mut upload_context = String::from("general");

    while let Some(field) = multipart.next_field().await.map_err(|e| bad_request(e.to_string()))? {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" => {
                file_name = field.file_name().unwrap_or("upload").to_string();
                mime_type = field.content_type().unwrap_or("application/octet-stream").to_string();
                file_bytes = Some(field.bytes().await.map_err(|e| bad_request(e.to_string()))?);
            }
            "context" => {
                upload_context = field.text().await.map_err(|e| bad_request(e.to_string()))?;
            }
            _ => {
                let _ = field.bytes().await;
            }
        }
    }

    let bytes = file_bytes.ok_or_else(|| bad_request("No file provided"))?;
    if bytes.is_empty() {
        return Err(bad_request("Empty file"));
    }

    let max_bytes: usize = match upload_context.as_str() {
        "receipt" => 5 * 1024 * 1024,
        "matchResult" => 6 * 1024 * 1024,
        "gameVerification" => 4 * 1024 * 1024,
        "avatar" => 2 * 1024 * 1024,
        _ => 5 * 1024 * 1024,
    };
    if bytes.len() > max_bytes {
        return Err(bad_request(format!("File too large. Max size: {} MB", max_bytes / 1024 / 1024)));
    }

    let ext = if mime_type.contains("jpeg") || mime_type.contains("jpg") { "jpg" }
        else if mime_type.contains("png") { "png" }
        else if mime_type.contains("webp") { "webp" }
        else if mime_type.contains("pdf") { "pdf" }
        else { "bin" };

    let object_key = format!("{}/{}.{}", upload_context, Uuid::new_v4(), ext);
    store_object(&state, &object_key, &mime_type, &bytes).await
}

// ─── upload_file (POST /storage/uploads/file) ─────────────────────────────────

async fn upload_file(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    mut multipart: Multipart,
) -> Result<Json<Value>> {
    let mut file_bytes: Option<Bytes> = None;
    let mut mime_type = String::from("application/octet-stream");
    let mut upload_context = String::from("general");

    while let Some(field) = multipart.next_field().await.map_err(|e| bad_request(e.to_string()))? {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" => {
                mime_type = field.content_type().unwrap_or("application/octet-stream").to_string();
                file_bytes = Some(field.bytes().await.map_err(|e| bad_request(e.to_string()))?);
            }
            "context" | "bucket" => {
                upload_context = field.text().await.map_err(|e| bad_request(e.to_string()))?;
            }
            _ => {
                let _ = field.bytes().await;
            }
        }
    }

    let bytes = file_bytes.ok_or_else(|| bad_request("No file provided"))?;
    if bytes.is_empty() {
        return Err(bad_request("Empty file"));
    }

    let ext = if mime_type.contains("jpeg") || mime_type.contains("jpg") { "jpg" }
        else if mime_type.contains("png") { "png" }
        else if mime_type.contains("webp") { "webp" }
        else if mime_type.contains("pdf") { "pdf" }
        else { "bin" };

    let object_key = format!("{}/{}.{}", upload_context, Uuid::new_v4(), ext);
    store_object(&state, &object_key, &mime_type, &bytes).await
}

// ─── request_upload_url (POST /storage/uploads/request-url) ──────────────────

#[derive(Deserialize)]
struct RequestUrlBody {
    #[serde(rename = "fileName")]
    file_name: Option<String>,
    #[serde(rename = "fileType")]
    file_type: Option<String>,
    #[serde(rename = "context")]
    context: Option<String>,
}

async fn request_upload_url(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Json(body): Json<RequestUrlBody>,
) -> Result<Json<Value>> {
    let context = body.context.as_deref().unwrap_or("general");
    let mime_type = body.file_type.as_deref().unwrap_or("application/octet-stream");
    let ext = if mime_type.contains("jpeg") || mime_type.contains("jpg") { "jpg" }
        else if mime_type.contains("png") { "png" }
        else if mime_type.contains("webp") { "webp" }
        else if mime_type.contains("pdf") { "pdf" }
        else { "bin" };
    let object_key = format!("{}/{}.{}", context, Uuid::new_v4(), ext);

    // If object storage is configured, return the actual upload URL
    if let Some(bucket_id) = &state.object_storage_bucket_id {
        if let Ok(token) = std::env::var("REPLIT_OBJECT_STORE_TOKEN") {
            let upload_url = format!(
                "https://object-storage.replit.com/v1/object/{}/{}",
                bucket_id, object_key
            );
            return Ok(Json(json!({
                "uploadUrl": upload_url,
                "key": object_key,
                "method": "PUT",
                "headers": {
                    "Authorization": format!("Bearer {}", token),
                    "Content-Type": mime_type,
                },
                "publicUrl": upload_url,
            })));
        }
    }

    // Fallback: return an upload URL pointing to our own endpoint
    Ok(Json(json!({
        "uploadUrl": "/api/storage/uploads/file",
        "key": object_key,
        "method": "POST",
        "headers": {},
        "publicUrl": format!("/api/storage/public-objects/{}", object_key),
    })))
}

// ─── serve_public_object (GET /storage/public-objects/*) ─────────────────────

async fn serve_public_object(
    State(state): State<Arc<AppState>>,
    Path(file_path): Path<String>,
) -> Result<Json<Value>> {
    // Try to proxy from object storage if configured
    if let Some(bucket_id) = &state.object_storage_bucket_id {
        if let Ok(token) = std::env::var("REPLIT_OBJECT_STORE_TOKEN") {
            let url = format!(
                "https://object-storage.replit.com/v1/object/{}/{}",
                bucket_id, file_path
            );
            let client = reqwest::Client::new();
            if let Ok(resp) = client.get(&url)
                .header("Authorization", format!("Bearer {}", token))
                .send()
                .await
            {
                if resp.status().is_success() {
                    return Ok(Json(json!({ "url": url })));
                }
            }
        }
    }
    // Try local /tmp fallback
    let local_path = format!("/tmp/{}", file_path.replace('/', "_"));
    if tokio::fs::metadata(&local_path).await.is_ok() {
        return Ok(Json(json!({ "path": local_path })));
    }
    Err(crate::error::not_found("Object not found"))
}

// ─── serve_object (GET /storage/objects/*) ────────────────────────────────────

async fn serve_object(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(path): Path<String>,
) -> Result<Json<Value>> {
    if let Some(bucket_id) = &state.object_storage_bucket_id {
        if let Ok(token) = std::env::var("REPLIT_OBJECT_STORE_TOKEN") {
            let url = format!(
                "https://object-storage.replit.com/v1/object/{}/{}",
                bucket_id, path
            );
            return Ok(Json(json!({ "url": url })));
        }
    }
    let local_path = format!("/tmp/{}", path.replace('/', "_"));
    if tokio::fs::metadata(&local_path).await.is_ok() {
        return Ok(Json(json!({ "path": local_path })));
    }
    Err(crate::error::not_found("Object not found"))
}

// ─── delete_object ────────────────────────────────────────────────────────────

async fn delete_object(
    State(_state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    let _key = body["key"].as_str().unwrap_or("");
    Ok(Json(json!({ "success": true })))
}

// ─── helper: store bytes to object storage or local /tmp ─────────────────────

async fn store_object(
    state: &AppState,
    object_key: &str,
    mime_type: &str,
    bytes: &Bytes,
) -> Result<Json<Value>> {
    if let Some(bucket_id) = &state.object_storage_bucket_id {
        if let Ok(token) = std::env::var("REPLIT_OBJECT_STORE_TOKEN") {
            let url = format!(
                "https://object-storage.replit.com/v1/object/{}/{}",
                bucket_id, object_key
            );
            let client = reqwest::Client::new();
            let resp = client
                .put(&url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Content-Type", mime_type)
                .body(bytes.to_vec())
                .send()
                .await
                .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))?;
            if resp.status().is_success() {
                return Ok(Json(json!({ "url": url, "key": object_key })));
            }
        }
    }

    // Fallback: data URL for small files, /tmp for larger
    let data_url = if bytes.len() < 1_000_000 {
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("data:{};base64,{}", mime_type, encoded)
    } else {
        let path = format!("/tmp/{}", object_key.replace('/', "_"));
        tokio::fs::write(&path, bytes)
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))?;
        format!("/api/storage/file/{}", object_key.replace('/', "_"))
    };

    Ok(Json(json!({ "url": data_url, "key": object_key })))
}
