//! Cloud Users/uploadAPictureFromDevice multipart photo upload.
use crate::device_sync::{reply, unsafe_field};
use axum::{
    body::to_bytes,
    extract::Request,
    http::header::CONTENT_TYPE,
    Extension, Json,
};
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::path::Path;

const INTERNAL: &str = "Internal Server Error, Please contact with the api administrator";
const MAX_FILE_SIZE: usize = 1_000_000;
const MAX_BODY_SIZE: usize = 2 * 1024 * 1024;
const DEFAULT_FOLDER: &str = "/var/www/html/assets/reaxium_user_images/";

#[derive(Default)]
struct Form {
    user_id: Option<String>,
    photo: Option<Photo>,
}

struct Photo {
    filename: String,
    bytes: Vec<u8>,
}

pub(crate) struct MultipartPart {
    pub name: String,
    pub filename: Option<String>,
    pub bytes: Vec<u8>,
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
    let body = match to_bytes(request.into_body(), MAX_BODY_SIZE).await {
        Ok(body) => body,
        Err(_) => return Json(reply(json!(2), "Exceeded filesize limit.", json!([]))),
    };
    let form = parse_form(&content_type, &body).unwrap_or_default();
    let Some(user_id) = form.user_id else {
        return Json(reply(json!(2), "Missing parameter: user_id", json!([])));
    };
    if let Some(field) = unsafe_field(&json!(user_id), "user_id") {
        return Json(reply(
            json!(2),
            &format!("SQL Injection Attack Detected in field {field}"),
            json!([]),
        ));
    }
    let Some(photo) = form.photo else {
        return Json(reply(json!(2), "Invalid parameters.", json!([])));
    };
    if photo.filename.is_empty() {
        return Json(reply(json!(2), "No file sent.", json!([])));
    }
    if photo.bytes.len() > MAX_FILE_SIZE {
        return Json(reply(json!(2), "Exceeded filesize limit.", json!([])));
    }
    let Some(extension) = image_extension(&photo.bytes) else {
        return Json(reply(json!(2), "Invalid file format.", json!([])));
    };
    let folder = std::env::var("USER_PICTURE_FOLDER_FULL_PATH")
        .unwrap_or_else(|_| DEFAULT_FOLDER.to_owned());
    let assets_base = std::env::var("ASSETS_SERVER_FOLDER").unwrap_or_default();
    match store_photo(&pool, &user_id, &photo.bytes, extension, &folder, &assets_base).await {
        Ok(url) => Json(reply(json!(0), "User picture updated.", json!([url]))),
        Err(StoreError::Write) => {
            Json(reply(json!(2), "Failed to move uploaded file.", json!([])))
        }
        Err(StoreError::Database(error)) => {
            tracing::error!(%error, "user picture database update failed");
            Json(reply(json!(3), INTERNAL, json!([])))
        }
    }
}

#[derive(Debug)]
enum StoreError {
    Write,
    Database(sqlx::Error),
}

async fn store_photo(
    pool: &MySqlPool,
    user_id: &str,
    bytes: &[u8],
    extension: &str,
    folder: &str,
    assets_base: &str,
) -> Result<String, StoreError> {
    let name = format!("{}_profile_image.{extension}", safe_file_name(user_id));
    if tokio::fs::write(Path::new(folder).join(&name), bytes)
        .await
        .is_err()
    {
        return Err(StoreError::Write);
    }
    let url = format!("{assets_base}/reaxium_user_images/{name}");
    // Cloud writes the file before this update, and reports success even if no user matches.
    sqlx::query("UPDATE users SET user_photo=? WHERE user_id=?")
        .bind(&url)
        .bind(user_id)
        .execute(pool)
        .await
        .map_err(StoreError::Database)?;
    Ok(url)
}

pub(crate) fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else {
        None
    }
}

fn safe_file_name(value: &str) -> String {
    let value = value.replace('\0', "");
    let name = value.rsplit(['/', '\\']).next().unwrap_or_default();
    if name == "." || name == ".." {
        String::new()
    } else {
        name.to_owned()
    }
}

