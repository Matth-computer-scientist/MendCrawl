//! Deterministic extraction core: HTTP fetching, HTML parsing, schema
//! validation, and breakage detection. Contains no LLM logic — repair lives
//! in `mendcrawl-heal`.

pub mod anomaly;
pub mod breakage;
pub mod config;
pub mod discovery;
pub mod drift;
pub mod extract;
pub mod fetch;
pub mod heuristics;
pub mod render;
pub mod schema;
pub mod store;

pub use anomaly::{check_anomaly, AnomalyEvent};
pub use breakage::{BreakageEvent, BreakageHistory};
pub use config::SiteConfig;
pub use discovery::{discover_item_links, discover_next_page};
pub use drift::{compute_fingerprint, detect_drift, drift_score, DriftEvent, PageFingerprint};
pub use extract::{extract_page, try_selector, ExtractError, PageExtractionResult};
pub use fetch::Fetcher;
pub use heuristics::{suggest_selectors, HeuristicCandidate};
pub use render::looks_like_js_shell;
#[cfg(feature = "js-render")]
pub use render::render_with_headless_browser;
pub use schema::{AnomalyRule, ExtractedValue, FieldSchema, FieldType, SiteSchema};
pub use store::{HealedSelector, RepairAttempt, Store};
