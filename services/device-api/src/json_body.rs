use axum::{
    extract::{rejection::JsonRejection, FromRequest, Request},
    http::header::{HeaderValue, CONTENT_TYPE},
    Json,
};
use serde_json::Value;

/// Match ReaxiumCloud deployment request-body limit (16 MiB).
pub(crate) const MAX_JSON_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Volley 1.0.19 adds its body content type even when the app supplies one.
/// Apache can combine those duplicate headers into a comma-separated value.
pub struct LegacyJson(pub Value);

impl<S: Send + Sync> FromRequest<S> for LegacyJson {
    type Rejection = JsonRejection;

    async fn from_request(mut request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let mut count = 0;
        let all_json = request.headers().get_all(CONTENT_TYPE).iter().all(|value| {
            let Ok(value) = value.to_str() else {
                return false;
            };
            value.split(',').all(|part| {
                count += 1;
                let media_type = part.split(';').next().unwrap_or_default().trim();
                media_type.eq_ignore_ascii_case("application/json")
            })
        });
        // Keep ordinary headers and non-JSON bodies subject to Axum's rules.
        if all_json && count > 1 {
            request
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            tracing::info!("normalized duplicate JSON content types from legacy client");
        }
        // Retain Axum's body size limit and strict JSON parser.
        let Json(value) = Json::<Value>::from_request(request, state).await?;
        Ok(Self(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{Request, StatusCode},
        routing::post,
        Router,
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn legacy_headers_preserve_json_syntax_and_body_size_limits() {
        let app = Router::new()
            .route(
                "/",
                post(|LegacyJson(value): LegacyJson| async move { Json(value) }),
            )
            .layer(axum::extract::DefaultBodyLimit::max(MAX_JSON_BODY_BYTES));
        for headers in [
            vec!["application/json; charset=UTF-8"],
            vec![
                "application/json; charset=UTF-8",
                "application/json; charset=utf-8",
            ],
            vec!["application/json; charset=UTF-8, application/json; charset=utf-8"],
        ] {
            let mut request = Request::post("/");
            for header in headers {
                request = request.header("content-type", header);
            }
            assert_eq!(
                app.clone()
                    .oneshot(request.body(axum::body::Body::from("{}")).unwrap())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK
            );
        }
        for size in [2 * 1024 * 1024 + 1, MAX_JSON_BODY_BYTES] {
            let body = format!("\"{}\"", "x".repeat(size - 2));
            let response = app.clone()
                .oneshot(
                    Request::post("/")
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "body size {size}");
        }
        for (content_type, body, status) in [
            (
                "application/json, application/json",
                "{".into(),
                StatusCode::BAD_REQUEST,
            ),
            (
                "application/json, text/plain",
                "{}".into(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                "text/plain",
                "{}".into(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                "application/json, application/json",
                " ".repeat(MAX_JSON_BODY_BYTES + 1),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            assert_eq!(
                app.clone()
                    .oneshot(
                        Request::post("/")
                            .header("content-type", content_type)
                            .body(axum::body::Body::from(body))
                            .unwrap()
                    )
                    .await
                    .unwrap()
                    .status(),
                status
            );
        }
    }
}