fn parse_form(content_type: &str, body: &[u8]) -> Option<Form> {
    let media_type = content_type.split(';').next()?.trim();
    if media_type.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let mut form = Form::default();
        for field in body.split(|byte| *byte == b'&') {
            let Some(separator) = field.iter().position(|byte| *byte == b'=') else {
                continue;
            };
            let (name, value_with_equals) = field.split_at(separator);
            let value = &value_with_equals[1..];
            if name == b"user_id" {
                form.user_id = Some(decode_form_value(value)?);
            }
        }
        return Some(form);
    }
    if !media_type.eq_ignore_ascii_case("multipart/form-data") {
        return Some(Form::default());
    }
    let mut form = Form::default();
    for part in parse_multipart(content_type, body)? {
        match (part.name.as_str(), part.filename) {
            ("user_id", None) => {
                form.user_id = Some(String::from_utf8(part.bytes).ok()?);
            }
            ("user_photo", Some(filename)) => {
                form.photo = Some(Photo {
                    filename,
                    bytes: part.bytes,
                });
            }
            _ => {}
        }
    }
    Some(form)
}

pub(crate) fn parse_multipart(content_type: &str, body: &[u8]) -> Option<Vec<MultipartPart>> {
    if !content_type
        .split(';')
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    let boundary = content_type.split(';').skip(1).find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("boundary")
            .then(|| value.trim().trim_matches('"'))
    })?;
    if boundary.is_empty() || boundary.len() > 70 {
        return None;
    }
    let delimiter = format!("--{boundary}").into_bytes();
    let separator = format!("\r\n--{boundary}").into_bytes();
    if !body.starts_with(&delimiter) {
        return None;
    }
    let mut parts = Vec::new();
    let mut cursor = 0;
    loop {
        cursor += delimiter.len();
        if body.get(cursor..)?.starts_with(b"--") {
            return Some(parts);
        }
        if !body.get(cursor..)?.starts_with(b"\r\n") {
            return None;
        }
        cursor += 2;
        let headers_end = find_bytes(body, b"\r\n\r\n", cursor)?;
        let headers = std::str::from_utf8(&body[cursor..headers_end]).ok()?;
        let data_start = headers_end + 4;
        let data_end = find_boundary(body, &separator, data_start)?;
        let disposition = headers.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case("Content-Disposition")
                .then_some(value.trim())
        })?;
        let mut name = None;
        let mut filename = None;
        for part in disposition.split(';').skip(1) {
            if let Some((key, value)) = part.trim().split_once('=') {
                let value = value.trim().trim_matches('"');
                match key.trim() {
                    "name" => name = Some(value),
                    "filename" => filename = Some(value),
                    _ => {}
                }
            }
        }
        if let Some(name) = name {
            parts.push(MultipartPart {
                name: name.into(),
                filename: filename.map(str::to_owned),
                bytes: body[data_start..data_end].to_vec(),
            });
        }
        cursor = data_end + 2;
    }
}

