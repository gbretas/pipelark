use anyhow::{Context, Result, anyhow, ensure};
use axum::http::{HeaderMap, header};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    env, fs,
    path::Path,
    sync::Arc,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    groups: HashMap<String, Group>,
    teams: HashMap<String, Team>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    pipelines: Vec<String>,
    #[serde(default)]
    recipients: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Team {
    #[serde(default)]
    tokens_sha256: Vec<String>,
    #[serde(default)]
    users: Vec<String>,
    grants: Vec<Grant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    environment: String,
    group: String,
    actions: Vec<String>,
}

#[derive(Clone)]
pub struct Policy(Arc<HashMap<String, Access>>);

#[derive(Clone)]
pub struct Access {
    pipelines: Arc<HashMap<String, Permissions>>,
    read_only: bool,
}

#[derive(Default)]
struct Permissions {
    actions: HashSet<String>,
    groups: BTreeSet<String>,
    recipients: BTreeSet<String>,
}

pub fn load() -> Result<Option<Policy>> {
    let Some(file) = env::var_os("PIPELARK_ACCESS_FILE") else {
        return Ok(None);
    };
    let path = Path::new(&file);
    ensure!(
        path.is_absolute(),
        "Set PIPELARK_ACCESS_FILE to an absolute path"
    );
    let resolved = path
        .canonicalize()
        .context("Cannot resolve PIPELARK_ACCESS_FILE")?;
    ensure!(
        resolved.is_file()
            && !path.ancestors().chain(resolved.ancestors()).any(|dir| {
                dir.join("metadata.yaml").is_file() && dir.join("pipelines").is_dir()
            }),
        "Keep PIPELARK_ACCESS_FILE in a regular file outside the pipeline project"
    );
    let environment = env::var("PIPELARK_ENVIRONMENT").context("Set PIPELARK_ENVIRONMENT")?;
    ensure!(!environment.trim().is_empty(), "Set PIPELARK_ENVIRONMENT");
    let yaml = fs::read_to_string(resolved).context("Cannot read PIPELARK_ACCESS_FILE")?;
    // YAML mappings reject duplicate keys before conversion to HashMap.
    let config = serde_yaml_ng::from_str(&yaml)
        .and_then(serde_yaml_ng::from_value)
        .map_err(|_| {
            anyhow!("Invalid PIPELARK_ACCESS_FILE. Check the schema and duplicate keys.")
        })?;
    policy_for(config, &environment).map(Some)
}

fn policy_for(config: Config, environment: &str) -> Result<Policy> {
    for (name, group) in &config.groups {
        ensure!(
            !name.trim().is_empty()
                && !group.pipelines.is_empty()
                && group.pipelines.iter().all(|id| {
                    !id.is_empty() && id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c))
                }),
            "Expected a named group with explicit pipeline IDs"
        );
        ensure!(
            group
                .recipients
                .iter()
                .all(|r| !r.trim().is_empty() && !r.chars().any(char::is_control)),
            "Invalid group recipient"
        );
    }

    let native = crate::auth::enabled();
    let mut principals = HashMap::new();
    for (name, team) in config.teams {
        ensure!(!name.trim().is_empty(), "Expected a named team");
        if native {
            ensure!(
                team.tokens_sha256.is_empty() && !team.users.is_empty(),
                "Native sign-in requires users instead of team token hashes"
            );
        } else {
            ensure!(
                team.users.is_empty() && !team.tokens_sha256.is_empty(),
                "Expected team token hashes. Email grants require native sign-in"
            );
        }
        let mut pipelines = HashMap::<String, Permissions>::new();
        for grant in team.grants {
            let group = config
                .groups
                .get(&grant.group)
                .context("Unknown group in access grant")?;
            ensure!(
                !grant.environment.trim().is_empty()
                    && !grant.actions.is_empty()
                    && grant.actions.iter().all(|a| matches!(
                        a.as_str(),
                        "view" | "edit" | "run" | "create" | "schedule" | "publish"
                    )),
                "Each grant needs an environment and actions from view, edit, run, create, schedule, publish"
            );
            if grant.environment != environment {
                continue;
            }
            for id in &group.pipelines {
                let permissions = pipelines.entry(id.clone()).or_default();
                permissions.actions.extend(grant.actions.iter().cloned());
                permissions.groups.insert(grant.group.clone());
                permissions
                    .recipients
                    .extend(group.recipients.iter().cloned());
            }
        }
        let access = Access {
            pipelines: Arc::new(pipelines),
            read_only: false,
        };
        for user in team.users {
            ensure!(
                user.contains('@') && !user.chars().any(char::is_whitespace),
                "Expected an email address in team users"
            );
            ensure!(
                principals
                    .insert(user.to_ascii_lowercase(), access.clone())
                    .is_none(),
                "Duplicate team user"
            );
        }
        for digest in team.tokens_sha256 {
            ensure!(
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
                "Expected a SHA-256 token digest in hexadecimal"
            );
            ensure!(
                principals
                    .insert(digest.to_ascii_lowercase(), access.clone())
                    .is_none(),
                "Duplicate access token digest"
            );
        }
    }
    principals.retain(|_, access| !access.pipelines.is_empty());
    ensure!(
        !principals.is_empty(),
        "No access grants for PIPELARK_ENVIRONMENT"
    );
    Ok(Policy(Arc::new(principals)))
}

