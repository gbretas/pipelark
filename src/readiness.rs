//! Configuration hints only. Never initialize stores, acquire locks or contact services.
use serde_json::{Value, json};
use std::{env, net::SocketAddrV4, path::Path};

fn set(key: &str) -> bool {
    env::var_os(key).is_some()
}

fn private(path: &Path, directory: bool) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return false;
        }
    }
    path.is_absolute()
        && if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        }
}

fn origin(key: &str) -> bool {
    env::var(key).is_ok_and(|base| {
        url::Url::parse(&base)
            .is_ok_and(|url| url.scheme() == "https" && url.origin().ascii_serialization() == base)
    })
}

fn sign_in(role: &str, disabled: &str, local: bool) -> bool {
    let storage = match (
        env::var_os("PIPELARK_AUTH_DIR"),
        env::var_os("PIPELARK_AUTH_POSTGRES_FILE"),
    ) {
        (Some(dir), None) => {
            private(Path::new(&dir), true) && !Path::new(&dir).join("auth.sqlite3").is_symlink()
        }
        (None, Some(file)) => private(Path::new(&file), false),
        _ => false,
    };
    let mode = match disabled {
        "1" => role == "combined" && !set("PIPELARK_SCHEDULE_FILE"),
        "0" => role == "web" && set("PIPELARK_ACCESS_FILE"),
        _ => false,
    };
    storage
        && mode
        && local
        && env::var("PIPELARK_RUNTIME").unwrap_or_else(|_| "native".into()) == "native"
        && origin("PIPELARK_STUDIO_ORIGIN")
        && (!set("PIPELARK_MCP_ORIGIN") || origin("PIPELARK_MCP_ORIGIN"))
        && env::var("PIPELARK_AUTH_USERS")
            .is_ok_and(|users| users.split(',').all(|u| u.contains('@')))
        && env::var("PIPELARK_SMTP_FILE").is_ok_and(|file| private(Path::new(&file), false))
        && [
            "PIPELARK_MCP_WRITE",
            "PIPELARK_MCP_OPERATE",
            "PIPELARK_MCP_ADMIN",
        ]
        .iter()
        .all(|key| env::var(key).as_deref() != Ok("1"))
}

fn schedule_location(path: &Path) -> bool {
    cfg!(unix)
        && path
            .file_name()
            .is_some_and(|name| !name.to_string_lossy().starts_with(".pipelark-"))
        && path.parent().is_some_and(|dir| private(dir, true))
        && !path.is_symlink()
        && (matches!(path.try_exists(), Ok(false)) || private(path, false))
}

