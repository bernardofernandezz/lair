//! `lair bench`: measures how fast a model runs here, for the estimates of every other model
//! and for reproducible side-by-side comparisons against Ollama.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::engine::{Engine, LoadedInfo, Tune};
use crate::generation::{Done, Msg, Params, Reasoning};
use crate::hw::{self, Hardware};
use crate::net;
use crate::speed::Bench;
use crate::store::Store;

/// Deterministic prompt shared by lair and Ollama so both run the same workload.
pub const BENCH_PROMPT: &str = "Write a long, detailed essay about the history of computing.";

/// Long enough for a cold model load plus slow CPU generation on Ollama without hanging forever.
const OLLAMA_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Debug)]
pub struct BenchOpts {
    pub runs: usize,
    pub max_tokens: usize,
    pub json: bool,
    pub compare_ollama: Option<String>,
    pub ollama_model: Option<String>,
}

impl Default for BenchOpts {
    fn default() -> Self {
        Self { runs: 1, max_tokens: 96, json: false, compare_ollama: None, ollama_model: None }
    }
}

/// Timing and throughput for one generation run, shared by lair and Ollama.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RunMetrics {
    pub load_ms: f64,
    pub prompt_tps: f64,
    pub gen_tps: f64,
    pub ttft_ms: f64,
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
}

impl RunMetrics {
    pub fn from_done(done: &Done) -> Self {
        // Reused prefix tokens were already in the KV cache and did not go through `prompt_us`.
        let evaluated = done.prompt_tokens.saturating_sub(done.cached_tokens);
        let prompt_tps =
            if done.prompt_us > 0 && evaluated > 0 { evaluated as f64 * 1e6 / done.prompt_us as f64 } else { 0.0 };
        let gen_tps = if done.gen_us > 0 && done.completion_tokens > 0 {
            done.completion_tokens as f64 * 1e6 / done.gen_us as f64
        } else {
            0.0
        };
        Self {
            load_ms: done.load_us as f64 / 1_000.0,
            prompt_tps,
            gen_tps,
            ttft_ms: done.load_us.saturating_add(done.prompt_us) as f64 / 1_000.0,
            prompt_tokens: done.prompt_tokens,
            completion_tokens: done.completion_tokens,
        }
    }

    /// Element-wise median across `runs`, or zeroes when empty.
    pub fn median_of(runs: &[RunMetrics]) -> Self {
        let med = |f: fn(&RunMetrics) -> f64| median(&runs.iter().map(f).collect::<Vec<_>>());
        Self {
            load_ms: med(|r| r.load_ms),
            prompt_tps: med(|r| r.prompt_tps),
            gen_tps: med(|r| r.gen_tps),
            ttft_ms: med(|r| r.ttft_ms),
            prompt_tokens: med(|r| r.prompt_tokens as f64).round() as usize,
            completion_tokens: med(|r| r.completion_tokens as f64).round() as usize,
        }
    }
}

/// Aggregated benchmark measurements for one runtime (lair or Ollama).
#[derive(Clone, Debug, Serialize)]
pub struct BenchSummary {
    pub runtime: String,
    pub model: String,
    pub backend: String,
    pub runs: Vec<RunMetrics>,
    pub median: RunMetrics,
    /// Load duration of the first run (cold load when the model was not already resident).
    pub cold_load_ms: f64,
}

impl BenchSummary {
    pub fn from_runs(
        runtime: impl Into<String>,
        model: impl Into<String>,
        backend: impl Into<String>,
        runs: Vec<RunMetrics>,
    ) -> Self {
        let cold_load_ms = runs.first().map_or(0.0, |r| r.load_ms);
        let median = RunMetrics::median_of(&runs);
        Self { runtime: runtime.into(), model: model.into(), backend: backend.into(), runs, median, cold_load_ms }
    }
}

/// Machine-readable report emitted by `--json` and rendered into the Markdown comparison table.
#[derive(Clone, Serialize)]
pub struct BenchReport {
    pub hardware: Hardware,
    pub prompt_tokens: usize,
    pub max_tokens: usize,
    pub runs: usize,
    pub lair: BenchSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ollama: Option<BenchSummary>,
}

