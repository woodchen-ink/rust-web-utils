//! 文档站"Axum 装配示例"的可编译验证: 中间件、统一响应、Cookie、ConnectInfo、静态托管组合
#![cfg(all(feature = "axum", feature = "tower"))]

use std::net::SocketAddr;

use axum::Router;
use axum::extract::{ConnectInfo, Request};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::get;
use http_body_util::BodyExt;
use rust_web_utils::cookieutil::{self, Options};
use rust_web_utils::iputil::{self, TrustedProxies};
use rust_web_utils::resputil::{self, Response};
use rust_web_utils::uautil::{BlockBotLayer, BrowserOnlyLayer};
use tower::ServiceExt;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct UserView {
    user_id: String,
}

async fn user(req: Request) -> Response<UserView> {
    if req.uri().query() == Some("missing=1") {
        return resputil::fail(40401, "user not found").erase();
    }
    resputil::ok(UserView {
        user_id: iputil::client_ip_from_request(&req),
    })
}

async fn login() -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    cookieutil::set_auth(&mut headers, "sid", "abc", &Options::default()).unwrap();
    (headers, resputil::ok(()))
}

fn app() -> Router {
    let api = Router::new()
        .route("/user", get(user))
        .route("/login", get(login))
        .route("/health", get(|| async { resputil::ok(()) }))
        .layer(BlockBotLayer::new(false));
    let page_api = Router::new()
        .route("/feed", get(|| async { resputil::ok(vec![1, 2]) }))
        .layer(BrowserOnlyLayer::new());
    Router::new().nest("/api", api).nest("/page", page_api)
}

async fn call(uri: &str, ua: &str) -> (u16, HeaderMap, String) {
    let mut req = Request::get(uri)
        .header("user-agent", ua)
        .body(axum::body::Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("198.51.100.7:4000".parse::<SocketAddr>().unwrap()));
    let resp = app().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    (
        parts.status.as_u16(),
        parts.headers,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

const CHROME: &str = "Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/130.0 Safari/537.36";

#[tokio::test]
async fn full_stack() {
    let (status, _, body) = call("/api/user", CHROME).await;
    assert_eq!(status, 200);
    assert_eq!(body, r#"{"code":200,"data":{"userId":"198.51.100.7"},"msg":"success"}"#);

    let (_, _, body) = call("/api/user?missing=1", CHROME).await;
    assert_eq!(body, r#"{"code":40401,"data":{},"msg":"user not found"}"#);

    let (status, _, body) = call("/api/health", "curl/8").await;
    assert_eq!((status, body.as_str()), (403, "Bot access denied\n"));

    let (status, headers, body) = call("/api/login", CHROME).await;
    assert_eq!(status, 200);
    assert_eq!(headers["set-cookie"], "sid=abc; Path=/; HttpOnly; SameSite=Lax");
    assert_eq!(body, r#"{"code":200,"data":{},"msg":"success"}"#);

    let (status, _, body) = call("/page/feed", CHROME).await;
    assert_eq!(
        (status, body.as_str()),
        (200, r#"{"code":200,"data":[1,2],"msg":"success"}"#)
    );
    assert_eq!(call("/page/feed", "SomeApp/1.0").await.0, 403);
}

#[tokio::test]
async fn trusted_proxies_with_connect_info() {
    let tp = TrustedProxies::new("X-Real-IP", ["198.51.100.0/24"]).unwrap();
    let mut req = Request::get("/").header("x-real-ip", "203.0.113.9").body(()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("198.51.100.7:4000".parse::<SocketAddr>().unwrap()));
    assert_eq!(tp.client_ip_from_request(&req).unwrap().to_string(), "203.0.113.9");
}
