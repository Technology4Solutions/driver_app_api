//! Cloud Referral/uploadPhoto, including legacy Base64 and multipart uploads.
use crate::device_sync::{reply, scalar, validate_named_fields};
use crate::student_assignments::integer;
use crate::user_photo::{image_extension, parse_multipart};
use axum::{body::to_bytes, extract::Request, http::header::CONTENT_TYPE, Extension, Json};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::{path::Path, time::{SystemTime, UNIX_EPOCH}};

const MAX_PHOTO_BYTES: usize = 8 * 1024 * 1024;
const MAX_BODY_BYTES: usize = 12 * 1024 * 1024;
const DEFAULT_FOLDER: &str = "/var/www/html/assets/referral_photos/";

#[derive(Debug)]
struct Upload {
    referral_id: i64,
    device_id: String,
    photo_uid: String,
    image: Vec<u8>,
}

pub async fn upload(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    request: Request,
) -> Json<Value> {
    let content_type = request.headers().get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok()).unwrap_or_default().to_owned();
    let body = match to_bytes(request.into_body(), MAX_BODY_BYTES).await {
        Ok(body) => body,
        Err(_) => return failure(format!("Photo exceeds maximum size of {MAX_PHOTO_BYTES} bytes.")),
    };
    let input = if let Some(parts) = parse_multipart(&content_type, &body) {
        if parts.iter().any(|part| part.name == "photo" && part.filename.is_some()) {
            parse_multipart_upload(parts)
        } else {
            parse_json_upload(&body)
        }
    } else {
        parse_json_upload(&body)
    };
    let input = match input {
        Ok(input) => input,
        Err(message) => return failure(message),
    };
    let extension = match image_extension(&input.image) {
        Some(extension) => extension,
        None => return failure(format!(
            "Invalid image format ({}). Only JPG, PNG, GIF accepted.",
            other_mime(&input.image)
        )),
    };
    let input = match validate_input(input) {
        Ok(input) => input,
        Err(message) => return failure(message),
    };
    let folder = std::env::var("REFERRAL_PHOTO_FOLDER_FULL_PATH")
        .unwrap_or_else(|_| DEFAULT_FOLDER.into());
    let assets_base = std::env::var("ASSETS_SERVER_FOLDER").unwrap_or_default();
    match store(&pool, input, extension, &folder, &assets_base).await {
        Ok(result) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([result]))),
        Err(error) => {
            tracing::error!(%error, "referral photo upload failed");
            failure(error)
        }
    }
}

fn failure(message: String) -> Json<Value> {
    Json(reply(json!(3), &message, json!([])))
}

fn parse_multipart_upload(parts: Vec<crate::user_photo::MultipartPart>) -> Result<Upload, String> {
    let mut referral_id = Value::Null;
    let mut device_id = String::new();
    let mut photo_uid = String::new();
    let mut image = None;
    for part in parts {
        if part.name == "photo" && part.filename.is_some() {
            if part.filename.as_deref() == Some("") {
                return Err("Photo upload error code: 4".into());
            }
            image = Some(part.bytes);
        } else if part.filename.is_none() {
            let value = String::from_utf8_lossy(&part.bytes).into_owned();
            match part.name.as_str() {
                "referral_id" => referral_id = json!(value),
                "device_id" => device_id = value,
                "photo_uid" => photo_uid = value,
                _ => {}
            }
        }
    }
    let image = image.ok_or("Invalid Json Header")?;
    if image.is_empty() {
        return Err("Empty photo upload.".into());
    }
    if image.len() > MAX_PHOTO_BYTES {
        return Err(format!("Photo exceeds maximum size of {MAX_PHOTO_BYTES} bytes."));
    }
    Ok(Upload {
        referral_id: integer(&referral_id),
        device_id,
        photo_uid,
        image,
    })
}

fn parse_json_upload(bytes: &[u8]) -> Result<Upload, String> {
    let body: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    let request = validate_named_fields(
        &body,
        "Referral",
        &["referral_id", "device_id", "photo_base64"],
    ).map_err(|response| response["ReaxiumResponse"]["message"]
        .as_str().unwrap_or("Invalid request").to_owned())?;
    let encoded = request["photo_base64"].as_str().unwrap_or_default();
    let encoded: String = encoded.chars().filter(|ch| !ch.is_ascii_whitespace()).collect();
    let mut padded = encoded;
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    let image = STANDARD.decode(padded).map_err(|_| "Invalid Base64 photo data.")?;
    if image.is_empty() {
        return Err("Invalid Base64 photo data.".into());
    }
    if image.len() > MAX_PHOTO_BYTES {
        return Err(format!("Photo exceeds maximum size of {MAX_PHOTO_BYTES} bytes."));
    }
    Ok(Upload {
        referral_id: integer(&request["referral_id"]),
        device_id: scalar(&request["device_id"]),
        photo_uid: request.get("photo_uid").filter(|value| !value.is_null())
            .map(scalar).unwrap_or_default(),
        image,
    })
}

