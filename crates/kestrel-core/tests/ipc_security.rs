use kestrel_core::security::token::load_or_create_token;
use kestrel_core::{EngineConfig, KestrelEngine, start_ipc_server};
use reqwest::{Client, StatusCode, header};
use tempfile::TempDir;

#[tokio::test]
async fn ipc_enforces_host_origin_bearer_and_ssrf() {
    let tmp = TempDir::new().unwrap();
    let cfg = EngineConfig::with_dirs(tmp.path().join("dl"), tmp.path().join("data"));
    let token_path = tmp.path().join("data/ipc.token");
    let token = load_or_create_token(&token_path).await.unwrap();

    let engine = KestrelEngine::new(cfg).await.unwrap();
    let handle = start_ipc_server(engine, token_path, 0).await.unwrap();
    let base = format!("http://{}", handle.addr);
    let client = Client::new();

    // 1. Health endpoint works on 127.0.0.1
    let health = client
        .get(format!("{base}/v1/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    // 2. DNS-rebinding: invalid Host header is rejected with 403
    let bad_host = client
        .get(format!("{base}/v1/health"))
        .header(header::HOST, "evil.attacker.com:17890")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);

    // 3. CSRF: web page Origin header is rejected with 403
    let bad_origin = client
        .get(format!("{base}/v1/downloads"))
        .header(header::ORIGIN, "https://evil.example")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    // 4. Missing or invalid Bearer token is rejected with 401
    let no_auth = client
        .get(format!("{base}/v1/downloads"))
        .header(header::ORIGIN, "chrome-extension://abcdefghijklmnop")
        .send()
        .await
        .unwrap();
    assert_eq!(no_auth.status(), StatusCode::UNAUTHORIZED);

    let wrong_auth = client
        .get(format!("{base}/v1/downloads"))
        .header(header::ORIGIN, "chrome-extension://abcdefghijklmnop")
        .header(header::AUTHORIZATION, "Bearer wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_auth.status(), StatusCode::UNAUTHORIZED);

    // 5. SSRF protection blocks loopback & RFC1918 targets from extension
    for ssrf_url in [
        "http://127.0.0.1:8080/internal",
        "http://192.168.1.10/nas.zip",
        "http://169.254.169.254/latest/meta-data/",
    ] {
        let resp = client
            .post(format!("{base}/v1/downloads"))
            .header(header::ORIGIN, "chrome-extension://abcdefghijklmnop")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::json!({ "url": ssrf_url }).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "expected SSRF block for {ssrf_url}"
        );
    }

    // 6. Valid authenticated extension request is accepted (202 Accepted)
    let valid = client
        .post(format!("{base}/v1/downloads"))
        .header(header::ORIGIN, "chrome-extension://abcdefghijklmnop")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            serde_json::json!({
                "url": "https://example.com/archive.tar.gz",
                "filename": "archive.tar.gz"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(valid.status(), StatusCode::ACCEPTED);

    // 7. Safari Web Extension Origin is also allowed
    let safari_valid = client
        .get(format!("{base}/v1/downloads"))
        .header(
            header::ORIGIN,
            "safari-web-extension://12345678-1234-1234-1234-1234567890ab",
        )
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(safari_valid.status(), StatusCode::OK);

    handle.shutdown().await;
}
