mod support;

use hps_config::{GroupConfig, GroupStrategy, ProxyConfig, ProxyProtocol, SelectionConfig};
use hps_engine::{pool::PoolNode, runtime::Engine};
use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

fn config(id: &str) -> ProxyConfig {
    let mut inbound = support::inbound(id, ProxyProtocol::Socks5, None);
    inbound.worker_affinity = true;
    let mut config = ProxyConfig {
        inbounds: vec![inbound],
        selection: SelectionConfig {
            default_group: Some("vendor".into()),
            groups: vec![GroupConfig {
                id: "vendor".into(),
                strategy: GroupStrategy::Failover,
                providers: vec!["vendor".into()],
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    config.limits.min_remaining_lifetime_secs = 3;
    config
}

async fn start(engine: &Arc<Engine>) -> SocketAddr {
    engine.set_provider_sources(HashMap::from([("vendor".into(), "v1".into())]));
    engine.start_enabled().await.unwrap();
    engine.status().inbounds[0]
        .listen
        .as_ref()
        .unwrap()
        .parse()
        .unwrap()
}

fn lease(id: u64, proxy: &support::Server, expires_at: u64) -> PoolNode {
    let mut upstream = support::upstream(proxy.address, ProxyProtocol::Http);
    upstream.id = format!("lease:{id}");
    upstream.expires_at_unix = Some(expires_at);
    PoolNode {
        upstream,
        provider_id: "vendor".into(),
        fingerprint: "v1".into(),
        min_remaining_secs: 0,
        location: None,
    }
}

async fn open(entry: SocketAddr, worker: &[u8], target: SocketAddr) -> (u8, TcpStream) {
    let mut io = TcpStream::connect(entry).await.unwrap();
    io.write_all(&[5, 2, 0, 2]).await.unwrap();
    assert_eq!(io.read_u16().await.unwrap(), 0x0502);
    io.write_all(&[1, worker.len() as u8]).await.unwrap();
    io.write_all(worker).await.unwrap();
    io.write_all(&[1, b'x']).await.unwrap();
    assert_eq!(io.read_u16().await.unwrap(), 0x0100);
    let host = target.ip().to_string();
    io.write_all(&[5, 1, 0, 3, host.len() as u8]).await.unwrap();
    io.write_all(host.as_bytes()).await.unwrap();
    io.write_u16(target.port()).await.unwrap();
    let mut reply = [0; 10];
    io.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[0], 5);
    (reply[1], io)
}

#[tokio::test]
async fn same_worker_reuses_lease_and_other_workers_wait_for_an_unoccupied_ip() {
    let origin = support::echo(false).await;
    let a = support::http_proxy(None, None, 200).await;
    let same_ip = support::http_proxy(None, None, 200).await;
    let b = support::http_proxy_on("[::1]:0", None, None, 200).await;
    let engine = Engine::new(config("workers")).unwrap();
    let entry = start(&engine).await;
    assert!(!engine.ready());
    let pool = engine.dynamic_pool();
    let now = pool.logical_now();
    let near_expiry = tokio::time::Instant::now() + Duration::from_secs(3);
    let first = lease(1, &a, now + 5);
    let next_a = lease(2, &same_ip, now + 60);
    pool.replace(vec![first.clone(), next_a.clone()]).unwrap();
    assert!(engine.ready());

    let (left, right) = tokio::join!(
        open(entry, b"worker-a", origin.address),
        open(entry, b"worker-b", origin.address),
    );
    let ((status, mut old), owner, waiting) = if left.0 == 0 {
        assert_eq!(right.0, 3);
        (left, b"worker-a", b"worker-b")
    } else {
        assert_eq!(left.0, 3);
        (right, b"worker-b", b"worker-a")
    };
    assert_eq!(status, 0);
    assert_eq!(open(entry, owner, origin.address).await.0, 0);
    assert_eq!(a.requests.lock().unwrap().len(), 2);
    assert!(engine.bound_worker_leases().contains(&1));
    assert!(same_ip.requests.lock().unwrap().is_empty());
    // Even a new engine generation must respect the old generation's binding.
    let new_engine = Engine::with_previous(config("workers-next"), Some(&engine)).unwrap();
    let new_entry = start(&new_engine).await;
    assert_eq!(open(new_entry, waiting, origin.address).await.0, 3);
    pool.replace(vec![first, next_a, lease(3, &b, now + 60)])
        .unwrap();
    assert_eq!(open(new_entry, waiting, origin.address).await.0, 0);
    assert_eq!(b.requests.lock().unwrap().len(), 1);

    tokio::time::sleep_until(near_expiry).await;
    assert_eq!(open(new_entry, owner, origin.address).await.0, 0);
    assert_eq!(a.requests.lock().unwrap().len(), 3);

    let mut byte = [0; 1];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), old.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert_eq!(open(new_entry, owner, origin.address).await.0, 0);
    assert_eq!(same_ip.requests.lock().unwrap().len(), 1);
    assert!(!new_engine.bound_worker_leases().contains(&1));
    assert_eq!(open(new_entry, b"worker-c", origin.address).await.0, 3);
    new_engine.shutdown().await;
    engine.shutdown().await;
}

#[tokio::test]
async fn failed_proxy_handshake_uses_free_lease_and_missing_label_is_rejected() {
    let origin = support::echo(false).await;
    let failed = support::http_proxy(None, None, 407).await;
    let backup = support::http_proxy_on("[::1]:0", None, None, 200).await;
    let engine = Engine::new(config("workers")).unwrap();
    let pool = engine.dynamic_pool();
    pool.enable_failure_reporting();
    let expires = pool.logical_now() + 60;
    pool.replace(vec![lease(1, &failed, expires), lease(2, &backup, expires)])
        .unwrap();
    let entry = start(&engine).await;

    let mut anonymous = TcpStream::connect(entry).await.unwrap();
    anonymous.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(anonymous.read_u16().await.unwrap(), 0x05ff);
    assert_eq!(open(entry, b"worker-a", origin.address).await.0, 0);
    assert_eq!(open(entry, b"worker-a", origin.address).await.0, 0);
    assert_eq!(open(entry, b"worker-b", origin.address).await.0, 3);
    assert_eq!(failed.requests.lock().unwrap().len(), 1);
    assert_eq!(backup.requests.lock().unwrap().len(), 2);
    assert_eq!(pool.failed_leases()[0].id, 1);
    engine.shutdown().await;
}
