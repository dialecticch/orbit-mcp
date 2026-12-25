use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The neutral config types (signer selection, RPC endpoints, fork-backend tuning, bridge lane
/// addressing, rootfile sourcing), re-exported from `makinax` so existing `crate::settings::X` paths work.
pub use makinax::ext::{
    AcrossV4Config, BridgesConfig, CctpV2Config, Endpoints, ForkConfig, GcpSignerConfig,
    KeystoreSignerConfig, LzV2Config, PrivateKeySignerConfig, RootfileSource, SignerConfig,
    TenderlyConfig,
};

/// The canonical config path fragment for a per-Safe field, e.g. the `safes.<name>` in
/// `safes.<name>.deploy_block`. User-facing remedies that tell someone to set a per-Safe field must
/// interpolate this, never a hard-coded section name (the retired spelling was `machines.<name>`, which
/// the loader refuses; see `refuse_legacy_config`). `tests/config_template.rs` greps shipped strings for it.
pub const SAFE_CONFIG_PATH: &str = "safes.<name>";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Settings {
    /// Where this server keeps its state when it is not the process-global `~/.orbit`.
    ///
    /// Not a config surface (`skip`): it lets a `Service` carry its own state directory so tests built
    /// against a tempdir never read the real home. Read it through [`Settings::state_dir`], never directly.
    #[serde(skip)]
    pub state_dir: Option<std::path::PathBuf>,
    /// The file these settings were loaded from, which a config edit must write back to. A Service built
    /// from another path (every test fixture) never edits the real config. Read it through
    /// [`Settings::config_path`]; `load_from` records it.
    #[serde(skip)]
    pub config_path: Option<std::path::PathBuf>,
    /// The SHA-256 of the config file text these settings were parsed from, recorded by `load_from`. A
    /// running server compares it with the file on disk to notice a change made by another process. `None`
    /// for settings not loaded from a file.
    #[serde(skip)]
    pub loaded_digest: Option<String>,
    /// This process was started with `--dev`, which sets `mcp.dev_mode` after loading. A reload keeps it on.
    #[serde(skip)]
    pub forced_dev_mode: bool,
    #[serde(default)]
    pub mcp: McpSection,
    #[serde(default = "default_signer")]
    pub signer: SignerConfig,
    /// `[safes.<name>]`: one entry per Gnosis Safe Orbit operates. The retired `[machines.<name>]`
    /// spelling is refused at load (see `refuse_legacy_config`). The field is named `machines`; the
    /// on-disk section is `safes`.
    #[serde(default, rename = "safes")]
    pub machines: BTreeMap<String, MachineConfig>,
    /// RPC endpoints per chain. Each value is a bare URL string or an ordered array of URLs; earlier
    /// endpoints are preferred and the transport fails over to the next only on an infrastructure error
    /// (transport/429/timeout), never on a contract revert. See [`Endpoints`].
    #[serde(default)]
    pub rpc_urls: BTreeMap<String, Endpoints>,
    /// Dev-mode RPC URLs per chain. Used for `mode: "dev"` writes to redirect
    /// to a Tenderly virtual testnet (or any forked RPC). When present for a
    /// chain, persistent virtual testnet broadcast is preferred over ephemeral
    /// Tenderly simulation.
    #[serde(default)]
    pub dev_rpc_urls: BTreeMap<String, String>,
    /// `[rpc_pacing."<host>"] max_requests_per_second = N`: the most requests a second Orbit sends to
    /// that endpoint (its host, host and port, or host and the start of its path; never a key).
    /// It is a hard cap from the first request. Absent, an endpoint is not waited for until it answers
    /// "too many requests" (see [`crate::chain::pacing`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rpc_pacing: BTreeMap<String, crate::chain::pacing::EndpointPacing>,
    pub tenderly: Option<TenderlyConfig>,
    #[serde(default)]
    pub bridges: BridgesConfig,
    /// Execute-time fork backend tuning (anvil). The warm anvil fork is the
    /// DEFAULT facts-sim backend and must work with nothing but an RPC URL;
    /// [tenderly] is an optional accelerator when configured.
    #[serde(default)]
    pub fork: ForkConfig,
    #[serde(default)]
    pub owner: OwnerConfig,
    /// Marketplace package consumption: catalog location, installed-package registry dir, optional
    /// curator-key pins.
    #[serde(default)]
    pub packages: PackagesSection,
    /// Local composition: staged makina-integrations assets at a pinned ref. The ref is part of root
    /// reproducibility, so it is logged and shown in every compose result.
    #[serde(default)]
    pub compose: Option<ComposeSection>,
    /// Owner-added transfer targets: Orbit-composed egress leaves (`owner:<label>` source).
    /// Flag-gated and off by default until the whole unit is live; changed by a config-default change,
    /// not per install.
    #[serde(default)]
    pub owner_targets: OwnerTargetsSection,
    /// `[modules]`: where new modules come from, per network. Absent, a network uses Orbit's provider
    /// where one is recorded and pinned, and Makina's factory otherwise.
    #[serde(default, skip_serializing_if = "ModulesSection::is_default")]
    pub modules: ModulesSection,
}

/// `[modules]`: `source = "orbit_provider" | "makina"` for every network (absent: `orbit_provider`), with
/// `[modules.networks.<name>]` to set one network apart. Resolved once per load and reload
/// ([`Settings::module_sources`]); `orbit_provider` without a recorded provider refuses the load,
/// never falls back.
///
/// Unknown keys refuse the load, so a typo (`sourse`) never silently means the default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModulesSection {
    #[serde(default)]
    pub source: crate::chain::module_factory::ModuleSourceSetting,
    #[serde(default)]
    pub networks: BTreeMap<String, ModulesNetwork>,
}

/// A global `orbit_provider` on `chain_id`: Orbit's provider where one is recorded and pinned,
/// otherwise Makina's factory (or none where no factory is known).
fn global_orbit_source(chain_id: u64) -> Option<crate::chain::module_factory::ModuleSource> {
    use crate::chain::module_factory::{ModuleSource, orbit_provider_source_for_chain};
    orbit_provider_source_for_chain(chain_id).or_else(|| ModuleSource::makina_for_chain(chain_id))
}

/// `health_check` reasons, per network.
pub const MODULE_SOURCE_NO_PROVIDER: &str = "Orbit's module provider isn't available on this network, so new modules here come from Makina's module factory";
pub const MODULE_SOURCE_NEITHER: &str = "Orbit's module provider isn't available on this network and no Makina module factory is known here, so Orbit can't create a module on it";
pub const MODULE_SOURCE_NO_FACTORY: &str =
    "no Makina module factory is known on this network, so Orbit can't create a module on it";

/// One network's `[modules.networks.<name>]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModulesNetwork {
    /// This network's source; absent, `[modules] source`.
    #[serde(default)]
    pub source: Option<crate::chain::module_factory::ModuleSourceSetting>,
    /// Development forks only (`mcp.dev_mode`): an OrbitProvider deployed on the fork, used instead of the recorded one.
    #[serde(default)]
    pub provider_override: Option<Address>,
}

