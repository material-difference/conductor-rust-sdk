// Copyright 2026 Conductor OSS
// Licensed under the Apache License, Version 2.0. See LICENSE in the project root for license information.

use conductor::{configuration::Configuration, error::ConductorError, http::ApiClient};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

#[tokio::test]
async fn buffered_json_and_text_reject_oversize_success_and_error_bodies() {
    let server = MockServer::start().await;
    let mut config = Configuration::new(server.uri());
    config.disable_auth();
    config.max_response_bytes = 8;
    let api = ApiClient::new(config).expect("configured client");
    for status in [200, 400, 401, 404, 500] {
        let endpoint = format!("/size/{status}");
        Mock::given(method("GET"))
            .and(path(endpoint.as_str()))
            .respond_with(ResponseTemplate::new(status).set_body_string("123456789"))
            .mount(&server)
            .await;
        let result = api.get::<serde_json::Value>(endpoint.as_str()).await;
        assert!(matches!(result, Err(ConductorError::ResponseTooLarge)));
        let result = api.get_text(endpoint.as_str()).await;
        assert!(matches!(result, Err(ConductorError::ResponseTooLarge)));
    }
    Mock::given(method("GET"))
        .and(path("/exact"))
        .respond_with(ResponseTemplate::new(200).set_body_string("\"123456\""))
        .mount(&server)
        .await;
    assert_eq!(
        api.get::<String>("/exact")
            .await
            .expect("exact-size response"),
        "123456"
    );
}

#[tokio::test]
async fn chunked_responses_enforce_the_limit_without_content_length() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test listener");
    let mut config = Configuration::new(format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    ));
    config.disable_auth();
    config.max_response_bytes = 8;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut request = [0_u8; 4096];
        let _ = socket.read(&mut request).await?;
        socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n8\r\n12345678\r\n1\r\n9\r\n0\r\n\r\n").await?;
        Ok::<_, std::io::Error>(())
    });
    assert!(matches!(
        ApiClient::new(config)
            .expect("configured client")
            .get_text("/chunked")
            .await,
        Err(ConductorError::ResponseTooLarge)
    ));
    server.await.expect("server task").expect("server IO");
}

#[tokio::test]
async fn configuration_and_upstream_errors_do_not_expose_private_values() {
    let server = MockServer::start().await;
    let mut config =
        Configuration::new(server.uri()).with_auth("synthetic-key", "synthetic-secret");
    config.disable_auth();
    config.auth_token = Some("synthetic-token".to_owned());
    let debug = format!("{config:?}");
    assert!(!debug.contains("synthetic"));
    assert!(!debug.contains(&server.uri()));
    Mock::given(method("GET"))
        .and(path("/private"))
        .respond_with(ResponseTemplate::new(500).set_body_string("private-business-value"))
        .mount(&server)
        .await;
    let error = ApiClient::new(config)
        .expect("configured client")
        .get::<serde_json::Value>("/private")
        .await
        .expect_err("upstream failure");
    assert!(!format!("{error:?} {error}").contains("private-business-value"));
    let mut invalid = Configuration::new(server.uri());
    invalid.max_response_bytes = 0;
    assert!(matches!(
        ApiClient::new(invalid),
        Err(ConductorError::Config(_))
    ));
}

#[tokio::test]
async fn oss_mutations_do_not_retry_unauthorized_responses_or_follow_redirects() {
    let server = MockServer::start().await;
    let mut config = Configuration::new(server.uri());
    config.disable_auth();
    Mock::given(method("POST"))
        .and(path("/mutation"))
        .respond_with(ResponseTemplate::new(401).set_body_string("private-error"))
        .expect(1)
        .mount(&server)
        .await;
    let api = ApiClient::new(config).expect("configured client");
    let _ = api
        .post::<_, serde_json::Value>("/mutation", &serde_json::json!({}))
        .await
        .expect_err("unauthorized mutation");
    Mock::given(method("GET"))
        .and(path("/redirect"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/target", server.uri())),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/target"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(0)
        .mount(&server)
        .await;
    let _ = api
        .get::<serde_json::Value>("/redirect")
        .await
        .expect_err("redirect rejected");
}
