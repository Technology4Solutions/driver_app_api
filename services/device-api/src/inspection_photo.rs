//! Cloud Inspection/uploadPhoto for inspection form line items.
use crate::device_sync::reply;
use crate::student_assignments::integer;
use crate::user_photo::{image_extension, parse_multipart, MultipartPart};
use axum::{body::to_bytes, extract::Request, http::header::CONTENT_TYPE, Extension, Json};
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_PHOTO_BYTES: usize = 2 * 1024 * 1024;
const MAX_BODY_BYTES: usize = 3 * 1024 * 1024;
const DEFAULT_FOLDER: &str = "/var/www/html/assets/inspection_photos/";

#[derive(Debug)]
struct Upload {
    inspection_form_id: i64,
    device_id: String,
    photo_uid: String,
    image: Vec<u8>,
}

pub async fn upload(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    request: Request,
) -> Json<Value> {
    let content_type = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = match to_bytes(request.into_body(), MAX_BODY_BYTES).await {
        Ok(body) => body,
        Err(_) => return failure(format!("Photo exceeds maximum size of {MAX_PHOTO_BYTES} bytes.")),
    };
    let parts = parse_multipart(&content_type, &body).unwrap_or_default();
    let input = match parse_upload(parts) {
        Ok(input) => input,
        Err(message) => return failure(message),
    };
    let extension = match image_extension(&input.image) {
        Some(extension) => extension,
        None => {
            return failure(format!(
                "Invalid image format ({}). Only JPG, PNG, GIF accepted.",
                other_mime(&input.image)
            ));
        }
    };
    let input = match validate_input(input) {
        Ok(input) => input,
        Err(message) => return failure(message),
    };
    let folder = std::env::var("INSPECTION_PHOTO_FOLDER_FULL_PATH")
        .unwrap_or_else(|_| DEFAULT_FOLDER.into());
    let assets_base = std::env::var("ASSETS_SERVER_FOLDER").unwrap_or_default();
    match store(&pool, input, extension, &folder, &assets_base).await {
        Ok(result) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([result]))),
        Err(error) => {
            tracing::error!(%error, "inspection photo upload failed");
            failure(error)
        }
    }
}

fn failure(message: String) -> Json<Value> {
    Json(reply(json!(3), &message, json!([])))
}

fn parse_upload(parts: Vec<MultipartPart>) -> Result<Upload, String> {
    let mut inspection_form_id = Value::Null;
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
                "inspection_form_id" => inspection_form_id = json!(value),
                "device_id" => device_id = value,
                "photo_uid" => photo_uid = value,
                _ => {}
            }
        }
    }
    let image = image.ok_or("No photo file part received. Expected a multipart/form-data upload.")?;
    if image.is_empty() {
        return Err("Empty photo upload.".into());
    }
    if image.len() > MAX_PHOTO_BYTES {
        return Err(format!("Photo exceeds maximum size of {MAX_PHOTO_BYTES} bytes."));
    }
    Ok(Upload {
        inspection_form_id: integer(&inspection_form_id),
        device_id,
        photo_uid,
        image,
    })
}

fn other_mime(bytes: &[u8]) -> &'static str {
    if bytes
        .iter()
        .all(|byte| matches!(*byte, b'\t' | b'\r' | b'\n' | 0x20..=0x7e))
    {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}

fn validate_input(mut input: Upload) -> Result<Upload, String> {
    if input.inspection_form_id <= 0 {
        return Err("Invalid inspection_form_id.".into());
    }
    input
        .device_id
        .retain(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    input
        .photo_uid
        .retain(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if input.device_id.is_empty() {
        return Err("Invalid device_id.".into());
    }
    Ok(input)
}

async fn existing_photo(
    pool: &MySqlPool,
    inspection_form_id: i64,
    photo_uid: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT file_path,storage_url FROM inspection_form_photo WHERE inspection_form_id=? AND photo_uid=? LIMIT 1",
    )
    .bind(inspection_form_id)
    .bind(photo_uid)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(file_name, photo_url)| {
        json!({"photo_url":photo_url,"file_name":file_name,"duplicate":true})
    }))
}

