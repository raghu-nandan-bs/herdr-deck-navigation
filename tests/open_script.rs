//! open.sh must explicitly focus the tab it opens: herdr #4283 means
//! `plugin pane open --focus` moves server focus but not the attached client.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A fake `herdr` that logs its argv and answers `plugin pane open` like the real one.
fn stub_herdr(dir: &Path, open_reply: &str) -> PathBuf {
    let bin = dir.join("herdr");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> \"{log}\"\ncase \"$1 $2 $3\" in\n  'plugin pane open') printf '%s\\n' '{reply}' ;;\nesac\n",
        log = dir.join("calls.log").display(),
        reply = open_reply,
    );
    fs::write(&bin, script).unwrap();
    Command::new("chmod").arg("+x").arg(&bin).status().unwrap();
    bin
}

fn run_open(name: &str, open_reply: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("deck-open-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = stub_herdr(&dir, open_reply);
    let status = Command::new("sh")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/open.sh"))
        .env("HERDR_BIN_PATH", &bin)
        .status()
        .unwrap();
    let calls = fs::read_to_string(dir.join("calls.log")).unwrap_or_default();
    let _ = fs::remove_dir_all(&dir);
    assert!(status.success(), "open.sh exited {status}");
    calls.lines().map(str::to_owned).collect()
}

#[test]
fn focuses_the_tab_it_opened() {
    let reply = r#"{"id":"cli:plugin","result":{"plugin_pane":{"entrypoint":"picker","pane":{"focused":true,"pane_id":"w2:pC","tab_id":"w2:tB","workspace_id":"w2"},"plugin_id":"deck"},"type":"plugin_pane_opened"}}"#;
    let calls = run_open("ok", reply);
    assert_eq!(calls.len(), 2, "calls: {calls:?}");
    assert!(calls[0].starts_with("plugin pane open --plugin deck --entrypoint picker --placement tab --focus"));
    assert_eq!(calls[1], "tab focus w2:tB");
}

#[test]
fn skips_tab_focus_when_open_returns_no_tab() {
    let calls = run_open("err", r#"{"id":"cli:plugin","error":{"code":"plugin_not_found"}}"#);
    assert_eq!(calls.len(), 1, "calls: {calls:?}");
}
