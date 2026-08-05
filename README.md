# MendCrawl

**A self-healing web scraping framework in Rust.** When a site's HTML
changes and a CSS selector breaks, MendCrawl detects it, tries to repair it
itself — first with free local heuristics, then with an LLM as a fallback —
validates every proposed fix by actually running it against the page, and
remembers the fix so it never has to figure it out twice.

```
$ mendcrawl run --config examples/site.yaml
--- MendCrawl run summary ---
pages crawled:        1
selectors repaired:   1 (heuristic: 1, llm: 0)
drift warnings:       0
data anomalies:       0
definitive failures:  0
```

## Table of contents

- [Why MendCrawl](#why-mendcrawl)
- [How self-healing works](#how-self-healing-works)
- [Architecture](#architecture)
- [Installation](#installation)
- [Quick start](#quick-start)
- [Configuration reference](#configuration-reference)
- [CLI reference](#cli-reference)
- [Feature deep dives](#feature-deep-dives)
- [Testing](#testing)
- [Project status](#project-status)
- [License](#license)

## Why MendCrawl

Traditional scraping is brittle: a site renames one CSS class
(`span.price` → `span.product-price`) and the entire extraction pipeline
silently starts returning nothing, until someone notices and fixes the
selector by hand — often days later, after bad or missing data has already
piled up.

MendCrawl treats that as a problem to solve in the pipeline itself, not a
fire drill for a human:

1. **Deterministic extraction stays in Rust.** HTTP fetching, HTML parsing,
   and type validation never touch an LLM — they're fast, cheap, and
   predictable.
2. **Breakage is detected automatically.** A selector that matches nothing,
   or that matches something that doesn't fit the declared type (a `price`
   field expects a `float`, not an empty string), is a signal, not a
   crash.
3. **Repair is attempted cheaply first.** Local text-similarity heuristics
   try to find the renamed element before any LLM is involved — the common
   case (a class rename) is usually solved for free.
4. **The LLM is a fallback, not the extraction engine.** Only when
   heuristics fail does MendCrawl ask an LLM to propose selectors — and
   every proposal, from either source, is executed against the real page
   before being trusted. A selector that doesn't validate is rejected, no
   matter how confident the LLM said it was.
5. **Fixes are remembered.** A validated repair is persisted, so the next
   run reuses it instead of repeating the detection-and-repair cycle.

## How self-healing works

```
             ┌─────────────────┐
  fetch ───▶ │  extract fields  │
             └────────┬─────────┘
                       │ field broken? (no match / wrong type)
                       ▼
             ┌─────────────────────────┐
             │ 1. local heuristics      │  free, instant — text similarity
             │    (class/tag renamed?)  │  between the old selector and
             └────────┬─────────────────┘  every element on the page
                       │ no candidate validates
                       ▼
             ┌─────────────────────────┐
             │ 2. ask the LLM           │  only reached if heuristics
             │    for 2-3 candidates    │  found nothing usable
             └────────┬─────────────────┘
                       │
                       ▼
             ┌─────────────────────────┐
             │ validate every candidate │  run it against the real HTML;
             │ by executing it          │  reject if it doesn't match or
             └────────┬─────────────────┘  produces the wrong type
                       │ validated
                       ▼
             ┌─────────────────────────┐
             │ persist + reuse          │  next run skips straight to
             └─────────────────────────┘  the cached selector
```

Every attempt — accepted or rejected, heuristic or LLM — is written to an
audit trail (`mendcrawl history`), and a bad repair can be undone
(`mendcrawl rollback`) to force a clean re-attempt.

## Architecture

A Cargo workspace of three crates, split so the deterministic core never
depends on LLM machinery:

```
crates/
├── mendcrawl-core/   Extraction engine: HTTP fetch (reqwest/tokio), HTML
│                     parsing (scraper), typed schema validation, structural
│                     drift detection, data-anomaly detection, link/pagination
│                     discovery, local repair heuristics, SQLite persistence.
│                     No LLM dependency.
│
├── mendcrawl-heal/   LLM-assisted repair: prompt construction, the Claude
│                     API client, candidate parsing, and execution-based
│                     validation. Depends on mendcrawl-core for validation,
│                     never for extraction.
│
└── mendcrawl-cli/    The `mendcrawl` binary: orchestrates the pipeline above
                      into commands (run, watch, history, rollback, bench,
                      init).
```

`mendcrawl-core` and `mendcrawl-heal` are ordinary library crates — usable
outside the CLI if you want to embed extraction or repair logic in your own
service.

## Installation

Requires Rust (edition 2021) and Cargo.

```bash
git clone https://github.com/<you>/mendcrawl.git
cd mendcrawl
cp .env.example .env        # set ANTHROPIC_API_KEY if you want LLM repair
cargo build --release --workspace
```

The compiled binary is at `target/release/mendcrawl` (`mendcrawl.exe` on
Windows). All examples below use `cargo run -p mendcrawl-cli --` for
brevity; substitute the compiled binary path once you've built a release.

Never commit your `.env` file or hardcode the API key — it is only ever
read from the `ANTHROPIC_API_KEY` environment variable
(`crates/mendcrawl-heal/src/client.rs`).

### Optional: JavaScript rendering

Sites that render content client-side need a headless browser, which is an
optional, off-by-default feature (it pulls in `chromiumoxide` and requires
a local Chrome/Chromium install):

```bash
cargo build --release --workspace --features mendcrawl-cli/js-render
```

When enabled, MendCrawl automatically falls back to a headless render only
when static extraction fails on a required field and the page looks like
an unrendered JS shell — the fast static path is always tried first.

## Quick start

### 1. Bootstrap a config from a real page

Instead of writing selectors by hand, point `init` at a live page and name
the fields you want (requires `ANTHROPIC_API_KEY`):

```bash
mendcrawl init \
  --url https://example.com/products/widget-pro-3000 \
  --field title:string \
  --field price:float \
  --field availability:string \
  --name widget-shop \
  --out site.yaml
```

Each proposed selector is validated against the fetched page before being
written out; anything that didn't validate is marked `TODO` so you know
exactly what to fix by hand.

### 2. Run it

```bash
mendcrawl run --config site.yaml
```

### 3. Let it watch itself

```bash
mendcrawl watch --config site.yaml --interval-seconds 300
```

Runs the same pipeline every 5 minutes until you stop it (Ctrl-C) — no
external cron needed for the common case.

## Configuration reference

A site is a single YAML file. Every field below is documented with its
default (all defaults come from `crates/mendcrawl-core/src/config.rs`).

```yaml
name: widget-shop                 # required - identifies this site in the
                                   # healing DB, history, and anomaly state
base_url: "https://example.com"   # required - used for robots.txt lookups

crawl:
  rate_limit_ms: 500              # delay between requests per worker
  max_retries: 3                  # retry attempts on a failed fetch
  backoff_base_ms: 200            # exponential backoff base (base * 2^n)
  respect_robots_txt: true        # fail-open if robots.txt is unreachable
  user_agent: "MendCrawlBot/0.1"
  concurrency: 1                  # max pages fetched in parallel

# Explicit URLs to crawl. Required unless `discovery` is set, in which case
# these become seed/listing pages instead.
targets:
  - url: "https://example.com/products/widget-pro-3000"

# Optional: crawl a listing page instead of an exhaustive URL list.
discovery:
  item_link_selector: "a.product-link"  # links to individual item pages
  next_page_selector: "a.next"          # pagination link (optional)
  max_pages: 10                         # pagination safety cap

schema:
  fields:
    title:
      selector: "h1.product-title"
      type: string                # string | float | int
      required: true              # missing required field = breakage
      # clean_regex is applied to the raw text before type coercion -
      # e.g. strip a currency symbol before parsing a float.
      clean_regex: "[^0-9.]"

    price:
      selector: "span.price"
      type: float
      required: true
      clean_regex: "[^0-9.]"
      # Optional: flag suspicious value changes even when the selector
      # still resolves fine.
      anomaly:
        max_pct_change: 0.5       # flag a >50% run-over-run swing

    availability:
      selector: "div.stock-status"
      type: string
      required: false
      anomaly:
        alert_on_values: ["Out of stock", "Unavailable"]

output:
  format: json                    # json | csv | sqlite | webhook
  path: "./output/results.json"   # file path (json/csv/sqlite)
  webhook_url: null                # POST destination (webhook only)

healing:
  enabled: true                   # false disables all repair (heuristic + LLM)
  max_candidates: 3               # candidates requested from the LLM
  min_confidence: 0.6             # LLM candidates below this are ignored
  persist_to: "./output/healed_selectors.sqlite"
```

### Output destinations

| `format`  | Behavior |
|-----------|----------|
| `json`    | Overwrites `path` with a pretty-printed JSON array each run. |
| `csv`     | Overwrites `path` with a CSV file each run. |
| `sqlite`  | Appends every row to a `results` table in the SQLite file at `path` - a real accumulating history instead of a file that gets clobbered. |
| `webhook` | POSTs the run's rows as a JSON array to `webhook_url`. |

## CLI reference

| Command | What it does |
|---|---|
| `mendcrawl run --config <file>` | Runs one crawl: fetch → extract → heal → detect anomalies → export. |
| `mendcrawl watch --config <file> [--interval-seconds N]` | Runs `run` repeatedly until Ctrl-C (default: every 300s). |
| `mendcrawl init --url <url> --field name:type [--field ...] [--name] [--out]` | Bootstraps a config by asking the LLM to propose selectors for named fields, validated against a real fetch. |
| `mendcrawl history --config <file> [--field <name>]` | Shows every repair attempt recorded (accepted and rejected), with the reasoning behind each. |
| `mendcrawl rollback --config <file> --field <name>` | Deletes a persisted repair, forcing it to be re-attempted from scratch on the next run. |
| `mendcrawl bench --config <file> --html <file> [--iterations N]` | Measures pure extraction throughput (pages/sec), no network I/O - always run with `--release` for a meaningful number. |

## Feature deep dives

### Local heuristic repair (before any LLM call)

When a selector breaks, MendCrawl first looks for an element elsewhere on
the page whose tag/class is textually similar to the broken selector — the
common case of a class rename (`price` → `product-price`) is usually
resolved this way, for free and instantly. The LLM is only invoked if no
heuristic candidate passes validation.
See [`mendcrawl-core/src/heuristics.rs`](crates/mendcrawl-core/src/heuristics.rs).

### Execution-based validation

No proposed selector — from heuristics or the LLM — is ever trusted on
confidence alone. Each candidate is actually run against the fetched HTML;
only one that matches and coerces to the field's declared type is
accepted. See
[`mendcrawl-core/src/extract.rs`](crates/mendcrawl-core/src/extract.rs)
(`try_selector`) and
[`mendcrawl-heal/src/validate.rs`](crates/mendcrawl-heal/src/validate.rs).

### Structural drift detection

Each run computes a structural fingerprint of the page (tag/class/nesting
skeleton, deliberately ignoring text content) and compares it to the last
recorded one. A large change is logged as a drift warning even if
extraction still technically succeeded — an early warning that a selector
may be about to break. See
[`mendcrawl-core/src/drift.rs`](crates/mendcrawl-core/src/drift.rs).

### Data anomaly detection

A selector can keep matching while the *value* it returns becomes wrong —
a price that jumps 900%, a status that flips to "Out of stock". Per-field
`anomaly` rules (`max_pct_change`, `alert_on_values`) catch this
independently of selector health. See
[`mendcrawl-core/src/anomaly.rs`](crates/mendcrawl-core/src/anomaly.rs).

### Link discovery and pagination

`discovery.item_link_selector` and `next_page_selector` let a config
describe a listing page instead of an exhaustive URL list — MendCrawl
follows item links and paginates on its own, up to `discovery.max_pages`.
See
[`mendcrawl-core/src/discovery.rs`](crates/mendcrawl-core/src/discovery.rs).

### Concurrent crawling

`crawl.concurrency` bounds a worker pool (a semaphore-gated `tokio::task::JoinSet`)
that processes multiple pages in parallel instead of one at a time, while
keeping output sorted by URL for deterministic runs regardless of
scheduling order. See
[`mendcrawl-cli/src/commands/run.rs`](crates/mendcrawl-cli/src/commands/run.rs).

### Audit trail and rollback

Every candidate MendCrawl tries — accepted or rejected, heuristic or LLM —
is recorded with its reasoning in a `repair_attempts` table.
`mendcrawl history` surfaces it; `mendcrawl rollback` deletes a persisted
repair so it's cleanly re-attempted on the next run. See
[`mendcrawl-core/src/store.rs`](crates/mendcrawl-core/src/store.rs).

### Measured performance

`mendcrawl bench` isolates the extraction core from network I/O and
reports real throughput. On a 3-field fixture, release builds measured
**~2,900 pages/sec** (~345µs/page) — always benchmark with `--release`;
debug builds are roughly 10x slower and not representative.

## Testing

```bash
cargo test --workspace
```

- **`mendcrawl-core`**: typed field extraction and coercion, drift
  scoring, anomaly rules, robots.txt parsing, link discovery, heuristic
  similarity matching, and SQLite round-trips.
- **`mendcrawl-heal`**: LLM response parsing (including markdown-fenced
  JSON), execution-based candidate validation, and an end-to-end
  integration test that proves a simulated site redesign
  (`tests/fixtures/page_ok.html` → `page_broken.html`) is repaired
  **without any LLM call**, purely by local heuristics.

## Project status

MendCrawl is functional and covers the full loop — detect, repair
(heuristic and LLM), validate, persist, audit, and re-crawl — but is not
yet a distributed production system. Known gaps:

- `watch` is a single-process interval loop, not a distributed scheduler.
- Output sinks are SQLite, JSON/CSV, and webhook - no native
  Postgres/relational sink yet.
- CSS selectors only (via `scraper`); no XPath support.
- `crawl.concurrency` bounds total in-flight requests, not per-domain
  concurrency.

## License

MIT
