//! Orbit's guides (the shipped skills), served by the running binary.
//! Embedded at compile time, so the served copy always matches this build. The
//! read-only build serves them with every write-build-only region removed.
//! Orbit never writes a host's skills folder; a copied skill can be replaced by
//! the stub text `stub()` returns, which defers to `get_guide`.

pub struct Guide {
    pub name: &'static str,
    raw: &'static str,
}

macro_rules! guide {
    ($n:literal) => {
        Guide {
            name: $n,
            raw: include_str!(concat!("../skills/", $n, "/SKILL.md")),
        }
    };
}

/// Sorted by name; `every_skill_directory_is_served_and_nothing_else` keeps
/// this list equal to `skills/`.
pub const GUIDES: &[Guide] = &[
    guide!("orbit-async-vaults"),
    guide!("orbit-billing"),
    guide!("orbit-capital-efficiency"),
    guide!("orbit-funding-the-safe"),
    guide!("orbit-hyperliquid-perps"),
    guide!("orbit-onboarding"),
    guide!("orbit-onchain-lending"),
    guide!("orbit-operations"),
    guide!("orbit-portfolio"),
    guide!("orbit-portfolio-construction"),
    guide!("orbit-upgrade"),
    guide!("orbit-verify"),
];

pub const RESOURCE_PREFIX: &str = "orbit://guides/";
const OPEN: &str = "<!-- write-build-only -->";
const CLOSE: &str = "<!-- /write-build-only -->";

/// The frontmatter is everything before the first `\n---\n` (the closing
/// delimiter); its `version:` lines get `version`. Same rule as
/// `scripts/stamp-skill-version.py`, which stamps the shipped `share/skills`.
pub fn stamp_version(text: &str, version: &str) -> String {
    let Some((front, body)) = text.split_once("\n---\n") else {
        return text.to_string();
    };
    let front: Vec<String> = front
        .lines()
        .map(|l| {
            let t = l.trim_start();
            if t.starts_with("version:") {
                format!("{}version: {version}", &l[..l.len() - t.len()])
            } else {
                l.to_string()
            }
        })
        .collect();
    format!("{}\n---\n{body}", front.join("\n"))
}

/// Remove every write-build-only region. Text after a close marker on the
/// same line is kept (one shipped skill continues a sentence there).
pub fn strip_write_only(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        if line.contains(OPEN) {
            inside = true;
            continue;
        }
        if let Some(i) = line.find(CLOSE) {
            inside = false;
            let rest = line[i + CLOSE.len()..].trim_start();
            if !rest.trim().is_empty() {
                out.push_str(rest);
            }
            continue;
        }
        if !inside {
            out.push_str(line);
        }
    }
    out
}

pub fn served(raw: &str) -> String {
    let stamped = stamp_version(raw, env!("CARGO_PKG_VERSION"));
    if cfg!(feature = "write") {
        stamped
    } else {
        strip_write_only(&stamped)
    }
}

fn frontmatter_value(text: &str, key: &str) -> Option<String> {
    let (front, _) = text.strip_prefix("---\n")?.split_once("\n---\n")?;
    let mut lines = front.lines().peekable();
    while let Some(l) = lines.next() {
        if let Some(v) = l.strip_prefix(&format!("{key}:")) {
            let v = v.trim();
            if v == ">" || v == "|" {
                let mut parts = Vec::new();
                while let Some(n) = lines.peek() {
                    if !n.starts_with(' ') {
                        break;
                    }
                    parts.push(n.trim().to_string());
                    lines.next();
                }
                return Some(parts.join(" "));
            }
            return Some(v.to_string());
        }
    }
    None
}

