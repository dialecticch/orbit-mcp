//! `preview_action` against a real mainnet root, bitmaps included. The guard
//! uses a shipped root rather than a fixture written to be serializable,
//! because the bitmaps are `u128` values `serde_json::Value` cannot hold.
use std::collections::BTreeMap;

async fn mini_mainnet_root() -> crate::instructions::InstructionLibrary {
    crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(
        format!(
            "{}/tests/fixtures/mainnet-aave-20260708.toml",
            env!("CARGO_MANIFEST_DIR")
        )
        .into(),
    ))
    .await
    .expect("the real mainnet root loads")
}

/// Every action in a real root produces a response that serializes, with the
/// bitmap present and readable.
#[tokio::test]
async fn every_action_in_the_live_root_previews_without_a_null() {
    let lib = mini_mainnet_root().await;
    let names: Vec<String> = lib.iter().map(|a| a.qualified_name.clone()).collect();
    assert!(names.len() >= 6, "fixture should carry the real action set");
    let mut checked = 0usize;
    for name in &names {
        let action = lib.get(name).expect("listed action resolves");
        let params: BTreeMap<String, crate::instructions::builder::ParamValue> = action
            .instruction
            .inputs_slots
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    crate::instructions::builder::ParamValue::Str("1000".into()),
                )
            })
            .collect();
        let inst = crate::instructions::builder::build_instruction(action, &params)
            .unwrap_or_else(|e| panic!("{name} builds: {e}"));
        let preview = crate::instructions::builder::PreviewedInstruction::from(action, &inst);

        // The exact path the tool takes, not a hand-rolled equivalent.
        let stamped = crate::tools::Service::stamped(&preview, "mainnet_safe", "explicit");
        let v: serde_json::Value =
            serde_json::from_str(&stamped).unwrap_or_else(|e| panic!("{name}: {e}"));

        assert!(
            v.get("result").is_none(),
            "{name}: a `result` key means serialization fell through to the \
             not-an-object branch — the null shape seen live: {stamped}"
        );
        assert!(
            v.get("error").is_none(),
            "{name}: {}",
            v["detail"].as_str().unwrap_or("unserializable")
        );
        assert_eq!(v["safe"], "mainnet_safe");
        assert_eq!(v["action"], name.as_str());

        // The bitmap survives as a readable decimal string, and it is the
        // real one — the value that could not be encoded as a number.
        let bitmap = v["instruction"]["state_bitmap"]
            .as_str()
            .unwrap_or_else(|| panic!("{name}: bitmap must be a string: {stamped}"));
        assert_eq!(
            bitmap,
            inst.stateBitmap.to_string(),
            "{name}: the bitmap must round-trip exactly"
        );
        assert!(
            bitmap.parse::<u128>().is_ok(),
            "{name}: and still parse as the integer it is"
        );
        // The rest of the answer is actually there, not just non-null.
        assert!(v["leaf_hash"].as_str().is_some_and(|s| s.len() == 66));
        assert!(v["instruction"]["commands"].as_array().is_some());
        checked += 1;
    }
    println!("{checked} actions previewed cleanly from the real mainnet root");
}

/// A response that cannot serialize refuses loudly instead of answering
/// `{"result": null}`.
#[test]
fn an_unserializable_response_says_so_instead_of_answering_null() {
    #[derive(serde::Serialize)]
    struct Unserializable {
        // A u128 past u64::MAX, like the bitmaps.
        big: u128,
    }
    let out = crate::tools::Service::stamped(
        &Unserializable {
            big: 127605887595351923798765477786913079296,
        },
        "mainnet_safe",
        "explicit",
    );
    println!("{out}");
    let v: serde_json::Value = serde_json::from_str(&out).expect("still valid JSON");
    assert_eq!(v["error"], "response_not_serializable");
    assert!(
        v.get("result").is_none(),
        "the null-result shape must be gone: {out}"
    );
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("number out of range"),
        "the serde reason has to reach the reader: {out}"
    );
    assert!(
        v["detail"].as_str().unwrap().contains("nothing was sent"),
        "and it must say what did NOT happen: {out}"
    );
    assert_eq!(v["safe"], "mainnet_safe");
}