impl ModulesSection {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct OwnerTargetsSection {
    /// Off: the console hides the field, `add_owner_target` refuses naming this flag, and compose does not
    /// read the store. `list_owner_targets` still answers and says the flag state.
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ComposeSection {
    /// Checkout of makina-integrations (instructions/, blueprints/,
    /// token-lists/prod-token-list.json).
    pub integrations_dir: String,
    /// The git ref the checkout is pinned to — recorded in every result.
    pub integrations_ref: String,
    /// Which reviewed catalog this machine composes from, as `owner/repo` or a GitHub URL. Absent:
    /// production `makina-integrations`.
    ///
    /// The choice is a property of the machine, not of a package; a package declaring a different source
    /// is refused with a cross-source ref mismatch. It is read by `compose::configured_source` and, with
    /// the ref, identifies what was composed.
    #[serde(default)]
    pub integrations_repo: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PackagesSection {
    /// Catalog index location: an `http(s)://` URL or a filesystem path to a static `catalog.json`
    /// (`{"schema_version":"1","packages":[<manifest>…]}`). The host is untrusted: every manifest is
    /// verified against its curator signature at fetch time.
    #[serde(default)]
    pub catalog_url: Option<String>,
    /// Installed-package registry dir (one JSON file per machine).
    /// Default: <state dir>/packages (~/.orbit).
    #[serde(default)]
    pub dir: Option<PathBuf>,
    /// Optional curator pins: curator id → expected signing address. A manifest claiming a pinned id
    /// must verify against that key.
    #[serde(default)]
    pub trusted_curators: BTreeMap<String, Address>,
    /// The date the old packages are retired (after it they allow withdrawals only), as an RFC 3339
    /// date or date-time. Unset means the release's own date, if it ships one; with neither, no
    /// notice is shown.
    #[serde(default)]
    pub layer_retirement_date: Option<String>,
    /// Early access. On (the default), first setup asks for an access code before anything else, and
    /// the code is sent when the package-access key is bought. Off, nothing asks; a code already given
    /// is still sent, and a purchase the server refuses for want of a code still asks once.
    #[serde(default = "PackagesSection::default_private_beta")]
    pub private_beta: bool,
    /// The billing service's base URL, as configured. Read it through [`PackagesSection::billing_url`]:
    /// unset means Dialectic's own service for Dialectic's catalog, and an empty value turns billing off.
    #[serde(default)]
    pub billing_url: Option<String>,
    /// Whether first setup asks for Orbit's Terms. Not a config key (never read from a file): always on
    /// in a real Orbit, whatever `private_beta` says. Unit-test fixtures (built under `cfg(test)`) start it off.
    #[serde(skip, default = "PackagesSection::default_terms_gate")]
    pub terms_gate: bool,
}

/// `[packages] private_beta`'s default.
pub const PRIVATE_BETA_DEFAULT: bool = true;

/// Dialectic's billing service, used when `[packages] billing_url` is unset.
pub const DEFAULT_BILLING_URL: &str = "https://billing.dialectic.com";

/// What a refused `[packages] billing_url` is told. It never repeats the value.
pub const BILLING_URL_REFUSED: &str = "[packages] billing_url must be a secure web address, one \
     that starts with https (plain http is accepted only for this computer: 127.0.0.1 or \
     localhost), with no user name or password in it. Correct it, remove the line to use the \
     default, or set it to \"\" to turn billing off.";

/// A test build's (acceptance-fixtures) refusal of a billing address that isn't this computer.
pub const FIXTURES_BILLING_REFUSED: &str = "[packages] billing_url: this is a test build \
     (acceptance-fixtures); it only uses a billing service on this computer (127.0.0.1 or \
     localhost). Set billing_url to the local stub, or to \"\" to turn billing off.";
/// A test build's (acceptance-fixtures) refusal of a cloud (GCP KMS) signer.
#[cfg(feature = "acceptance-fixtures")]
pub const FIXTURES_KMS_REFUSED: &str = "[signer]: this is a test build (acceptance-fixtures); it \
     signs with a local key only, never a cloud (KMS) signer. Use type = \"private_key\" or \
     \"keystore\".";
/// A test build's (acceptance-fixtures) refusal of Tenderly: its API is a real account with no
/// loopback address.
#[cfg(feature = "acceptance-fixtures")]
pub const FIXTURES_TENDERLY_REFUSED: &str = "[tenderly]: this is a test build \
     (acceptance-fixtures); it simulates on a local fork only. Remove the [tenderly] section.";
/// A test build's (acceptance-fixtures) refusal of Dialectic's real feed as its catalog.
pub const FIXTURES_CATALOG_REFUSED: &str = "[packages] catalog_url: this is a test build \
     (acceptance-fixtures); it never reads Dialectic's real feed as its catalog. Set catalog_url \
     to the local fixture curator.";

/// In a test build (acceptance-fixtures): a billing address on this computer only.
pub fn fixtures_billing_ok(url: &str) -> bool {
    crate::key_scope::request_origin(url)
        .is_some_and(|(_, host, _)| crate::key_scope::is_loopback_host(&host))
}

/// Whether a billing address may be used: https, or http to a loopback address, without userinfo.
pub fn billing_url_ok(url: &str) -> bool {
    crate::key_scope::request_origin(url).is_some_and(|(scheme, host, _)| {
        scheme == "https" || crate::key_scope::is_loopback_host(&host)
    })
}

impl PackagesSection {
    /// The billing service in use. A configured address wins; an empty one turns billing off; unset,
    /// it is Dialectic's own service when the catalog is Dialectic's, and none otherwise.
    pub fn billing_url(&self) -> Option<&str> {
        match self.billing_url.as_deref().map(str::trim) {
            Some("") => None,
            Some(configured) => Some(configured),
            // A test build (acceptance-fixtures) never falls back to Dialectic's real billing.
            #[cfg(feature = "acceptance-fixtures")]
            None => None,
            #[cfg(not(feature = "acceptance-fixtures"))]
            None => self
                .catalog_url
                .as_deref()
                .is_some_and(|c| {
                    c.trim_start().to_ascii_lowercase().starts_with("https://")
                        && crate::packages::catalog::is_dialectic_feed_catalog(c)
                })
                .then_some(DEFAULT_BILLING_URL),
        }
    }

    /// The release default. Unit-test fixtures (built under `cfg(test)`) start with the switch off.
    fn default_private_beta() -> bool {
        PRIVATE_BETA_DEFAULT && !cfg!(test)
    }

    fn default_terms_gate() -> bool {
        !cfg!(test)
    }
}

impl Default for PackagesSection {
    fn default() -> Self {
        Self {
            catalog_url: None,
            dir: None,
            trusted_curators: BTreeMap::new(),
            layer_retirement_date: None,
            private_beta: Self::default_private_beta(),
            billing_url: None,
            terms_gate: Self::default_terms_gate(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct McpSection {
    #[serde(default = "McpSection::default_mode")]
    pub mode: Mode,
    #[serde(default = "McpSection::default_audit_log")]
    pub audit_log: PathBuf,
    #[serde(default = "McpSection::default_index_db")]
    pub position_index_db: PathBuf,
    /// Background portfolio poll cadence in seconds.
    #[serde(default = "McpSection::default_poll_interval")]
    pub poll_interval_s: u64,
    /// How often the agent's own background polling reads the connection: `low` (every 300 s), `medium`
    /// (60 s, the default) or `high` (20 s). An explicit `poll_interval_s` wins; a choice made in chat
    /// (`set_rpc_usage_mode`) wins over this value.
    #[serde(default)]
    pub rpc_usage_mode: crate::rpc_usage::RpcUsageMode,
    /// Whether `poll_interval_s` was set (in the file or by an `ORBIT__` variable), whatever its value;
    /// an explicit 60 wins over the mode too. Filled in by the loader; never read from or written to a file.
    #[serde(skip)]
    pub poll_interval_set: bool,
    /// How many days of portfolio readings are kept at full detail. Older readings are thinned to the
    /// last one of each UTC day. The default is 30 days; `"off"` keeps every reading. A chat override
    /// (`set_history_retention`) wins over this value.
    #[serde(default)]
    pub snapshot_retention_days: SnapshotRetention,
    /// Soft local pause of mainnet execution: halts the agent without revoking the mandate. Default
    /// `false`. Convenience, not a security boundary: it lives in agent-writable state; the real
    /// emergency stops are the on-chain guardian pause and the loss circuit breaker. Toggled at runtime
    /// with `set_execution_paused` (the override persists across restarts); this value is the boot default.
    #[serde(default)]
    pub execution_paused: bool,
    /// Accepted so older configs load. Does not decide receipt expiry: a receipt is valid for 40 s on
    /// every chain (writes::receipt_window).
    #[serde(default = "McpSection::default_sim_receipt_ttl")]
    pub sim_receipt_ttl_blocks: u64,
    /// Dev mode (also set by the `--dev` CLI flag): permits the raw
    /// private_key signer. Never enable in production.
    #[serde(default)]
    pub dev_mode: bool,
    /// getLogs chunk size for the event sync.
    #[serde(default = "McpSection::default_event_chunk")]
    pub event_chunk_size: u64,
    /// How long pending confirmations / mandate proposals stay approvable.
    #[serde(default = "McpSection::default_confirmation_expiry")]
    pub confirmation_expiry_s: u64,
    /// EVM hardfork for spawned anvil forks. Anvil's built-in "latest" default lags mainnet; without
    /// this, contracts using newer opcodes fail with NotActivated in fork sims.
    #[serde(default = "McpSection::default_fork_hardfork")]
    pub fork_hardfork: String,
    /// Swap quotes older than this are refused at build time. The pipeline re-quotes once (same params,
    /// fresh min_out) when a quote expires between simulation and execution.
    #[serde(default = "McpSection::default_quote_ttl")]
    pub quote_ttl_s: u64,
    /// Owner-approval re-quotes: how far below the approved quote's min_out the fresh order may go.
    /// 0 (default) makes the approved min_out a hard floor.
    #[serde(default)]
    pub approval_requote_drop_bps: u16,
    /// Staleness stub input: JSON file {"<machine>": {"age_s": 7200}}.
    #[serde(default)]
    pub staleness_file: Option<PathBuf>,
    /// Whether Orbit reads its public release list (once a day, after a failed read again after an hour at the earliest) to say that a newer version is
    /// out. `false` stops that read, for the owner page and for the hourly check.
    #[serde(default = "McpSection::default_version_check")]
    pub version_check: bool,
}

impl Default for McpSection {
    fn default() -> Self {
        Self {
            mode: Self::default_mode(),
            audit_log: Self::default_audit_log(),
            position_index_db: Self::default_index_db(),
            poll_interval_s: Self::default_poll_interval(),
            rpc_usage_mode: crate::rpc_usage::RpcUsageMode::default(),
            poll_interval_set: false,
            snapshot_retention_days: SnapshotRetention::default(),
            execution_paused: false,
            sim_receipt_ttl_blocks: Self::default_sim_receipt_ttl(),
            dev_mode: false,
            event_chunk_size: Self::default_event_chunk(),
            confirmation_expiry_s: Self::default_confirmation_expiry(),
            fork_hardfork: Self::default_fork_hardfork(),
            quote_ttl_s: Self::default_quote_ttl(),
            approval_requote_drop_bps: 0,
            staleness_file: None,
            version_check: Self::default_version_check(),
        }
    }
}

impl McpSection {
    fn default_version_check() -> bool {
        true
    }
    fn default_mode() -> Mode {
        Mode::ReadOnly
    }
    fn default_audit_log() -> PathBuf {
        state_dir().join("audit.jsonl")
    }
    fn default_index_db() -> PathBuf {
        state_dir().join("positions.db")
    }
    fn default_poll_interval() -> u64 {
        60
    }
    fn default_sim_receipt_ttl() -> u64 {
        20
    }
    fn default_event_chunk() -> u64 {
        10_000
    }
    fn default_confirmation_expiry() -> u64 {
        86_400
    }
    fn default_quote_ttl() -> u64 {
        // The quote → simulate → execute sequence must fit inside the TTL; 90s absorbs fork-sim time.
        90
    }
    fn default_fork_hardfork() -> String {
        "osaka".to_string()
    }
}

/// How long portfolio readings keep full detail. Written in config.toml as a number of days, or
/// `"off"` to keep every reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotRetention {
    /// Full detail for this many days; older readings thin to one a day.
    Days(u64),
    /// Thinning is off: every reading is kept.
    Off,
}

impl SnapshotRetention {
    /// The default: 30 days of full detail.
    pub const DEFAULT_DAYS: u64 = 30;

    /// The full-detail window in days, or `None` when thinning is off.
    pub fn days(self) -> Option<u64> {
        match self {
            Self::Days(d) => Some(d),
            Self::Off => None,
        }
    }

    /// The stored form (config.toml and the chat override): a number of
    /// days, or `off`.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim();
        if t.eq_ignore_ascii_case("off") {
            return Some(Self::Off);
        }
        t.parse().ok().map(Self::Days)
    }
}

impl Default for SnapshotRetention {
    fn default() -> Self {
        Self::Days(Self::DEFAULT_DAYS)
    }
}

impl std::fmt::Display for SnapshotRetention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Days(d) => write!(f, "{d}"),
            Self::Off => f.write_str("off"),
        }
    }
}

impl Serialize for SnapshotRetention {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Days(d) => s.serialize_u64(*d),
            Self::Off => s.serialize_str("off"),
        }
    }
}

impl<'de> Deserialize<'de> for SnapshotRetention {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Days(u64),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Days(n) => Ok(Self::Days(n)),
            Raw::Text(t) => Self::parse(&t).ok_or_else(|| {
                serde::de::Error::custom(
                    "snapshot_retention_days is a number of days, or \"off\" to keep every reading",
                )
            }),
        }
    }
}

/// Owner confirmation endpoint (localhost only): the surface the agent cannot reach; there is no MCP path to it.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OwnerConfig {
    #[serde(default = "OwnerConfig::default_port")]
    pub port: u16,
    /// Bearer token file; auto-generated (0600) on first start if absent.
    #[serde(default = "OwnerConfig::default_token_file")]
    pub token_file: PathBuf,
    #[serde(default = "OwnerConfig::default_enabled")]
    pub enabled: bool,
    /// Interface to serve on: "localhost" (default) or "tailscale", which binds the machine's tailnet IP
    /// (100.64.0.0/10) so the owner page is reachable from the user's other tailnet devices. Token auth is
    /// unchanged: anyone on the tailnet still needs the bearer token.
    #[serde(default = "OwnerConfig::default_bind")]
    pub bind: String,
    /// WalletConnect v2 project id for the in-page wallet signing UI: a public client id, not a secret
    /// (https://dashboard.reown.com), rate-limited per project. Unset: browser-extension wallets still work
    /// (EIP-6963/injected) and the WalletConnect QR / mobile deep-link path is disabled with an inline note.
    #[serde(default)]
    pub wc_project_id: Option<String>,
}

impl OwnerConfig {
    pub fn default_port() -> u16 {
        8437
    }
    fn default_token_file() -> PathBuf {
        state_dir().join("owner-token")
    }
    fn default_enabled() -> bool {
        true
    }
    fn default_bind() -> String {
        "localhost".into()
    }
}