pub fn report() -> Value {
    let mut checks = Vec::new();
    // Keep all output static, including failures from parsers and filesystem checks.
    let mut add = |id: &'static str, status: &'static str, message: &'static str| {
        checks.push(json!({"id":id,"status":status,"message":message}));
    };
    let role = env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into());
    let split = matches!(role.as_str(), "web" | "scheduler");
    let bind = env::var("PIPELARK_BIND")
        .unwrap_or_else(|_| "127.0.0.1:7788".into())
        .parse::<SocketAddrV4>();
    let local = bind
        .as_ref()
        .is_ok_and(|addr| addr.ip() == &std::net::Ipv4Addr::LOCALHOST);
    let disabled = env::var("PIPELARK_DISABLE_RUNS").unwrap_or_default();
    let native = crate::auth::enabled();
    let access = set("PIPELARK_ACCESS_FILE");

    if !split && !matches!(role.as_str(), "combined" | "recovery") {
        add(
            "role",
            "block",
            "Choose combined, web, scheduler or recovery.",
        );
    } else if !local && !bind.is_ok_and(|addr| addr.ip().is_unspecified() && addr.port() == 7788) {
        add(
            "role",
            "block",
            "Check the Studio IPv4 bind address and port.",
        );
    } else {
        add(
            "role",
            "pass",
            "Controller role and bind settings are recognized.",
        );
    }

    if access && crate::access::load().is_err() {
        add(
            "auth",
            "block",
            "Check the access policy and grants for this environment.",
        );
    } else if native && !sign_in(&role, &disabled, local) {
        add(
            "auth",
            "block",
            "Check identity storage, SMTP, HTTPS origins, users, run mode and read-only MCP access.",
        );
    } else if !native
        && [
            "PIPELARK_AUTH_USERS",
            "PIPELARK_STUDIO_ORIGIN",
            "PIPELARK_MCP_ORIGIN",
            "PIPELARK_SMTP_FILE",
        ]
        .iter()
        .any(|key| set(key))
    {
        add(
            "auth",
            "block",
            "Choose an identity store or remove incomplete sign-in settings.",
        );
    } else if native || access {
        add(
            "auth",
            "pass",
            "Access controls are configured. Sign-in was not tested.",
        );
    } else if role == "scheduler" {
        add("auth", "pass", "The scheduler role has no HTTP listener.");
    } else if local {
        add(
            "auth",
            "warn",
            "No authentication. Keep Studio private to one trusted operator.",
        );
    } else {
        add(
            "auth",
            "block",
            "Unauthenticated Studio would listen on all interfaces. Restrict access before use.",
        );
    }

    let limit = env::var("PIPELARK_MAX_RUNS").unwrap_or_else(|_| "1".into());
    if !limit.parse::<u32>().is_ok_and(|n| (1..=64).contains(&n))
        || crate::runs::drain_limit().is_err()
    {
        add(
            "runs",
            "block",
            "Use 1 to 64 concurrent runs and 0 to 86400 drain seconds.",
        );
    } else if set("PIPELARK_DISABLE_RUNS") && !matches!(disabled.as_str(), "0" | "1") {
        add("runs", "block", "Set the run disable flag to 0 or 1.");
    } else if split && !crate::keys::enabled() && !set("PIPELARK_EXECUTORS") {
        add(
            "runs",
            "block",
            "Split roles require executor pools or managed SSH.",
        );
    } else if set("PIPELARK_EXECUTORS") && crate::executor::has_pool("").is_err() {
        add("runs", "block", "Check the executor pool configuration.");
    } else if role == "recovery" || disabled == "1" {
        add("runs", "warn", "Studio run starts are disabled.");
    } else {
        add(
            "runs",
            "pass",
            "Run limits are configured or use defaults. Workers were not tested.",
        );
    }

    let schedule = env::var_os("PIPELARK_SCHEDULE_FILE");
    let ha = env::var("PIPELARK_SCHEDULER_HA");
    if !matches!(ha.as_deref(), Err(env::VarError::NotPresent) | Ok("0"))
        && !(ha.as_deref() == Ok("1") && role == "scheduler")
    {
        add(
            "scheduling",
            "block",
            "Only the scheduler role supports high availability. Use 0 or 1.",
        );
    } else if schedule.is_none() && (split || set("PIPELARK_SCHEDULE_CLAIM_DIR")) {
        add(
            "scheduling",
            "block",
            "Split roles and durable claims require a schedule file.",
        );
    } else if schedule.is_none() {
        add("scheduling", "warn", "No schedule file configured.");
    } else if schedule
        .as_deref()
        .is_some_and(|file| !schedule_location(Path::new(file)))
        || env::var_os("PIPELARK_SCHEDULE_CLAIM_DIR")
            .is_some_and(|dir| !private(Path::new(&dir), true))
    {
        add(
            "scheduling",
            "block",
            "Check schedule and claim locations and private permissions.",
        );
    } else if role == "web" || role == "recovery" {
        add(
            "scheduling",
            "warn",
            "This role does not dispatch scheduled starts.",
        );
    } else {
        add(
            "scheduling",
            "pass",
            "Schedule storage is configured. Verify leadership and locking separately.",
        );
    }

    if let Some(file) = env::var_os("PIPELARK_ALERTS_FILE") {
        let path = Path::new(&file);
        if path.is_symlink() || !private(path, false) {
            add(
                "alerts",
                "block",
                "Use a private regular alerts file with an absolute location.",
            );
        } else {
            add(
                "alerts",
                "pass",
                "A private alerts file is present. Verify channels and delivery separately.",
            );
        }
    } else if set("PIPELARK_NOTIFY") {
        add(
            "alerts",
            "warn",
            "A notification command is configured. Built-in alerts are off.",
        );
    } else {
        add(
            "alerts",
            "warn",
            "No alerts or notification command configured.",
        );
    }

    if role == "recovery" {
        add(
            "recovery",
            "warn",
            "Recovery mode suppresses starts and sync. Review held work before promotion.",
        );
    } else if set("PIPELARK_PG_SERVICE") || set("PIPELARK_AUTH_POSTGRES_FILE") {
        add(
            "recovery",
            "warn",
            "Include PostgreSQL in a separate restore rehearsal. Backups were not verified.",
        );
    } else {
        add(
            "recovery",
            "warn",
            "Rehearse an offline restore of local state. Backups were not verified.",
        );
    }
    let blocked = checks.iter().any(|check| check["status"] == "block");
    json!({"checks": checks, "blocked": blocked})
}