async fn store(
    pool: &MySqlPool,
    input: Upload,
    extension: &str,
    folder: &str,
    assets_base: &str,
) -> Result<Value, String> {
    let form_exists = sqlx::query(
        "SELECT inspection_form_id FROM inspection_form WHERE inspection_form_id=? LIMIT 1",
    )
    .bind(input.inspection_form_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    if form_exists.is_none() {
        return Err(format!("Unknown inspection_form_id {}.", input.inspection_form_id));
    }
    if !input.photo_uid.is_empty() {
        if let Some(existing) = existing_photo(pool, input.inspection_form_id, &input.photo_uid)
            .await
            .map_err(|error| error.to_string())?
        {
            return Ok(existing);
        }
    }
    tokio::fs::create_dir_all(folder)
        .await
        .map_err(|_| "Failed to write photo to disk.")?;
    let name_part = if input.photo_uid.is_empty() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_secs();
        format!("{}_{}", input.device_id, now)
    } else {
        input.photo_uid.clone()
    };
    let file_name = format!(
        "inspection_{}_{}.{}",
        input.inspection_form_id, name_part, extension
    );
    let full_path = Path::new(folder).join(&file_name);
    tokio::fs::write(&full_path, &input.image)
        .await
        .map_err(|_| "Failed to write photo to disk.")?;
    let photo_url = collapse_url_slashes(&format!(
        "{}/inspection_photos/{file_name}",
        assets_base.trim_end_matches('/')
    ));
    let created_at = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let result = sqlx::query(
        "INSERT INTO inspection_form_photo (inspection_form_id,photo_uid,file_path,storage_url,file_name,created_at) VALUES (?,?,?,?,?,?)",
    )
    .bind(input.inspection_form_id)
    .bind((!input.photo_uid.is_empty()).then_some(input.photo_uid.as_str()))
    .bind(&file_name)
    .bind(&photo_url)
    .bind(&file_name)
    .bind(created_at)
    .execute(pool)
    .await;
    if let Err(error) = result {
        if !input.photo_uid.is_empty() {
            if let Some(existing) = existing_photo(pool, input.inspection_form_id, &input.photo_uid)
                .await
                .map_err(|lookup_error| lookup_error.to_string())?
            {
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
            if !previous_slash {
                collapsed.push('/');
            }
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

    fn part(name: &str, filename: Option<&str>, bytes: &[u8]) -> MultipartPart {
        MultipartPart {
            name: name.into(),
            filename: filename.map(str::to_owned),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn validates_multipart_and_sanitizes_path_components() {
        let parts = vec![
            part("inspection_form_id", None, b"42"),
            part("device_id", None, b"device/1"),
            part("photo_uid", None, b"photo.1"),
            part("file_name", None, b"ignored.jpg"),
            part("photo", Some("capture.jpg"), b"\xff\xd8\xff\xe0image"),
        ];
        let parsed = validate_input(parse_upload(parts).unwrap()).unwrap();
        assert_eq!(parsed.inspection_form_id, 42);
        assert_eq!(parsed.device_id, "device1");
        assert_eq!(parsed.photo_uid, "photo1");
        assert_eq!(image_extension(&parsed.image), Some("jpg"));
        assert_eq!(
            parse_upload(Vec::new()).unwrap_err(),
            "No photo file part received. Expected a multipart/form-data upload."
        );
        assert_eq!(
            parse_upload(vec![part("photo", Some("x"), b"")]).unwrap_err(),
            "Empty photo upload."
        );
        assert_eq!(
            parse_upload(vec![part("photo", Some("x"), &vec![0; MAX_PHOTO_BYTES + 1])])
                .unwrap_err(),
            "Photo exceeds maximum size of 2097152 bytes."
        );
    }

    #[test]
    fn validates_ids_and_url() {
        let input = Upload {
            inspection_form_id: 0,
            device_id: "dev".into(),
            photo_uid: "uid".into(),
            image: Vec::new(),
        };
        assert_eq!(validate_input(input).unwrap_err(), "Invalid inspection_form_id.");
        assert_eq!(other_mime(b"plain text"), "text/plain");
        assert_eq!(
            collapse_url_slashes("https://assets.example//inspection_photos///photo.jpg"),
            "https://assets.example/inspection_photos/photo.jpg"
        );
    }

    #[tokio::test]
    async fn http_aliases_return_cloud_json_errors() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in ["/Inspection/uploadPhoto", "/school_bus_cloud/Inspection/uploadPhoto"] {
            let app = Router::new()
                .route(path, post(upload))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            let response = app
                .clone()
                .oneshot(Request::post(path).body(Body::from("{}")).unwrap())
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(
                &response.into_body().collect().await.unwrap().to_bytes(),
            )
            .unwrap();
            assert_eq!(body, reply(json!(3), "No photo file part received. Expected a multipart/form-data upload.", json!([])));
            let multipart = b"--BOUND\r\nContent-Disposition: form-data; name=\"inspection_form_id\"\r\n\r\n0\r\n--BOUND\r\nContent-Disposition: form-data; name=\"device_id\"\r\n\r\n935\r\n--BOUND\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"capture.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n\xff\xd8\xff\xe0image\r\n--BOUND--\r\n";
            let response = app
                .oneshot(
                    Request::post(path)
                        .header("content-type", "multipart/form-data; boundary=BOUND")
                        .body(Body::from(multipart.to_vec()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(
                &response.into_body().collect().await.unwrap().to_bytes(),
            )
            .unwrap();
            assert_eq!(body, reply(json!(3), "Invalid inspection_form_id.", json!([])));
        }
    }
}
