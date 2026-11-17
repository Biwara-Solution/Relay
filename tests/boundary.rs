//! Relay must not depend on any host application: it names no host-service crate
//! and no database or Redis crate in its manifest.

#[test]
fn manifest_names_no_service_crate() {
    let manifest = include_str!("../Cargo.toml");
    for forbidden in [
        "social-core",
        "social-api",
        "social-worker",
        "social-providers",
        "social-agent",
        "sqlx",
        "redis",
    ] {
        assert!(
            !manifest.contains(forbidden),
            "relay/Cargo.toml must not mention {forbidden}"
        );
    }
}

/// The text of the `[dependencies]` table (normal dependencies only).
fn dependencies_table(manifest: &str) -> String {
    let mut inside = false;
    let mut out = String::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == "[dependencies]";
            continue;
        }
        if inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[test]
fn normal_dependencies_hold_no_service_database_web_or_cloud_crate() {
    let table = dependencies_table(include_str!("../Cargo.toml"));
    assert!(
        table.contains("reqwest"),
        "the dependency table was not found"
    );
    for forbidden in ["social-", "sqlx", "redis", "axum", "aws-"] {
        assert!(
            !table.contains(forbidden),
            "[dependencies] of relay must not hold {forbidden}"
        );
    }
}