impl Guide {
    pub fn body(&self) -> String {
        served(self.raw)
    }
    pub fn description(&self) -> String {
        frontmatter_value(self.raw, "description").unwrap_or_default()
    }
    pub fn uri(&self) -> String {
        format!("{RESOURCE_PREFIX}{}", self.name)
    }
    /// What replaces a copied skill in a host's skills folder: same name and
    /// description (so the host triggers it the same way), and one
    /// instruction — read the current guide from the running Orbit.
    pub fn stub(&self) -> String {
        format!(
            "---\nname: {name}\ndescription: {desc}\n---\n\n# {name}\n\nThis guide is served by \
             Dialectic Orbit and always matches the running version. Call the `get_guide` tool \
             with `name: \"{name}\"` and follow what it returns.\n",
            name = self.name,
            desc = self.description(),
        )
    }
}

pub fn find(name: &str) -> Option<&'static Guide> {
    GUIDES.iter().find(|g| g.name == name)
}

pub fn index() -> serde_json::Value {
    serde_json::json!({
        "orbit_version": crate::BUILD_IDENTITY,
        "guides": GUIDES.iter().map(|g| serde_json::json!({
            "name": g.name,
            "description": g.description(),
            "uri": g.uri(),
        })).collect::<Vec<_>>(),
        "copied_skills": "These guides match this Orbit and supersede any orbit-* skill copied \
            into this agent app's skills folder. If such a copy exists, follow get_guide, and \
            offer to replace each copied SKILL.md with the text get_guide returns for \
            {\"name\": \"<guide>\", \"stub\": true}.",
    })
}

pub fn list_resources() -> rmcp::model::ListResourcesResult {
    use rmcp::model::AnnotateAble;
    rmcp::model::ListResourcesResult::with_all_items(
        GUIDES
            .iter()
            .map(|g| {
                rmcp::model::RawResource::new(g.uri(), g.name)
                    .with_description(g.description())
                    .no_annotation()
            })
            .collect(),
    )
}

