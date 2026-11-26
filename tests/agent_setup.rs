use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn run(exe: &Path, root: &Path, action: &str) -> String {
    let out = Command::new(exe)
        .args(["agents", action])
        .env("PORTSTACK_ROOT", root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn moved_client_and_separate_workspace_are_used_by_setup_and_probe() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Moved Portstack");
    fs::create_dir(&app).unwrap();
    let exe = app.join("portstack.exe");
    fs::copy(env!("CARGO_BIN_EXE_portstack"), &exe).unwrap();
    let root = dir.path().join("Project data");
    let config: Value = serde_json::from_str(&run(&exe, &root, "json")).unwrap();
    let entry = &config["mcpServers"]["portstack"];
    assert_eq!(entry["command"], serde_json::json!(exe));
    assert_eq!(entry["env"]["PORTSTACK_ROOT"], serde_json::json!(root));
    assert_eq!(entry["args"], serde_json::json!(["mcp"]));
    let result = run(&exe, &root, "test");
    assert!(result.contains("12 tools"));
    assert!(result.contains(root.to_str().unwrap()));
}
