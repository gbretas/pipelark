use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Default, Serialize)]
struct Timing {
    samples: usize,
    total_ms: Option<u64>,
    mean_ms: Option<f64>,
    p50_ms: Option<u64>,
    p95_ms: Option<u64>,
    max_ms: Option<u64>,
}

fn summarize(mut times: Vec<u64>) -> Timing {
    let samples = times.len();
    if samples == 0 {
        return Timing::default();
    }
    times.sort_unstable();
    let total_ms = times.iter().copied().try_fold(0, u64::checked_add);
    let percentile = |p: usize| times[(samples * p).div_ceil(100) - 1];
    Timing {
        samples,
        total_ms,
        mean_ms: total_ms.map(|total| total as f64 / samples as f64),
        p50_ms: Some(percentile(50)),
        p95_ms: Some(percentile(95)),
        max_ms: times.last().copied(),
    }
}

#[derive(Serialize)]
struct Stage<'a> {
    block: &'a str,
    #[serde(flatten)]
    timing: Timing,
    share_pct: Option<f64>,
}

const MIN_BASELINE: usize = 5;

/// Compares each stage of the latest completed run with the median of earlier completed runs.
fn regressions<'a>(
    latest: Option<(&Value, Vec<(&'a str, u64)>)>,
    mut baseline: BTreeMap<&'a str, Vec<u64>>,
) -> Value {
    let Some((event, stages)) = latest else {
        return Value::Null;
    };
    let mut compared = 0_usize;
    let mut insufficient = Vec::new();
    let mut slower = Vec::new();
    for (block, ms) in stages {
        let timing = summarize(baseline.remove(block).unwrap_or_default());
        let Some(median) = timing.p50_ms.filter(|_| timing.samples >= MIN_BASELINE) else {
            insufficient.push(block);
            continue;
        };
        compared += 1;
        let increase_ms = ms.saturating_sub(median);
        // The absolute floor keeps millisecond jitter on fast blocks out of the report.
        if increase_ms >= 1_000 && ms as f64 >= median as f64 * 1.5 {
            slower.push(json!({
                "block": block, "latest_ms": ms, "increase_ms": increase_ms,
                "ratio": (median > 0).then(|| ms as f64 / median as f64), "baseline": timing
            }));
        }
    }
    slower.sort_by_key(|stage| std::cmp::Reverse(stage["increase_ms"].as_u64()));
    json!({
        "partition": event["partition"], "revision": event["revision"],
        "timestamp_ms": event["timestamp_ms"], "compared_blocks": compared,
        "insufficient_history": insufficient, "slower": slower
    })
}

const MIN_ANOMALY_SAMPLES: usize = 8;
const MAX_ANOMALY_RUNS: usize = 10;

/// Flags completed runs whose block time falls outside a robust range around the window median.
/// Expects newest-first timings with restored blocks already left out.
fn duration_anomalies(timings: BTreeMap<&str, Vec<(&Value, u64)>>) -> Value {
    let mut compared = 0_usize;
    let mut insufficient = Vec::new();
    let mut blocks = Vec::new();
    for (block, runs) in timings {
        let times = runs.iter().map(|(_, ms)| *ms).collect();
        let Some(median) = summarize(times)
            .p50_ms
            .filter(|_| runs.len() >= MIN_ANOMALY_SAMPLES)
        else {
            insufficient.push(block);
            continue;
        };
        compared += 1;
        let deviations = runs.iter().map(|(_, ms)| ms.abs_diff(median)).collect();
        let mad = summarize(deviations).p50_ms.unwrap_or_default();
        // 5.2 MAD is about 3.5 standard deviations. The floors absorb jitter on steady blocks.
        let tolerance = (mad.saturating_mul(26) / 5)
            .max(median.div_ceil(2))
            .max(1_000);
        let lower = median.saturating_sub(tolerance);
        let upper = median.saturating_add(tolerance);
        let (mut slow, mut fast) = (0_usize, 0_usize);
        let mut outliers = Vec::new();
        for (event, ms) in &runs {
            let direction = if *ms > upper {
                slow += 1;
                "slow"
            } else if *ms < lower {
                fast += 1;
                "fast"
            } else {
                continue;
            };
            if outliers.len() < MAX_ANOMALY_RUNS {
                outliers.push(json!({
                    "partition": event["partition"], "revision": event["revision"],
                    "timestamp_ms": event["timestamp_ms"], "duration_ms": ms, "direction": direction
                }));
            }
        }
        if !outliers.is_empty() {
            blocks.push(json!({
                "block": block, "samples": runs.len(), "median_ms": median,
                "lower_ms": lower, "upper_ms": upper, "slow": slow, "fast": fast, "runs": outliers
            }));
        }
    }
    blocks.sort_by_key(|block| std::cmp::Reverse(block["runs"][0]["timestamp_ms"].as_u64()));
    json!({
        "min_samples": MIN_ANOMALY_SAMPLES, "compared_blocks": compared,
        "insufficient_history": insufficient, "blocks": blocks
    })
}

#[derive(Serialize)]
struct FailurePattern<'a> {
    block: &'a str,
    error_kind: &'a str,
    runs: usize,
    /// Distinct lines, newest first. Edits can move the same error to another line.
    lines: Vec<u64>,
    latest_partition: &'a Value,
    latest_revision: &'a Value,
    latest_timestamp_ms: &'a Value,
    completed_since: usize,
}

