# Changelog

All notable changes to this project are documented here. Format loosely
follows [Keep a Changelog](https://keepachangelog.com/en/1.0.0/); this
project does not yet publish tagged releases, so versions here track the
workspace version in `Cargo.toml`.

## [0.4.0] - Unreleased

### Added
- `crawl.login`: one-shot form-POST login performed before crawling
  starts, keeping the resulting session cookie for every subsequent
  request. Credential fields can reference `env:VAR_NAME` instead of
  sitting in the config file; an optional `success_indicator` aborts the
  run if the login doesn't look like it worked. Pins to a single client
  identity for the whole run, overriding `crawl.proxies` rotation if both
  are set (`mendcrawl-core/src/fetch.rs`, `Fetcher::login`).

## [0.3.0] - 2026-08-05

Closes four gaps versus AI-scraping competitors (Kadoa, Firecrawl, Zyte,
Apify): proxy/anti-bot rotation, selector-less extraction, LLM-ready
Markdown output, and a data-warehouse-friendly bulk-load format.

### Added
- `crawl.proxies`: rotates requests across a pool of proxy URLs, one
  `reqwest::Client` per proxy, switching immediately on a blocked-looking
  response (403/429/503) rather than retrying the same identity.
  `crawl.user_agents` similarly rotates a pool of `User-Agent` strings.
  Basic identity diversity, not a CAPTCHA solver.
- Selector-less field extraction: omit a field's `selector` and MendCrawl
  asks the LLM to read the page and return the value directly, guided by
  an optional `description`. No selector to write or maintain, at the cost
  of an LLM call every run instead of a cached, once-off repair. The
  result is still coerced and validated against the field's declared type
  like any other extracted value (`mendcrawl-heal/src/schema_extract.rs`).
- `output.format: markdown` writes each crawled page's full HTML converted
  to clean Markdown (headings, links, lists, emphasis; scripts/styles/nav
  stripped) as one file per URL (`mendcrawl-core/src/markdown.rs`) — for
  feeding an LLM/RAG pipeline, independent of typed field extraction.
- `output.format: ndjson` appends one JSON object per line — the format
  Snowflake (`COPY INTO ... FILE_FORMAT=(TYPE=JSON)`) and BigQuery
  (`bq load --source_format=NEWLINE_DELIMITED_JSON`) both bulk-load
  directly, without a dedicated warehouse client/connector dependency.

## [0.2.0] - 2026-08-05

Production-readiness pass: CI, deployment artifacts, observability, cost
governance, and site-politeness improvements.

### Added
- GitHub Actions CI: fmt check, clippy (`-D warnings`), tests on Linux and
  Windows, and a build check with the `js-render` feature enabled.
- `Dockerfile`, `.dockerignore`, and `docker-compose.yml` for containerized
  deployment; `deploy/mendcrawl.service` as a systemd unit example for
  non-Docker hosts. Both give `watch` mode basic crash-restart supervision.
- `MENDCRAWL_LOG_FORMAT=json` for structured logs suitable for a log
  aggregator, alongside the existing human-readable default.
- `mendcrawl watch --metrics-port <port>` serves Prometheus-format counters
  at `/metrics` (runs, pages crawled, repairs by source, drift warnings,
  anomalies, LLM calls, estimated LLM spend).
- LLM cost governance: `healing.max_llm_calls_per_run` and
  `healing.budget_usd_per_run` cap LLM usage per run, enforced atomically
  across concurrent worker tasks. Estimated cost is computed from actual
  token usage returned by the Anthropic API and printed in the run summary.
- `crawl.per_domain_concurrency` bounds concurrent requests to any single
  domain independently of the global `crawl.concurrency`, so one slow site
  can't starve the others in a multi-target run.
- `crawl.headers` (custom HTTP headers, e.g. a static `Authorization`
  bearer token) and `crawl.cookies` (persist a session cookie jar across
  requests within a run) for sites that need basic session/auth handling.
- `.gitattributes` normalizing line endings to LF for tracked source files.

### Changed
- Renamed all crates from `resilio-*` to `mendcrawl-*` to match the
  project's actual name; the CLI binary is now `mendcrawl`.
- `LlmClient::complete` now returns a `Completion` (text + token usage)
  instead of a bare `String`, enabling cost tracking without a second API
  round-trip.
- Applied `cargo fmt` across the whole workspace and enforced it in CI.

### Removed
- Dead `breakage.rs` module in `mendcrawl-core` (unused by the real
  pipeline, which does its own inline breakage check; superseded by the
  persisted `repair_attempts` audit trail) and the unused `HealRequest`
  struct in `mendcrawl-heal`.
- Four unused dependencies flagged by `cargo-machete`.

## [0.1.0] - Initial MVP

- Deterministic extraction core (HTTP fetch, HTML parsing, typed schema
  validation) paired with an LLM-assisted repair layer that proposes
  selector candidates and validates every one by execution before trusting
  it.
- Local heuristic repair attempted before any LLM call.
- Structural drift detection and data-anomaly detection (`anomaly` rules
  per field).
- Link/pagination discovery, continuous crawling via `watch`, concurrent
  worker pool.
- Output sinks: JSON, CSV, SQLite (accumulating history), webhook.
- Full audit trail of repair attempts (`history`) with `rollback` support.
- `init` command to bootstrap a site config from a live page via the LLM.
- `bench` command to measure extraction throughput.