fn other_mime(bytes: &[u8]) -> &'static str {
    if bytes.iter().all(|byte| matches!(*byte, b'\t' | b'\r' | b'\n' | 0x20..=0x7e)) {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}

fn validate_input(mut input: Upload) -> Result<Upload, String> {
    if input.referral_id <= 0 {
        return Err("Invalid referral_id.".into());
    }
    input.device_id.retain(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    input.photo_uid.retain(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if input.device_id.is_empty() {
        return Err("Invalid device_id.".into());
    }
    Ok(input)
}

async fn uid_column_exists(pool: &MySqlPool) -> bool {
    sqlx::query("SHOW COLUMNS FROM referral_photo LIKE 'photo_uid'")
        .fetch_optional(pool).await.ok().flatten().is_some()
}

async fn existing_photo(
    pool: &MySqlPool,
    referral_id: i64,
    photo_uid: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT file_path,storage_url FROM referral_photo WHERE referral_id=? AND photo_uid=? LIMIT 1",
    ).bind(referral_id).bind(photo_uid).fetch_optional(pool).await?;
    Ok(row.map(|(file_name, photo_url)| json!({
        "photo_url": photo_url,
        "file_name": file_name,
        "duplicate": true,
    })))
}

async fn store(
    pool: &MySqlPool,
    input: Upload,
    extension: &str,
    folder: &str,
    assets_base: &str,
) -> Result<Value, String> {
    let has_uid = uid_column_exists(pool).await;
    if has_uid && !input.photo_uid.is_empty() {
        if let Some(existing) = existing_photo(pool, input.referral_id, &input.photo_uid)
            .await.map_err(|error| error.to_string())? {
            return Ok(existing);
        }
    }
    tokio::fs::create_dir_all(folder).await.map_err(|_| "Failed to write photo to disk.")?;
    let name_part = if input.photo_uid.is_empty() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?.as_secs();
        format!("{}_{}", input.device_id, now)
    } else {
        input.photo_uid.clone()
    };
    let file_name = format!("referral_{}_{}.{}", input.referral_id, name_part, extension);
    let full_path = Path::new(folder).join(&file_name);
    tokio::fs::write(&full_path, &input.image).await
        .map_err(|_| "Failed to write photo to disk.")?;
    let photo_url = collapse_url_slashes(&format!(
        "{}/referral_photos/{file_name}", assets_base.trim_end_matches('/')
    ));
    let result = if has_uid {
        sqlx::query("INSERT INTO referral_photo (referral_id,photo_uid,file_path,storage_url) VALUES (?,?,?,?)")
            .bind(input.referral_id)
            .bind((!input.photo_uid.is_empty()).then_some(input.photo_uid.as_str()))
            .bind(&file_name).bind(&photo_url).execute(pool).await
    } else {
        sqlx::query("INSERT INTO referral_photo (referral_id,file_path,storage_url) VALUES (?,?,?)")
            .bind(input.referral_id).bind(&file_name).bind(&photo_url).execute(pool).await
    };
    if let Err(error) = result {
        if has_uid && !input.photo_uid.is_empty() {
            if let Some(existing) = existing_photo(pool, input.referral_id, &input.photo_uid)
                .await.map_err(|lookup_error| lookup_error.to_string())? {
                if existing["file_name"].as_str() != Some(file_name.as_str()) {
                    let _ = tokio::fs::remove_file(full_path).await;
                }
                return Ok(existing);
            }
        }
        return Err(error.to_string());
    }
    Ok(json!({"photo_url":photo_url,"file_name":file_name}))
}

