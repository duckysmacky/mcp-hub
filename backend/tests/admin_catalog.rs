use std::{os::unix::fs::PermissionsExt, path::Path};

use common::{TestApp, config_raw, fake_mcp_path, state_with};
use mcp_hub::{
    catalog::{Catalog, lock::CatalogLock},
    config::{Settings, SignupMode},
};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

mod common;

const PASSWORD: &str = "correct horse battery";

/// A fake bun script that writes a deterministic bun.lock on `--lockfile-only`
/// and creates a runnable entry script on `--frozen-lockfile`.
fn write_fake_bun(path: &Path) {
    std::fs::write(
        path,
        format!(
            r#"#!/bin/sh
case "$*" in
  *--lockfile-only*)
    printf 'locked-tree-for-%s\n' "$(cat package.json)" > bun.lock
    ;;
  *--frozen-lockfile*)
    pkg="$(sed -n 's/.*"dependencies":{{"\([^"]*\)".*/\1/p' package.json)"
    mkdir -p "node_modules/$pkg"
    echo '{{"bin":"cli.js"}}' > "node_modules/$pkg/package.json"
    printf '#!/bin/sh\nexec {} "$@"\n' > "node_modules/$pkg/cli.js"
    chmod +x "node_modules/$pkg/cli.js"
    ;;
  *)
    exec {} "$@"
    ;;
esac
"#,
            fake_mcp_path().display(),
            fake_mcp_path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[sqlx::test]
async fn admin_can_crud_catalog_servers_and_generate_lockfile(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("config");
    let packages_dir = dir.path().join("packages");
    let scratch_dir = dir.path().join("scratch");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(&packages_dir).unwrap();
    std::fs::create_dir_all(&scratch_dir).unwrap();

    let fake_bun = dir.path().join("fake-bun.sh");
    write_fake_bun(&fake_bun);

    let catalog_path = config_dir.join("catalog.toml");
    let lock_path = CatalogLock::path_for(&catalog_path);

    let mut settings = Settings::default();
    settings.server.signup = SignupMode::Enabled;
    settings.admin.first_user_setup = true;
    settings.paths.catalog = catalog_path.clone();
    settings.paths.packages = packages_dir.clone();
    settings.paths.scratch = scratch_dir;
    settings.runtimes.bun = fake_bun;

    let app = TestApp::serve(state_with(
        pool,
        config_raw(settings, config_dir.join("settings.toml")),
        "",
    ))
    .await;

    assert_eq!(
        app.signup("alice", PASSWORD).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        app.signup("bob", PASSWORD).await.status(),
        StatusCode::CREATED
    );
    let alice = app.login("alice", PASSWORD).await;
    let bob = app.login("bob", PASSWORD).await;

    // Non-admin is refused.
    assert_eq!(
        app.get("/api/admin/catalog", Some(&bob)).await.status(),
        StatusCode::FORBIDDEN
    );

    // Admin sees empty writable catalog.
    let initial: Value = app
        .get("/api/admin/catalog", Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(initial["writable"], true);
    assert_eq!(initial["servers"], json!([]));

    // Add a server with conflicting env vars and enum type.
    let new_server = json!({
        "id": "demo",
        "enabled": true,
        "mode": "stdio",
        "runtime": "bun",
        "package": "demo-mcp@1.0.0",
        "bin_args": ["--verbose"],
        "env": [
            {
                "name": "API_TOKEN",
                "description": "Token",
                "type": "string",
                "secret": true,
                "required": true,
                "conflicts": ["API_USER"]
            },
            {
                "name": "API_USER",
                "description": "User",
                "type": "string",
                "secret": false,
                "required": true,
                "conflicts": ["API_TOKEN"]
            },
            {
                "name": "MODE",
                "description": "Preset",
                "type": "enum",
                "enum_values": ["read", "write"],
                "secret": false,
                "required": false
            }
        ]
    });
    let created = app
        .post("/api/admin/catalog/servers", Some(&alice), new_server)
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_body: Value = created.json().await.unwrap();
    assert_eq!(created_body["id"], "demo");
    assert_eq!(created_body["locked"], true);

    // Both catalog.toml and catalog.lock were written and verify cleanly!
    let on_disk_catalog = Catalog::load(&catalog_path).unwrap();
    let on_disk_lock = CatalogLock::load_verified(&on_disk_catalog, &lock_path).unwrap();
    assert!(on_disk_lock.get("demo").is_some());

    // Duplicate server id is rejected with 409.
    let dup = app
        .post(
            "/api/admin/catalog/servers",
            Some(&alice),
            json!({
                "id": "demo",
                "enabled": true,
                "mode": "stdio",
                "runtime": "bun",
                "package": "demo-mcp@1.0.0"
            }),
        )
        .await;
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    // Regular user bob sees the new server in /api/catalog and creates an instance.
    let user_catalog: Vec<Value> = app
        .get("/api/catalog", Some(&bob))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(user_catalog.len(), 1);
    assert_eq!(user_catalog[0]["id"], "demo");

    let bob_inst: Value = app
        .post(
            "/api/instances",
            Some(&bob),
            json!({ "server_id": "demo", "slug": "my-demo" }),
        )
        .await
        .json()
        .await
        .unwrap();
    let bob_inst_id = bob_inst["id"].as_i64().unwrap();

    // Update the server: bump package version and disable it.
    let updated = app
        .send_json(
            Method::PUT,
            "/api/admin/catalog/servers/demo",
            Some(&alice),
            json!({
                "enabled": false,
                "mode": "stdio",
                "runtime": "bun",
                "package": "demo-mcp@1.1.0",
                "bin_args": [],
                "env": []
            }),
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated_body: Value = updated.json().await.unwrap();
    assert_eq!(updated_body["enabled"], false);
    assert_eq!(updated_body["locked"], false);
    assert_eq!(updated_body["instance_count"], 1);

    // Bob's instance is flagged server_disabled immediately.
    let bob_after_disable: Value = app
        .get(&format!("/api/instances/{bob_inst_id}"), Some(&bob))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(bob_after_disable["needs_attention"], "server_disabled");

    // Re-enable -> re-locks and installs 1.1.0 -> clears server_disabled on bob's instance.
    let reenabled = app
        .send_json(
            Method::PUT,
            "/api/admin/catalog/servers/demo",
            Some(&alice),
            json!({
                "enabled": true,
                "mode": "stdio",
                "runtime": "bun",
                "package": "demo-mcp@1.1.0",
                "bin_args": [],
                "env": []
            }),
        )
        .await;
    assert_eq!(reenabled.status(), StatusCode::OK);
    let on_disk_catalog = Catalog::load(&catalog_path).unwrap();
    let on_disk_lock = CatalogLock::load_verified(&on_disk_catalog, &lock_path).unwrap();
    assert_eq!(on_disk_lock.get("demo").unwrap().package, "demo-mcp@1.1.0");

    // Reinstall endpoint works for enabled server.
    let reinstalled = app
        .post(
            "/api/admin/catalog/servers/demo/reinstall",
            Some(&alice),
            json!({}),
        )
        .await;
    assert_eq!(reinstalled.status(), StatusCode::OK);

    // Delete server -> removes from catalog & lock, flags bob's instance server_removed.
    let deleted = app
        .client()
        .delete(format!("{}/api/admin/catalog/servers/demo", app.address))
        .header("origin", app.public_url())
        .header("cookie", &alice)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

    let on_disk_catalog = Catalog::load(&catalog_path).unwrap();
    assert_eq!(on_disk_catalog.servers().count(), 0);
    let bob_after_delete: Value = app
        .get(&format!("/api/instances/{bob_inst_id}"), Some(&bob))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(bob_after_delete["needs_attention"], "server_removed");

    // Remote catalog server: saved without a lockfile entry, and self-pointing URL is rejected.
    let remote_created = app
        .post(
            "/api/admin/catalog/servers",
            Some(&alice),
            json!({
                "id": "linear",
                "enabled": true,
                "type": "remote",
                "url": "https://mcp.linear.app/mcp",
                "auth": "oauth"
            }),
        )
        .await;
    assert_eq!(remote_created.status(), StatusCode::CREATED);
    let remote_body: Value = remote_created.json().await.unwrap();
    assert_eq!(remote_body["type"], "remote");
    assert_eq!(remote_body["locked"], false);

    let on_disk_catalog = Catalog::load(&catalog_path).unwrap();
    assert!(on_disk_catalog.get("linear").unwrap().remote().is_some());
    CatalogLock::load_verified(&on_disk_catalog, &lock_path).unwrap();

    let self_loop = app
        .post(
            "/api/admin/catalog/servers",
            Some(&alice),
            json!({
                "id": "loop",
                "enabled": true,
                "type": "remote",
                "url": format!("{}/mcp/other", app.public_url()),
                "auth": "none"
            }),
        )
        .await;
    assert_eq!(self_loop.status(), StatusCode::BAD_REQUEST);
}