/// Median of `values`, averaging the two middle elements for even lengths and ignoring non-finite values.
pub fn median(values: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 { sorted[mid] } else { (sorted[mid - 1] + sorted[mid]) / 2.0 }
}

/// Generates a fixed amount with the model as lair would run it, and again on the CPU alone when a GPU
/// took part, so both sides of the speed estimate get a measurement.
pub fn run(engine: Engine, id: &str, params: &Params, store: &Store) -> Result<()> {
    run_with_opts(engine, id, params, store, &BenchOpts::default())
}

/// Runs `opts.runs` deterministic generations on lair, updates the stored speed model, and optionally
/// benchmarks Ollama on the same prompt for a side-by-side Markdown or JSON report.
pub fn run_with_opts(mut engine: Engine, id: &str, params: &Params, store: &Store, opts: &BenchOpts) -> Result<()> {
    let runs = opts.runs.max(1);
    let hw = hw::hardware();

    // Only what this run measures is saved, over what is stored: a running server may be saving its own.
    let mut bench = Bench::default();
    let (lair_runs, loaded) = measure_runs(&engine, id, params, opts.max_tokens, runs, "as lair runs it")?;
    let reads = engine.info(id).map_or(loaded.size, |m| m.meta.read_per_token(loaded.size));
    let effective_backend = if loaded.gpu_layers == 0 { "cpu" } else { hw.backend };
    let lair_summary = BenchSummary::from_runs("lair", id, lair_backend_label(effective_backend, &loaded), lair_runs);
    bench.record(id, reads, loaded.offload(), lair_summary.median.gen_tps as f32);

    // Calibrate the CPU side too during normal local runs so speed estimates cover partial offloads.
    let cpu_summary = if loaded.offload() > 0.0 && !opts.json && opts.compare_ollama.is_none() {
        engine.set_tune(Tune { gpu_layers: Some(0), ..engine.tune() });
        // Kept under its own name: one sample per model would let the CPU run replace the GPU one.
        let (cpu_runs, cpu_loaded) = measure_runs(&engine, id, params, opts.max_tokens, 1, "on the CPU alone")?;
        let summary = BenchSummary::from_runs("lair", id, lair_backend_label("cpu", &cpu_loaded), cpu_runs);
        bench.record(&format!("{id} (cpu)"), reads, cpu_loaded.offload(), summary.median.gen_tps as f32);
        Some((summary, cpu_loaded))
    } else {
        None
    };

    bench.save(store)?;

    let ollama = match opts.compare_ollama.as_deref() {
        Some(base_url) => {
            let model = opts.ollama_model.as_deref().unwrap_or(id);
            // `net::client()` caps total request time at 20 s, which is too short for a cold model load.
            let http = net::download_client();
            let ollama_runs = block_on(async {
                let mut out = Vec::with_capacity(runs);
                for i in 0..runs {
                    if runs > 1 {
                        eprintln!("measuring {model} on Ollama ({}/{runs})…", i + 1);
                    } else {
                        eprintln!("measuring {model} on Ollama…");
                    }
                    out.push(query_ollama(&http, base_url, model, BENCH_PROMPT, opts.max_tokens).await?);
                }
                Ok::<_, anyhow::Error>(out)
            })??;
            Some(BenchSummary::from_runs(
                "ollama",
                model,
                format!("ollama ({})", base_url.trim_end_matches('/')),
                ollama_runs,
            ))
        }
        None => None,
    };

    let report = BenchReport {
        hardware: hw,
        prompt_tokens: lair_summary.median.prompt_tokens,
        max_tokens: opts.max_tokens,
        runs,
        lair: lair_summary,
        ollama,
    };

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.ollama.is_some() {
        println!("{}", render_markdown_table(&report));
    } else {
        print_human_summary(&report.lair, &loaded, runs, "as lair runs it");
        if let Some((cpu, cpu_loaded)) = &cpu_summary {
            print_human_summary(cpu, cpu_loaded, 1, "on the CPU alone");
        }
        println!("saved; lair now estimates other models' speed on this machine from this");
    }
    Ok(())
}

