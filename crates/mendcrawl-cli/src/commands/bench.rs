use anyhow::{Context, Result};
use mendcrawl_core::{extract_page, SiteConfig};
use std::time::Instant;

/// Measures pure extraction throughput: parses and applies the schema to the
/// same HTML file `iterations` times and reports pages/sec. This isolates
/// the Rust extraction core from network I/O, which is the part of the
/// pipeline the project's performance claim is actually about.
pub async fn bench(config_path: &str, html_path: &str, iterations: u32) -> Result<()> {
    let config = SiteConfig::load_from_file(config_path)?;
    let html = std::fs::read_to_string(html_path)
        .with_context(|| format!("failed to read {html_path}"))?;

    // Warm up: first parse pays for allocator/OS-cache effects that
    // wouldn't be representative of steady-state throughput.
    let _ = extract_page(&html, &config.schema);

    let start = Instant::now();
    for _ in 0..iterations {
        let result = extract_page(&html, &config.schema);
        std::hint::black_box(&result);
    }
    let elapsed = start.elapsed();

    let pages_per_sec = iterations as f64 / elapsed.as_secs_f64();
    let avg_micros = elapsed.as_micros() as f64 / iterations as f64;

    println!("--- MendCrawl extraction benchmark ---");
    println!("site:            {}", config.name);
    println!("html file:       {html_path}");
    println!("fields:          {}", config.schema.fields.len());
    println!("iterations:      {iterations}");
    println!("total time:      {:.3}s", elapsed.as_secs_f64());
    println!("throughput:      {pages_per_sec:.0} pages/sec");
    println!("avg per page:    {avg_micros:.1} µs");

    Ok(())
}