impl Default for OwnerConfig {
    fn default() -> Self {
        Self {
            port: Self::default_port(),
            token_file: Self::default_token_file(),
            enabled: Self::default_enabled(),
            bind: Self::default_bind(),
            wc_project_id: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MachineConfig {
    pub chain: String,
    pub safe: Address,
    pub module: Address,
    /// The instruction whitelist this safe operates under.
    ///
    /// Optional: rootfiles are per-Safe and per-composition, and only `compose_root` inside the running
    /// server can produce one. A safe with no rootfile boots unrooted: it can be inspected, have packages
    /// installed and compose a root, but cannot execute.
    #[serde(default)]
    pub rootfile: Option<RootfileSource>,
    #[serde(default)]
    pub rootfile_pin: Option<String>,
    #[serde(default)]
    pub default_context: bool,
    /// Block the module was deployed at, where every event scan starts. If unset, discovered once via an
    /// `eth_getCode` binary search (needs an archive RPC) and cached durably. Discovery is refused, with a
    /// remedy, when no archive RPC is reachable, rather than scanning from block 0. See
    /// `indexer::event_sync::resolve_scan_start`.
    #[serde(default)]
    pub deploy_block: Option<u64>,
    /// Operator address used as the `from` of accounting/valuation eth_calls (accountForPosition[Batch]
    /// is operator-gated on-chain). Write builds default to the signer's address; set this in read-only builds.
    #[serde(default)]
    pub operator_address: Option<Address>,
    /// mandate.toml location. Default: <state dir>/mandates/<name>.toml
    /// Editing this file on disk is a human action (hot-reloaded, version-checked).
    #[serde(default)]
    pub mandate_path: Option<PathBuf>,
    /// Quote adapter → on-chain swapperId (for example kyber = 2). The Safe
    /// must have registered matching targets via setSwapperTargets. Retired
    /// adapters (see [`RETIRED_SWAP_ADAPTERS`]) are dropped at load.
    #[serde(default, deserialize_with = "deserialize_swappers")]
    pub swappers: BTreeMap<String, u16>,
    /// Fallback only, for machines whose rootfile has no ACCOUNTING instruction for a position (legal in
    /// OPEN/FENCED mode) but where the position is a receipt-token balance of the Safe (e.g. an Aave
    /// aToken). Key = position_id. `get_portfolio` values these by `balanceOf(safe)`; priced into NAV only
    /// if the module's oracle has a feed route for the token, otherwise reported in token units.
    ///
    /// If the rootfile does contain an accounting instruction for the id, the canonical
    /// `accountForPositionBatch` path is used and this entry is ignored with a warning.
    #[serde(default)]
    pub tracked_positions: BTreeMap<String, TrackedPositionConfig>,
    /// Expected operatingMode() label ("OPEN" | "FENCED" | "WALLED"). When
    /// set, verify_setup flags a live mismatch as a gap; writes are never
    /// gated on it (the module enforces its own mode semantics).
    #[serde(default)]
    pub expected_operating_mode: Option<String>,
    /// Watchdog guardian key address. Enables verify_setup's isGuardian readiness check (an address, not key material).
    #[serde(default)]
    pub guardian_address: Option<Address>,
    /// Bridge lanes this machine intends to use. Drives verify_setup's
    /// bridge precondition checks and the execute-time bridge preflight.
    /// sendOutBridgeTransfer is not merkle-gated and destination/recipient
    /// are not rootfile constants, so the intent lives here.
    #[serde(default)]
    pub bridge_intents: Vec<BridgeIntent>,
}

impl MachineConfig {
    /// The `from` address for operator-gated eth_calls (accounting reads):
    /// explicit config wins, else the signer's address (write builds).
    pub fn read_operator(&self, signer_operator: Option<Address>) -> Option<Address> {
        self.operator_address.or(signer_operator)
    }

    /// The module-generic slice of this machine's config: the makinax `ModuleConfig` shape, never the
    /// product-specific fields (mandate_path, tracked_positions, bridge_intents, …).
    pub fn module_config(&self) -> makinax::ext::ModuleConfig {
        makinax::ext::ModuleConfig {
            chain: self.chain.clone(),
            safe: self.safe,
            module: self.module,
            rootfile: self.rootfile.clone(),
            operator_address: self.operator_address,
            guardian_address: self.guardian_address,
            swappers: self.swappers.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TrackedPositionConfig {
    /// Receipt token whose Safe balance IS the position size (e.g. aEthUSDC).
    pub token: Address,
    /// Optional display label; defaults to the rootfile instruction description.
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub is_debt: bool,
}

/// One intended bridge lane: what verify_setup checks end-to-end.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BridgeIntent {
    pub bridge_id: u16,
    /// Destination chain NAME (e.g. "mainnet"); must resolve via
    /// crate::chain::chain_id_for.
    pub dest_chain: String,
    pub input_token: Address,
    pub output_token: Address,
    /// Defaults to the Safe of the machine configured on dest_chain (the cross-chain check still verifies
    /// owners/threshold). With no Safe there the bridge is refused; a recipient that is not a configured
    /// Safe there must be allowed by the module.
    #[serde(default)]
    pub recipient: Option<Address>,
}

impl Settings {
    /// Load settings from the default location, with env var overrides via
    /// the `ORBIT__` prefix (`__` as separator).
    pub fn load() -> Result<Self> {
        Self::load_inner(true)
    }

    /// Load a config for an entry point that may legitimately have no Safe yet. Quick setup deploys the
    /// Safe, so every validation rule runs except the requirement for a `[safes.*]` entry.
    pub fn load_allowing_no_safes() -> Result<Self> {
        Self::load_inner(false)
    }

    fn load_inner(require_a_safe: bool) -> Result<Self> {
        let path = Self::default_path();
        Self::load_from_inner(&path, require_a_safe)
    }

    pub fn load_from(path: &std::path::Path) -> Result<Self> {
        Self::load_from_inner(path, true)
    }

    /// Reload the same explicit initial-setup config before its first Safe exists.
    pub(crate) fn load_allowing_no_safes_from(path: &std::path::Path) -> Result<Self> {
        Self::load_from_inner(path, false)
    }

    fn load_from_inner(path: &std::path::Path, require_a_safe: bool) -> Result<Self> {
        Self::load_with_env(path, require_a_safe, None)
    }

    /// Loads with the given variables in place of the process environment (`None` reads the
    /// process environment), so a test never changes variables other threads read.
    fn load_with_env(
        path: &std::path::Path,
        require_a_safe: bool,
        env: Option<config::Map<String, String>>,
    ) -> Result<Self> {
        let builder = config::Config::builder()
            .add_source(config::File::from(path).required(false))
            .add_source(
                config::Environment::with_prefix("ORBIT")
                    .separator("__")
                    .try_parsing(true)
                    .source(env),
            );

        refuse_legacy_config(path)?;
        // Every config failure names the file and, where possible, the offending key; this error often
        // surfaces on a stderr the MCP host swallows.
        if !path.exists() {
            return Err(Error::Config(format!(
                // The shared config-load error, printed by `owner-serve`, every tool that needs a config and the MCP
                // diagnostic surface, so it must answer both kinds of reader.
                //
                // It forks: `init` leads (it needs nothing, writing placeholder `[safes.*]` entries), and `onboard`
                // is named second and only under its condition. No surface asks for a Safe address before the user
                // has been told that not having one is supported.
                "no config file at {} — run `orbit-mcp init` to create one; it needs no Safe address, so it is the right first command even if you have never deployed a Safe. If you already have a Safe, `orbit-mcp onboard` adopts it and fills in the config.",
                path.display()
            )));
        }
        // Read before the parser reads the file, so a write landing in between leaves an older digest and
        // the next check reloads again (never a new digest recorded for old content).
        let mut loaded_digest = None;
        if let Ok(text) = std::fs::read_to_string(path) {
            crate::redact::register_config_text(&text);
            loaded_digest = Some(config_digest(text.as_bytes()));
        }
        // The parser's own message quotes the broken line, and this error reaches startup logs, health_check
        // and every CLI refusal, so callers get the location and a fixed sentence instead.
        let parse_failed = || {
            Error::Config(format!(
                "{} (config: {})",
                describe_load_failure(path, require_a_safe),
                path.display()
            ))
        };
        let raw = builder.build().map_err(|_| parse_failed())?;
        let poll_interval_set = raw.get::<u64>("mcp.poll_interval_s").is_ok();
        let mut settings: Settings = raw.try_deserialize().map_err(|_| parse_failed())?;
        settings.mcp.poll_interval_set = poll_interval_set;
        settings.config_path = Some(path.to_path_buf());
        settings.loaded_digest = loaded_digest;
        // Every endpoint and credential this config carries (file and `ORBIT__` environment alike) is
        // known before anything can print it.
        crate::redact::register_settings(&settings);
        if require_a_safe {
            settings
                .validate()
                .map_err(|e| Error::Config(format!("{e} (config: {})", path.display())))?;
        } else {
            settings
                .validate_allowing_no_safes()
                .map_err(|e| Error::Config(format!("{e} (config: {})", path.display())))?;
        }
        // The flag is deprecated and inert. An old `false` is deliberately not mapped to paused.
        Ok(settings)
    }

    pub fn default_path() -> PathBuf {
        let xdg = xdg_config_home().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".config")
        });
        let new = xdg.join("orbit").join("config.toml");
        if new.exists() {
            return new;
        }
        new
    }

    fn validate(&self) -> Result<()> {
        self.validate_inner(true)
    }

    /// Validate a config that is allowed to name no safes yet (quick setup deploys one). Every other rule still applies.
    fn validate_allowing_no_safes(&self) -> Result<()> {
        self.validate_inner(false)
    }

    fn validate_inner(&self, require_a_safe: bool) -> Result<()> {
        if require_a_safe && self.machines.is_empty() {
            return Err(Error::Config(
                "at least one [safes.*] entry is required".into(),
            ));
        }
        let default_count = self.machines.values().filter(|m| m.default_context).count();
        if default_count > 1 {
            return Err(Error::Config(
                "only one machine may have default_context = true".into(),
            ));
        }
        for (name, m) in &self.machines {
            if !self.rpc_urls.contains_key(&m.chain) {
                return Err(Error::Config(format!(
                    "machine `{}` references chain `{}` but no [rpc_urls.{}] is set",
                    name, m.chain, m.chain
                )));
            }
        }

        for (endpoint, pacing) in &self.rpc_pacing {
            if !crate::chain::pacing::valid_rate(pacing.max_requests_per_second) {
                return Err(Error::Config(format!(
                    "[rpc_pacing.\"{}\"] max_requests_per_second must be a number above zero",
                    crate::redact::url(endpoint)
                )));
            }
        }

        self.module_sources().map_err(Error::Config)?;

        if self
            .packages
            .billing_url()
            .is_some_and(|u| !billing_url_ok(u))
        {
            return Err(Error::Config(BILLING_URL_REFUSED.into()));
        }
        // A test build (acceptance-fixtures) carries test-only trust and fixture keys: it never
        // talks to a real money service or reads Dialectic's real feed as its catalog.
        #[cfg(feature = "acceptance-fixtures")]
        {
            if self
                .packages
                .billing_url()
                .is_some_and(|u| !fixtures_billing_ok(u))
            {
                return Err(Error::Config(FIXTURES_BILLING_REFUSED.into()));
            }
            if self
                .packages
                .catalog_url
                .as_deref()
                .is_some_and(crate::packages::catalog::is_dialectic_feed_catalog)
            {
                return Err(Error::Config(FIXTURES_CATALOG_REFUSED.into()));
            }
            // A cloud signing key signs at a real service, and Tenderly is a real account: a test
            // build signs with local keys only and simulates on a local fork.
            if matches!(self.signer, SignerConfig::Gcp(_)) {
                return Err(Error::Config(FIXTURES_KMS_REFUSED.into()));
            }
            if self.tenderly.is_some() {
                return Err(Error::Config(FIXTURES_TENDERLY_REFUSED.into()));
            }
        }

        #[cfg(not(feature = "write"))]
        {
            if !matches!(self.signer, SignerConfig::Unsigned) {
                return Err(Error::Config(
                    "read-only build: a [signer] section with key material is configured. \
                     This build cannot sign and will not accept keys — remove the [signer] \
                     section (or set type = \"unsigned\"), or install the read-write build."
                        .into(),
                ));
            }
            if self.tenderly.is_some() {
                return Err(Error::Config(
                    "read-only build: [tenderly] simulation is not compiled in — remove the section.".into(),
                ));
            }
            if self.mcp.mode == Mode::ReadWrite {
                return Err(Error::Config(
                    "read-only build: mcp.mode = \"read-write\" is not available — remove it or use the read-write build.".into(),
                ));
            }
        }

        Ok(())
    }

    /// The module sources `[modules]` resolves to, by chain id. Explicit `[modules.networks.*]` entries are
    /// grouped by chain id (two spellings of one chain with different settings refuse) and win over the
    /// global setting. Under a global `orbit_provider`, every chain this config can reach is resolved:
    /// it uses the provider where one is recorded and Makina's factory otherwise
    /// ([`Self::module_sources_report`] says which, per network). Only a network whose own entry asks for
    /// `orbit_provider` refuses the config when there is no provider; an explicit `makina` where no
    /// factory is known means no module creation there.
    pub fn module_sources(
        &self,
    ) -> std::result::Result<crate::chain::module_factory::ModuleSources, String> {
        use crate::chain::module_factory::{
            MEASURED_FACTORIES, ModuleSourceSetting, ModuleSources, resolve_module_source,
        };
        let mut explicit: BTreeMap<u64, (&String, &ModulesNetwork)> = BTreeMap::new();
        for (name, network) in &self.modules.networks {
            let Some(chain_id) = crate::chain::chain_id_for(name) else {
                return Err(format!(
                    "modules.networks.{name}: `{name}` is not a network Orbit knows"
                ));
            };
            if let Some((other, earlier)) = explicit.get(&chain_id)
                && *earlier != network
            {
                return Err(format!(
                    "modules.networks.{other} and modules.networks.{name} are the same network \
                     (chain {chain_id}) with different settings; keep one"
                ));
            }
            explicit.insert(chain_id, (name, network));
        }
        let mut out = ModuleSources {
            global: self.modules.source,
            per_chain: BTreeMap::new(),
        };
        for (chain_id, (name, network)) in &explicit {
            let setting = network.source.unwrap_or(self.modules.source);
            // Only a network that asks for the provider (its own `source = "orbit_provider"`, or a dev
            // override) must have one; `makina` where no Makina factory is known means no module creation
            // here, and an inherited global `orbit_provider` follows the global rule below.
            let asks_for_provider = network.source == Some(ModuleSourceSetting::OrbitProvider)
                || network.provider_override.is_some();
            let resolved = match setting {
                ModuleSourceSetting::OrbitProvider if !asks_for_provider => {
                    global_orbit_source(*chain_id)
                }
                ModuleSourceSetting::Makina if network.provider_override.is_none() => {
                    crate::chain::module_factory::ModuleSource::makina_for_chain(*chain_id)
                }
                _ => Some(
                    resolve_module_source(
                        *chain_id,
                        setting,
                        network.provider_override,
                        self.mcp.dev_mode,
                    )
                    .map_err(|e| format!("{e} (in [modules.networks.{name}])"))?,
                ),
            };
            if let Some(source) = resolved {
                out.per_chain.insert(*chain_id, source);
            }
        }
        // A global `orbit_provider` applies where Orbit's provider is recorded; every other chain stays on
        // Makina's factory, and `health_check` says so per chain.
        if self.modules.source == ModuleSourceSetting::OrbitProvider {
            let reachable: std::collections::BTreeSet<u64> = MEASURED_FACTORIES
                .iter()
                .map(|(id, _)| *id)
                .chain(
                    self.rpc_urls
                        .keys()
                        .chain(self.dev_rpc_urls.keys())
                        .filter_map(|n| crate::chain::chain_id_for(n)),
                )
                .collect();
            for chain_id in reachable {
                if out.per_chain.contains_key(&chain_id) {
                    continue;
                }
                if let Some(source) = global_orbit_source(chain_id) {
                    out.per_chain.insert(chain_id, source);
                }
            }
        }
        Ok(out)
    }

    /// Each network this config names, with the module source it resolves to and, where Orbit's provider
    /// was asked for but isn't what it resolves to, a plain reason. The source is the one for modules
    /// created from now on; a wallet that has a module keeps it.
    pub fn module_sources_report(&self) -> Vec<serde_json::Value> {
        use crate::chain::module_factory::{ModuleSource, ModuleSourceSetting};
        let Ok(sources) = self.module_sources() else {
            return Vec::new();
        };
        let mut seen = std::collections::BTreeSet::new();
        let names = self
            .rpc_urls
            .keys()
            .chain(self.dev_rpc_urls.keys())
            .chain(self.modules.networks.keys())
            .chain(self.machines.values().map(|m| &m.chain));
        let mut out = Vec::new();
        for name in names {
            let Some(chain_id) = crate::chain::chain_id_for(name) else {
                continue;
            };
            if !seen.insert(chain_id) {
                continue;
            }
            let asked = self
                .modules
                .networks
                .iter()
                .find(|(n, _)| crate::chain::chain_id_for(n) == Some(chain_id))
                .and_then(|(_, n)| n.source)
                .unwrap_or(self.modules.source);
            let resolved = sources.source_for(chain_id);
            let reason = match (&resolved, asked) {
                (Some(ModuleSource::OrbitProvider { .. }), _) => None,
                (Some(ModuleSource::MakinaFactory { .. }), ModuleSourceSetting::OrbitProvider) => {
                    Some(MODULE_SOURCE_NO_PROVIDER)
                }
                (Some(ModuleSource::MakinaFactory { .. }), ModuleSourceSetting::Makina) => None,
                (None, ModuleSourceSetting::OrbitProvider) => Some(MODULE_SOURCE_NEITHER),
                (None, ModuleSourceSetting::Makina) => Some(MODULE_SOURCE_NO_FACTORY),
            };
            let mut row = serde_json::json!({
                "network": name,
                "chain_id": chain_id,
                "module_source": resolved.map(|s| s.kind()),
            });
            if let Some(reason) = reason {
                row["reason"] = serde_json::json!(reason);
            }
            out.push(row);
        }
        out
    }

    /// Makes these settings' module sources the ones the running Orbit uses. Called only where settings
    /// are committed (a Service's construction, the success tail of a reload, a one-shot CLI run), never
    /// by a load made to compare or one that is then refused.
    ///
    /// Also commits where module registries are kept
    /// ([`crate::bridges::selection::install_registry_store`]) and where curator keys are, for the
    /// post-landing billing ping ([`crate::onboard::billing_ping`]).
    pub fn commit_module_sources(&self) -> std::result::Result<(), String> {
        crate::bridges::selection::install_registry_store(&self.state_dir());
        crate::onboard::billing_ping::install_credentials_dir(
            &self.state_dir(),
            self.credentials_dir(),
        );
        let sources = self.module_sources()?;
        crate::chain::module_factory::install_module_sources(sources);
        Ok(())
    }

    /// Find the machine flagged as the default context, if any.
    pub fn default_machine(&self) -> Option<&str> {
        self.machines
            .iter()
            .find(|(_, m)| m.default_context)
            .map(|(k, _)| k.as_str())
    }

    /// The single bridge from this product's config to `makinax`'s neutral `MakinaxConfig`; every
    /// `makinax` call that takes a config goes through it.
    ///
    /// Built from `machines` (via [`MachineConfig::module_config`], keyed by the same names),
    /// `rpc_urls`, `dev_rpc_urls`, `signer`, `tenderly`, `fork` and `bridges`. `[fork]`'s hardfork is this
    /// product's `[mcp] fork_hardfork`, copied over whatever the shared `ForkConfig` parsed.
    /// `events`/`fetch` stay at `makinax`'s own defaults.
    pub fn makinax_config(&self) -> makinax::ext::MakinaxConfig {
        makinax::ext::MakinaxConfig {
            modules: self
                .machines
                .iter()
                .map(|(name, m)| (name.clone(), m.module_config()))
                .collect(),
            rpc_urls: self.rpc_urls.clone(),
            dev_rpc_urls: self.dev_rpc_urls.clone(),
            signer: self.signer.clone(),
            tenderly: self.tenderly.clone(),
            fork: self.fork_masked_from_argv(),
            bridges: self.bridges.clone(),
            ..Default::default()
        }
    }

    /// `[fork]` as makinax spawns anvil from it, with every remote fork upstream replaced by this
    /// process's loopback relay so no API key reaches anvil's argv (see [`crate::writes::fork_proxy`]).
    /// Only the copy handed to makinax changes; `self.fork` and `rpc_urls` keep the real addresses.
    fn fork_masked_from_argv(&self) -> makinax::ext::ForkConfig {
        #[allow(unused_mut)]
        let mut fork = self.fork_with_bundled_anvil();
        #[cfg(feature = "write")]
        {
            let chains: std::collections::BTreeSet<&String> = self
                .rpc_urls
                .keys()
                .chain(fork.source_rpc_urls.keys())
                .collect();
            for chain in chains.into_iter().cloned().collect::<Vec<_>>() {
                if self.dev_rpc_urls.contains_key(&chain) {
                    continue; // attach, no spawn
                }
                // The same choice `makinax`'s `fork_source` makes.
                let Some(source) = fork.source_rpc_urls.get(&chain).cloned().or_else(|| {
                    self.rpc_urls
                        .get(&chain)
                        .and_then(|e| e.primary())
                        .map(String::from)
                }) else {
                    continue;
                };
                let masked =
                    crate::writes::fork_proxy::masked_fork_source(&source, fork.timeout_ms);
                if masked != source {
                    fork.source_rpc_urls.insert(chain, masked);
                }
            }
        }
        fork
    }

    /// `[fork]` with the bundled stock anvil applied (write build only). When that stock anvil is what
    /// `anvil_path` would become and no Base Anvil can be found, Base is pointed at a missing Base Anvil so
    /// a Base fork reports "not installed" instead of running stock anvil with `--base`.
    fn fork_with_bundled_anvil(&self) -> makinax::ext::ForkConfig {
        let fork = makinax::ext::ForkConfig {
            hardfork: self.mcp.fork_hardfork.clone(),
            ..self.fork.clone()
        };
        #[cfg(feature = "write")]
        {
            let exe = std::env::current_exe().ok();
            let bundled = exe.as_deref().and_then(bundled_stock_anvil_near);
            let used = fork.anvil_path.is_none() && bundled.is_some();
            let mut fork = with_bundled_anvil(fork, bundled);
            if used {
                guard_base_without_base_anvil(&mut fork, exe.as_deref(), base_anvil_on_path());
            }
            fork
        }
        #[cfg(not(feature = "write"))]
        {
            fork
        }
    }
}

/// Where the Linux write release puts its pinned stock anvil, relative to the running executable's
/// real directory: `share/orbit-mcp/` first (same order as Base Anvil), then an unpacked tarball's `share/`.
pub const BUNDLED_STOCK_ANVIL: &[&str] = &[
    "../share/orbit-mcp/anvil/orbit-anvil",
    "share/anvil/orbit-anvil",
];

/// Whether a `base-anvil` is on `$PATH` or in `~/.foundry/bin`.
#[cfg(feature = "write")]
fn base_anvil_on_path() -> bool {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join("base-anvil"))
        .chain(dirs::home_dir().map(|h| h.join(".foundry/bin/base-anvil")))
        .any(|p| p.is_file())
}

/// With only the bundled stock anvil as `anvil_path` and no Base Anvil
/// anywhere, name a Base Anvil that is not there, so makinax reports the
/// missing Base backend instead of running stock anvil with `--base`.
#[cfg(feature = "write")]
fn guard_base_without_base_anvil(
    fork: &mut makinax::ext::ForkConfig,
    exe: Option<&Path>,
    on_path: bool,
) {
    if fork.base_anvil_path.is_some() || on_path {
        return;
    }
    let candidates: Vec<PathBuf> = crate::writes::fork::BUNDLED_BASE_ANVIL
        .iter()
        .map(PathBuf::from)
        .collect();
    if makinax::ext::sim::fork::bundled_base_anvil(exe, &candidates).is_none() {
        fork.base_anvil_path = Some(PathBuf::from("orbit-base-anvil (not installed)"));
    }
}

/// The bundled stock anvil beside `exe`, resolving a symlinked executable to
/// its installed directory first (never the caller's working directory).
pub fn bundled_stock_anvil_near(exe: &Path) -> Option<PathBuf> {
    let exe = exe.canonicalize().ok()?;
    let dir = exe.parent()?;
    BUNDLED_STOCK_ANVIL
        .iter()
        .map(|c| dir.join(c))
        .find(|p| p.is_file())
}

/// Order: explicit `[fork] anvil_path`, then the bundled pinned binary, then makinax's own `$PATH`
/// and `~/.foundry/bin` search.
pub fn with_bundled_anvil(
    mut fork: makinax::ext::ForkConfig,
    bundled: Option<PathBuf>,
) -> makinax::ext::ForkConfig {
    if fork.anvil_path.is_none() {
        fork.anvil_path = bundled;
    }
    fork
}

/// Swap routes Orbit no longer uses. A config that still names one loads; the line is ignored, so it
/// is neither quoted nor a setup requirement. On-chain swapper registrations are left alone.
pub const RETIRED_SWAP_ADAPTERS: &[&str] = &["odos"];

fn deserialize_swappers<'de, D>(d: D) -> std::result::Result<BTreeMap<String, u16>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let mut map = BTreeMap::<String, u16>::deserialize(d)?;
    map.retain(|k, _| !RETIRED_SWAP_ADAPTERS.contains(&k.as_str()));
    Ok(map)
}