fn collapse_url_slashes(url: &str) -> String {
    let (prefix, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), url),
    };
    let mut collapsed = prefix;
    let mut previous_slash = false;
    for ch in rest.chars() {
        if ch == '/' {
            if !previous_slash { collapsed.push('/'); }
            previous_slash = true;
        } else {
            collapsed.push(ch);
            previous_slash = false;
        }
    }
    collapsed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_photo::MultipartPart;

    fn part(name: &str, filename: Option<&str>, bytes: &[u8]) -> MultipartPart {
        MultipartPart {
            name: name.into(),
            filename: filename.map(str::to_owned),
            bytes: bytes.to_vec(),
        }
    }

    fn upload_input(photo_uid: &str) -> Upload {
        Upload {
            referral_id: 42,
            device_id: "device-1".into(),
            photo_uid: photo_uid.into(),
            image: b"\xff\xd8\xff\xe0image".to_vec(),
        }
    }

    #[test]
    fn multipart_and_legacy_json_validation() {
        let parts = vec![
            part("referral_id", None, b"42"),
            part("device_id", None, b"device/1"),
            part("photo_uid", None, b"photo.1"),
            part("file_name", None, b"ignored.jpg"),
            part("photo", Some("capture.jpg"), b"\xff\xd8\xff\xe0image"),
        ];
        let parsed = validate_input(parse_multipart_upload(parts).unwrap()).unwrap();
        assert_eq!(parsed.referral_id, 42);
        assert_eq!(parsed.device_id, "device1");
        assert_eq!(parsed.photo_uid, "photo1");
        assert_eq!(image_extension(&parsed.image), Some("jpg"));
        let body = json!({"ReaxiumParameters":{"Referral":{
            "referral_id":"42", "device_id":"device/1",
            "photo_uid":"photo.1", "photo_base64":"/9j/4GltYWdl"
        }}});
        let legacy = validate_input(parse_json_upload(body.to_string().as_bytes()).unwrap()).unwrap();
        assert_eq!(legacy.referral_id, 42);
        assert_eq!(legacy.device_id, "device1");
        assert_eq!(legacy.photo_uid, "photo1");
        assert_eq!(legacy.image, b"\xff\xd8\xff\xe0image");
        assert_eq!(
            parse_json_upload(br#"{"ReaxiumParameters":{"Referral":{}}}"#).unwrap_err(),
            "Missing parameter: referral_id"
        );
        assert_eq!(
            parse_json_upload(br#"{"ReaxiumParameters":{"Referral":{"referral_id":1,"device_id":"x","photo_base64":"???"}}}"#)
                .unwrap_err(),
            "Invalid Base64 photo data."
        );
    }

    #[test]
    fn ids_mime_and_url_follow_cloud_rules() {
        let mut input = upload_input("a/b");
        input.referral_id = 0;
        assert_eq!(validate_input(input).unwrap_err(), "Invalid referral_id.");
        let mut input = upload_input("a/b");
        input.device_id = "...".into();
        assert_eq!(validate_input(input).unwrap_err(), "Invalid device_id.");
        assert_eq!(other_mime(b"plain text"), "text/plain");
        assert_eq!(other_mime(&[0, 255]), "application/octet-stream");
        assert_eq!(
            collapse_url_slashes("https://assets.example//referral_photos///photo.jpg"),
            "https://assets.example/referral_photos/photo.jpg"
        );
    }

    #[tokio::test]
    async fn http_aliases_return_cloud_json_error_envelope() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in ["/Referral/uploadPhoto", "/school_bus_cloud/Referral/uploadPhoto"] {
            let app = Router::new()
                .route(path, post(upload))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            let response = app.clone().oneshot(Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap()).await.unwrap();
            assert_eq!(response.status(), 200);
            let body: Value = serde_json::from_slice(
                &response.into_body().collect().await.unwrap().to_bytes(),
            ).unwrap();
            assert_eq!(body, reply(json!(3), "Invalid Json Header", json!([])));
            let multipart = b"--BOUND\r\nContent-Disposition: form-data; name=\"referral_id\"\r\n\r\n0\r\n--BOUND\r\nContent-Disposition: form-data; name=\"device_id\"\r\n\r\n935\r\n--BOUND\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"capture.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n\xff\xd8\xff\xe0image\r\n--BOUND--\r\n";
            let response = app.oneshot(Request::post(path)
                .header("content-type", "multipart/form-data; boundary=BOUND")
                .body(Body::from(multipart.to_vec()))
                .unwrap()).await.unwrap();
            let body: Value = serde_json::from_slice(
                &response.into_body().collect().await.unwrap().to_bytes(),
            ).unwrap();
            assert_eq!(body, reply(json!(3), "Invalid referral_id.", json!([])));
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty REFERRAL_PHOTO_TEST_DATABASE_URL and writable REFERRAL_PHOTO_TEST_DIR"]
    async fn mysql_upload_is_idempotent_and_handles_old_schema() {
        let pool = MySqlPool::connect(&std::env::var("REFERRAL_PHOTO_TEST_DATABASE_URL").unwrap())
            .await.unwrap();
        let folder = std::env::var("REFERRAL_PHOTO_TEST_DIR").unwrap();
        sqlx::raw_sql(
            "CREATE TABLE referral_photo (
                id BIGINT AUTO_INCREMENT PRIMARY KEY,
                referral_id BIGINT NOT NULL,
                photo_uid VARCHAR(100),
                file_path VARCHAR(255),
                storage_url TEXT,
                UNIQUE KEY referral_uid (referral_id,photo_uid)
             );",
        ).execute(&pool).await.unwrap();
        let first = store(&pool, upload_input("uid-1"), "jpg", &folder, "https://assets.example/")
            .await.unwrap();
        assert_eq!(first["file_name"], "referral_42_uid-1.jpg");
        assert_eq!(first["photo_url"], "https://assets.example/referral_photos/referral_42_uid-1.jpg");
        let duplicate = store(&pool, upload_input("uid-1"), "jpg", &folder, "https://assets.example/")
            .await.unwrap();
        assert_eq!(duplicate["duplicate"], true);
        assert_eq!(duplicate["photo_url"], first["photo_url"]);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM referral_photo")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(count, 1);
        sqlx::query("ALTER TABLE referral_photo DROP INDEX referral_uid, DROP COLUMN photo_uid")
            .execute(&pool).await.unwrap();
        let legacy = store(&pool, upload_input("uid-2"), "jpg", &folder, "https://assets.example")
            .await.unwrap();
        assert_eq!(legacy["file_name"], "referral_42_uid-2.jpg");
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM referral_photo")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(count, 2);
    }
}
