use crate::drift::PageFingerprint;
use anyhow::Result;
use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::str::FromStr;

/// A previously-healed selector, persisted so the LLM is never called twice
/// for the same broken field on the same site.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HealedSelector {
    pub site: String,
    pub field: String,
    pub old_selector: String,
    pub new_selector: String,
    pub confidence: f64,
    /// "heuristic" or "llm" — which repair strategy found this selector.
    pub source: String,
    pub healed_at: String,
}

/// One tested repair candidate, accepted or not — the full audit trail of a
/// healing attempt, not just its winner. Lets an operator see *why* a
/// particular selector was chosen over the alternatives the LLM or the
/// heuristics engine considered.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RepairAttempt {
    pub site: String,
    pub field: String,
    pub old_selector: String,
    pub candidate_selector: String,
    /// "heuristic" or "llm".
    pub source: String,
    pub score: f64,
    pub accepted: bool,
    pub reasoning: String,
    pub attempted_at: String,
}

/// SQLite-backed store for healed selectors. One store per healing DB file
/// (configured via `healing.persist_to` in the site YAML).
/// Cheap to clone: `SqlitePool` is itself a handle around a shared
/// connection pool, so cloning a `Store` for concurrent tasks doesn't open
/// new connections.
#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens (creating if needed) the SQLite database at `path` and applies schema.
    /// Creates parent directories if they don't exist yet, since `path`
    /// commonly points into a not-yet-created `output/` folder.
    pub async fn open(path: &str) -> Result<Self> {
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let opts =
            SqliteConnectOptions::from_str(&format!("sqlite://{path}"))?.create_if_missing(true);
        let pool = SqlitePoolOptions::new().connect_with(opts).await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS healed_selectors (
                site TEXT NOT NULL,
                field TEXT NOT NULL,
                old_selector TEXT NOT NULL,
                new_selector TEXT NOT NULL,
                confidence REAL NOT NULL,
                source TEXT NOT NULL DEFAULT 'llm',
                healed_at TEXT NOT NULL,
                PRIMARY KEY (site, field, old_selector)
            )
            "#,
        )
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS results (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                site TEXT NOT NULL,
                url TEXT NOT NULL,
                field TEXT NOT NULL,
                value TEXT NOT NULL,
                recorded_at TEXT NOT NULL
            )
            "#,
        )
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS page_fingerprints (
                site TEXT NOT NULL,
                url TEXT NOT NULL,
                skeleton_hash INTEGER NOT NULL,
                element_count INTEGER NOT NULL,
                max_depth INTEGER NOT NULL,
                recorded_at TEXT NOT NULL,
                PRIMARY KEY (site, url)
            )
            "#,
        )
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS repair_attempts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                site TEXT NOT NULL,
                field TEXT NOT NULL,
                old_selector TEXT NOT NULL,
                candidate_selector TEXT NOT NULL,
                source TEXT NOT NULL,
                score REAL NOT NULL,
                accepted INTEGER NOT NULL,
                reasoning TEXT NOT NULL,
                attempted_at TEXT NOT NULL
            )
            "#,
        )
        .execute(&pool)
        .await?;

        Ok(Self { pool })
    }

    /// Persists a validated selector repair. Overwrites any prior repair for
    /// the same (site, field, old_selector) triple. `source` should be
    /// `"heuristic"` or `"llm"`, recording which strategy found it.
    pub async fn save_healed_selector(
        &self,
        site: &str,
        field: &str,
        old_selector: &str,
        new_selector: &str,
        confidence: f64,
        source: &str,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO healed_selectors (site, field, old_selector, new_selector, confidence, source, healed_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(site, field, old_selector) DO UPDATE SET
                new_selector = excluded.new_selector,
                confidence = excluded.confidence,
                source = excluded.source,
                healed_at = excluded.healed_at
            "#,
        )
        .bind(site)
        .bind(field)
        .bind(old_selector)
        .bind(new_selector)
        .bind(confidence)
        .bind(source)
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Looks up a previously validated repair for a given (site, field, old_selector).
    /// If present, the healing pipeline should reuse it instead of calling the LLM again.
    pub async fn get_healed_selector(
        &self,
        site: &str,
        field: &str,
        old_selector: &str,
    ) -> Result<Option<HealedSelector>> {
        let row = sqlx::query_as::<_, HealedSelector>(
            "SELECT site, field, old_selector, new_selector, confidence, source, healed_at
             FROM healed_selectors WHERE site = ?1 AND field = ?2 AND old_selector = ?3",
        )
        .bind(site)
        .bind(field)
        .bind(old_selector)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Appends one extracted field value as a row in the `results` table.
    /// Used both by the `output.format: sqlite` sink (so results accumulate
    /// as real history instead of overwriting a file) and by anomaly
    /// detection, which needs the previously recorded value for the field.
    pub async fn record_result(
        &self,
        site: &str,
        url: &str,
        field: &str,
        value: &str,
    ) -> Result<()> {
        sqlx::query("INSERT INTO results (site, url, field, value, recorded_at) VALUES (?1, ?2, ?3, ?4, ?5)")
            .bind(site)
            .bind(url)
            .bind(field)
            .bind(value)
            .bind(Utc::now().to_rfc3339())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Returns the most recently recorded value for a (site, url, field)
    /// triple, if any — i.e. what this field's value was on the previous
    /// run, before the current one is recorded.
    pub async fn last_result_value(
        &self,
        site: &str,
        url: &str,
        field: &str,
    ) -> Result<Option<String>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            value: String,
        }
        let row = sqlx::query_as::<_, Row>(
            "SELECT value FROM results WHERE site = ?1 AND url = ?2 AND field = ?3
             ORDER BY id DESC LIMIT 1",
        )
        .bind(site)
        .bind(url)
        .bind(field)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.value))
    }

    /// Deletes a previously persisted healed selector, forcing the next run
    /// to re-attempt repair (heuristic first, then LLM) for that field
    /// instead of blindly reusing a past decision. Use when a repair turns
    /// out to have been wrong.
    pub async fn delete_healed_selector(&self, site: &str, field: &str) -> Result<u64> {
        let result = sqlx::query("DELETE FROM healed_selectors WHERE site = ?1 AND field = ?2")
            .bind(site)
            .bind(field)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Records one tested repair candidate — accepted or rejected — for the
    /// audit trail. Call once per candidate considered, not just the winner.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_attempt(
        &self,
        site: &str,
        field: &str,
        old_selector: &str,
        candidate_selector: &str,
        source: &str,
        score: f64,
        accepted: bool,
        reasoning: &str,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO repair_attempts
                (site, field, old_selector, candidate_selector, source, score, accepted, reasoning, attempted_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            "#,
        )
        .bind(site)
        .bind(field)
        .bind(old_selector)
        .bind(candidate_selector)
        .bind(source)
        .bind(score)
        .bind(accepted)
        .bind(reasoning)
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lists every repair attempt recorded for a site, most recent first.
    /// Pass `field` to scope to a single field.
    pub async fn list_history(
        &self,
        site: &str,
        field: Option<&str>,
    ) -> Result<Vec<RepairAttempt>> {
        let rows = match field {
            Some(f) => {
                sqlx::query_as::<_, RepairAttempt>(
                    "SELECT site, field, old_selector, candidate_selector, source, score, accepted, reasoning, attempted_at
                     FROM repair_attempts WHERE site = ?1 AND field = ?2 ORDER BY attempted_at DESC",
                )
                .bind(site)
                .bind(f)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query_as::<_, RepairAttempt>(
                    "SELECT site, field, old_selector, candidate_selector, source, score, accepted, reasoning, attempted_at
                     FROM repair_attempts WHERE site = ?1 ORDER BY attempted_at DESC",
                )
                .bind(site)
                .fetch_all(&self.pool)
                .await?
            }
        };
        Ok(rows)
    }

    /// Persists the current structural fingerprint for a (site, url) pair,
    /// overwriting whatever was recorded on the previous run.
    pub async fn save_fingerprint(&self, site: &str, url: &str, fp: PageFingerprint) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO page_fingerprints (site, url, skeleton_hash, element_count, max_depth, recorded_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(site, url) DO UPDATE SET
                skeleton_hash = excluded.skeleton_hash,
                element_count = excluded.element_count,
                max_depth = excluded.max_depth,
                recorded_at = excluded.recorded_at
            "#,
        )
        .bind(site)
        .bind(url)
        .bind(fp.skeleton_hash as i64)
        .bind(fp.element_count as i64)
        .bind(fp.max_depth as i64)
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Retrieves the fingerprint recorded on the previous run for a (site, url) pair.
    pub async fn get_fingerprint(&self, site: &str, url: &str) -> Result<Option<PageFingerprint>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            skeleton_hash: i64,
            element_count: i64,
            max_depth: i64,
        }
        let row = sqlx::query_as::<_, Row>(
            "SELECT skeleton_hash, element_count, max_depth
             FROM page_fingerprints WHERE site = ?1 AND url = ?2",
        )
        .bind(site)
        .bind(url)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| PageFingerprint {
            skeleton_hash: r.skeleton_hash as u64,
            element_count: r.element_count as usize,
            max_depth: r.max_depth as usize,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn save_and_retrieve_roundtrip() {
        let dir = std::env::temp_dir().join(format!("mendcrawl-test-{}.sqlite", uuid_like()));
        let path = dir.to_string_lossy().to_string();

        let store = Store::open(&path).await.unwrap();
        store
            .save_healed_selector(
                "site-a",
                "price",
                "span.old-price",
                "span.price-new",
                0.85,
                "llm",
            )
            .await
            .unwrap();

        let found = store
            .get_healed_selector("site-a", "price", "span.old-price")
            .await
            .unwrap()
            .expect("selector should be persisted");
        assert_eq!(found.new_selector, "span.price-new");
        assert_eq!(found.source, "llm");

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn fingerprint_roundtrip() {
        let dir = std::env::temp_dir().join(format!("mendcrawl-test-fp-{}.sqlite", uuid_like()));
        let path = dir.to_string_lossy().to_string();

        let store = Store::open(&path).await.unwrap();
        let fp = PageFingerprint {
            skeleton_hash: 123456789,
            element_count: 42,
            max_depth: 7,
        };
        store
            .save_fingerprint("site-a", "https://x/1", fp)
            .await
            .unwrap();

        let found = store
            .get_fingerprint("site-a", "https://x/1")
            .await
            .unwrap()
            .expect("fingerprint should be persisted");
        assert_eq!(found, fp);

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn history_and_rollback() {
        let dir = std::env::temp_dir().join(format!("mendcrawl-test-hist-{}.sqlite", uuid_like()));
        let path = dir.to_string_lossy().to_string();
        let store = Store::open(&path).await.unwrap();

        store
            .record_attempt(
                "site-a",
                "price",
                "span.price",
                "span.wrong",
                "heuristic",
                0.5,
                false,
                "did not validate",
            )
            .await
            .unwrap();
        store
            .record_attempt(
                "site-a",
                "price",
                "span.price",
                "span.product-price",
                "heuristic",
                0.87,
                true,
                "class rename detected",
            )
            .await
            .unwrap();
        store
            .save_healed_selector(
                "site-a",
                "price",
                "span.price",
                "span.product-price",
                0.87,
                "heuristic",
            )
            .await
            .unwrap();

        let history = store.list_history("site-a", Some("price")).await.unwrap();
        assert_eq!(history.len(), 2);
        assert!(history
            .iter()
            .any(|a| a.accepted && a.candidate_selector == "span.product-price"));
        assert!(history
            .iter()
            .any(|a| !a.accepted && a.candidate_selector == "span.wrong"));

        let deleted = store
            .delete_healed_selector("site-a", "price")
            .await
            .unwrap();
        assert_eq!(deleted, 1);
        assert!(store
            .get_healed_selector("site-a", "price", "span.price")
            .await
            .unwrap()
            .is_none());

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn results_roundtrip_and_last_value() {
        let dir =
            std::env::temp_dir().join(format!("mendcrawl-test-results-{}.sqlite", uuid_like()));
        let path = dir.to_string_lossy().to_string();
        let store = Store::open(&path).await.unwrap();

        assert!(store
            .last_result_value("site-a", "https://x/1", "price")
            .await
            .unwrap()
            .is_none());

        store
            .record_result("site-a", "https://x/1", "price", "19.99")
            .await
            .unwrap();
        store
            .record_result("site-a", "https://x/1", "price", "24.99")
            .await
            .unwrap();

        let last = store
            .last_result_value("site-a", "https://x/1", "price")
            .await
            .unwrap();
        assert_eq!(last.as_deref(), Some("24.99"));

        let _ = std::fs::remove_file(&path);
    }

    fn uuid_like() -> String {
        format!("{:x}", Utc::now().timestamp_nanos_opt().unwrap_or(0))
    }
}