/// Failed runs without a usable Python cause, grouped by the last recorded block.
#[derive(Serialize)]
struct OtherFailure<'a> {
    block: Option<&'a str>,
    quality_failed: bool,
    runs: usize,
    latest_partition: &'a Value,
    latest_revision: &'a Value,
    latest_timestamp_ms: &'a Value,
    completed_since: usize,
}

/// Maps each fixed label from FAILURE_KINDS in native.py to a first check. Other labels are ignored.
fn first_check(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "import" => "Check the dependencies installed on the worker",
        "memory" => "Check input volume and the worker memory limit",
        "file_not_found" | "permission" | "io" => {
            "Check files, paths and permissions on the worker"
        }
        "timeout" | "connection" => "Check the service this line calls and its network path",
        "key" | "index" | "attribute" | "type" | "value" | "encoding" | "arithmetic"
        | "assertion" => "Check the input data and schema this line expects",
        "exit" | "syntax" | "name" | "runtime" | "other" => "Check the code at this line",
        _ => return None,
    })
}

fn failure_cause(event: &Value) -> Option<(&str, &str, u64)> {
    let block = event["block"].as_str().filter(|id| !id.is_empty())?;
    let kind = event["error_kind"].as_str()?;
    first_check(kind)?;
    let line = event["error_line"].as_u64()?;
    (1..=u64::from(u32::MAX))
        .contains(&line)
        .then_some((block, kind, line))
}

fn since(completed: u64) -> String {
    match completed {
        0 => "No run has completed since.".to_owned(),
        1 => "1 run has completed since.".to_owned(),
        n => format!("{n} runs have completed since."),
    }
}

const MAX_FINDINGS: usize = 5;

