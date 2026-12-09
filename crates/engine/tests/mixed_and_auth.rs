mod support;
use hps_config::{InboundCredentials, InboundProtocol, ProxyConfig, ProxyProtocol};
use hps_engine::runtime::Engine;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[tokio::test]
async fn mixed_inbound_serves_http_connect_and_socks5_on_one_port() {
    let certificate = support::certificate();
    let http_origin = support::origin(None).await;
    let https_origin = support::origin(Some(&certificate)).await;
    let upstream = support::http_proxy(None, None, 200).await;

    let engine = Engine::new(ProxyConfig {
        upstreams: vec![support::upstream(upstream.address, ProxyProtocol::Http)],
        inbounds: vec![support::inbound("unified", InboundProtocol::Mixed, None)],
        ..Default::default()
    })
    .unwrap();
    engine.start_enabled().await.unwrap();
    assert!(engine.ready());

    let status = &engine.status().inbounds[0];
    assert_eq!(status.protocol, "mixed");
    assert!(!status.auth_enabled);
    let address: std::net::SocketAddr = status.listen.as_ref().unwrap().parse().unwrap();

    for proxy_url in [format!("http://{address}"), format!("socks5h://{address}")] {
        let client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(&proxy_url).unwrap())
            .add_root_certificate(
                reqwest::Certificate::from_pem(
                    &std::fs::read(&certificate.config.certificate).unwrap(),
                )
                .unwrap(),
            )
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();

        let http_res = client
            .get(format!(
                "http://{}/echo?via={proxy_url}",
                http_origin.address
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(http_res.status(), 200);

        let https_res = client
            .get(format!(
                "https://localhost:{}/echo?tls=1",
                https_origin.address.port()
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(https_res.status(), 200);
    }

    engine.shutdown().await;
}

#[tokio::test]
async fn optional_credentials_protect_http_socks5_and_mixed_inbounds() {
    let certificate = support::certificate();
    let http_origin = support::origin(None).await;
    let https_origin = support::origin(Some(&certificate)).await;
    let upstream = support::http_proxy(None, None, 200).await;

    let credentials = InboundCredentials {
        username: "alice".into(),
        password: "s:e:c:r:e:t".into(),
    };
    let mut http_in = support::inbound("auth-http", InboundProtocol::Http, None);
    http_in.credentials = Some(credentials.clone());
    let mut socks_in = support::inbound("auth-socks", InboundProtocol::Socks5, None);
    socks_in.credentials = Some(credentials.clone());
    let mut mixed_in = support::inbound("auth-mixed", InboundProtocol::Mixed, None);
    mixed_in.credentials = Some(credentials);

    let engine = Engine::new(ProxyConfig {
        upstreams: vec![support::upstream(upstream.address, ProxyProtocol::Http)],
        inbounds: vec![http_in, socks_in, mixed_in],
        ..Default::default()
    })
    .unwrap();
    engine.start_enabled().await.unwrap();
    assert!(engine.ready());

    let inbounds = engine.status().inbounds;
    assert!(inbounds.iter().all(|i| i.auth_enabled));
    let addr_of = |id: &str| -> std::net::SocketAddr {
        inbounds
            .iter()
            .find(|i| i.id == id)
            .unwrap()
            .listen
            .as_ref()
            .unwrap()
            .parse()
            .unwrap()
    };

    // 1. Verify HTTP & Mixed (HTTP mode): 407 without auth or wrong password, 200 with valid auth.
    for id in ["auth-http", "auth-mixed"] {
        let addr = addr_of(id);

        // Unauthenticated plain HTTP -> 407 + Proxy-Authenticate
        let unauth = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://{addr}")).unwrap())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let res = unauth
            .get(format!("http://{}/echo", http_origin.address))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 407);
        assert!(res.headers().contains_key("proxy-authenticate"));

        // Unauthenticated CONNECT -> raw HTTP/1.1 407
        let mut raw = TcpStream::connect(addr).await.unwrap();
        raw.write_all(
            format!(
                "CONNECT localhost:{} HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
                https_origin.address.port(),
                https_origin.address.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut buf = [0u8; 256];
        let n = raw.read(&mut buf).await.unwrap();
        let head = String::from_utf8_lossy(&buf[..n]);
        assert!(head.starts_with("HTTP/1.1 407"), "got: {head}");

        // Wrong password -> 407
        let wrong = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://alice:wrong@{addr}")).unwrap())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let res = wrong
            .get(format!("http://{}/echo", http_origin.address))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 407);

        // Valid credentials (with colons in password) -> 200 for HTTP & HTTPS CONNECT
        let valid = reqwest::Client::builder()
            .proxy(
                reqwest::Proxy::all(format!("http://alice:s%3Ae%3Ac%3Ar%3Ae%3At@{addr}")).unwrap(),
            )
            .add_root_certificate(
                reqwest::Certificate::from_pem(
                    &std::fs::read(&certificate.config.certificate).unwrap(),
                )
                .unwrap(),
            )
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let res = valid
            .get(format!("http://{}/echo", http_origin.address))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let res = valid
            .get(format!(
                "https://localhost:{}/echo",
                https_origin.address.port()
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }

    // 2. Verify SOCKS5 & Mixed (SOCKS5 mode): rejects no-auth & bad pass, accepts valid RFC 1929 auth.
    for id in ["auth-socks", "auth-mixed"] {
        let addr = addr_of(id);

        // No-auth greeting -> [5, 255]
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0u8; 2];
        s.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 255]);

        // Wrong password -> [5, 2] then [1, 1]
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(&[5, 1, 2]).await.unwrap();
        s.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 2]);
        s.write_all(&[1, 5, b'a', b'l', b'i', b'c', b'e', 3, b'b', b'a', b'd'])
            .await
            .unwrap();
        s.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [1, 1]);

        // Valid credentials via reqwest socks5h
        let valid = reqwest::Client::builder()
            .proxy(
                reqwest::Proxy::all(format!("socks5h://alice:s%3Ae%3Ac%3Ar%3Ae%3At@{addr}"))
                    .unwrap(),
            )
            .add_root_certificate(
                reqwest::Certificate::from_pem(
                    &std::fs::read(&certificate.config.certificate).unwrap(),
                )
                .unwrap(),
            )
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let res = valid
            .get(format!("http://{}/echo", http_origin.address))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let res = valid
            .get(format!(
                "https://localhost:{}/echo",
                https_origin.address.port()
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }

    engine.shutdown().await;
}
