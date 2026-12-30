use std::{sync::Arc, time::{Duration, Instant}};
use vc_proto::{net::*, pair, route::*};

/// Signs a host in that sends everything back.
async fn host(id: &Identity, at: &str, key: &str, by: Option<&str>) {
    let host = Node::new(id, "0.0.0.0:0".parse().unwrap(), true).unwrap();
    let relay = Arc::new(enter_by(&host, at, key, by).await.unwrap());
    let (h, ep) = (host.clone(), host.ep.clone());
    let (mut w, mut r) = relay.conn.open_bi().await.unwrap();
    vc_proto::send(&mut w, &RelayAsk::Register { host: "test".into(), near: vec![] }).await.unwrap();
    assert!(matches!(vc_proto::recv(&mut r).await.unwrap(), RelaySay::Registered));
    tokio::spawn(async move {
        let _w = w;
        while let Ok(RelaySay::Way(way)) = vc_proto::recv(&mut r).await { tokio::spawn(meet(h.clone(), relay.clone(), way)); }
    });
    tokio::spawn(async move {
        while let Some(i) = ep.accept().await {
            tokio::spawn(async move {
                let Ok(c) = i.await else { return };
                while let Ok((mut w, mut r)) = c.accept_bi().await {
                    let all = r.read_to_end(1 << 24).await.unwrap();
                    w.write_all(&all).await.unwrap();
                    w.finish().unwrap();
                }
            });
        }
    });
}
async fn there_and_back(c: &quinn::Connection, bytes: usize) {
    let (mut w, mut r) = c.open_bi().await.unwrap();
    let data = vec![7u8; bytes];
    w.write_all(&data).await.unwrap();
    w.finish().unwrap();
    assert!(r.read_to_end(1 << 24).await.unwrap() == data);
}

/// Every way through strict networks, on the client's side and on the server's. Needs the real ports, so only root runs it.
#[tokio::test(flavor = "multi_thread")]
async fn strict_networks() {
    if [80, 443].iter().any(|p| std::net::TcpListener::bind(("0.0.0.0", *p)).is_err()) { println!("skipped, the ports aren't free"); return }
    let key = pair::new_code();
    tokio::spawn(vc_relay::run(Identity::new().unwrap(), key.clone(), vc_proto::RELAY_PORT));
    tokio::time::sleep(Duration::from_millis(300)).await;
    for by in ["UDP 443", "TCP 443", "TCP 80", "TCP 47801"] {
        let id = Identity::new().unwrap();
        host(&id, "127.0.0.1", &key, Some(by)).await;
        let me = Node::new(&Identity::new().unwrap(), "0.0.0.0:0".parse().unwrap(), false).unwrap();
        assert!(enter_by(&me, "127.0.0.1", &pair::new_code(), Some(by)).await.is_err_and(|e| e.to_string().contains("key is wrong")));
        let relay = enter_by(&me, "127.0.0.1", &key, Some(by)).await.unwrap();
        assert_eq!(relay.by, by);
        let t = Instant::now();
        let (c, direct) = reach(&me, &relay, &short_id(&id.fingerprint())).await.unwrap();
        assert!(!direct && peer_fingerprint(&c) == Some(id.fingerprint()));
        let met = t.elapsed();
        let t = Instant::now();
        there_and_back(&c, 4 << 20).await;
        println!("{by}: met in {met:?}, 8 MiB in {:?}, {:?} per trip", t.elapsed(), c.rtt());
    }
    // Without any hint the quickest is taken.
    let me = Node::new(&Identity::new().unwrap(), "0.0.0.0:0".parse().unwrap(), false).unwrap();
    assert_eq!(enter_by(&me, "127.0.0.1", &key, None).await.unwrap().by, "UDP 47801");
}

/// Through the relay's port only, as if no direct way existed, and with several clients at once.
#[tokio::test(flavor = "multi_thread")]
async fn relayed_and_direct() {
    let (relay_id, host_id) = (Identity::new().unwrap(), Identity::new().unwrap());
    let key = pair::new_code();
    let port = 46999;
    tokio::spawn(vc_relay::run(relay_id, key.clone(), port));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let at = format!("127.0.0.1:{port}");

    let me = Node::new(&Identity::new().unwrap(), "0.0.0.0:0".parse().unwrap(), false).unwrap();
    assert!(enter(&me, &at, &pair::new_code()).await.is_err(), "a wrong key gets in");
    host(&host_id, &at, &key, None).await;
    let id = short_id(&host_id.fingerprint());
    let mut all = vec![];
    for _ in 0..6 {
        let (at, key, id, fp) = (at.clone(), key.clone(), id.clone(), host_id.fingerprint());
        all.push(tokio::spawn(async move {
            let me = Node::new(&Identity::new().unwrap(), "0.0.0.0:0".parse().unwrap(), false).unwrap();
            let relay = enter(&me, &at, &key).await.unwrap();
            assert!(matches!(relay.ask(&RelayAsk::List).await.unwrap(), RelaySay::List(l) if l.len() == 1 && l[0].id == id));
            assert!(reach(&me, &relay, "ABCDE-FGHJK").await.is_err());
            // On loopback the relay offers no direct way, so this has to be the passed-on one.
            let (c, direct) = reach(&me, &relay, &id).await.unwrap();
            assert!(!direct);
            assert_eq!(peer_fingerprint(&c), Some(fp));
            let t = Instant::now();
            there_and_back(&c, 4 << 20).await;
            println!("8 MiB through the relay in {:?}", t.elapsed());
        }));
    }
    for t in all { t.await.unwrap() }
}
