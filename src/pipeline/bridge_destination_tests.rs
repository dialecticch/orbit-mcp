//! A bridge lands only where this setup can track and
//! claim it, and is refused in plain words before any simulation.
use super::*;

const SAFE_BASE: &str = "0x00000000000000000000000000000000000000b1";
const SAFE_HL: &str = "0x00000000000000000000000000000000000000e1";
const USDC_BASE: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
const OWNER_SET: &str = "0x00000000000000000000000000000000000000c1";

fn settings(with_hyperevm: bool) -> Settings {
    let hl = if with_hyperevm {
        format!(
            r#"
[safes.hl]
chain = "hyperevm"
safe = "{SAFE_HL}"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"
"#
        )
    } else {
        String::new()
    };
    toml::from_str(&format!(
        r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.b]
chain = "base"
safe = "{SAFE_BASE}"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"

[[safes.b.bridge_intents]]
bridge_id = 3
dest_chain = "hyperevm"
input_token = "{USDC_BASE}"
output_token = "{USDC_BASE}"
recipient = "{OWNER_SET}"
{hl}"#
    ))
    .unwrap()
}

fn order(dest: &str, recipient: Option<&str>) -> crate::writes::BridgeOrderArgs {
    crate::writes::BridgeOrderArgs {
        bridge_id: 3,
        dest_chain: dest.into(),
        recipient: recipient.map(str::to_string),
        input_token: USDC_BASE.into(),
        output_token: USDC_BASE.into(),
        input_amount: "1000000".into(),
        min_output_amount: "1000000".into(),
        amounts: Default::default(),
        fill_deadline_offset_s: None,
        cctp_finality: None,
    }
}

fn judged(s: &Settings, o: &crate::writes::BridgeOrderArgs) -> BridgeDestination {
    let cfg = &s.machines["b"];
    let recipient = resolve_bridge_recipient(s, cfg, o).unwrap();
    bridge_destination(s, cfg, o, recipient)
}

#[test]
fn a_network_with_no_safe_is_refused_even_with_the_same_address_there() {
    // Base → Ethereum, recipient defaulted to the same
    // Safe address on Ethereum, where this setup has no Safe.
    let s = settings(false);
    for recipient in [None, Some(SAFE_BASE)] {
        let d = judged(&s, &order("mainnet", recipient));
        assert_eq!(d, BridgeDestination::Refused(DestinationGap::NoSafeThere));
        let e = bridge_destination_refused(d, "mainnet");
        assert_eq!(
            e.to_string(),
            "You don't have a Safe on Ethereum that Orbit looks after, so nothing was sent. Add \
             Ethereum first, or move the money to a network where you have a Safe."
        );
        assert!(matches!(
            e,
            Error::InputRefused {
                code: "bridge_destination_no_safe",
                ..
            }
        ));
    }
}

#[test]
fn the_safe_on_the_destination_network_is_accepted() {
    let s = settings(true);
    // A default with no owner recipient for the lane lands on that Safe.
    let mut o = order("hyperevm", Some(SAFE_HL));
    assert_eq!(judged(&s, &o), BridgeDestination::Safe);
    o.bridge_id = 1; // no intent for this lane: the default is the Safe there
    o.recipient = None;
    assert_eq!(judged(&s, &o), BridgeDestination::Safe);
}

#[test]
fn an_owner_recipient_for_the_lane_needs_the_modules_allowance() {
    let s = settings(true);
    assert_eq!(
        judged(&s, &order("hyperevm", None)),
        BridgeDestination::OwnerRecipient(999)
    );
}

#[test]
fn any_other_address_is_refused_in_plain_words() {
    let s = settings(true);
    let d = judged(
        &s,
        &order(
            "hyperevm",
            Some("0x00000000000000000000000000000000000000d1"),
        ),
    );
    assert_eq!(d, BridgeDestination::Refused(DestinationGap::NotAllowed));
    assert_eq!(
        bridge_destination_refused(d, "hyperevm").to_string(),
        "That address isn't your Safe on HyperEVM or a recipient you set up for this move, so \
         nothing was sent. Send it to your Safe on HyperEVM instead."
    );
}