fn default_signer() -> SignerConfig {
    SignerConfig::Unsigned
}

pub fn default_keystore_dir() -> PathBuf {
    state_dir().join("keystore")
}

/// The public address a keystore records in its `address` field, if it records one.
///
/// Lives here rather than in `keystore_wizard` because that module is write-gated, while reading a
/// public address is read-class and the read-only build needs it. `None` means "cannot tell", never
/// a zero address.
pub fn keystore_recorded_address(path: &Path) -> Option<Address> {
    let raw = std::fs::read_to_string(path).ok()?;
    let doc: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let hex = doc.get("address")?.as_str()?;
    format!("0x{}", hex.trim_start_matches("0x"))
        .parse::<Address>()
        .ok()
        .filter(|address| !address.is_zero())
}

/// The env var that relocates the state directory.
/// Exists so tests can isolate the state directory without overriding `HOME` for the whole process.
/// `XDG_CONFIG_HOME` already relocates the config.
pub const STATE_DIR_ENV: &str = "ORBIT_STATE_DIR";

/// Where keys, mandates, packages, migrations and the index live.
///
/// Honours [`STATE_DIR_ENV`]; otherwise `~/.orbit`. An empty value is ignored rather than treated as a path.
pub fn state_dir() -> PathBuf {
    match std::env::var(STATE_DIR_ENV) {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v),
        _ => expand_home("~/.orbit"),
    }
}

