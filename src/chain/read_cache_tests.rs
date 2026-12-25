use super::*;
use crate::onboard::rpc_stub_tests_support as rpc;

async fn provider(stub: &rpc::Stub) -> crate::chain::RootProvider {
    crate::chain::provider_from_endpoints(&[rpc::serve(stub.clone()).await], "t").unwrap()
}

#[tokio::test]
async fn a_connections_chain_id_is_asked_once() {
    let stub = rpc::state(10, 1);
    let p = provider(&stub).await;
    assert_eq!(chain_id(&p).await.unwrap(), 8453);
    assert_eq!(chain_id(&p).await.unwrap(), 8453);
    // A clone shares the connection, and its answer.
    assert_eq!(chain_id(&p.clone()).await.unwrap(), 8453);
    assert_eq!(stub.lock().unwrap().requests, 1);
}

#[tokio::test]
async fn another_connection_asks_for_itself() {
    let base = rpc::state(10, 1);
    let other = rpc::state(10, 1);
    other.lock().unwrap().chain_id = 999;
    let (a, b) = (provider(&base).await, provider(&other).await);
    assert_eq!(chain_id(&a).await.unwrap(), 8453);
    assert_eq!(chain_id(&b).await.unwrap(), 999);
    // A connection built again for the same URL is a new connection.
    let a2 = provider(&base).await;
    assert_eq!(chain_id(&a2).await.unwrap(), 8453);
    assert_eq!(base.lock().unwrap().requests, 2);
}

#[tokio::test]
async fn a_failed_chain_id_read_is_not_kept() {
    let stub = rpc::state(10, 1);
    // Busy for the first ask and every retry the pacing layer makes.
    stub.lock().unwrap().busy_for = 1 + crate::chain::pacing::MAX_RETRIES as usize;
    stub.lock().unwrap().retry_after_s = None;
    let p = provider(&stub).await;
    assert!(chain_id(&p).await.is_err());
    assert_eq!(chain_id(&p).await.unwrap(), 8453);
}

#[tokio::test]
async fn the_newest_block_is_shared_only_inside_the_window() {
    let stub = rpc::state(10, 1);
    let p = provider(&stub).await;
    assert_eq!(shared_head(&p).await.unwrap(), 10);
    stub.lock().unwrap().head = 11;
    assert_eq!(
        shared_head(&p).await.unwrap(),
        10,
        "shared inside the window"
    );
    assert_eq!(stub.lock().unwrap().requests, 1);
    tokio::time::sleep(SHARED_HEAD_WINDOW + Duration::from_millis(50)).await;
    assert_eq!(shared_head(&p).await.unwrap(), 11, "asked again after it");
    assert_eq!(stub.lock().unwrap().requests, 2);
}

#[tokio::test]
async fn reads_that_start_together_share_one_chain_id_ask() {
    let stub = rpc::state(10, 1);
    stub.lock().unwrap().delay_ms = 50;
    let p = provider(&stub).await;
    let ids = futures::future::join_all((0..8).map(|_| chain_id(&p))).await;
    assert!(ids.into_iter().all(|id| id.unwrap() == 8453));
    assert_eq!(stub.lock().unwrap().requests, 1);
}

#[tokio::test]
async fn the_factorys_code_is_kept_once_it_is_the_pinned_one() {
    let stub = rpc::state(10, 1);
    let p = provider(&stub).await;
    let pinned: Bytes = crate::onboard::deploy::tests::PROXY_CREATION_CODE_1_4_1
        .parse()
        .unwrap();
    let asked = std::cell::Cell::new(0);
    let ask = |answer: Result<Bytes, &'static str>| {
        proxy_code(&p, async {
            asked.set(asked.get() + 1);
            answer
        })
    };
    // Neither a failed read nor other code is kept.
    assert!(ask(Err("busy")).await.is_err());
    let other = Bytes::from_static(&[1]);
    assert_eq!(ask(Ok(other.clone())).await.unwrap(), other);
    assert_eq!(ask(Ok(pinned.clone())).await.unwrap(), pinned);
    assert_eq!(ask(Err("not asked")).await.unwrap(), pinned);
    assert_eq!(asked.get(), 3);
    // Another connection asks for itself.
    let q = provider(&stub).await;
    assert!(
        proxy_code(&q, async { Err::<Bytes, _>("busy") })
            .await
            .is_err()
    );
}