/// Runs `id` `runs` times with deterministic greedy decoding and returns per-run metrics plus the loaded state.
fn measure_runs(
    engine: &Engine,
    id: &str,
    params: &Params,
    max_tokens: usize,
    runs: usize,
    label: &str,
) -> Result<(Vec<RunMetrics>, LoadedInfo)> {
    let msgs = [Msg { role: "user".into(), content: BENCH_PROMPT.into(), ..Default::default() }];
    let p = Params { max_tokens, reasoning: Reasoning::Off, temperature: 0.0, ..params.clone() };
    let mut metrics = Vec::with_capacity(runs);
    for i in 0..runs {
        if runs > 1 {
            eprintln!("measuring {id} {label} ({}/{runs})…", i + 1);
        } else {
            eprintln!("measuring {id} {label}…");
        }
        let done = engine.generate(id, &msgs, &p, |_| true)?;
        metrics.push(RunMetrics::from_done(&done));
    }
    let loaded = engine.loaded().into_iter().find(|l| l.id == id).context("the model just ran")?;
    Ok((metrics, loaded))
}

fn lair_backend_label(backend: &str, loaded: &LoadedInfo) -> String {
    format!("lair · {backend} ({}/{} GPU, ctx {})", loaded.gpu_layers, loaded.layers, loaded.ctx)
}

fn print_human_summary(summary: &BenchSummary, loaded: &LoadedInfo, runs: usize, label: &str) {
    let run_note = if runs > 1 { format!(", median of {runs} runs") } else { String::new() };
    println!(
        "{} {label}: {:.1} tokens/s ({} of {} layers on the GPU, context {}, loaded in {:.1} s{run_note})",
        summary.model,
        summary.median.gen_tps,
        loaded.gpu_layers,
        loaded.layers,
        loaded.ctx,
        summary.cold_load_ms / 1_000.0
    );
}

/// Executes an async future whether called inside `tokio::task::block_in_place` or on a plain thread.
fn block_on<F: std::future::Future>(fut: F) -> Result<F::Output> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(handle.block_on(fut)),
        Err(_) => Ok(tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(fut)),
    }
}

#[derive(Debug, Default, Deserialize)]
struct OllamaChatResponse {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    load_duration: u64,
    #[serde(default)]
    prompt_eval_count: usize,
    #[serde(default)]
    prompt_eval_duration: u64,
    #[serde(default)]
    eval_count: usize,
    #[serde(default)]
    eval_duration: u64,
}

/// Parses an Ollama `/api/chat` (`stream: false`) JSON response into [`RunMetrics`].
pub fn parse_ollama_response(body: &Value) -> Result<RunMetrics> {
    let parsed: OllamaChatResponse =
        serde_json::from_value(body.clone()).context("unexpected Ollama /api/chat response shape")?;
    if let Some(err) = parsed.error {
        bail!("Ollama returned an error: {err}");
    }
    let prompt_tps = if parsed.prompt_eval_duration > 0 && parsed.prompt_eval_count > 0 {
        parsed.prompt_eval_count as f64 * 1e9 / parsed.prompt_eval_duration as f64
    } else {
        0.0
    };
    let gen_tps = if parsed.eval_duration > 0 && parsed.eval_count > 0 {
        parsed.eval_count as f64 * 1e9 / parsed.eval_duration as f64
    } else {
        0.0
    };
    Ok(RunMetrics {
        load_ms: parsed.load_duration as f64 / 1e6,
        prompt_tps,
        gen_tps,
        ttft_ms: parsed.load_duration.saturating_add(parsed.prompt_eval_duration) as f64 / 1e6,
        prompt_tokens: parsed.prompt_eval_count,
        completion_tokens: parsed.eval_count,
    })
}

/// Sends one non-streaming `/api/chat` request to Ollama and returns its parsed timing metrics.
pub async fn query_ollama(
    http: &reqwest::Client,
    base_url: &str,
    model: &str,
    prompt: &str,
    max_tokens: usize,
) -> Result<RunMetrics> {
    let url = format!("{}/api/chat", base_url.trim_end_matches('/'));
    let payload = json!({
        "model": model,
        "messages": [{ "role": "user", "content": prompt }],
        "stream": false,
        "options": {
            "temperature": 0.0,
            "num_predict": max_tokens,
        }
    });
    if !crate::egress::is_loopback(&url) {
        crate::egress::request(crate::egress::Kind::Web)?;
    }
    let resp = http
        .post(&url)
        .timeout(OLLAMA_TIMEOUT)
        .json(&payload)
        .send()
        .await
        .with_context(|| format!("could not reach Ollama at {url}; is `ollama serve` running?"))?;
    let status = resp.status();
    let text = resp.text().await.with_context(|| format!("failed reading response from Ollama at {url}"))?;
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_owned))
            .unwrap_or_else(|| text.trim().to_owned());
        bail!("Ollama at {url} returned {status}: {detail}");
    }
    let body: Value = serde_json::from_str(&text).with_context(|| format!("Ollama at {url} returned invalid JSON"))?;
    parse_ollama_response(&body)
}