/// The env var that relocates the config folder.
pub const XDG_CONFIG_HOME_ENV: &str = "XDG_CONFIG_HOME";

/// `XDG_CONFIG_HOME` when it names an absolute folder. The XDG spec says an empty or relative value is
/// ignored; honouring one would load a config from whatever the current directory happens to be.
fn xdg_config_home() -> Option<PathBuf> {
    absolute_xdg(std::env::var_os(XDG_CONFIG_HOME_ENV))
}

fn absolute_xdg(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Where this Orbit's state folder (keys included) and its config file resolved to, and which
/// environment variable chose each. Whoever writes the host entry that starts Orbit controls these, so
/// the answer is logged at startup and reported by `health_check` instead of being applied silently.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ResolvedPaths {
    pub state_dir: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_dir_set_by: Option<&'static str>,
    pub config: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_set_by: Option<&'static str>,
}

impl ResolvedPaths {
    pub fn of(settings: &Settings) -> Self {
        let state_env = std::env::var(STATE_DIR_ENV).is_ok_and(|v| !v.trim().is_empty());
        let config = settings.config_path();
        Self {
            state_dir: settings.state_dir(),
            state_dir_set_by: (settings.state_dir.is_none() && state_env).then_some(STATE_DIR_ENV),
            config_set_by: (xdg_config_home().is_some() && config == Settings::default_path())
                .then_some(XDG_CONFIG_HOME_ENV),
            config,
        }
    }

    /// True when an environment variable moved either location.
    pub fn redirected(&self) -> bool {
        self.state_dir_set_by.is_some() || self.config_set_by.is_some()
    }
}

/// What a state directory with an Orbit setup in it has. A folder with none of these means "no setup found here".
pub const SETUP_MARKERS: &[&str] = &["quick-setup", "packages", "keystore", "mandates"];

/// The plain sentence when `dir` holds no Orbit setup (missing, or none of [`SETUP_MARKERS`]), naming
/// the folder and the way to point Orbit at another one. `None` when a setup is there.
pub fn no_setup_found(dir: &Path) -> Option<String> {
    if SETUP_MARKERS.iter().any(|m| dir.join(m).exists()) {
        return None;
    }
    Some(format!(
        "Orbit found no setup in {}. If your Orbit setup lives in another folder, start Orbit \
         with {STATE_DIR_ENV} set to that folder (in the host entry that starts it); otherwise \
         this is a new install.",
        dir.display()
    ))
}

/// Where a guardian keystore lives, given a state directory.
pub fn guardian_keystore_path(state_dir: &Path) -> PathBuf {
    state_dir.join("keystore").join("guardian.json")
}

/// The one answer to "which address will pause this safe", for every surface that asks: the config
/// declaration, else the public address the guardian keystore records (`keystore-create` writes it in
/// the keystore JSON). No passphrase or key material is read, so the read-only build can use it.
///
/// `None` means the chain has no candidate at all: nothing declared and no nameable keystore.
pub fn guardian_address_for(cfg: &MachineConfig, state_dir: &Path) -> Option<GuardianAddress> {
    if let Some(declared) = cfg.guardian_address.filter(|address| !address.is_zero()) {
        return Some(GuardianAddress {
            address: declared,
            source: GuardianSource::Declared,
        });
    }
    keystore_recorded_address(&guardian_keystore_path(state_dir)).map(|address| GuardianAddress {
        address,
        source: GuardianSource::Keystore,
    })
}

/// DIA-3421: where a Safe's guardian key lives, as the owner reads it. On this computer by default
/// (owner decision, 11 Dec); on another device only when the config declares an address Orbit's own
/// guardian keystore does not hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardianKept {
    ThisComputer,
    AnotherDevice,
}

impl GuardianKept {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThisComputer => "this_computer",
            Self::AnotherDevice => "another_device",
        }
    }
}

/// Where `cfg`'s guardian is kept, or `None` when it has no guardian at all. A declared address that
/// is the local guardian keystore's own is still this computer.
pub fn guardian_kept(cfg: &MachineConfig, state_dir: &Path) -> Option<GuardianKept> {
    let g = guardian_address_for(cfg, state_dir)?;
    let local = keystore_recorded_address(&guardian_keystore_path(state_dir));
    Some(
        if g.source == GuardianSource::Keystore || local == Some(g.address) {
            GuardianKept::ThisComputer
        } else {
            GuardianKept::AnotherDevice
        },
    )
}

/// A resolved guardian address, carrying where it came from: "the address in your config" and "the
/// address of a key in Orbit's state directory" are different claims about who holds the brake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardianAddress {
    pub address: Address,
    pub source: GuardianSource,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GuardianSource {
    /// `[safes.<machine>].guardian_address`.
    Declared,
    /// The public address recorded in Orbit's guardian keystore.
    Keystore,
}

impl GuardianSource {
    /// Serde default for records written before the source was carried: those can only have come from config.
    pub fn declared() -> Self {
        GuardianSource::Declared
    }

    pub fn describe(self, machine: &str) -> String {
        match self {
            GuardianSource::Declared => format!("config `[safes.{machine}].guardian_address`"),
            GuardianSource::Keystore => {
                "the public address recorded in Orbit's guardian keystore".to_string()
            }
        }
    }
}

impl Settings {
    /// The state directory this server should use. Every path a `Service` resolves under its state dir
    /// must come through here rather than through the free function, which stays correct for process
    /// entry points (`main`, CLI one-shots, the instance lock).
    pub fn state_dir(&self) -> PathBuf {
        self.state_dir.clone().unwrap_or_else(state_dir)
    }

    /// The config file a Service edits: the one it was loaded from, else the default path.
    pub fn config_path(&self) -> PathBuf {
        self.config_path.clone().unwrap_or_else(Self::default_path)
    }

    /// The installed-package registry: `[packages] dir` when set, else `<state dir>/packages` of this
    /// server's state dir ([`Self::state_dir`]).
    pub fn registry_dir(&self) -> PathBuf {
        self.packages
            .dir
            .clone()
            .unwrap_or_else(|| self.state_dir().join("packages"))
    }

    /// Where curator feed credentials live: a sibling of the package registry, never a child of it, since
    /// the support bundle collects the registry directory and a package-record write must not reach the
    /// credential. Resolved through [`Self::state_dir`].
    pub fn credentials_dir(&self) -> PathBuf {
        match self.packages.dir.as_ref().and_then(|d| d.parent()) {
            Some(parent) => parent.join("credentials"),
            None => self.state_dir().join("credentials"),
        }
    }
}

/// Refuses retired config surfaces: the `[machines.<name>]` section spelling (renamed to
/// `[safes.<name>]`) and per-safe `[safes.<name>.data_feed]` blocks. Each refusal carries the exact
/// remediation.
///
/// Reads the parsed document, never raw text, so commented-out lines never count.
fn refuse_legacy_config(path: &std::path::Path) -> Result<()> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let Ok(doc) = raw.parse::<toml::Value>() else {
        // Malformed TOML: `config` reports it better than a scan for retired keys would.
        return Ok(());
    };
    let table = |v: &toml::Value, k: &str| v.get(k).and_then(toml::Value::as_table).cloned();
    if let Some(why) = misspelt_modules_section(&doc) {
        return Err(Error::Config(format!("{why} ({})", path.display())));
    }
    if table(&doc, "machines").is_some() {
        return Err(Error::Config(format!(
            "`[machines.<name>]` is retired: rename every section to `[safes.<name>]` in {}",
            path.display()
        )));
    }
    // The inert kill-switch is deleted, not ignored: a config that sets it believes it gates mainnet writes.
    if doc
        .get("mcp")
        .and_then(|m| m.get("allow_mainnet_writes"))
        .is_some()
    {
        return Err(Error::Config(format!(
            "`mcp.allow_mainnet_writes` is retired and gates nothing — mainnet writes are \
             authorized by an active owner-signed mandate + a non-dev signer. Delete the line \
             from {} (use `execution_paused` to halt execution).",
            path.display()
        )));
    }
    if let Some(safes) = table(&doc, "safes") {
        let offenders: Vec<&str> = safes
            .iter()
            .filter(|(_, v)| v.get("data_feed").is_some())
            .map(|(k, _)| k.as_str())
            .collect();
        if !offenders.is_empty() {
            return Err(Error::Config(format!(
                "`[safes.<name>.data_feed]` is retired (found on: {}) — curator data comes from INSTALLED PACKAGES only (install_package). Delete the data_feed block from {}: a standalone feed governed every rootfile position while serving none of them, voting `caution` over the package feed that actually serves the data",
                offenders.join(", "),
                path.display()
            )));
        }
    }
    Ok(())
}

/// A top-level table that is a near miss of `[modules]` (e.g. `[module]`) is refused, since it would
/// leave the module source on its default. The rest of the top level tolerates legacy keys.
fn misspelt_modules_section(doc: &toml::Value) -> Option<String> {
    let top = doc.as_table()?;
    top.iter()
        .filter(|(k, v)| v.is_table() && k.as_str() != "modules")
        .find(|(k, _)| {
            let lower = k.to_ascii_lowercase();
            lower == "modules" || edit_distance(&lower, "modules") <= 2
        })
        .map(|(k, _)| format!("unknown section [{k}]; did you mean [modules]?"))
}

/// Levenshtein distance, for the near-miss check above.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != *cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

pub(crate) fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(p)
}

/// A `config.toml` in the CWD is not read, only the home/XDG path is. When one exists and its parsed
/// content differs from the real config, returns a warning naming both paths. Checked at startup
/// (stderr) and included in every refresh_state report.
pub fn divergence_warning() -> Option<String> {
    divergence_warning_between(
        &std::env::current_dir().ok()?.join("config.toml"),
        &Settings::default_path(),
    )
}

pub fn divergence_warning_between(
    cwd_config: &std::path::Path,
    home_config: &std::path::Path,
) -> Option<String> {
    if !cwd_config.is_file() {
        return None;
    }
    if let (Ok(a), Ok(b)) = (cwd_config.canonicalize(), home_config.canonicalize())
        && a == b
    {
        return None; // symlinked — the recommended dual-file setup
    }
    let cwd_parsed: Option<toml::Value> = std::fs::read_to_string(cwd_config)
        .ok()
        .and_then(|s| toml::from_str(&s).ok());
    let home_parsed: Option<toml::Value> = std::fs::read_to_string(home_config)
        .ok()
        .and_then(|s| toml::from_str(&s).ok());
    if cwd_parsed.is_some() && cwd_parsed == home_parsed {
        return None; // byte-different but semantically identical is fine
    }
    Some(format!(
        "config divergence: {} exists but is NOT read by the server and differs from {} (the ONLY file read). \
         Sync or symlink them, or delete the local copy — two E2E incidents came from editing the wrong one.",
        cwd_config.display(),
        home_config.display(),
    ))
}

