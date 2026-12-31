use crate::{Project, access::Access, runs::Runs};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde_json::Value;

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub block: Option<String>,
    pub at: Option<String>,
    pub hourly_rate: Option<f64>,
}

pub async fn read(
    project: &Project,
    id: &str,
    report: &str,
    access: Option<&Access>,
    options: Options,
) -> Result<Value> {
    ensure!(access.is_none_or(|a| a.allows(id, "view")), "Access denied");
    ensure!(
        options
            .hourly_rate
            .is_none_or(|n| matches!(report, "inspector" | "costs") && n.is_finite() && n >= 0.),
        "Expected a non-negative hourly rate for inspector or costs"
    );
    ensure!(
        report == "snapshot" || (options.block.is_none() && options.at.is_none()),
        "Only snapshot accepts block and at"
    );
    match report {
        "dry-run" => {
            let revision = project.plan_revision(id).await?;
            crate::dry_run::simulate(&revision.project, id)
        }
        "lineage" => {
            let revision = project.plan_revision(id).await?;
            crate::lineage::analyze(&revision.project, id)
        }
        "inspector" | "costs" => {
            let mut history = crate::storage::recent_for(&project.root, &[id.to_owned()]).await?;
            if let Some(a) = access {
                crate::studio::scope(&mut history, a);
            }
            if report == "costs" {
                return Ok(crate::costs::analyze(&history, id, options.hourly_rate));
            }
            Ok(crate::inspector::analyze(&history, id, options.hourly_rate))
        }
        "revisions" => crate::source::pipeline_history(project, id).await,
        "snapshot" => {
            ensure!(access.is_none_or(|a| a.allows(id, "edit")), "Access denied");
            crate::source::block_at(
                project,
                id,
                options.block.as_deref().context("Expected block")?,
                options.at.as_deref().context("Expected at")?,
            )
            .await
        }
        _ => anyhow::bail!("Unknown report"),
    }
}

pub async fn http(
    State((project, _)): State<(Project, Runs)>,
    Path((id, report)): Path<(String, String)>,
    access: Option<Extension<Access>>,
    Query(options): Query<Options>,
) -> Result<Json<Value>, StatusCode> {
    read(&project, &id, &report, access.as_deref(), options)
        .await
        .map(Json)
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)
}