pub fn read_resource(uri: &str) -> Result<rmcp::model::ReadResourceResult, rmcp::ErrorData> {
    let guide = uri
        .strip_prefix(RESOURCE_PREFIX)
        .and_then(find)
        .ok_or_else(|| {
            rmcp::ErrorData::resource_not_found(format!("no Orbit guide at {uri}"), None)
        })?;
    Ok(rmcp::model::ReadResourceResult::new(vec![
        rmcp::model::ResourceContents::text(guide.body(), uri),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_skill_directory_is_served_and_nothing_else() {
        let mut dirs: Vec<String> =
            std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/skills"))
                .unwrap()
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
        dirs.sort();
        let served: Vec<&str> = GUIDES.iter().map(|g| g.name).collect();
        assert_eq!(
            served, dirs,
            "a new skill directory must be added to GUIDES"
        );
    }

    #[test]
    fn the_served_copy_is_the_shipped_file_stamped_with_this_version() {
        for g in GUIDES {
            let disk = std::fs::read_to_string(format!(
                "{}/skills/{}/SKILL.md",
                env!("CARGO_MANIFEST_DIR"),
                g.name
            ))
            .unwrap();
            let stamped = stamp_version(&disk, env!("CARGO_PKG_VERSION"));
            if cfg!(feature = "write") {
                assert_eq!(g.body(), stamped, "{}: served bytes drifted", g.name);
            } else {
                assert_eq!(g.body(), strip_write_only(&stamped), "{}", g.name);
            }
            assert!(!g.description().trim().is_empty(), "{}", g.name);
        }
    }

    #[test]
    fn stamping_touches_only_frontmatter_version_lines() {
        let src = "---\nname: x\nmetadata:\n  version: 0.1.0\n---\nversion: in body stays\n";
        assert_eq!(
            stamp_version(src, "9.9.9"),
            "---\nname: x\nmetadata:\n  version: 9.9.9\n---\nversion: in body stays\n"
        );
    }

    #[test]
    fn stripping_removes_regions_and_keeps_text_after_a_close_marker() {
        let src = "a\n<!-- write-build-only -->\nsecret `execute_action`\n<!-- /write-build-only --> tail\nb\n";
        assert_eq!(strip_write_only(src), "a\ntail\nb\n");
        assert_eq!(strip_write_only("plain\n"), "plain\n");
    }

    #[test]
    fn the_read_only_served_guides_carry_no_write_only_region() {
        for g in GUIDES {
            let ro = strip_write_only(&stamp_version(g.raw, "0.0.0"));
            assert!(!ro.contains("write-build-only"), "{}", g.name);
            for tool in ["`execute_action", "`simulate_action", "`run_quick_setup"] {
                assert!(!ro.contains(tool), "{}: {tool} survives stripping", g.name);
            }
        }
    }

    /// The read-only billing guide says where plans are bought and invoices asked
    /// for, and names no step it can't take.
    #[test]
    fn the_read_only_billing_guide_points_to_the_write_build_or_page() {
        let g = find("orbit-billing").unwrap();
        let ro = strip_write_only(&stamp_version(g.raw, "0.0.0"));
        assert!(
            ro.contains("Buying or changing a plan and asking for an invoice are done with Orbit's read-write build or on the owner page."),
            "{ro}"
        );
        assert!(
            ro.contains("`get_receipt` with the payment's `tx_hash` gives the receipt as text")
        );
        assert!(ro.contains("`not_available` means this Orbit can't show receipts"));
        for gone in [
            "run the checkout above",
            "retry_after_s",
            "`check_now`",
            "`confirm_subscription`",
            "`request_invoice`",
            "no receipts or invoices",
            "After the owner's approval is executed",
        ] {
            assert!(
                !ro.contains(gone),
                "{gone} survives in the read-only billing guide"
            );
        }
        // The write build keeps every step.
        for kept in [
            "`start_checkout`",
            "`check_now`",
            "`request_invoice`",
            "`present_subscription_quote` with the tier",
        ] {
            assert!(g.raw.contains(kept), "{kept}");
        }
    }

    /// A plan's end is the end of the period paid for. No guide names a later
    /// date, the days after the paid period, or the curator's word for them.
    #[test]
    fn no_guide_names_the_days_after_the_paid_period() {
        for g in GUIDES {
            let text = g.raw.to_lowercase().replace("graceful", "");
            for gone in ["paid_until", "grace_s", "grace", "stays on until"] {
                assert!(!text.contains(gone), "{} names `{gone}`", g.name);
            }
        }
        let billing = find("orbit-billing").unwrap().raw;
        assert!(
            billing.contains("A plan's end is the end of the period paid for"),
            "{billing}"
        );
    }

    #[test]
    fn a_stub_triggers_like_the_skill_and_defers_to_get_guide() {
        let g = find("orbit-onboarding").unwrap();
        let stub = g.stub();
        assert!(stub.starts_with("---\nname: orbit-onboarding\n"), "{stub}");
        assert!(
            stub.contains(&format!("description: {}", g.description())),
            "{stub}"
        );
        assert!(
            stub.contains("get_guide") && stub.contains("orbit-onboarding"),
            "{stub}"
        );
        assert!(stub.lines().count() < 15, "a stub stays a pointer");
        let idx = index();
        assert_eq!(idx["guides"].as_array().unwrap().len(), GUIDES.len());
        assert_eq!(idx["orbit_version"], crate::BUILD_IDENTITY);
        assert!(idx["copied_skills"].as_str().unwrap().contains("stub"));
    }

    #[test]
    fn resources_list_every_guide_and_read_by_uri() {
        let list = list_resources();
        assert_eq!(list.resources.len(), GUIDES.len());
        let uri = format!("{RESOURCE_PREFIX}orbit-verify");
        let read = read_resource(&uri).unwrap();
        assert_eq!(read.contents.len(), 1);
        assert!(read_resource("orbit://guides/nope").is_err());
        assert!(read_resource("file:///etc/passwd").is_err());
    }
}