/// How a safe's rootfile reads in a report. `None` is a real, expected state (unrooted boot), so it
/// gets prose a reader can act on.
pub fn describe_rootfile(src: Option<&RootfileSource>) -> String {
    match src {
        Some(s) => format!("{s:?}"),
        None => "none (no instruction root; expected where the installed packages declare no positions on this chain — otherwise install packages, compose_root, then have the owner sign)".into(),
    }
}

/// Why the config file at `path` did not load: a location and a fixed sentence per kind of failure,
/// never the parser's own message (it quotes the offending source line or value). Orbit's own
/// refusals name sections and Safes, never a value.
pub(crate) fn describe_load_failure(path: &std::path::Path, require_a_safe: bool) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return "the config file couldn't be read".into();
    };
    let at = |offset: usize| {
        let before = &text[..offset.min(text.len())];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        format!("line {line}, column {column}")
    };
    if let Err(e) = text.parse::<toml::Value>() {
        return match e.span() {
            Some(span) => format!("{}: the config file isn't valid TOML", at(span.start)),
            None => "the config file isn't valid TOML".into(),
        };
    }
    if let Err(e) = refuse_legacy_config(path) {
        return e.to_string();
    }
    match toml::from_str::<Settings>(&text) {
        Err(e) => {
            let span = e.span();
            let field = span
                .as_ref()
                .and_then(|s| field_path_at(&text, s.start))
                .map(|p| format!("`{p}`"))
                .unwrap_or_else(|| "a setting".into());
            match span {
                Some(s) => format!(
                    "{}: {field} doesn't have the form Orbit expects",
                    at(s.start)
                ),
                None => format!("{field} doesn't have the form Orbit expects"),
            }
        }
        Ok(settings) => match settings.validate_inner(require_a_safe) {
            // Orbit's own refusal text: sections and names, no values.
            Err(e) => e.to_string(),
            // The file is fine on its own; an `ORBIT__` environment setting
            // is what did not load.
            Ok(()) => "the config file is valid, but an ORBIT__ environment setting \
                       doesn't have the form Orbit expects"
                .into(),
        },
    }
}

/// The dotted key path of the innermost value or table that holds `offset`.
fn field_path_at(text: &str, offset: usize) -> Option<String> {
    fn walk(table: &toml_edit::Table, offset: usize, path: &mut Vec<String>) -> bool {
        for (key, item) in table.iter() {
            path.push(key.to_string());
            match item {
                toml_edit::Item::Table(t) => {
                    if walk(t, offset, path) {
                        return true;
                    }
                }
                toml_edit::Item::Value(v) => {
                    if let toml_edit::Value::InlineTable(t) = v
                        && walk_inline(t, offset, path)
                    {
                        return true;
                    }
                    if v.span().is_some_and(|s| s.contains(&offset)) {
                        return true;
                    }
                }
                _ => {}
            }
            path.pop();
        }
        false
    }
    fn walk_inline(t: &toml_edit::InlineTable, offset: usize, path: &mut Vec<String>) -> bool {
        for (key, v) in t.iter() {
            path.push(key.to_string());
            if let toml_edit::Value::InlineTable(inner) = v
                && walk_inline(inner, offset, path)
            {
                return true;
            }
            if v.span().is_some_and(|s| s.contains(&offset)) {
                return true;
            }
            path.pop();
        }
        false
    }
    let doc = toml_edit::ImDocument::parse(text).ok()?;
    let mut path = Vec::new();
    if walk(doc.as_table(), offset, &mut path) {
        return Some(path.join("."));
    }
    // Not inside a value (a missing field): the innermost table whose
    // header holds the offset.
    fn header(table: &toml_edit::Table, offset: usize, path: &mut Vec<String>) -> bool {
        for (key, item) in table.iter() {
            if let toml_edit::Item::Table(t) = item {
                path.push(key.to_string());
                if header(t, offset, path) || t.span().is_some_and(|s| s.contains(&offset)) {
                    return true;
                }
                path.pop();
            }
        }
        false
    }
    header(doc.as_table(), offset, &mut path).then(|| path.join("."))
}

/// The content digest of a config file's bytes (SHA-256, hex).
pub fn config_digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// The config path, as a string, for messages; names the exact file even when loading it failed.
pub fn config_path_display() -> String {
    Settings::default_path().display().to_string()
}

#[cfg(test)]
mod state_dir_isolation {
    use super::*;