/// Ranks findings using only the measurements already in the report.
fn doctor(report: &Value) -> Value {
    let items = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let run = |source: &Value, prefix: &str| {
        let field = |name: &str| source[format!("{prefix}{name}")].clone();
        json!({
            "partition": field("partition"), "revision": field("revision"),
            "timestamp_ms": field("timestamp_ms")
        })
    };
    let (mut high, mut medium, mut low) = (Vec::new(), Vec::new(), Vec::new());

    let mut failures = items(&report["failure_patterns"]);
    failures.extend(items(&report["other_failures"]));
    failures.sort_by_key(|f| std::cmp::Reverse(f["latest_timestamp_ms"].as_u64()));
    for failure in &failures {
        let runs = failure["runs"].as_u64().unwrap_or_default();
        let completed_since = failure["completed_since"].as_u64().unwrap_or_default();
        let count = format!("{runs} of {} failed runs", report["failed"]);
        let (code, diagnosis, action) = match (
            failure["block"].as_str(),
            failure["error_kind"].as_str(),
        ) {
            (Some(block), Some(kind)) => (
                "python_error",
                format!(
                    "{block} raised a Python {kind} error in {count}, most recently at line {}.",
                    failure["lines"][0]
                ),
                first_check(kind).unwrap_or_default(),
            ),
            (Some(block), None) if failure["quality_failed"] == true => (
                "quality_check",
                format!("The output of {block} failed a quality check in {count}."),
                "Find the failed rule in the worker log, then correct the data or the block",
            ),
            (Some(block), None) => (
                "unknown_failure",
                format!("No cause was captured in {count}. The last recorded block was {block}."),
                "Read the worker log, then check the block time limit and whether the worker was lost",
            ),
            (None, _) => (
                "startup_failure",
                format!("No block was recorded in {count}."),
                "Check worker startup, executor access and project settings in the controller log",
            ),
        };
        let (priority, group) = match (completed_since, runs) {
            (0, _) => ("high", &mut high),
            (_, 2..) => ("medium", &mut medium),
            _ => ("low", &mut low),
        };
        group.push(json!({
            "code": code, "priority": priority, "block": failure["block"],
            "line": failure["lines"][0], "runs": runs, "run": run(failure, "latest_"),
            "diagnosis": format!("{diagnosis} {}", since(completed_since)),
            "action": format!("{action}. Confirm that the worker stopped and check the destination before retrying.")
        }));
    }

    let regressions = &report["stage_regressions"];
    let slower = items(&regressions["slower"]);
    for stage in &slower {
        medium.push(json!({
            "code": "slower_block", "priority": "medium", "block": stage["block"],
            "line": null, "runs": 1, "run": run(regressions, ""),
            "diagnosis": format!(
                "{} took {} ms on the latest completed run against an earlier median of {} ms.",
                stage["block"].as_str().unwrap_or_default(),
                stage["latest_ms"],
                stage["baseline"]["p50_ms"]
            ),
            "action": "Compare revision, parameters, input volume, retries and destination load with an earlier run."
        }));
    }
    for item in items(&report["duration_anomalies"]["blocks"]) {
        // One slow run is weak evidence, and a regression already covers the latest one.
        if item["slow"].as_u64() < Some(2) || slower.iter().any(|s| s["block"] == item["block"]) {
            continue;
        }
        let example = items(&item["runs"])
            .iter()
            .find(|r| r["direction"] == "slow")
            .map(|r| run(r, ""));
        low.push(json!({
            "code": "slow_runs", "priority": "low", "block": item["block"],
            "line": null, "runs": item["slow"], "run": example,
            "diagnosis": format!(
                "{} exceeded its expected maximum of {} ms in {} of {} completed runs.",
                item["block"].as_str().unwrap_or_default(),
                item["upper_ms"],
                item["slow"],
                item["samples"]
            ),
            "action": "Compare input volume, retries and destination load in a slow run and a typical run."
        }));
    }
    if let Some(delayed) = report["delayed_runs"].as_u64().filter(|&n| n > 0) {
        let unit = if delayed == 1 { "run" } else { "runs" };
        low.push(json!({
            "code": "start_delay", "priority": "low", "block": null,
            "line": null, "runs": delayed, "run": null,
            "diagnosis": format!("Start delay exceeded run time in {delayed} scheduled {unit}."),
            "action": "Check scheduler downtime and available capacity."
        }));
    }
    let stage = &report["bottlenecks"][0];
    if report["bottlenecks"][1].is_object()
        && stage["samples"].as_u64() >= Some(MIN_BASELINE as u64)
        && stage["mean_ms"].as_f64() >= Some(1_000.0)
        && let Some(share) = stage["share_pct"].as_f64().filter(|&share| share >= 50.0)
    {
        low.push(json!({
            "code": "bottleneck", "priority": "low", "block": stage["block"],
            "line": null, "runs": stage["samples"], "run": null,
            "diagnosis": format!(
                "{} accounts for {share:.1}% of recorded stage time.",
                stage["block"].as_str().unwrap_or_default()
            ),
            "action": "Profile input handling and computation in this block."
        }));
    }

    let mut findings = [high, medium, low].concat();
    let omitted = findings.len().saturating_sub(MAX_FINDINGS);
    findings.truncate(MAX_FINDINGS);
    let status = if report["history_available"] != true {
        "unavailable"
    } else if report["runs"] == 0 {
        "no_runs"
    } else if findings.is_empty() {
        "clear"
    } else {
        "findings"
    };
    json!({"status": status, "findings": findings, "omitted": omitted})
}

fn estimate_cost(rate: Option<f64>, total_ms: Option<u64>, limitations: &mut Vec<&str>) -> Value {
    let Some(rate) = rate else {
        return Value::Null;
    };
    if !rate.is_finite() || rate < 0.0 {
        limitations.push("The hourly rate must be finite and nonnegative.");
        return Value::Null;
    }
    let Some(ms) = total_ms else {
        return Value::Null;
    };
    let estimate = ms as f64 / 3_600_000.0 * rate;
    if !estimate.is_finite() {
        limitations.push("The estimated cost exceeds the numeric range.");
        return Value::Null;
    }
    limitations.push("The estimate covers measured run time only. It excludes idle capacity and separate service charges.");
    json!({"hourly_rate": rate, "estimated_total": estimate})
}