impl Policy {
    pub fn user(&self, email: &str, read_only: bool) -> Option<Access> {
        let mut access = self.0.get(&email.to_ascii_lowercase())?.clone();
        access.read_only = read_only;
        Some(access)
    }

    pub fn authorize(&self, headers: &HeaderMap) -> Option<Access> {
        self.0.get(&self.digest(headers)?).cloned()
    }

    /// Digest of the presented token, only when the policy lists it.
    pub fn digest(&self, headers: &HeaderMap) -> Option<String> {
        let mut token = None;
        for value in headers.get_all(header::AUTHORIZATION) {
            let (scheme, value) = value.to_str().ok()?.split_once(' ')?;
            if !scheme.eq_ignore_ascii_case("Bearer")
                || token.replace(value.trim_start_matches(' ')).is_some()
            {
                return None;
            }
        }
        for value in headers.get_all(header::COOKIE) {
            let cookies = value.to_str().ok()?;
            if cookies.contains(',') {
                return None;
            }
            for pair in cookies.split(';') {
                let (name, value) = pair.trim_start().split_once('=')?;
                if name.trim_end() != name
                    || (name == "pipelark_access" && token.replace(value).is_some())
                {
                    return None;
                }
            }
        }
        let token = token?;
        let data = token.trim_end_matches('=');
        if data.len() < 32
            || !data
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
        {
            return None;
        }
        let digest = format!("{:x}", Sha256::digest(token.as_bytes()));
        self.0.contains_key(&digest).then_some(digest)
    }
}

impl Access {
    pub fn visible_pipelines(&self) -> Vec<String> {
        self.pipelines
            .keys()
            .filter(|id| self.allows(id, "view"))
            .cloned()
            .collect()
    }

    pub fn can_create(&self) -> bool {
        !self.read_only
            && self
                .pipelines
                .values()
                .any(|p| p.actions.contains("create"))
    }

    pub fn allows(&self, pipeline: &str, action: &str) -> bool {
        (!self.read_only || action == "view")
            && self
                .pipelines
                .get(pipeline)
                .is_some_and(|p| p.actions.contains(action))
    }

    pub fn recipients(&self, pipeline: &str) -> Vec<String> {
        self.pipelines
            .get(pipeline)
            .into_iter()
            .flat_map(|p| p.recipients.iter().cloned())
            .collect()
    }

    pub fn groups(&self, pipeline: &str) -> Vec<String> {
        self.pipelines
            .get(pipeline)
            .into_iter()
            .flat_map(|p| p.groups.iter().cloned())
            .collect()
    }
}