    /// Env mutation is process-global, so these run under one lock and restore what they found.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_env<T>(value: Option<&str>, f: impl FnOnce() -> T) -> T {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var(STATE_DIR_ENV).ok();
        unsafe {
            match value {
                Some(v) => std::env::set_var(STATE_DIR_ENV, v),
                None => std::env::remove_var(STATE_DIR_ENV),
            }
        }
        let out = f();
        unsafe {
            match prev {
                Some(p) => std::env::set_var(STATE_DIR_ENV, p),
                None => std::env::remove_var(STATE_DIR_ENV),
            }
        }
        out
    }

    /// With the override set, state resolves there.
    #[test]
    fn the_override_relocates_state() {
        let d = with_env(Some("/tmp/makinax-qa-state"), state_dir);
        assert_eq!(d, PathBuf::from("/tmp/makinax-qa-state"));
        // Without the override, the real default: the assertion above measures the override.
        let home = with_env(None, state_dir);
        assert!(
            home.ends_with(".orbit"),
            "unset must fall back to ~/.orbit, got {home:?}"
        );
        assert_ne!(d, home);
    }

    /// An empty or relative `XDG_CONFIG_HOME` would load a config from the current directory. The XDG
    /// spec says to ignore both.
    #[test]
    fn only_an_absolute_xdg_config_home_is_obeyed() {
        for ignored in ["", "relative/xdg", "./xdg"] {
            assert_eq!(absolute_xdg(Some(ignored.into())), None, "{ignored:?}");
        }
        assert_eq!(absolute_xdg(None), None);
        assert_eq!(
            absolute_xdg(Some("/abs/xdg".into())),
            Some(PathBuf::from("/abs/xdg"))
        );
    }

    /// An empty value is not a path: it would otherwise relocate state to the current directory.
    #[test]
    fn an_empty_override_is_ignored_not_obeyed() {
        for empty in ["", "   "] {
            let d = with_env(Some(empty), state_dir);
            assert!(
                d.ends_with(".orbit"),
                "empty override must fall back, got {d:?} for {empty:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    /// `Settings::makinax_config()` is the one bridge to `makinax`'s config shape: every `[safes.*]` entry
    /// shows up under `modules`, keyed by the same name, carrying the module-generic slice
    /// (`MachineConfig::module_config`), with rpc_urls/signer/tenderly/fork/bridges carried across and
    /// events/fetch left at makinax's own defaults.
    #[test]
    fn makinax_config_carries_machines_by_name_and_the_shared_sections() {
        use super::*;
        let src = r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[signer]
type = "private_key"
env = "TEST_PK_ENV"

[fork]
retries = 9

[bridges.cctp_v2]
domains = { base = 6 }

[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:/tmp/x.toml"
operator_address = "0x0000000000000000000000000000000000000004"
guardian_address = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"

[safes.demo.swappers]
kyber = 1

[tenderly]
account = "acme"
project = "kit"
api_key_env = "TENDERLY_KEY"
"#;
        let s: Settings = toml::from_str(src).unwrap();
        let mc = s.makinax_config();
        assert_eq!(mc.modules.len(), 1);
        let demo = mc
            .modules
            .get("demo")
            .expect("keyed by the same machine name");
        assert_eq!(demo.chain, s.machines["demo"].chain);
        assert_eq!(demo.safe, s.machines["demo"].safe);
        assert_eq!(demo.module, s.machines["demo"].module);
        assert_eq!(
            demo.rootfile.as_ref().map(|r| r.to_string()),
            Some("local:/tmp/x.toml".to_string()),
            "module_config() carries rootfile"
        );
        assert_eq!(
            demo.operator_address,
            Some(
                "0x0000000000000000000000000000000000000004"
                    .parse()
                    .unwrap()
            ),
            "module_config() carries operator_address"
        );
        assert_eq!(
            demo.guardian_address,
            Some(
                "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
                    .parse()
                    .unwrap()
            ),
            "module_config() carries guardian_address"
        );
        assert_eq!(
            demo.swappers.get("kyber"),
            Some(&1),
            "module_config() carries swappers"
        );
        assert_eq!(
            mc.rpc_urls.get("base").unwrap().list(),
            vec!["http://127.0.0.1:1".to_string()]
        );
        assert!(
            matches!(&mc.signer, SignerConfig::PrivateKey(p) if p.env == "TEST_PK_ENV"),
            "signer carried across: {:?}",
            mc.signer
        );
        assert_eq!(
            mc.fork.retries, 9,
            "fork carried across (non-default value)"
        );
        assert_eq!(
            mc.bridges
                .cctp_v2
                .as_ref()
                .and_then(|c| c.domains.get("base")),
            Some(&6),
            "bridges carried across"
        );
        let t = mc.tenderly.expect("[tenderly] carried across");
        assert_eq!(t.account, "acme");
        // Left at makinax's own defaults: this product has no config surface for either section.
        assert_eq!(
            mc.events.chunk_blocks,
            makinax::ext::EventsConfig::default().chunk_blocks
        );
    }

    /// The bridge carries the dev-endpoint overrides and the hardfork: a dropped `dev_rpc_urls` would turn
    /// every dev attach into a spawned fork, and a dropped `fork_hardfork` would run anvil on a different EVM.
    #[test]
    fn makinax_config_carries_dev_rpc_urls_and_the_fork_hardfork() {
        use super::*;
        let s: Settings = toml::from_str(
            r#"
[mcp]
fork_hardfork = "prague"

[dev_rpc_urls]
base = "http://127.0.0.1:8545/dev"

[fork]
hardfork = "cancun"
retries = 7
"#,
        )
        .unwrap();
        let mc = s.makinax_config();
        assert_eq!(
            mc.dev_rpc_urls.get("base").map(String::as_str),
            Some("http://127.0.0.1:8545/dev")
        );
        assert_eq!(mc.dev_rpc_urls.len(), 1);
        assert_eq!(
            mc.fork.hardfork, "prague",
            "this product's hardfork setting is `[mcp] fork_hardfork`; it wins"
        );
        assert_eq!(mc.fork.retries, 7, "the rest of [fork] is carried as-is");

        // Unset: this product's historical default, not whatever the shared
        // type defaults to.
        let d: Settings = toml::from_str("").unwrap();
        assert_eq!(d.makinax_config().fork.hardfork, "osaka");
        assert!(d.makinax_config().dev_rpc_urls.is_empty());
    }

    #[test]
    fn a_bundled_stock_anvil_is_found_beside_the_real_binary() {
        use super::*;
        let pkg = tempfile::tempdir().unwrap();
        std::fs::write(pkg.path().join("orbit-mcp"), "bin").unwrap();
        std::fs::create_dir_all(pkg.path().join("share/anvil")).unwrap();
        std::fs::write(pkg.path().join("share/anvil/orbit-anvil"), "anvil").unwrap();
        let found = bundled_stock_anvil_near(&pkg.path().join("orbit-mcp")).unwrap();
        assert_eq!(
            found.canonicalize().unwrap(),
            pkg.path()
                .join("share/anvil/orbit-anvil")
                .canonicalize()
                .unwrap()
        );
        #[cfg(unix)]
        {
            // Reached through a PATH symlink, it still resolves to the real dir.
            let bin = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(pkg.path().join("orbit-mcp"), bin.path().join("orbit-mcp"))
                .unwrap();
            assert!(bundled_stock_anvil_near(&bin.path().join("orbit-mcp")).is_some());
        }
        let empty = tempfile::tempdir().unwrap();
        std::fs::write(empty.path().join("orbit-mcp"), "bin").unwrap();
        assert!(bundled_stock_anvil_near(&empty.path().join("orbit-mcp")).is_none());
    }

    /// A config that still maps Odos starts, and the line is ignored.
    #[test]
    fn an_old_config_naming_odos_loads_without_it() {
        for swappers in ["odos = 1", "odos = 1\nkyber = 2"] {
            let src = format!(
                "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n\n[safes.demo]\nchain = \"base\"\n\
                 safe = \"0x5aFE00000000000000000000000000000000A001\"\n\
                 module = \"0x5AfE00000000000000000000000000000000b001\"\n\n\
                 [safes.demo.swappers]\n{swappers}\n"
            );
            let s: Settings = toml::from_str(&src).expect("an old config must still load");
            let sw = &s.machines["demo"].swappers;
            assert!(!sw.contains_key("odos"), "{swappers}");
            assert_eq!(
                sw.get("kyber").copied(),
                swappers.contains("kyber").then_some(2)
            );
        }
    }

    #[test]
    fn the_updater_location_precedes_a_stale_unpacked_one() {
        use super::*;
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(bin.join("share/anvil")).unwrap();
        std::fs::write(bin.join("orbit-mcp"), "bin").unwrap();
        std::fs::write(bin.join("share/anvil/orbit-anvil"), "stale").unwrap();
        let fresh = root.path().join("share/orbit-mcp/anvil");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(fresh.join("orbit-anvil"), "fresh").unwrap();
        let found = bundled_stock_anvil_near(&bin.join("orbit-mcp")).unwrap();
        assert_eq!(std::fs::read_to_string(found).unwrap(), "fresh");
    }

    #[cfg(feature = "write")]
    #[test]
    fn a_base_fork_without_base_anvil_never_falls_back_to_the_stock_one() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("orbit-mcp");
        std::fs::write(&exe, "bin").unwrap();
        let mut fork = makinax::ext::ForkConfig {
            anvil_path: Some(PathBuf::from("/bundled/orbit-anvil")),
            ..Default::default()
        };
        guard_base_without_base_anvil(&mut fork, Some(&exe), false);
        let base = fork.base_anvil_path.clone().expect("Base is guarded");
        assert!(!base.exists());
        // A Base Anvil on PATH, or beside the binary, leaves Base alone.
        let mut on_path = makinax::ext::ForkConfig::default();
        guard_base_without_base_anvil(&mut on_path, Some(&exe), true);
        assert!(on_path.base_anvil_path.is_none());
        std::fs::write(dir.path().join("orbit-base-anvil"), "b").unwrap();
        let mut beside = makinax::ext::ForkConfig::default();
        guard_base_without_base_anvil(&mut beside, Some(&exe), false);
        assert!(beside.base_anvil_path.is_none());
    }

    #[test]
    fn an_explicit_anvil_path_always_wins_over_the_bundled_one() {
        use super::*;
        let bundled = Some(PathBuf::from("/bundled/orbit-anvil"));
        let unset = makinax::ext::ForkConfig::default();
        assert_eq!(
            with_bundled_anvil(unset, bundled.clone()).anvil_path,
            bundled
        );
        let explicit = makinax::ext::ForkConfig {
            anvil_path: Some(PathBuf::from("/mine/anvil")),
            ..Default::default()
        };
        assert_eq!(
            with_bundled_anvil(explicit, bundled).anvil_path,
            Some(PathBuf::from("/mine/anvil"))
        );
        assert_eq!(
            with_bundled_anvil(makinax::ext::ForkConfig::default(), None).anvil_path,
            None,
            "no bundled binary: makinax's own order ($PATH, ~/.foundry) applies unchanged"
        );
    }

    #[test]
    fn guardian_zero_placeholder_never_hides_a_local_candidate_or_overrides_a_real_declaration() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg: MachineConfig = serde_json::from_value(serde_json::json!({"chain":"base","safe":Address::repeat_byte(1),"module":Address::repeat_byte(2),"guardian_address":Address::ZERO})).unwrap();
        assert!(guardian_address_for(&cfg, dir.path()).is_none());
        let key = guardian_keystore_path(dir.path());
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(
            &key,
            serde_json::json!({"address":Address::repeat_byte(3)}).to_string(),
        )
        .unwrap();
        assert_eq!(
            guardian_address_for(&cfg, dir.path()),
            Some(GuardianAddress {
                address: Address::repeat_byte(3),
                source: GuardianSource::Keystore
            })
        );
        cfg.guardian_address = Some(Address::repeat_byte(4));
        assert_eq!(
            guardian_address_for(&cfg, dir.path()),
            Some(GuardianAddress {
                address: Address::repeat_byte(4),
                source: GuardianSource::Declared
            })
        );
        cfg.guardian_address = Some(Address::ZERO);
        std::fs::write(
            &key,
            serde_json::json!({"address":Address::ZERO}).to_string(),
        )
        .unwrap();
        assert!(guardian_address_for(&cfg, dir.path()).is_none());
    }

    /// DIA-3421: the guardian is on this computer when Orbit holds its key, declared or not; on
    /// another device only when the declared address is not the local keystore's.
    #[test]
    fn where_the_guardian_is_kept_follows_who_holds_its_key() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg: MachineConfig = serde_json::from_value(serde_json::json!({"chain":"base","safe":Address::repeat_byte(1),"module":Address::repeat_byte(2)})).unwrap();
        assert_eq!(guardian_kept(&cfg, dir.path()), None);
        let key = guardian_keystore_path(dir.path());
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(
            &key,
            serde_json::json!({"address":Address::repeat_byte(3)}).to_string(),
        )
        .unwrap();
        assert_eq!(
            guardian_kept(&cfg, dir.path()),
            Some(GuardianKept::ThisComputer)
        );
        cfg.guardian_address = Some(Address::repeat_byte(3));
        assert_eq!(
            guardian_kept(&cfg, dir.path()),
            Some(GuardianKept::ThisComputer)
        );
        cfg.guardian_address = Some(Address::repeat_byte(4));
        assert_eq!(
            guardian_kept(&cfg, dir.path()),
            Some(GuardianKept::AnotherDevice)
        );
    }
    use super::*;

    /// The retired `[tenderly].testnets` key does not break a config that still sets it:
    /// `TenderlyConfig` carries no `deny_unknown_fields`, so the unknown key is ignored.
    #[test]
    fn a_config_still_setting_the_retired_tenderly_testnets_key_keeps_parsing() {
        let src = r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[tenderly]
account = "acme"
project = "kit"
api_key_env = "TENDERLY_KEY"
testnets = { base = "https://virtual.example/abc" }
"#;
        let s: Settings = toml::from_str(src).expect("a config with the retired key still loads");
        let t = s.tenderly.expect("[tenderly] is present");
        assert_eq!(t.account, "acme");
        assert_eq!(t.project, "kit");
        assert_eq!(t.api_key_env, "TENDERLY_KEY");
    }

    /// `[safes.*]` is the only spelling, and every retired surface is refused at load with its remediation.
    #[test]
    fn legacy_config_surfaces_are_refused_with_remediation() {
        let dir = tempfile::tempdir().unwrap();
        let write = |body: &str| {
            let p = dir.path().join("config.toml");
            std::fs::write(&p, body).unwrap();
            p
        };
        let canonical = r#"
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:/tmp/x.toml"
"#;
        let s: Settings = toml::from_str(canonical).unwrap();
        assert!(
            s.machines.contains_key("demo"),
            "canonical [safes.*] populates"
        );
        Settings::load_from(&write(canonical)).expect("canonical config loads");

        let legacy_section = canonical.replace("[safes.demo]", "[machines.demo]");
        let err = Settings::load_from(&write(&legacy_section))
            .unwrap_err()
            .to_string();
        assert!(err.contains("[machines.<name>]` is retired"), "{err}");
        assert!(err.contains("[safes.<name>]"), "names the rename: {err}");

        let with_feed = format!(
            "{canonical}\n[safes.demo.data_feed]\nendpoint = \"http://127.0.0.1:8471\"\npubkey = \"0x5aFE00000000000000000000000000000000A001\"\n"
        );
        let err = Settings::load_from(&write(&with_feed))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("data_feed") && err.contains("retired"),
            "{err}"
        );
        assert!(
            err.contains("install_package"),
            "points at the replacement: {err}"
        );
        assert!(
            err.contains("governed every rootfile position while serving none"),
            "states WHY: {err}"
        );
    }

    /// A chain value parses from either a bare string (one endpoint) or an ordered array (failover, primary first).
    #[test]
    fn rpc_endpoints_parse_string_or_list() {
        let toml = r#"
[rpc_urls]
mainnet = "https://one.example"
base = ["https://a.example", "https://b.example", "https://c.example"]

[signer]
type = "unsigned"

[safes.m]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        // Single string: one endpoint.
        assert_eq!(s.rpc_urls["mainnet"].list(), vec!["https://one.example"]);
        assert_eq!(s.rpc_urls["mainnet"].primary(), Some("https://one.example"));
        // Array → ordered failover list, primary first.
        assert_eq!(s.rpc_urls["base"].list().len(), 3);
        assert_eq!(s.rpc_urls["base"].primary(), Some("https://a.example"));
    }

    #[test]
    fn parses_minimal_config() {
        let toml = r#"
[signer]
type = "unsigned"

[rpc_urls]
mainnet = "https://eth.example.com"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
default_context = true
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        assert_eq!(s.machines.len(), 1);
        assert_eq!(s.default_machine(), Some("demo"));
    }

    #[test]
    fn poll_interval_defaults_to_60() {
        let toml = r#"
[signer]
type = "unsigned"

[rpc_urls]
base = "https://base.example.com"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        assert_eq!(s.mcp.poll_interval_s, 60);
    }

    #[test]
    fn poll_interval_is_configurable() {
        let toml = r#"
[mcp]
poll_interval_s = 15

[signer]
type = "unsigned"

[rpc_urls]
base = "https://base.example.com"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        assert_eq!(s.mcp.poll_interval_s, 15);
    }

    /// The retired kill-switch is refused at load, never silently ignored: a config that still sets
    /// `allow_mainnet_writes` believes it gates mainnet writes, and it gates nothing.
    #[test]
    fn retired_allow_mainnet_writes_is_refused_with_remediation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            r#"
[mcp]
allow_mainnet_writes = true