/// The caller authorizes the pipeline and supplies its visible history window.
pub fn analyze(history: &Value, pipeline: &str, hourly_rate: Option<f64>) -> Value {
    let events = history.as_array().or_else(|| history["events"].as_array());
    let mut seen = HashSet::new();
    let (mut completed, mut failed, mut cancelled) = (0_usize, 0, 0);
    let mut durations = Vec::new();
    let mut delayed = 0_usize;
    let mut stages = BTreeMap::<&str, Vec<u64>>::new();
    let mut stage_ms = 0_u128;
    let mut runs_with_stages = 0_usize;
    let mut latest = None;
    let mut baseline = BTreeMap::<&str, Vec<u64>>::new();
    let mut timings = BTreeMap::<&str, Vec<(&Value, u64)>>::new();
    let mut cpu = Vec::new();
    let mut peak_rss_bytes = None;
    let mut before_samples = 0_usize;
    let mut failure_patterns = Vec::<FailurePattern>::new();
    let mut other_failures = Vec::<OtherFailure>::new();
    let mut failures_without_cause = 0_usize;

    for event in events.into_iter().flatten() {
        if event["pipeline"] != pipeline {
            continue;
        }
        let count = match event["state"].as_str() {
            Some("completed") => &mut completed,
            Some("failed") => &mut failed,
            Some("cancelled") => &mut cancelled,
            _ => continue,
        };
        if let Some(id) = event["partition"].as_str()
            && !seen.insert(id)
        {
            continue;
        }
        *count += 1;
        if event["state"] == "failed" {
            if let Some((block, error_kind, line)) = failure_cause(event) {
                if let Some(pattern) = failure_patterns
                    .iter_mut()
                    .find(|p| p.block == block && p.error_kind == error_kind)
                {
                    pattern.runs += 1;
                    if !pattern.lines.contains(&line) {
                        pattern.lines.push(line);
                    }
                } else {
                    failure_patterns.push(FailurePattern {
                        block,
                        error_kind,
                        runs: 1,
                        lines: vec![line],
                        latest_partition: &event["partition"],
                        latest_revision: &event["revision"],
                        latest_timestamp_ms: &event["timestamp_ms"],
                        // Events are newest first, so these runs finished after this failure.
                        completed_since: completed,
                    });
                }
            } else {
                failures_without_cause += 1;
                let block = event["block"].as_str().filter(|id| !id.is_empty());
                let quality_failed = event["quality_failed"] == true;
                if let Some(group) = other_failures
                    .iter_mut()
                    .find(|f| f.block == block && f.quality_failed == quality_failed)
                {
                    group.runs += 1;
                } else {
                    other_failures.push(OtherFailure {
                        block,
                        quality_failed,
                        runs: 1,
                        latest_partition: &event["partition"],
                        latest_revision: &event["revision"],
                        latest_timestamp_ms: &event["timestamp_ms"],
                        completed_since: completed,
                    });
                }
            }
        }
        if let Some(ms) = event["duration_ms"].as_u64() {
            durations.push(ms);
            if event["schedule_delay_ms"]
                .as_u64()
                .is_some_and(|delay| delay > ms)
            {
                delayed += 1;
            }
        }
        let usage = &event["worker_usage"];
        if let (Some(ms), Some(bytes), Some(phase @ ("before" | "after"))) = (
            usage["cpu_ms"].as_u64(),
            usage["peak_rss_bytes"].as_u64(),
            usage["phase"].as_str(),
        ) {
            cpu.push(ms);
            peak_rss_bytes = peak_rss_bytes.max(Some(bytes));
            before_samples += usize::from(phase == "before");
        }
        if let (Some(blocks), Some(times)) =
            (event["blocks"].as_array(), event["stage_ms"].as_array())
        {
            let mut timed = Vec::new();
            for (block, time) in blocks.iter().zip(times) {
                if let (Some(id), Some(ms)) = (block.as_str(), time.as_u64())
                    && !id.is_empty()
                {
                    stages.entry(id).or_default().push(ms);
                    stage_ms += u128::from(ms);
                    timed.push((id, ms));
                }
            }
            runs_with_stages += usize::from(!timed.is_empty());
            if event["state"] == "completed" && !timed.is_empty() {
                for &(id, ms) in &timed {
                    let runs = timings.entry(id).or_default();
                    // Restored blocks are recorded as zero and did not run.
                    if ms > 0 {
                        runs.push((event, ms));
                    }
                }
                if latest.is_none() {
                    latest = Some((event, timed));
                } else {
                    for (id, ms) in timed {
                        baseline.entry(id).or_default().push(ms);
                    }
                }
            }
        }
    }

    let runs = completed + failed + cancelled;
    let duration = summarize(durations);
    let mut bottlenecks = Vec::new();
    for (block, times) in stages {
        let timing = summarize(times);
        let share_pct = timing
            .total_ms
            .filter(|_| stage_ms > 0)
            .map(|ms| 100.0 * ms as f64 / stage_ms as f64);
        bottlenecks.push(Stage {
            block,
            timing,
            share_pct,
        });
    }
    bottlenecks.sort_by_key(|stage| std::cmp::Reverse(stage.timing.total_ms));
    // The stable sort keeps the most recent pattern first when counts match.
    failure_patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.runs));

    let mut suggestions = Vec::new();
    let mut limitations =
        vec!["Only visible terminal runs are included. The history window can span revisions."];
    if events.is_none() {
        limitations.push("History is unavailable.");
    } else if runs == 0 {
        limitations.push("No terminal runs for this pipeline in the visible window.");
    }
    if duration.samples < runs {
        limitations.push("Some runs have no duration. Timing and cost cover only measured runs.");
    }
    if runs_with_stages < runs {
        limitations.push("Some runs have no recorded stage timings.");
    }
    if cpu.len() < runs {
        limitations.push("Some runs have no worker sample.");
    }
    if !cpu.is_empty() {
        limitations.push("Worker checkpoints cover the Python process only. CPU and memory cannot be attributed to blocks.");
    }
    if failed + cancelled > 0 {
        limitations.push("Failed and cancelled runs can include a partial final stage.");
        suggestions.push(
            "Check the worker and destination for incomplete runs before retrying writes."
                .to_owned(),
        );
    }
    for pattern in failure_patterns.iter().filter(|p| p.runs > 1).take(3) {
        let since = since(pattern.completed_since as u64);
        suggestions.push(format!(
            "{} failed with a Python {} error in {} of {failed} failed runs, most recently at line {}. {since} {}.",
            pattern.block,
            pattern.error_kind,
            pattern.runs,
            pattern.lines[0],
            first_check(pattern.error_kind).unwrap_or_default()
        ));
    }
    if delayed > 0 {
        let unit = if delayed == 1 { "run" } else { "runs" };
        suggestions.push(format!(
            "Start delay exceeded run time in {delayed} scheduled {unit}. Check scheduler downtime and available capacity."
        ));
    }
    if let Some(first) = bottlenecks.first()
        && let Some(share) = first.share_pct
    {
        suggestions.push(format!(
            "Profile input handling and computation in {}. It accounts for {share:.1}% of recorded stage time.",
            first.block
        ));
    }

    let stage_regressions = regressions(latest, baseline);
    if let Some(stage) = stage_regressions["slower"].get(0) {
        suggestions.push(format!(
            "Compare revision, parameters, input volume, retries and destination load for {}. Its latest completed run took {} ms against an earlier median of {} ms.",
            stage["block"].as_str().unwrap_or_default(),
            stage["latest_ms"],
            stage["baseline"]["p50_ms"]
        ));
    }
    if stage_regressions["insufficient_history"]
        .as_array()
        .is_some_and(|blocks| !blocks.is_empty())
    {
        limitations.push("Some blocks have fewer than 5 earlier completed timings, so their duration was not compared.");
    }

    let cost = estimate_cost(hourly_rate, duration.total_ms, &mut limitations);
    let mut report = json!({
        "pipeline": pipeline, "history_available": events.is_some(),
        "runs": runs, "completed": completed, "failed": failed, "cancelled": cancelled,
        "duration": duration, "runs_with_stages": runs_with_stages, "bottlenecks": bottlenecks,
        "stage_regressions": stage_regressions,
        "duration_anomalies": duration_anomalies(timings),
        "failure_patterns": failure_patterns, "failures_without_cause": failures_without_cause,
        "other_failures": other_failures, "delayed_runs": delayed,
        "worker_usage": {"cpu": summarize(cpu), "peak_rss_bytes": peak_rss_bytes, "before_samples": before_samples},
        "cost": cost, "suggestions": suggestions, "limitations": limitations
    });
    let doctor = doctor(&report);
    report["doctor"] = doctor;
    report
}