/// Renders a side-by-side Markdown comparison table for `report`.
pub fn render_markdown_table(report: &BenchReport) -> String {
    let esc = |s: &str| s.replace('|', "\\|");
    let baseline = report.ollama.as_ref().map(|o| o.median.gen_tps).filter(|&tps| tps > 0.0);
    let speedup = |gen_tps: f64, is_baseline: bool| match baseline {
        Some(_) if is_baseline => "1.00×".to_owned(),
        Some(base) if gen_tps > 0.0 => format!("{:.2}×", gen_tps / base),
        _ => "—".to_owned(),
    };
    let row = |s: &BenchSummary, is_baseline: bool| {
        format!(
            "| {} | {} | {:.2} | {:.1} | {:.1} | {} |",
            esc(&s.model),
            esc(&s.backend),
            s.cold_load_ms / 1_000.0,
            s.median.prompt_tps,
            s.median.gen_tps,
            speedup(s.median.gen_tps, is_baseline),
        )
    };
    let mut lines = vec![
        "| Model | Backend/Config | Load (s) | Prompt (tok/s) | Gen (tok/s) | Speedup |".to_owned(),
        "| --- | --- | ---: | ---: | ---: | ---: |".to_owned(),
        row(&report.lair, false),
    ];
    if let Some(ollama) = &report.ollama {
        lines.push(row(ollama, true));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::http::StatusCode;
    use axum::routing::post;

    use super::*;
    use crate::generation::Finish;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn median_handles_empty_single_odd_even_and_non_finite() {
        assert_eq!(median(&[]), 0.0);
        assert_eq!(median(&[f64::NAN, f64::INFINITY]), 0.0);
        assert_eq!(median(&[42.5]), 42.5);
        assert_eq!(median(&[30.0, 10.0, 20.0]), 20.0);
        assert_eq!(median(&[40.0, 10.0, 30.0, 20.0]), 25.0);
        assert_eq!(median(&[f64::NAN, 10.0, 30.0, 20.0]), 20.0);
    }

    #[test]
    fn from_done_computes_timings_and_handles_cached_and_zero_durations() {
        let done = Done {
            prompt_tokens: 20,
            completion_tokens: 100,
            finish_reason: Finish::Length,
            cached_tokens: 0,
            load_us: 1_500_000,
            prompt_us: 50_000,
            gen_us: 2_000_000,
        };
        let m = RunMetrics::from_done(&done);
        assert!(approx(m.load_ms, 1500.0));
        assert!(approx(m.ttft_ms, 1550.0));
        assert!(approx(m.prompt_tps, 400.0));
        assert!(approx(m.gen_tps, 50.0));
        assert_eq!((m.prompt_tokens, m.completion_tokens), (20, 100));

        // When prefix tokens were reused from KV cache, only newly evaluated tokens count toward prompt_tps.
        let cached = Done { cached_tokens: 15, prompt_us: 10_000, ..done.clone() };
        assert!(approx(RunMetrics::from_done(&cached).prompt_tps, 500.0));

        // Zero durations never produce NaN or infinity.
        let zero = Done { prompt_us: 0, gen_us: 0, load_us: 0, ..done };
        let zm = RunMetrics::from_done(&zero);
        assert_eq!((zm.load_ms, zm.ttft_ms, zm.prompt_tps, zm.gen_tps), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn parse_ollama_response_converts_nanoseconds_and_handles_edge_cases() {
        let ok = json!({
            "model": "qwen3:8b",
            "done": true,
            "load_duration": 1_250_000_000_u64,
            "prompt_eval_count": 24,
            "prompt_eval_duration": 48_000_000_u64,
            "eval_count": 128,
            "eval_duration": 1_600_000_000_u64
        });
        let m = parse_ollama_response(&ok).unwrap();
        assert!(approx(m.load_ms, 1250.0));
        assert!(approx(m.ttft_ms, 1298.0));
        assert!(approx(m.prompt_tps, 500.0));
        assert!(approx(m.gen_tps, 80.0));
        assert_eq!((m.prompt_tokens, m.completion_tokens), (24, 128));

        // Zero durations and missing fields stay finite and default cleanly.
        let zeros = json!({
            "load_duration": 0,
            "prompt_eval_count": 10,
            "prompt_eval_duration": 0,
            "eval_count": 0,
            "eval_duration": 0
        });
        let zm = parse_ollama_response(&zeros).unwrap();
        assert_eq!((zm.load_ms, zm.ttft_ms, zm.prompt_tps, zm.gen_tps), (0.0, 0.0, 0.0, 0.0));

        let empty = parse_ollama_response(&json!({})).unwrap();
        assert_eq!(empty.prompt_tokens, 0);
        assert_eq!(empty.completion_tokens, 0);

        let err = parse_ollama_response(&json!({ "error": "model not found" })).unwrap_err();
        assert!(err.to_string().contains("model not found"), "{err}");
    }

    #[tokio::test]
    async fn query_ollama_posts_to_chat_and_propagates_errors() {
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log = seen.clone();
        let app = axum::Router::new().route(
            "/api/chat",
            post(move |Json(req): Json<Value>| {
                let log = log.clone();
                async move {
                    log.lock().unwrap().push(req.clone());
                    if req["model"] == "missing" {
                        return (
                            StatusCode::NOT_FOUND,
                            serde_json::to_string(&json!({ "error": "model 'missing' not found" })).unwrap(),
                        );
                    }
                    if req["model"] == "plain-err" {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "runner crashed".to_owned());
                    }
                    if req["model"] == "bad-json" {
                        return (StatusCode::OK, "not json".to_owned());
                    }
                    (
                        StatusCode::OK,
                        serde_json::to_string(&json!({
                            "model": req["model"],
                            "done": true,
                            "load_duration": 500_000_000_u64,
                            "prompt_eval_count": 16,
                            "prompt_eval_duration": 32_000_000_u64,
                            "eval_count": 96,
                            "eval_duration": 1_200_000_000_u64
                        }))
                        .unwrap(),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let http = net::client();
        let m = query_ollama(&http, &base, "qwen3:8b", BENCH_PROMPT, 96).await.unwrap();
        assert!(approx(m.load_ms, 500.0));
        assert!(approx(m.ttft_ms, 532.0));
        assert!(approx(m.prompt_tps, 500.0));
        assert!(approx(m.gen_tps, 80.0));
        assert_eq!((m.prompt_tokens, m.completion_tokens), (16, 96));

        let req = seen.lock().unwrap()[0].clone();
        assert_eq!(req["model"], "qwen3:8b");
        assert_eq!(req["stream"], false);
        assert_eq!(req["messages"][0]["role"], "user");
        assert_eq!(req["messages"][0]["content"], BENCH_PROMPT);
        assert_eq!(req["options"]["temperature"], 0.0);
        assert_eq!(req["options"]["num_predict"], 96);

        let err = query_ollama(&http, &base, "missing", BENCH_PROMPT, 96).await.unwrap_err();
        assert!(err.to_string().contains("model 'missing' not found"), "{err}");

        let plain = query_ollama(&http, &base, "plain-err", BENCH_PROMPT, 96).await.unwrap_err();
        assert!(plain.to_string().contains("runner crashed"), "{plain}");

        let bad = query_ollama(&http, &base, "bad-json", BENCH_PROMPT, 96).await.unwrap_err();
        assert!(bad.to_string().contains("invalid JSON"), "{bad}");
    }

    #[test]
    fn bench_opts_defaults_and_empty_summary_and_block_on_work() {
        let opts = BenchOpts::default();
        assert_eq!(opts.runs, 1);
        assert_eq!(opts.max_tokens, 96);
        assert!(!opts.json);
        assert!(opts.compare_ollama.is_none());
        assert!(opts.ollama_model.is_none());

        let empty = BenchSummary::from_runs("lair", "m", "lair · cpu", vec![]);
        assert_eq!(empty.cold_load_ms, 0.0);
        assert_eq!(empty.median.gen_tps, 0.0);
        assert_eq!(empty.median.completion_tokens, 0);

        let loaded = LoadedInfo {
            id: "m".into(),
            ctx: 32768,
            gpu_layers: 37,
            layers: 37,
            size: 0,
            busy: false,
            expires_in: None,
        };
        assert_eq!(lair_backend_label("vulkan", &loaded), "lair · vulkan (37/37 GPU, ctx 32768)");

        // Outside a tokio runtime, block_on runs a future on a fallback single-threaded runtime.
        assert_eq!(block_on(async { 42 }).unwrap(), 42);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn block_on_works_inside_block_in_place() {
        let out = tokio::task::block_in_place(|| block_on(async { 7 }).unwrap());
        assert_eq!(out, 7);
    }

    #[test]
    fn markdown_table_and_json_report_render_cleanly() {
        let run = |load_ms, prompt_tps, gen_tps| RunMetrics {
            load_ms,
            prompt_tps,
            gen_tps,
            ttft_ms: load_ms + 25.0,
            prompt_tokens: 18,
            completion_tokens: 128,
        };
        let lair = BenchSummary::from_runs(
            "lair",
            "qwen3:8b",
            "lair · vulkan (37/37 GPU, ctx 32768)",
            vec![run(1420.0, 500.0, 95.0), run(0.0, 520.0, 105.0), run(0.0, 510.0, 100.0)],
        );
        let ollama = BenchSummary::from_runs(
            "ollama",
            "qwen3:8b",
            "ollama (http://127.0.0.1:11434)",
            vec![run(1850.0, 450.0, 78.0), run(8.0, 460.0, 82.0), run(7.0, 455.0, 80.0)],
        );
        let report = BenchReport {
            hardware: Hardware { cpu: "Test CPU".into(), cores: 8, backend: "vulkan", ..Default::default() },
            prompt_tokens: 18,
            max_tokens: 128,
            runs: 3,
            lair: lair.clone(),
            ollama: Some(ollama),
        };

        let table = render_markdown_table(&report);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "| Model | Backend/Config | Load (s) | Prompt (tok/s) | Gen (tok/s) | Speedup |");
        assert_eq!(lines[2], "| qwen3:8b | lair · vulkan (37/37 GPU, ctx 32768) | 1.42 | 510.0 | 100.0 | 1.25× |");
        assert_eq!(lines[3], "| qwen3:8b | ollama (http://127.0.0.1:11434) | 1.85 | 455.0 | 80.0 | 1.00× |");

        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["hardware"]["backend"], "vulkan");
        assert_eq!(json["prompt_tokens"], 18);
        assert_eq!(json["max_tokens"], 128);
        assert_eq!(json["runs"], 3);
        assert_eq!(json["lair"]["runs"].as_array().unwrap().len(), 3);
        assert_eq!(json["lair"]["median"]["gen_tps"], 100.0);
        assert_eq!(json["ollama"]["median"]["gen_tps"], 80.0);

        // Single-runtime report omits `ollama` in JSON and prints `—` for speedup.
        let solo = BenchReport { ollama: None, ..report };
        let solo_table = render_markdown_table(&solo);
        assert_eq!(solo_table.lines().count(), 3);
        assert!(solo_table.ends_with("| — |"), "{solo_table}");
        assert!(serde_json::to_value(&solo).unwrap().get("ollama").is_none());

        // Zero baseline gen_tps never produces inf/NaN in the speedup column.
        let zero_ollama = BenchSummary::from_runs("ollama", "m|1", "ollama", vec![run(100.0, 0.0, 0.0)]);
        let zero_report = BenchReport { ollama: Some(zero_ollama), ..solo };
        let zero_table = render_markdown_table(&zero_report);
        assert!(zero_table.contains("m\\|1"), "pipes in cell values are escaped: {zero_table}");
        assert!(!zero_table.contains("inf") && !zero_table.contains("NaN"), "{zero_table}");
    }
}