[rpc_urls]
base = "https://base.example.com"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#,
        )
        .unwrap();
        let err = refuse_legacy_config(&path).unwrap_err().to_string();
        assert!(err.contains("allow_mainnet_writes"), "{err}");
        assert!(err.contains("execution_paused"), "{err}");
    }

    /// `[module]` (or another near miss of `[modules]`) is refused at load with the suggestion; `[modules]`
    /// itself and unrelated legacy top-level keys still load.
    #[test]
    fn a_misspelt_modules_section_is_refused_with_the_suggestion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let body = |section: &str| {
            format!(
                "[rpc_urls]\nbase = \"https://base.example.com\"\n\n[{section}]\nsource = \"orbit_provider\"\n"
            )
        };
        for section in ["module", "Modules", "moduels", "modules_", "modlues"] {
            std::fs::write(&path, body(section)).unwrap();
            let err = refuse_legacy_config(&path).unwrap_err().to_string();
            assert!(
                err.contains(&format!(
                    "unknown section [{section}]; did you mean [modules]?"
                )),
                "{section}: {err}"
            );
            let err = Settings::load_from(&path).unwrap_err().to_string();
            assert!(err.contains("did you mean [modules]?"), "{section}: {err}");
        }
        for fine in ["modules", "models_cache", "owner", "legacy_thing"] {
            std::fs::write(&path, body(fine)).unwrap();
            assert!(refuse_legacy_config(&path).is_ok(), "{fine}");
        }
        // A plain key (not a section) with a similar name is not a section.
        std::fs::write(&path, "module = 1\n").unwrap();
        assert!(refuse_legacy_config(&path).is_ok());
    }

    #[test]
    fn signer_section_is_optional() {
        let toml = r#"
[rpc_urls]
base = "https://base.example.com"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        assert!(matches!(s.signer, SignerConfig::Unsigned));
    }

    #[test]
    fn write_path_defaults_are_safe() {
        let toml = r#"
[rpc_urls]
base = "https://base.example.com"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        assert!(!s.mcp.execution_paused);
        assert!(!s.mcp.dev_mode);
        assert_eq!(s.mcp.sim_receipt_ttl_blocks, 20);
        assert_eq!(s.mcp.event_chunk_size, 10_000);
        assert!(s.machines["demo"].deploy_block.is_none());
    }

    #[test]
    fn keystore_signer_parses() {
        let toml = r#"
[signer]
type = "keystore"
path = "/tmp/ks/operator.json"
passphrase_env = "ORBIT_KEYSTORE_PASSPHRASE"

[rpc_urls]
base = "https://base.example.com"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        match &s.signer {
            SignerConfig::Keystore(k) => {
                assert_eq!(k.path.display().to_string(), "/tmp/ks/operator.json");
                assert_eq!(
                    k.passphrase_env.as_deref(),
                    Some("ORBIT_KEYSTORE_PASSPHRASE")
                );
            }
            other => panic!("expected keystore signer, got {:?}", other),
        }
    }

    #[cfg(not(feature = "write"))]
    #[test]
    fn read_only_build_rejects_signer_key_material() {
        let toml = r#"
[signer]
type = "private_key"
env = "OPERATOR_KEY"

[rpc_urls]
base = "https://base.example.com"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        let err = s.validate().unwrap_err();
        assert!(err.to_string().contains("read-only build"));
    }

    #[test]
    fn rejects_two_default_machines() {
        let toml = r#"
[signer]
type = "unsigned"

[rpc_urls]
mainnet = "https://eth.example.com"

[safes.a]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/a.toml"
default_context = true

[safes.b]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000003"
module = "0x0000000000000000000000000000000000000004"
rootfile = "local:/tmp/b.toml"
default_context = true
"#;
        let s: Settings = toml::from_str(toml).unwrap();
        let err = s.validate().unwrap_err();
        assert!(err.to_string().contains("only one machine"));
    }

    #[test]
    fn machine_config_parses_setup_fields() {
        let toml = r#"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:/tmp/rootfile.toml"
expected_operating_mode = "WALLED"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"

[[safes.demo.bridge_intents]]
bridge_id = 1
dest_chain = "mainnet"
input_token = "0x4200000000000000000000000000000000000006"
output_token = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"

[rpc_urls]
base = "http://127.0.0.1:1"
"#;
        let s: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let m = &s.machines["demo"];
        assert_eq!(m.expected_operating_mode.as_deref(), Some("WALLED"));
        assert!(m.guardian_address.is_some());
        assert_eq!(m.bridge_intents.len(), 1);
        let bi = &m.bridge_intents[0];
        assert_eq!(bi.bridge_id, 1);
        assert_eq!(bi.dest_chain, "mainnet");
        assert!(bi.recipient.is_none());
    }
}

/// Release behaviour: these load Dialectic's real catalog, which a test build refuses
/// (see `fixtures_billing_tests`).
#[cfg(all(test, not(feature = "acceptance-fixtures")))]
mod billing_url_tests {
    use super::*;

    const BASE: &str = r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;

    const ENV: &str = "ORBIT__PACKAGES__BILLING_URL";

    /// Loads with only the given billing variable set, without touching the process environment.
    fn load(packages: &str, env: Option<&str>) -> Result<Settings> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, format!("{BASE}\n[packages]\n{packages}\n")).unwrap();
        let mut vars = config::Map::new();
        if let Some(v) = env {
            vars.insert(ENV.to_string(), v.to_string());
        }
        Settings::load_with_env(&path, true, Some(vars))
    }

    const DIALECTIC: &str = r#"catalog_url = "https://feed.dialectic.com/v1/catalog""#;

    /// Unset, an install on Dialectic's catalog reaches Dialectic's billing service; any other
    /// catalog, or none, has no billing.
    #[test]
    fn unset_is_dialectics_billing_for_dialectics_catalog_only() {
        let s = load(DIALECTIC, None).unwrap();
        assert_eq!(s.packages.billing_url, None);
        assert_eq!(
            s.packages.billing_url(),
            Some("https://billing.dialectic.com")
        );
        assert_eq!(DEFAULT_BILLING_URL, "https://billing.dialectic.com");
        for other in [
            "",
            r#"catalog_url = "https://feed.staging.example/v1/catalog""#,
            r#"catalog_url = "http://feed.dialectic.com/v1/catalog""#,
            r#"catalog_url = "https://feed.dialectic.com.evil.example/v1/catalog""#,
            r#"catalog_url = "/tmp/catalog.json""#,
        ] {
            let s = load(other, None).unwrap();
            assert_eq!(s.packages.billing_url(), None, "{other}");
        }
    }

    /// A configured address wins over the built-in one, from the file or the environment.
    #[test]
    fn a_configured_address_overrides_the_default() {
        let file = format!("{DIALECTIC}\nbilling_url = \"https://billing.staging.example\"");
        let s = load(&file, None).unwrap();
        assert_eq!(
            s.packages.billing_url(),
            Some("https://billing.staging.example")
        );
        let s = load(DIALECTIC, Some("http://127.0.0.1:9")).unwrap();
        assert_eq!(s.packages.billing_url(), Some("http://127.0.0.1:9"));
    }

    /// An empty value turns billing off, in the file or through the environment.
    #[test]
    fn an_empty_value_turns_billing_off() {
        let file = format!("{DIALECTIC}\nbilling_url = \"\"");
        assert_eq!(load(&file, None).unwrap().packages.billing_url(), None);
        let file = format!("{DIALECTIC}\nbilling_url = \"  \"");
        assert_eq!(load(&file, None).unwrap().packages.billing_url(), None);
        let file = format!("{DIALECTIC}\nbilling_url = \"https://billing.staging.example\"");
        assert_eq!(load(&file, Some("")).unwrap().packages.billing_url(), None);
    }

    /// Only https, or http to this computer, is taken; anything else refuses the config in plain
    /// words that never repeat the value.
    #[test]
    fn a_billing_address_that_is_not_https_is_refused_at_load() {
        for ok in [
            "https://billing.staging.example",
            "https://billing.staging.example:8443/",
            "http://127.0.0.1:8081",
            "http://localhost:8081",
            "http://[::1]:8081",
        ] {
            let file = format!("billing_url = \"{ok}\"");
            assert!(load(&file, None).is_ok(), "{ok}");
        }
        for bad in [
            "http://billing.staging.example",
            "ftp://billing.staging.example",
            "billing.staging.example",
            "https://",
            "http://127.0.0.1.evil.example",
            "https://user:hunter2hunter2hunter2@billing.staging.example",
        ] {
            let file = format!("billing_url = \"{bad}\"");
            let e = load(&file, None).unwrap_err().to_string();
            assert!(e.contains("billing_url"), "{bad}: {e}");
            assert!(e.contains("starts with https"), "{bad}: {e}");
            assert!(!e.contains("[endpoint]"), "{bad}: {e}");
            assert!(
                !e.contains("staging") && !e.contains("hunter2"),
                "{bad}: {e}"
            );
            let e = load(DIALECTIC, Some(bad)).unwrap_err().to_string();
            assert!(e.contains("billing_url"), "env {bad}: {e}");
        }
    }
}

/// A test build (acceptance-fixtures) never reaches Dialectic's real billing or reads its real feed
/// as the catalog (Security, 20 Dec: a browser lane's checkout reached real billing).
#[cfg(all(test, feature = "acceptance-fixtures"))]
mod fixtures_billing_tests {
    use super::*;

    const BASE: &str = r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/rootfile.toml"
"#;

    fn load(packages: &str) -> Result<Settings> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, format!("{BASE}\n[packages]\n{packages}\n")).unwrap();
        Settings::load_with_env(&path, true, Some(config::Map::new()))
    }

    #[test]
    fn unset_billing_never_falls_back_to_dialectics() {
        let s = load(r#"catalog_url = "http://127.0.0.1:8090/v1/catalog""#).unwrap();
        assert_eq!(s.packages.billing_url(), None);
        let raw: PackagesSection = serde_json::from_value(
            serde_json::json!({"catalog_url": "https://feed.dialectic.com/v1/catalog"}),
        )
        .unwrap();
        assert_eq!(raw.billing_url(), None);
    }

    #[test]
    fn a_billing_address_off_this_computer_is_refused() {
        for bad in [
            "https://billing.dialectic.com",
            "https://billing.staging.example",
        ] {
            let e = load(&format!("billing_url = \"{bad}\""))
                .unwrap_err()
                .to_string();
            assert!(e.contains("test build"), "{bad}: {e}");
        }
        for ok in ["http://127.0.0.1:8081", "http://localhost:8081", ""] {
            assert!(load(&format!("billing_url = \"{ok}\"")).is_ok(), "{ok}");
        }
    }

    #[test]
    fn dialectics_real_feed_as_catalog_is_refused() {
        let e = load(r#"catalog_url = "https://feed.dialectic.com/v1/catalog""#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("real feed"), "{e}");
    }
}

#[cfg(test)]
#[path = "module_source_settings_tests.rs"]
mod module_source_settings_tests;
#[cfg(test)]
#[path = "state_dir_presence_tests.rs"]
mod state_dir_presence_tests;

/// Tests: load a config that names Dialectic's real feed as its catalog (as `init`'s starter
/// config does). A normal build loads it; a test build (acceptance-fixtures) refuses it at load
/// with the plain message, and the caller stops there (`None`).
#[cfg(test)]
pub(crate) fn load_unless_fixtures_refuse(path: &std::path::Path) -> Option<Settings> {
    let loaded = Settings::load_from(path);
    if cfg!(feature = "acceptance-fixtures") {
        let Err(e) = loaded else {
            panic!("a test build refuses the real feed catalog at load");
        };
        assert!(
            e.to_string()
                .contains("it never reads Dialectic's real feed as its catalog"),
            "{e}"
        );
        return None;
    }
    Some(loaded.unwrap_or_else(|e| panic!("the config must LOAD: {e}")))
}

#[cfg(test)]
mod fixtures_signer_tests {
    /// G2: a test build (acceptance-fixtures) refuses a cloud (KMS) signer and [tenderly] at load;
    /// a normal build loads them (unchanged).
    #[test]
    fn a_test_build_refuses_a_kms_signer_and_tenderly_at_load() {
        let base =
            "[packages]\ncatalog_url = \"http://127.0.0.1:18481/v1/catalog\"\nbilling_url = \"\"\n";
        let kms = format!(
            "{base}\n[signer]\ntype = \"gcp\"\nproject_id = \"p\"\nkeyring = \"k\"\nkey_name = \"n\"\n"
        );
        let tenderly = format!(
            "{base}\n[tenderly]\naccount = \"a\"\nproject = \"p\"\napi_key_env = \"TENDERLY_KEY\"\n"
        );
        for (what, text) in [("kms", kms), ("tenderly", tenderly)] {
            let settings: super::Settings = toml::from_str(&text).unwrap();
            let checked = settings.validate_allowing_no_safes();
            if cfg!(feature = "acceptance-fixtures") {
                let e = checked
                    .err()
                    .unwrap_or_else(|| panic!("{what}: refused"))
                    .to_string();
                assert!(
                    e.contains("test build (acceptance-fixtures)"),
                    "{what}: {e}"
                );
            } else if let Err(e) = checked {
                // A normal build never refuses them for being a test build.
                assert!(
                    !e.to_string().contains("acceptance-fixtures"),
                    "{what}: {e}"
                );
            }
        }
    }
}
