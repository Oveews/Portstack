use portstack::{Stack, projects};
use serde_json::Value;
use std::fs;
#[test]
fn imports_portably_validates_scope_and_rejects_stale_preview_before_provisioning() {
    let tmp = tempfile::tempdir().unwrap();
    let stack = Stack {
        root: tmp.path().join("stack"),
    };
    for path in ["run", "config", "www"] {
        fs::create_dir_all(stack.root.join(path)).unwrap();
    }
    projects::command(&stack, &["init", "store"]).unwrap();
    let first: Value =
        serde_json::from_str(&projects::command(&stack, &["preview", "store"]).unwrap()).unwrap();
    let previous = first["profile_digest"].as_str().unwrap().to_string();
    let checkout = stack.root.join("www/store");
    let file = checkout.join("portstack.toml");
    let profile = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{profile}\n# reviewed settings changed\n")).unwrap();
    assert!(
        projects::command(&stack, &["start", "store", &previous])
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    let moved = tmp.path().join("moved");
    fs::rename(&stack.root, &moved).unwrap();
    let stack = Stack { root: moved };
    let status: Value =
        serde_json::from_str(&projects::command(&stack, &["status", "store"]).unwrap()).unwrap();
    assert_eq!(status["name"], "store");
    assert_eq!(status["runtime"]["state"], "stopped");
    let file = stack.root.join("www/store/portstack.toml");
    fs::write(
        &file,
        profile.replace("document_root = \".\"", "document_root = \"..\""),
    )
    .unwrap();
    assert!(projects::command(&stack, &["preview", "store"]).is_err());
    assert!(projects::command(&stack, &["status", "../other"]).is_err());
}
