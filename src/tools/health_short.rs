//! health_check's default answer: the same top-level fields as `detail: true`, in the same order,
//! with the parts that only repeat "all fine" left out and named in `left_out`. Anything wrong,
//! partial, stale, missing or unreadable is never cut: each cut below applies only when its part
//! says it is fine.

use serde::Serialize;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;

/// A JSON object that keeps its keys in the order they were read.
pub(crate) struct Ordered(pub Vec<(String, Value)>);

impl Serialize for Ordered {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            m.serialize_entry(k, v)?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Ordered, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = a.next_entry::<String, Value>()? {
                    out.push((k, v));
                }
                Ok(Ordered(out))
            }
        }
        d.deserialize_map(V)
    }
}

/// The short answer for a full one (`resp`, as `detail: true` gives it).
pub(crate) fn short_answer<T: Serialize>(resp: &T) -> String {
    let full = super::json_pretty(resp);
    let Ok(mut ordered) = serde_json::from_str::<Ordered>(&full) else {
        return full;
    };
    let left_out = shorten(&mut ordered);
    if !left_out.is_empty() {
        ordered.0.push((
            "left_out".into(),
            Value::Array(left_out.into_iter().map(Value::from).collect()),
        ));
    }
    super::json_pretty(&ordered)
}

/// Cut the parts that only say "fine"; return what was cut, by its path.
pub(crate) fn shorten(answer: &mut Ordered) -> Vec<&'static str> {
    let mut cut = Vec::new();
    for (key, value) in &mut answer.0 {
        match key.as_str() {
            "machines" => {
                let Some(machines) = value.as_array_mut() else {
                    continue;
                };
                for m in machines {
                    // Gas: a ready wallet keeps its verdict; the balances behind it are cut.
                    if gas_needs_nothing(&m["gas_status"])
                        && let Some(g) = m["gas_status"].as_object_mut()
                    {
                        g.retain(|k, _| k == "ready" || k == "status");
                        push_once(&mut cut, "machines.gas_status");
                    }
                    // Roots: when they match, the two hashes and the note add nothing.
                    if m["root_matches"] == Value::Bool(true)
                        && let Some(o) = m.as_object_mut()
                    {
                        for k in ["onchain_root", "library_root", "root_state_note"] {
                            if o.remove(k).is_some() {
                                push_once(&mut cut, "machines.roots");
                            }
                        }
                    }
                }
            }
            "reliability" => {
                // Heartbeats: only those that aren't "ok" stay.
                if let Some(hb) = value["heartbeats"].as_array_mut() {
                    let before = hb.len();
                    hb.retain(|h| h["status"] != "ok");
                    if hb.len() != before {
                        cut.push("reliability.heartbeats");
                    }
                }
            }
            "compose" => {
                // The explanation is cut only while composing is fully available.
                if value["in_process_transpiler"] == Value::Bool(true)
                    && value["assets_present"] == Value::Bool(true)
                    && let Some(o) = value.as_object_mut()
                    && o.remove("detail").is_some()
                {
                    cut.push("compose.detail");
                }
            }
            _ => {}
        }
    }
    cut
}

/// A wallet's gas says nothing beyond "ready": ready, no error, each role sufficient, not low, with
/// no reserve advisory and no error, and its top-up permission read. "Ready" alone only means the
/// guardian can pay for one pause; a role below its reserve is the "top up soon" signal and is
/// never cut (Security, PR 363 F1).
fn gas_needs_nothing(g: &Value) -> bool {
    let role_fine = |r: &Value| {
        r["sufficient"] == Value::Bool(true)
            && r["low"] != Value::Bool(true)
            && r["reserve_advisory"].is_null()
            && r["error"].is_null()
    };
    g["ready"] == Value::Bool(true)
        && g["error"].is_null()
        && role_fine(&g["operator"])
        && role_fine(&g["guardian"])
        && g["active_top_up_permission"]["status"] != "unknown"
}

fn push_once(cut: &mut Vec<&'static str>, what: &'static str) {
    if !cut.contains(&what) {
        cut.push(what);
    }
}
