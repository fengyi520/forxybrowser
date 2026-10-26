//! Backup / restore coverage for the stores added with the RPA, mailbox and
//! subscription work.
//!
//! These run as an integration target because the lib unit-test harness is
//! disabled on Windows (see Cargo.toml `[lib] test = false`) — which is also
//! why `backup.rs`'s own `#[cfg(test)]` round trip never executes. The gap this
//! file closes is the one that matters most for "can I move my work to another
//! machine": a file that is exported but not imported restores as a silent
//! no-op, and the user only finds out when their workflows are gone.

use forxybrowser_lib::{
    backup, mail, proxy_health, proxy_sub, set_config_root_for_test, set_data_root, workflow,
};
use serde_json::json;

static ROOT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Roots {
    src: std::path::PathBuf,
    dst: std::path::PathBuf,
}

/// Point both the config root and the data root at a pair of temp dirs, and
/// hand back the restore target so the caller can populate the source.
fn with_roots<T>(f: impl FnOnce(&Roots) -> T) -> T {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let base = std::env::temp_dir().join(format!("fx-backup-{}", uuid::Uuid::new_v4()));
    let src = base.join("src");
    let dst = base.join("dst");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    set_config_root_for_test(Some(src.clone()));
    set_data_root(Some(src.clone()));
    let out = f(&Roots { src, dst });
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = std::fs::remove_dir_all(&base);
    out
}

/// A workflow worth losing: two nodes, an edge, a seeded variable.
fn sample_workflow() -> workflow::Workflow {
    let mut a = workflow::Node {
        id: "n1".into(),
        kind: "trigger".into(),
        ..Default::default()
    };
    a.params.insert("mode".into(), json!("manual"));
    let mut b = workflow::Node {
        id: "n2".into(),
        kind: "log".into(),
        ..Default::default()
    };
    b.params.insert("message".into(), json!("hello {{who}}"));
    workflow::Workflow {
        name: "backup-me".into(),
        nodes: vec![a, b],
        edges: vec![workflow::Edge {
            id: "e1".into(),
            from: "n1".into(),
            from_port: workflow::Port::Out,
            to: "n2".into(),
        }],
        variables: vec![workflow::Variable {
            key: "who".into(),
            value: json!("world"),
            secret: false,
            note: String::new(),
        }],
        ..Default::default()
    }
}

#[test]
fn a_backup_carries_the_new_stores_across_machines() {
    with_roots(|roots| {
        // ---- populate the source install ----
        let wf = workflow::save_entry(sample_workflow()).unwrap();

        let mailbox = mail::save_entry(mail::Mailbox {
            name: "primary".into(),
            address: "user@example.com".into(),
            provider: mail::MailProvider::Imap,
            imap: Some(mail::ImapConfig {
                host: "imap.example.com".into(),
                port: 993,
                tls: true,
                username: "user@example.com".into(),
                // A credential: the whole point of the file being sealed.
                password: "s3cret-app-password".into(),
                folder: String::new(),
                access_token: String::new(),
            }),
            ..Default::default()
        })
        .unwrap();

        let source = proxy_sub::save_entry(proxy_sub::Subscription {
            name: "vendor".into(),
            url: "https://provider.example/sub".into(),
            format: proxy_sub::SubFormat::Plain,
            enabled: true,
            interval_secs: 600,
            ..Default::default()
        })
        .unwrap();

        proxy_health::set_config(proxy_health::HealthConfig {
            isolate_after: 7,
            ..Default::default()
        })
        .unwrap();

        // ---- back up ----
        let pkg = roots.src.join("all.forxybackup");
        let manifest = backup::backup_all(&pkg).expect("backup");
        for name in [
            "workflows.json",
            "mail.json",
            "proxy_subs.json",
            "proxy_health.json",
        ] {
            assert!(
                manifest.config_files.iter().any(|f| f == name),
                "{name} was not exported; manifest carried {:?}",
                manifest.config_files
            );
        }

        // ---- restore into a fresh install ----
        set_config_root_for_test(Some(roots.dst.clone()));
        set_data_root(Some(roots.dst.clone()));
        let report = backup::restore_backup(&pkg).expect("restore");
        for name in [
            "workflows.json",
            "mail.json",
            "proxy_subs.json",
            "proxy_health.json",
        ] {
            assert!(
                report.restored_config.iter().any(|f| f == name),
                "{name} was skipped on restore; restored {:?}, skipped {:?}",
                report.restored_config,
                report.skipped_config
            );
        }

        // ---- and the values actually survived, not just the filenames ----
        let restored = workflow::get(&wf.id)
            .unwrap()
            .expect("the workflow must be readable after a restore");
        assert_eq!(restored.name, "backup-me");
        assert_eq!(restored.nodes.len(), 2);
        assert_eq!(restored.edges.len(), 1);
        assert_eq!(restored.variables[0].key, "who");

        let boxes = mail::list().unwrap();
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].address, "user@example.com");
        // The restored file is written as plaintext by design and sealed by the
        // vault pass on the next start; either way the credential must round
        // trip intact.
        assert_eq!(mailbox.address, boxes[0].address);
        assert_eq!(
            boxes[0].imap.as_ref().unwrap().password,
            "s3cret-app-password"
        );

        let subs = proxy_sub::list().unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].id, source.id, "source ids must survive so owned proxies match");
        assert_eq!(subs[0].interval_secs, 600);

        assert_eq!(
            proxy_health::config().isolate_after,
            7,
            "the monitor's thresholds are configuration too"
        );
    });
}

#[test]
fn a_restore_never_clobbers_a_live_config() {
    with_roots(|roots| {
        workflow::save_entry(sample_workflow()).unwrap();
        let pkg = roots.src.join("all.forxybackup");
        backup::backup_all(&pkg).expect("backup");

        // The destination already has its own workflow: restoring must not
        // replace it, because the backup is the older of the two.
        set_config_root_for_test(Some(roots.dst.clone()));
        set_data_root(Some(roots.dst.clone()));
        let mut mine = sample_workflow();
        mine.name = "already-here".into();
        mine.id = String::new();
        workflow::save_entry(mine).unwrap();

        let report = backup::restore_backup(&pkg).expect("restore");
        assert!(
            report.skipped_config.iter().any(|f| f == "workflows.json"),
            "an existing store must be skipped, not overwritten; skipped {:?}",
            report.skipped_config
        );
        let names: Vec<String> = workflow::list().unwrap().into_iter().map(|w| w.name).collect();
        assert_eq!(names, vec!["already-here"]);
    });
}

#[test]
fn run_history_is_deliberately_not_backed_up() {
    with_roots(|roots| {
        // The run log is operational data, not configuration: it can reach tens
        // of megabytes and another install's history is a confusing thing to
        // inherit. Asserted so the omission stays a decision, not an oversight.
        let pkg = roots.src.join("all.forxybackup");
        let manifest = backup::backup_all(&pkg).expect("backup");
        assert!(
            !manifest
                .config_files
                .iter()
                .any(|f| f == "workflow_runs.json"),
            "run history should stay out of the config backup, got {:?}",
            manifest.config_files
        );
    });
}
