use super::super::tests::{Fixture, fixture};
use super::super::{
    Role, earlier_blocks, prepare, relay_pace, route_op, route_pending_to, send,
    write_unsettled_route_for_test,
};
use super::*;
use alloy::primitives::Address;

async fn plan(f: &Fixture, routes: &RelayRoutes) -> Result<B256, String> {
    let v = prepare(&f.ctx, routes, "base", "hyperevm", Role::Operator, None).await?;
    Ok(v["plan_id"].as_str().unwrap().parse().unwrap())
}

/// One transfer sent, its deposit not seen yet.
async fn sent() -> (Fixture, B256) {
    let f = fixture().await;
    let id = plan(&f, &f.routes).await.unwrap();
    send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap();
    (f, id)
}

fn pending(f: &Fixture) -> bool {
    route_pending_to(&f.ctx, 999, f.ctx.operator.unwrap()).unwrap()
}

/// The signed route after the package names another Relay address.
fn switched(f: &Fixture) -> RelayRoutes {
    let mut r = f.routes.clone();
    r.api_base = r.api_base.replace("/relay", "/other");
    assert_ne!(r.api_base, f.routes.api_base);
    r
}

#[tokio::test]
async fn an_arrived_transfer_is_marked_without_anyone_asking() {
    let (f, id) = sent().await;
    let mut looks = Looks::default();
    // Still under way: looked at, and it goes on blocking.
    f.set_relay_status("waiting", Some(true));
    assert_eq!(next_due(&f.ctx, &mut looks, now()), Some(id));
    look(&f.ctx, Some(&f.routes), id, &mut looks).await;
    assert!(pending(&f));
    assert_eq!(
        next_due(&f.ctx, &mut looks, now()),
        None,
        "not again at once"
    );
    // Arrived.
    f.set_relay_status("success", Some(true));
    let later = now() + LOOK_EVERY_S;
    assert_eq!(next_due(&f.ctx, &mut looks, later), Some(id));
    look(&f.ctx, Some(&f.routes), id, &mut looks).await;
    assert!(!pending(&f));
    // Finished: nothing is due, and nobody asks Relay about it again.
    let reads = f.status_reads();
    assert_eq!(next_due(&f.ctx, &mut looks, later * 2), None);
    plan(&f, &f.routes).await.unwrap();
    assert_eq!(f.status_reads(), reads);
    assert_eq!(f.base_send_count(), 1);
}

#[tokio::test]
async fn a_transfer_from_before_a_new_relay_address_is_still_followed() {
    let (f, id) = sent().await;
    let new = switched(&f);
    let recipient = f.ctx.operator.unwrap();
    let mut looks = Looks::default();
    // Under way at the switch.
    f.set_relay_status("waiting", Some(true));
    assert!(plan(&f, &new).await.is_err());
    look(&f.ctx, Some(&new), id, &mut looks).await;
    assert!(pending(&f));
    // Arrived, but the new address doesn't know the request: never taken as an end.
    f.set_relay_status("success", Some(true));
    f.unknown_at(Some("other"));
    look(&f.ctx, Some(&new), id, &mut looks).await;
    assert!(pending(&f));
    assert!(
        earlier_blocks(&f.ctx, Some(&new), 999, recipient, None, None)
            .await
            .is_err()
    );
    assert!(plan(&f, &new).await.is_err());
    // It knows it: finished, and the wallet is free.
    f.unknown_at(None);
    look(&f.ctx, Some(&new), id, &mut looks).await;
    assert!(!pending(&f));
    plan(&f, &new).await.unwrap();
    assert_eq!(f.base_send_count(), 1, "never a second send");
}

/// Arrived before the switch and never looked at: the next plan alone frees it.
#[tokio::test]
async fn an_arrived_unmarked_transfer_does_not_block_after_the_switch() {
    let (f, _) = sent().await;
    f.set_relay_status("success", Some(true));
    assert!(pending(&f));
    plan(&f, &switched(&f)).await.unwrap();
    assert!(!pending(&f));
    assert_eq!(f.base_send_count(), 1);
}

#[tokio::test]
async fn each_waits_its_turn_and_an_old_one_is_looked_at_less_often() {
    let f = fixture().await;
    let mut looks = Looks::default();
    assert_eq!(next_due(&f.ctx, &mut looks, now()), None, "none sent");
    // Both issued at 1.
    write_unsettled_route_for_test(&f.ctx, 999, Address::repeat_byte(4));
    write_unsettled_route_for_test(&f.ctx, 999, Address::repeat_byte(5));
    let at = 1_000;
    let first = next_due(&f.ctx, &mut looks, at).unwrap();
    looks.0.insert(first, at);
    let second = next_due(&f.ctx, &mut looks, at).unwrap();
    assert_ne!(first, second);
    looks.0.insert(second, at + 1);
    assert_eq!(next_due(&f.ctx, &mut looks, at + LOOK_EVERY_S - 1), None);
    assert_eq!(
        next_due(&f.ctx, &mut looks, at + LOOK_EVERY_S + 1),
        Some(first),
        "the one that waited longest"
    );
    // Two days old: every two hours.
    let old = 1 + 48 * 3600;
    looks.0.insert(first, old);
    looks.0.insert(second, old);
    assert_eq!(next_due(&f.ctx, &mut looks, old + 7_000), None);
    assert!(next_due(&f.ctx, &mut looks, old + 7_600).is_some());
}

#[tokio::test]
async fn nothing_is_asked_while_relay_refuses() {
    let (f, id) = sent().await;
    f.set_relay_status("success", Some(true));
    relay_pace::note_refused(&f.routes.api_base, None);
    let mut looks = Looks::default();
    let reads = f.status_reads();
    look(&f.ctx, Some(&f.routes), id, &mut looks).await;
    assert_eq!(f.status_reads(), reads);
    assert!(pending(&f));
    assert_eq!(next_due(&f.ctx, &mut looks, now()), Some(id), "still due");
}

#[tokio::test]
async fn looking_again_does_not_move_the_activity() {
    let (f, id) = sent().await;
    let row = || {
        let store = f.ctx.indexer.lock().unwrap();
        store.get_operation(&route_op(id)).unwrap().unwrap()
    };
    let mut looks = Looks::default();
    f.set_relay_status("waiting", Some(true));
    look(&f.ctx, Some(&f.routes), id, &mut looks).await;
    let mut old = row();
    assert_eq!(old.status, crate::reliability::status::EXECUTED);
    old.updated_unix = 1;
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&old)
        .unwrap();
    look(&f.ctx, Some(&f.routes), id, &mut looks).await;
    assert_eq!(row().updated_unix, 1, "nothing new to say");
    f.set_relay_status("refund", Some(true));
    look(&f.ctx, Some(&f.routes), id, &mut looks).await;
    assert!(row().updated_unix > 1);
    assert!(row().detail_json.contains("refunded"));
}

#[test]
fn the_acting_process_looks_by_itself() {
    const TOOLS: &str = include_str!("../tools/mod.rs");
    let poller = &TOOLS[TOOLS.find("pub fn spawn_poller(&self)").unwrap()..];
    assert!(poller[..1_200].contains("self.spawn_gas_route_finish_watch();"));
}
