use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

const HOUR_MS: f64 = 3_600_000.0;
const DAY_MS: f64 = 86_400_000.0;

/// The caller authorizes the pipeline and supplies its visible history window, newest first.
pub fn analyze(history: &Value, id: &str, hourly_rate: Option<f64>) -> Value {
    let report = crate::inspector::analyze(history, id, hourly_rate);
    let events = history.as_array().or_else(|| history["events"].as_array());
    let mut seen = HashSet::new();
    let (mut failed_ms, mut cancelled_ms, mut extra_attempts) = (0_u64, 0_u64, 0_u64);
    let mut stopped_at = BTreeMap::<&str, u64>::new();
    let mut starts = Vec::new();
    let (mut cpu_ms, mut cpu_run_ms, mut cpu_runs) = (0_u64, 0_u64, 0_u64);

    // Select the same runs as the inspector: the newest terminal event of each partition.
    for event in events.into_iter().flatten() {
        if event["pipeline"] != id {
            continue;
        }
        let Some(state @ ("completed" | "failed" | "cancelled")) = event["state"].as_str() else {
            continue;
        };
        if let Some(partition) = event["partition"].as_str()
            && !seen.insert(partition)
        {
            continue;
        }
        let stages = event["stage_ms"].as_array().map_or(0, Vec::len) as u64;
        if stages > 0 {
            let attempts = event["attempts"].as_u64().unwrap_or(0);
            extra_attempts = extra_attempts.saturating_add(attempts.saturating_sub(stages));
        }
        if state == "failed"
            && let Some(block) = event["block"].as_str()
        {
            *stopped_at.entry(block).or_default() += 1;
        }
        let Some(ms) = event["duration_ms"].as_u64() else {
            continue;
        };
        if let Some(at) = event["started_ms"]
            .as_u64()
            .or_else(|| event["timestamp_ms"].as_u64())
        {
            starts.push(at);
        }
        let usage = &event["worker_usage"];
        match state {
            "failed" => failed_ms = failed_ms.saturating_add(ms),
            "cancelled" => cancelled_ms = cancelled_ms.saturating_add(ms),
            _ => {
                if usage["phase"] == "after"
                    && let Some(cpu) = usage["cpu_ms"].as_u64()
                {
                    cpu_ms = cpu_ms.saturating_add(cpu);
                    cpu_run_ms = cpu_run_ms.saturating_add(ms);
                    cpu_runs += 1;
                }
            }
        }
    }

    // The inspector returns a cost only for a valid rate and a measured total.
    let rate = report["cost"]["hourly_rate"].as_f64();
    let price = |ms: f64| rate.map(|rate| ms / HOUR_MS * rate);
    let percent = |part: u64, whole: u64| (whole > 0).then(|| 100.0 * part as f64 / whole as f64);
    let total_ms = report["duration"]["total_ms"].as_u64();
    let mean_ms = report["duration"]["mean_ms"].as_f64();
    let failed_pct = total_ms.and_then(|total| percent(failed_ms, total));
    let cpu_pct = percent(cpu_ms, cpu_run_ms);

    let first = starts.iter().min().copied().unwrap_or(0);
    let last = starts.iter().max().copied().unwrap_or(0);
    let span_days = (last - first) as f64 / DAY_MS;
    // N starts cover N - 1 intervals. Counting all N would overstate a short window.
    let runs_30d = (starts.len() >= 3 && span_days >= 1.0)
        .then(|| (starts.len() - 1) as f64 / span_days * 30.0);

    let mut suggestions = Vec::new();
    let failed = report["failed"].as_u64().unwrap_or(0);
    if let Some((block, count)) = stopped_at.iter().max_by_key(|(_, count)| **count) {
        suggestions.push(format!(
            "Investigate failures in {block} first. It was the last attempted block in {count} of {failed} failed runs."
        ));
    }
    if extra_attempts > 0 {
        suggestions.push(format!(
            "Review retry causes. Visible runs recorded at least {extra_attempts} extra block attempts. Their time is included in stage totals."
        ));
    }
    if let Some(stage) = report["bottlenecks"].get(0)
        && let (Some(block), Some(share)) = (stage["block"].as_str(), stage["share_pct"].as_f64())
    {
        suggestions.push(format!(
            "Start optimizing with {block}. It accounts for {share:.1}% of recorded stage time."
        ));
    }
    if cpu_runs >= 3
        && let Some(pct) = cpu_pct.filter(|pct| *pct < 25.0)
    {
        suggestions.push(format!(
            "Check time spent waiting on databases, networks and subprocesses before paying for more CPU. Python used CPU for {pct:.1}% of run time in {cpu_runs} completed runs."
        ));
    }
    if let Some(bytes) = report["worker_usage"]["peak_rss_bytes"].as_u64() {
        suggestions.push(format!(
            "Compare the {:.1} MiB peak with the worker memory limit before changing its size. Keep room for subprocesses.",
            bytes as f64 / 1_048_576.0
        ));
    }

    let mut limitations = report["limitations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if hourly_rate.is_none() {
        limitations.push("Supply an hourly rate to estimate cost.".into());
    }
    if failed_ms > 0 {
        limitations.push(
            "Failed-run time includes blocks that finished before the failure. Their writes can still be useful."
                .into(),
        );
    }
    if rate.is_some() {
        limitations.push(
            "Stage estimates exclude worker startup and other time between stages, so they can add up to less than the run estimate."
                .into(),
        );
        limitations.push(if runs_30d.is_some() {
            "The 30-day projection assumes the pace and mean duration of the visible runs continue. Backfills and schedule changes distort it.".into()
        } else {
            "A 30-day projection needs at least three measured runs spanning one day.".into()
        });
    }

    let stages: Vec<_> = report["bottlenecks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|stage| {
            let block = stage["block"].as_str().unwrap_or_default();
            json!({
                "block": block, "samples": stage["samples"], "total_ms": stage["total_ms"],
                "mean_ms": stage["mean_ms"], "share_pct": stage["share_pct"],
                "failed_runs": stopped_at.get(block).copied().unwrap_or(0),
                "estimated_cost": stage["total_ms"].as_f64().and_then(price)
            })
        })
        .collect();
    let estimated = rate.map(|rate| {
        json!({
            "hourly_rate": rate,
            "total": report["cost"]["estimated_total"],
            "mean_run": mean_ms.and_then(price),
            "failed_runs": price(failed_ms as f64),
            "cancelled_runs": price(cancelled_ms as f64),
            "projection_30d": runs_30d.map(|runs| json!({
                "runs": runs, "cost": mean_ms.and_then(price).map(|cost| cost * runs),
                "sample_runs": starts.len(), "span_days": span_days
            }))
        })
    });
    json!({
        "pipeline": id, "history_available": report["history_available"],
        "runs": report["runs"], "completed": report["completed"],
        "failed": report["failed"], "cancelled": report["cancelled"],
        "measured": {
            "duration": report["duration"],
            "failed_ms": failed_ms, "failed_pct": failed_pct, "cancelled_ms": cancelled_ms,
            "extra_attempts": extra_attempts,
            "worker_usage": report["worker_usage"],
            "cpu_pct": cpu_pct, "cpu_pct_runs": cpu_runs
        },
        "estimated": estimated, "stages": stages,
        "suggestions": suggestions, "limitations": limitations
    })
}