fn decode_form_value(value: &[u8]) -> Option<String> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut index = 0;
    while index < value.len() {
        match value[index] {
            b'+' => decoded.push(b' '),
            b'%' if index + 2 < value.len() => {
                let hex = std::str::from_utf8(&value[index + 1..index + 3]).ok()?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                index += 2;
            }
            byte => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8(decoded).ok()
}

fn find_bytes(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    haystack
        .get(start..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| start + offset)
}

fn find_boundary(haystack: &[u8], separator: &[u8], start: usize) -> Option<usize> {
    haystack.get(start..)?.windows(separator.len()).enumerate().find_map(
        |(offset, window)| {
            if window != separator {
                return None;
            }
            let pos = start + offset;
            let suffix = haystack.get(pos + separator.len()..)?;
            (suffix.starts_with(b"--") || suffix.starts_with(b"\r\n")).then_some(pos)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MULTIPART: &[u8] = b"--BOUND\r\nContent-Disposition: form-data; name=\"user_id\"\r\n\r\n7\r\n--BOUND\r\nContent-Disposition: form-data; name=\"user_photo\"; filename=\"picture.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n\xff\xd8\xff\xe0sample\r\n--BOUND--\r\n";

    #[test]
    fn parses_device_multipart_and_checks_image_type() {
        let form = parse_form("multipart/form-data; boundary=BOUND", MULTIPART).unwrap();
        assert_eq!(form.user_id.as_deref(), Some("7"));
        let photo = form.photo.unwrap();
        assert_eq!(photo.filename, "picture.jpg");
        assert_eq!(image_extension(&photo.bytes), Some("jpg"));
        assert_eq!(image_extension(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(image_extension(b"GIF89arest"), Some("gif"));
        assert_eq!(image_extension(b"plain text"), None);
        assert_eq!(safe_file_name("../parent\\7\0"), "7");
        assert_eq!(safe_file_name(".."), "");
        assert!(parse_form("multipart/form-data; boundary=WRONG", MULTIPART).is_none());
        let urlencoded =
            parse_form("application/x-www-form-urlencoded", b"user_id=7%20OR+1%3D1").unwrap();
        assert_eq!(urlencoded.user_id.as_deref(), Some("7 OR 1=1"));
    }

    #[tokio::test]
    async fn upload_aliases_preserve_cloud_parameter_and_file_errors() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/Users/uploadAPictureFromDevice",
            "/school_bus_cloud/Users/uploadAPictureFromDevice",
        ] {
            let app = Router::new()
                .route(path, post(upload))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            for (payload, expected) in [
                (&b"--BOUND--\r\n"[..], "Missing parameter: user_id"),
                (
                    &b"--BOUND\r\nContent-Disposition: form-data; name=\"user_id\"\r\n\r\n7\r\n--BOUND--\r\n"[..],
                    "Invalid parameters.",
                ),
                (
                    &b"--BOUND\r\nContent-Disposition: form-data; name=\"user_id\"\r\n\r\n7\r\n--BOUND\r\nContent-Disposition: form-data; name=\"user_photo\"; filename=\"\"\r\n\r\n\r\n--BOUND--\r\n"[..],
                    "No file sent.",
                ),
                (
                    &b"--BOUND\r\nContent-Disposition: form-data; name=\"user_id\"\r\n\r\n7\r\n--BOUND\r\nContent-Disposition: form-data; name=\"user_photo\"; filename=\"x.txt\"\r\n\r\ntext\r\n--BOUND--\r\n"[..],
                    "Invalid file format.",
                ),
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::post(path)
                            .header("content-type", "multipart/form-data; boundary=BOUND")
                            .body(Body::from(payload.to_vec()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                let body: Value = serde_json::from_slice(
                    &response.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                assert_eq!(body, reply(json!(2), expected, json!([])));
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty USER_PHOTO_TEST_DATABASE_URL and writable USER_PHOTO_TEST_DIR"]
    async fn mysql_upload_writes_file_and_sets_user_photo() {
        let pool = MySqlPool::connect(&std::env::var("USER_PHOTO_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        let folder = std::env::var("USER_PHOTO_TEST_DIR").unwrap();
        sqlx::query("CREATE TABLE users (user_id BIGINT PRIMARY KEY,user_photo TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO users VALUES (7,NULL)")
            .execute(&pool)
            .await
            .unwrap();
        let url = store_photo(
            &pool,
            "7",
            b"\xff\xd8\xff\xe0sample",
            "jpg",
            &folder,
            "https://assets.example",
        )
        .await
        .unwrap();
        assert_eq!(
            url,
            "https://assets.example/reaxium_user_images/7_profile_image.jpg"
        );
        let saved: Option<String> =
            sqlx::query_scalar("SELECT user_photo FROM users WHERE user_id=7")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(saved.as_deref(), Some(url.as_str()));
        assert_eq!(
            tokio::fs::read(Path::new(&folder).join("7_profile_image.jpg"))
                .await
                .unwrap(),
            b"\xff\xd8\xff\xe0sample"
        );
        store_photo(
            &pool,
            "999",
            b"GIF89arest",
            "gif",
            &folder,
            "https://assets.example",
        )
        .await
        .unwrap();
    }
}
