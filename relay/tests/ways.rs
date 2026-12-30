use std::time::Duration;
use vc_proto::{net::*, pair, route::*};

/// Through the relay's port only, as if no direct way existed, and with several clients at once.
#[tokio::test(flavor = "multi_thread")]
async fn relayed_and_direct() {
    let (relay_id, host_id) = (Identity::new().unwrap(), Identity::new().unwrap());
    let key = pair::new_code();
    let port = 47999 - 1000;
    tokio::spawn(vc_relay::run(relay_id, key.clone(), port));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let at = format!("127.0.0.1:{port}");

    let host = Node::new(&host_id, "0.0.0.0:0".parse().unwrap(), true).unwrap();
    assert!(enter(&host, &at, &pair::new_code()).await.is_err(), "a wrong key gets in");
    let relay = enter(&host, &at, &key).await.unwrap();
    let (mut w, mut r) = relay.conn.open_bi().await.unwrap();
    vc_proto::send(&mut w, &RelayAsk::Register { host: "test".into(), near: vec![] }).await.unwrap();
    assert!(matches!(vc_proto::recv(&mut r).await.unwrap(), RelaySay::Registered));
    let (h, raddr) = (host.clone(), relay.addr);
    tokio::spawn(async move {
        while let Ok(RelaySay::Way(way)) = vc_proto::recv(&mut r).await { tokio::spawn(meet(h.clone(), raddr, way)); }
    });
    let ep = host.ep.clone();
    tokio::spawn(async move {
        while let Some(i) = ep.accept().await {
            tokio::spawn(async move {
                let c = i.await.unwrap();
                while let Ok((mut w, mut r)) = c.accept_bi().await {
                    let all = r.read_to_end(1 << 24).await.unwrap();
                    w.write_all(&all).await.unwrap();
                    w.finish().unwrap();
                }
            });
        }
    });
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
            let (mut w, mut r) = c.open_bi().await.unwrap();
            let data = vec![7u8; 4 << 20];
            let t = std::time::Instant::now();
            w.write_all(&data).await.unwrap();
            w.finish().unwrap();
            assert!(r.read_to_end(1 << 24).await.unwrap() == data);
            println!("8 MiB through the relay in {:?}", t.elapsed());
        }));
    }
    for t in all { t.await.unwrap() }
}
