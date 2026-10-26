//! RPA workflow tests: graph validation, versioning, import/export, variable
//! templating, condition operators, and an end-to-end run of a graph that
//! needs no browser.
//!
//! These run as an integration target because the lib unit-test harness is
//! disabled on Windows (see Cargo.toml `[lib] test = false`).

use forxybrowser_lib::workflow::{self, Edge, Node, Port, Variable, Workflow, WorkflowExport, WorkflowStatus};
use forxybrowser_lib::workflow_exec::{self, RunFilter};
use forxybrowser_lib::{set_config_root_for_test, set_data_root};
use serde_json::{json, Value};

static ROOT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_temp_root<T>(f: impl FnOnce() -> T) -> T {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = std::env::temp_dir().join(format!("fx-wf-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    set_config_root_for_test(Some(dir.clone()));
    set_data_root(Some(dir.clone()));
    let out = f();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn node(id: &str, kind: &str, params: Value) -> Node {
    Node {
        id: id.into(),
        kind: kind.into(),
        params: params.as_object().cloned().unwrap_or_default(),
        ..Default::default()
    }
}

fn edge(from: &str, port: Port, to: &str) -> Edge {
    Edge {
        id: format!("{from}-{to}"),
        from: from.into(),
        from_port: port,
        to: to.into(),
    }
}

fn wf_with(nodes: Vec<Node>, edges: Vec<Edge>) -> Workflow {
    Workflow {
        name: "t".into(),
        nodes,
        edges,
        ..Default::default()
    }
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

/// Run a saved workflow to completion and return its record.
fn run_to_end(wf: Workflow) -> workflow_exec::RunRecord {
    let saved = workflow::save_entry(wf).unwrap();
    let run_id = workflow_exec::start(&saved.id, None, "manual").unwrap();
    rt().block_on(async {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match workflow_exec::state_of(&run_id) {
                Some(s) if s.status == "running" => {}
                _ => break,
            }
            if std::time::Instant::now() >= deadline {
                panic!("run {run_id} did not finish in time");
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });
    workflow_exec::get_run(&run_id).expect("the run must be in the history")
}

fn saved_var(rec: &workflow_exec::RunRecord, key: &str) -> String {
    match rec.variables.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

// ---- validation ----

#[test]
fn validation_reports_an_empty_graph() {
    let v = workflow::validate(&wf_with(vec![], vec![]));
    assert!(!v.ok);
    // Two independent complaints: there is nothing to run, and no entry point.
    assert_eq!(v.errors, 2);
    assert!(v.issues.iter().any(|i| i.message.contains("no nodes")));
    assert!(v.issues.iter().any(|i| i.message.contains("no trigger node")));
}

#[test]
fn validation_requires_the_fields_a_node_needs() {
    let wf = wf_with(
        vec![
            node("t", "trigger", json!({})),
            // A click with no selector: the run would fail at node 2.
            node("c", "click", json!({})),
        ],
        vec![edge("t", Port::Out, "c")],
    );
    let v = workflow::validate(&wf);
    assert!(!v.ok);
    let issue = v.issues.iter().find(|i| i.node_id == "c").unwrap();
    assert_eq!(issue.severity, "error");
    assert!(issue.message.contains("Selector"), "{:?}", issue.message);
}

#[test]
fn validation_rejects_unknown_kinds() {
    let wf = wf_with(
        vec![node("t", "trigger", json!({})), node("x", "teleport", json!({}))],
        vec![edge("t", Port::Out, "x")],
    );
    let v = workflow::validate(&wf);
    assert!(!v.ok);
    assert!(v.issues.iter().any(|i| i.message.contains("unknown node kind")));
}

#[test]
fn validation_rejects_a_port_the_kind_does_not_have() {
    // An `out` edge from an `if` node: the kind only has `true` and `false`.
    let wf = wf_with(
        vec![
            node("t", "trigger", json!({})),
            node("i", "if", json!({ "left": "1", "op": "equals", "right": "1" })),
            node("d", "log", json!({ "message": "x" })),
        ],
        vec![edge("t", Port::Out, "i"), edge("i", Port::Out, "d")],
    );
    let v = workflow::validate(&wf);
    assert!(!v.ok);
    assert!(
        v.issues.iter().any(|i| i.message.contains("has no `out` output")),
        "{:?}",
        v.issues.iter().map(|i| &i.message).collect::<Vec<_>>()
    );
}

#[test]
fn validation_warns_about_an_unwired_branch_arm() {
    let wf = wf_with(
        vec![
            node("t", "trigger", json!({})),
            node("i", "if", json!({ "left": "1", "op": "equals", "right": "1" })),
            node("d", "log", json!({ "message": "x" })),
        ],
        vec![edge("t", Port::Out, "i"), edge("i", Port::True, "d")],
    );
    let v = workflow::validate(&wf);
    // A missing `false` arm is legitimate (the run just stops), so it is a
    // warning rather than an error.
    assert!(v.ok, "errors: {:?}", v.issues);
    assert!(v.warnings >= 1);
    assert!(v.issues.iter().any(|i| i.message.contains("`false` output")));
}

#[test]
fn a_clean_graph_validates() {
    let wf = wf_with(
        vec![
            node("t", "trigger", json!({})),
            node("d", "delay", json!({ "ms": 1 })),
            node("l", "log", json!({ "message": "hi" })),
        ],
        vec![edge("t", Port::Out, "d"), edge("d", Port::Out, "l")],
    );
    let v = workflow::validate(&wf);
    assert!(v.ok, "{:?}", v.issues);
    // The last node has no outgoing edge: reported so the author knows the run
    // ends there, but not an error.
    assert_eq!(v.errors, 0);
}

// ---- normalization ----

#[test]
fn saving_mints_missing_node_ids() {
    with_temp_root(|| {
        // A graph arriving without ids (a hand-written import) still has to be
        // addressable, so every node gets one.
        let wf = wf_with(
            vec![node("", "trigger", json!({})), node("", "delay", json!({ "ms": 1 }))],
            vec![],
        );
        let saved = workflow::save_entry(wf).unwrap();
        assert_eq!(saved.nodes.len(), 2);
        assert!(saved.nodes.iter().all(|n| !n.id.is_empty()), "ids must be minted");
        assert_ne!(saved.nodes[0].id, saved.nodes[1].id);
        assert_eq!(saved.version, 1);
    });
}

#[test]
fn saving_drops_edges_that_point_at_nothing() {
    with_temp_root(|| {
        let wf = wf_with(
            vec![
                node("a", "trigger", json!({})),
                node("b", "delay", json!({ "ms": 1 })),
            ],
            vec![
                edge("a", Port::Out, "b"),
                // Names a node the graph does not contain: the run would fail
                // mid-flight on it, so it goes at save time.
                edge("b", Port::Out, "ghost"),
            ],
        );
        let saved = workflow::save_entry(wf).unwrap();
        assert_eq!(saved.edges.len(), 1);
        assert_eq!(saved.edges[0].to, "b");
        // And the result is still runnable.
        assert!(workflow::validate(&saved).ok);
    });
}

#[test]
fn duplicate_edges_and_blank_variables_are_dropped() {
    with_temp_root(|| {
        let wf = wf_with(
            vec![
                node("a", "trigger", json!({})),
                node("b", "log", json!({ "message": "x" })),
            ],
            vec![
                edge("a", Port::Out, "b"),
                // The same (from, port, to) triple: a double-fire waiting to
                // happen, so it is collapsed.
                Edge {
                    id: "dup".into(),
                    from: "a".into(),
                    from_port: Port::Out,
                    to: "b".into(),
                },
            ],
        );
        let mut wf = wf;
        wf.variables = vec![
            Variable { key: "ok".into(), value: json!(1), ..Default::default() },
            Variable { key: "ok".into(), value: json!(2), ..Default::default() },
            Variable { key: "  ".into(), value: json!(3), ..Default::default() },
        ];
        let saved = workflow::save_entry(wf).unwrap();
        assert_eq!(saved.edges.len(), 1);
        assert_eq!(saved.variables.len(), 1);
        assert_eq!(saved.variables[0].value, json!(1), "the first definition wins");
    });
}

// ---- versioning ----

#[test]
fn editing_snapshots_the_previous_graph_and_restores_it() {
    with_temp_root(|| {
        let wf = wf_with(
            vec![node("t", "trigger", json!({})), node("a", "log", json!({ "message": "one" }))],
            vec![edge("t", Port::Out, "a")],
        );
        let v1 = workflow::save_entry(wf).unwrap();
        assert_eq!(v1.version, 1);
        assert!(v1.versions.is_empty());

        // A rename alone must not create a version.
        let mut renamed = v1.clone();
        renamed.name = "renamed".into();
        let v1b = workflow::save_entry(renamed).unwrap();
        assert_eq!(v1b.version, 1);
        assert!(v1b.versions.is_empty(), "a rename is not a graph change");

        // A graph change does.
        let mut edited = v1b.clone();
        edited.nodes[1].params.insert("message".into(), json!("two"));
        let v2 = workflow::save_entry(edited).unwrap();
        assert_eq!(v2.version, 2);
        assert_eq!(v2.versions.len(), 1);
        assert_eq!(v2.versions[0].node_count, 2);

        // Roll back: the graph returns to v1 and the restoration is itself
        // undoable.
        let restored = workflow::restore_version(&v2.id, &v2.versions[0].id).unwrap();
        assert_eq!(
            restored.nodes[1].params.get("message").unwrap(),
            &json!("one")
        );
        assert_eq!(restored.version, 3);
        assert_eq!(restored.versions.len(), 2);

        // An explicit checkpoint carries its label and note.
        let with_checkpoint = workflow::push_version(&restored.id, "before refactor", "why not").unwrap();
        let last = with_checkpoint.versions.last().unwrap();
        assert_eq!(last.label, "before refactor");
        assert_eq!(last.note, "why not");

        let after_delete =
            workflow::delete_version(&with_checkpoint.id, &last.id).unwrap();
        assert_eq!(after_delete.versions.len(), 2);
    });
}

#[test]
fn deleting_a_workflow_removes_it() {
    with_temp_root(|| {
        let v = workflow::save_entry(wf_with(vec![node("t", "trigger", json!({}))], vec![])).unwrap();
        assert_eq!(workflow::list().unwrap().len(), 1);
        workflow::delete(&v.id).unwrap();
        assert!(workflow::list().unwrap().is_empty());
    });
}

#[test]
fn duplicating_copies_the_graph_but_not_the_history() {
    with_temp_root(|| {
        let v = workflow::save_entry(wf_with(
            vec![node("t", "trigger", json!({})), node("l", "log", json!({ "message": "x" }))],
            vec![edge("t", Port::Out, "l")],
        ))
        .unwrap();
        let copy = workflow::duplicate(&v.id).unwrap();
        assert_ne!(copy.id, v.id);
        assert!(copy.name.ends_with("(copy)"));
        assert_eq!(copy.nodes.len(), 2);
        assert_eq!(copy.edges.len(), 1);
        assert_eq!(copy.run_count, 0);
        assert!(copy.versions.is_empty());
        assert_eq!(copy.status, WorkflowStatus::Draft);
    });
}

// ---- import / export ----

#[test]
fn export_import_round_trips_with_fresh_ids() {
    with_temp_root(|| {
        let v = workflow::save_entry(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("l", "log", json!({ "message": "hello" })),
            ],
            vec![edge("t", Port::Out, "l")],
        ))
        .unwrap();
        let data = workflow::export(&v.id).unwrap();
        assert_eq!(data.format, workflow::EXPORT_FORMAT);
        assert_eq!(data.nodes.len(), 2);

        let imported = workflow::import(data, Some("imported".into())).unwrap();
        assert_eq!(imported.name, "imported");
        assert_eq!(imported.nodes.len(), 2);
        assert_eq!(imported.edges.len(), 1);
        // Ids are re-minted, so two installs importing the same file cannot
        // collide.
        assert!(imported.nodes.iter().all(|n| !v.nodes.iter().any(|o| o.id == n.id)));
        // But the edge still joins the right pair.
        let from = imported.edges[0].from.clone();
        let to = imported.edges[0].to.clone();
        assert_eq!(imported.node(&from).unwrap().kind, "trigger");
        assert_eq!(imported.node(&to).unwrap().kind, "log");
        // And the graph is still runnable.
        assert!(workflow::validate(&imported).ok);
    });
}

#[test]
fn import_refuses_a_foreign_file_and_drops_dangling_edges() {
    with_temp_root(|| {
        let mut data = WorkflowExport {
            format: "something-else".into(),
            version: 1,
            name: "x".into(),
            description: String::new(),
            tags: Vec::new(),
            nodes: vec![node("a", "trigger", json!({}))],
            edges: Vec::new(),
            variables: Vec::new(),
        };
        assert!(workflow::import(data.clone(), None).is_err());

        data.format = workflow::EXPORT_FORMAT.into();
        // An edge pointing at a node the file does not contain.
        data.edges = vec![edge("a", Port::Out, "missing")];
        let imported = workflow::import(data, None).unwrap();
        assert_eq!(imported.nodes.len(), 1);
        assert!(imported.edges.is_empty());
    });
}

// ---- templating and operators ----

#[test]
fn substitution_handles_paths_arrays_and_unknown_names() {
    let vars: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "name": "jane",
        "n": 7,
        "flag": true,
        "resp": { "status": 200, "json": { "items": [ { "id": "a1" }, { "id": "b2" } ] } },
        "empty": null,
    }))
    .unwrap();

    assert_eq!(workflow_exec::substitute("hi {{name}}", &vars), "hi jane");
    assert_eq!(workflow_exec::substitute("n={{n}} f={{flag}}", &vars), "n=7 f=true");
    assert_eq!(
        workflow_exec::substitute("{{resp.json.items[1].id}}", &vars),
        "b2"
    );
    assert_eq!(workflow_exec::substitute("{{resp.status}}", &vars), "200");
    assert_eq!(workflow_exec::substitute("null={{empty}}", &vars), "null=");
    // An unknown name stays visible: a typo should not silently become "".
    assert_eq!(
        workflow_exec::substitute("x={{nope}} y", &vars),
        "x={{nope}} y"
    );
    // An unclosed brace is left alone rather than eating the rest.
    assert_eq!(workflow_exec::substitute("a {{oops", &vars), "a {{oops");
    // Nothing to do: the string is returned as-is.
    assert_eq!(workflow_exec::substitute("plain", &vars), "plain");
}

#[test]
fn condition_operators_behave() {
    use workflow_exec::compare;
    assert!(compare("abc", "equals", "abc"));
    assert!(!compare("abc", "not_equals", "abc"));
    assert!(compare("hello world", "contains", "lo wo"));
    assert!(compare("hello", "starts_with", "he"));
    assert!(compare("hello", "ends_with", "lo"));
    // Numeric when both sides are numbers, so 10 is not "less than" 9.
    assert!(compare("10", "gt", "9"));
    assert!(compare("9", "lt", "10"));
    assert!(!compare("10", "lt", "9"));
    assert!(compare("10", "gte", "10"));
    assert!(compare("x1y2", "matches", r"\d"));
    assert!(compare("", "is_empty", ""));
    assert!(compare("v", "not_empty", ""));
    assert!(compare("true", "is_true", ""));
    assert!(compare("0", "is_false", ""));
    assert!(!compare("false", "is_true", ""));
    // A broken regex is false, not a panic.
    assert!(!compare("x", "matches", "((("));
}

// ---- end to end ----

#[test]
fn a_linear_run_walks_every_node_and_records_it() {
    with_temp_root(|| {
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("s", "set_variable", json!({ "key": "who", "value": "world", "op": "set" })),
                node("l", "log", json!({ "message": "hello {{who}}" })),
            ],
            vec![edge("t", Port::Out, "s"), edge("s", Port::Out, "l")],
        ));

        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        assert_eq!(rec.steps.len(), 3);
        assert!(rec.steps.iter().all(|s| s.status == "ok"));
        assert_eq!(saved_var(&rec, "who"), "world");
        assert!(rec.log.iter().any(|l| l == "hello world"), "{:?}", rec.log);
        assert_eq!(rec.trigger, "manual");
        assert!(rec.finished_at.is_some());
    });
}

#[test]
fn a_run_branches_on_a_condition() {
    with_temp_root(|| {
        // 5 > 3 → the `true` arm runs and the `false` arm must not.
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("i", "if", json!({ "left": "5", "op": "gt", "right": "3" })),
                node("yes", "set_variable", json!({ "key": "picked", "value": "true-arm", "op": "set" })),
                node("no", "set_variable", json!({ "key": "picked", "value": "false-arm", "op": "set" })),
            ],
            vec![
                edge("t", Port::Out, "i"),
                edge("i", Port::True, "yes"),
                edge("i", Port::False, "no"),
            ],
        ));
        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        assert_eq!(saved_var(&rec, "picked"), "true-arm");
        // The untaken arm is absent from the record entirely.
        assert_eq!(rec.steps.len(), 3);
        assert!(!rec.steps.iter().any(|s| s.node_id == "no"));

        // And the other way.
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("i", "if", json!({ "left": "1", "op": "equals", "right": "2" })),
                node("yes", "set_variable", json!({ "key": "picked", "value": "true-arm", "op": "set" })),
                node("no", "set_variable", json!({ "key": "picked", "value": "false-arm", "op": "set" })),
            ],
            vec![
                edge("t", Port::Out, "i"),
                edge("i", Port::True, "yes"),
                edge("i", Port::False, "no"),
            ],
        ));
        assert_eq!(saved_var(&rec, "picked"), "false-arm");
    });
}

#[test]
fn a_loop_runs_its_body_once_per_item() {
    with_temp_root(|| {
        // trigger → set rows → loop over 3 items → add each to `total`
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("seed", "set_variable", json!({ "key": "items", "value": "[1,2,3]", "op": "set" })),
                node("sum", "set_variable", json!({ "key": "total", "value": "0", "op": "set" })),
                node("loop", "loop_data", json!({
                    "source": "{{items}}",
                    "item_var": "item",
                    "index_var": "i",
                    "max": 10
                })),
                // Body: total = total + item, then log which iteration we are on.
                node("add", "set_variable", json!({ "key": "total", "value": "{{item}}", "op": "add" })),
                node("note", "log", json!({ "message": "iter {{i}}" })),
                node("after", "set_variable", json!({ "key": "done", "value": "yes", "op": "set" })),
            ],
            vec![
                edge("t", Port::Out, "seed"),
                edge("seed", Port::Out, "sum"),
                edge("sum", Port::Out, "loop"),
                edge("loop", Port::Body, "add"),
                edge("add", Port::Out, "note"),
                // No edge out of `note`: the end of the body feeds the loop.
                edge("loop", Port::Done, "after"),
            ],
        ));

        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        // 1+2+3
        assert_eq!(saved_var(&rec, "total"), "6");
        assert_eq!(saved_var(&rec, "done"), "yes");
        // The body ran three times.
        assert_eq!(rec.log.iter().filter(|l| l.starts_with("iter ")).count(), 3);
        assert!(rec.log.iter().any(|l| l == "iter 2"), "{:?}", rec.log);
        // After the loop, the index variable holds the last index.
        assert_eq!(saved_var(&rec, "i"), "2");
        // `done` is reached exactly once, after every iteration.
        let after_at = rec.steps.iter().position(|s| s.node_id == "after").unwrap();
        let last_add = rec.steps.iter().rposition(|s| s.node_id == "add").unwrap();
        assert!(after_at > last_add);
    });
}

#[test]
fn a_while_loop_stops_when_its_condition_goes_false() {
    with_temp_root(|| {
        // i counts up from 0; the loop runs while i < 4.
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("seed", "set_variable", json!({ "key": "n", "value": "0", "op": "set" })),
                node("w", "while", json!({
                    "left": "{{n}}", "op": "lt", "right": "4", "max": 100
                })),
                node("bump", "set_variable", json!({ "key": "n", "value": "1", "op": "add" })),
            ],
            vec![
                edge("t", Port::Out, "seed"),
                edge("seed", Port::Out, "w"),
                edge("w", Port::Body, "bump"),
                // `done` is never reached: the run ends after the loop.
            ],
        ));
        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        assert_eq!(saved_var(&rec, "n"), "4");
        // Four body executions, and `n` never overshoots.
        assert_eq!(rec.steps.iter().filter(|s| s.node_id == "bump").count(), 4);
    });
}

#[test]
fn a_loop_times_node_repeats_a_fixed_count() {
    with_temp_root(|| {
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("r", "loop_times", json!({ "times": 3, "index_var": "i" })),
                node("l", "log", json!({ "message": "round {{i}}" })),
            ],
            vec![edge("t", Port::Out, "r"), edge("r", Port::Body, "l")],
        ));
        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        assert_eq!(rec.log.len(), 3);
        assert_eq!(rec.log[0], "round 0");
        assert_eq!(rec.log[2], "round 2");
    });
}

#[test]
fn data_nodes_collect_and_transform_rows() {
    with_temp_root(|| {
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("seed", "set_variable", json!({ "key": "raw", "value": r#"[{"title":"b","price":"20"},{"title":"a","price":"9"}]"#, "op": "set" })),
                node("parse", "data_mode", json!({ "mode": "json", "input": "{{raw}}", "save": "list" })),
                node("loop", "loop_data", json!({ "source": "{{list}}", "item_var": "row", "max": 10 })),
                node("push", "push_row", json!({ "fields": r#"{"t":"{{row.title}}","p":"{{row.price}}"}"# })),
                node("sort", "sort_data", json!({ "table": "rows", "key": "p", "order": "asc" })),
                node("re", "regex_extract", json!({ "input": "code=483920 done", "pattern": r"code=(\d+)", "group": 1, "save": "code" })),
                node("sliced", "slice", json!({ "input": "abcdef", "start": 1, "length": 3, "save": "cut" })),
            ],
            vec![
                edge("t", Port::Out, "seed"),
                edge("seed", Port::Out, "parse"),
                edge("parse", Port::Out, "loop"),
                edge("loop", Port::Body, "push"),
                edge("loop", Port::Done, "sort"),
                edge("sort", Port::Out, "re"),
                edge("re", Port::Out, "sliced"),
            ],
        ));

        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        assert_eq!(saved_var(&rec, "code"), "483920");
        assert_eq!(saved_var(&rec, "cut"), "bcd");
        assert_eq!(rec.rows, 2, "both rows must be collected");
        // Sorted ascending by price, so "a" (9) comes before "b" (20).
        let rows = rec.variables.get("rows").unwrap().as_array().unwrap();
        assert_eq!(rows[0].get("t").unwrap(), &json!("a"));
        assert_eq!(rows[1].get("t").unwrap(), &json!("b"));
    });
}

#[test]
fn a_failing_node_stops_the_run_and_says_why() {
    with_temp_root(|| {
        // A page node with no environment cannot work, and there is no
        // `failure` edge to rescue it.
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("c", "click", json!({ "selector": "#go" })),
                node("never", "log", json!({ "message": "unreachable" })),
            ],
            vec![edge("t", Port::Out, "c"), edge("c", Port::Out, "never")],
        ));

        assert_eq!(rec.status, workflow_exec::RunStatus::Failed);
        assert_eq!(rec.failed_node_id, "c");
        assert!(rec.error.contains("environment"), "{}", rec.error);
        // The node after the failure never ran.
        assert!(!rec.steps.iter().any(|s| s.node_id == "never"));
        let failed = rec.steps.iter().find(|s| s.node_id == "c").unwrap();
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.port, "failure");
    });
}

#[test]
fn a_failure_edge_turns_an_error_into_a_branch() {
    with_temp_root(|| {
        let rec = run_to_end(wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("c", "click", json!({ "selector": "#go" })),
                node("rescued", "set_variable", json!({ "key": "outcome", "value": "rescued", "op": "set" })),
            ],
            vec![
                edge("t", Port::Out, "c"),
                edge("c", Port::Failure, "rescued"),
            ],
        ));
        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        assert_eq!(saved_var(&rec, "outcome"), "rescued");
        // The failure still shows in the step record, with its message.
        let step = rec.steps.iter().find(|s| s.node_id == "c").unwrap();
        assert_eq!(step.status, "failed");
        assert!(!step.error.is_empty());
    });
}

#[test]
fn a_disabled_node_is_skipped_by_the_run() {
    with_temp_root(|| {
        let mut wf = wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("s", "set_variable", json!({ "key": "ran", "value": "yes", "op": "set" })),
                node("l", "log", json!({ "message": "x" })),
            ],
            vec![edge("t", Port::Out, "s"), edge("s", Port::Out, "l")],
        );
        wf.nodes[1].disabled = true;
        let rec = run_to_end(wf);
        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);
        assert!(rec.variables.get("ran").is_none(), "a muted node must not run");
        let skipped = rec.steps.iter().find(|s| s.node_id == "s").unwrap();
        assert_eq!(skipped.status, "skipped");
        // The chain still continued through it.
        assert!(rec.steps.iter().any(|s| s.node_id == "l"));
    });
}

#[test]
fn secrets_never_reach_the_run_record() {
    with_temp_root(|| {
        let mut wf = wf_with(
            vec![
                node("t", "trigger", json!({})),
                node("s", "set_variable", json!({ "key": "api_token", "value": "super-secret-value", "op": "set" })),
                node("p", "set_variable", json!({ "key": "password", "value": "hunter2", "op": "set" })),
                node("ok", "set_variable", json!({ "key": "visible", "value": "fine", "op": "set" })),
            ],
            vec![
                edge("t", Port::Out, "s"),
                edge("s", Port::Out, "p"),
                edge("p", Port::Out, "ok"),
            ],
        );
        wf.variables = vec![Variable {
            key: "flagged".into(),
            value: json!("also-hidden"),
            secret: true,
            note: String::new(),
        }];
        let rec = run_to_end(wf);
        assert_eq!(rec.status, workflow_exec::RunStatus::Success, "{}", rec.error);

        // Anything name-shaped like a credential is masked; the rest survives.
        assert_eq!(saved_var(&rec, "api_token"), "***");
        assert_eq!(saved_var(&rec, "password"), "***");
        assert_eq!(saved_var(&rec, "flagged"), "***");
        assert_eq!(saved_var(&rec, "visible"), "fine");

        // And not just on the way out of `variables`: the raw secret must not
        // appear anywhere in the serialised record.
        let blob = serde_json::to_string(&rec).unwrap();
        assert!(!blob.contains("super-secret-value"), "a token leaked into the run record");
        assert!(!blob.contains("hunter2"), "a password leaked into the run record");
        assert!(!blob.contains("also-hidden"), "a flagged secret leaked");
    });
}

#[test]
fn an_invalid_graph_is_refused_before_it_starts() {
    with_temp_root(|| {
        let saved = workflow::save_entry(wf_with(
            vec![node("t", "trigger", json!({})), node("c", "click", json!({}))],
            vec![edge("t", Port::Out, "c")],
        ))
        .unwrap();
        let err = workflow_exec::start(&saved.id, None, "manual").unwrap_err().to_string();
        assert!(err.contains("cannot run"), "{err}");
        assert!(err.contains("Selector"), "{err}");
    });
}

#[test]
fn a_second_run_on_the_same_profile_is_refused() {
    with_temp_root(|| {
        // Two workflows that both need the same environment: the first holds
        // the profile, so the second must not start.
        let wf = wf_with(
            vec![
                node("t", "trigger", json!({})),
                // A long enough delay to still be running when the second
                // start is attempted.
                node("d", "delay", json!({ "ms": 3000 })),
            ],
            vec![edge("t", Port::Out, "d")],
        );
        let saved = workflow::save_entry(wf).unwrap();
        let profile = {
            let mut stored = forxybrowser_lib::profile::StoredProfile::default();
            stored.config.insert("name".into(), json!("p"));
            forxybrowser_lib::profile::save_raw(&mut stored).unwrap();
            stored.meta.id
        };

        let run_id = workflow_exec::start(&saved.id, Some(profile.clone()), "manual").unwrap();
        let err = workflow_exec::start(&saved.id, Some(profile.clone()), "manual")
            .unwrap_err()
            .to_string();
        assert!(err.contains("already running"), "{err}");

        // Cancelling frees the profile.
        workflow_exec::cancel(&run_id).unwrap();
        rt().block_on(async {
            for _ in 0..100 {
                if workflow_exec::run_for_profile(&profile).is_none() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        });
        assert!(workflow_exec::run_for_profile(&profile).is_none());
        let rec = workflow_exec::get_run(&run_id).unwrap();
        assert_eq!(rec.status, workflow_exec::RunStatus::Cancelled);
    });
}

#[test]
fn history_filters_and_clears() {
    with_temp_root(|| {
        let saved = workflow::save_entry(wf_with(
            vec![node("t", "trigger", json!({})), node("l", "log", json!({ "message": "x" }))],
            vec![edge("t", Port::Out, "l")],
        ))
        .unwrap();

        // Two runs of the same workflow, so its own counters move too.
        for _ in 0..2 {
            let run_id = workflow_exec::start(&saved.id, None, "manual").unwrap();
            rt().block_on(async {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while workflow_exec::state_of(&run_id).is_some() {
                    if std::time::Instant::now() >= deadline {
                        panic!("run {run_id} did not finish in time");
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            });
        }

        let after = workflow::get(&saved.id).unwrap().unwrap();
        assert_eq!(after.run_count, 2);
        assert_eq!(after.last_run_result, "success");
        assert!(after.last_run_at.is_some());

        let all = workflow_exec::history(RunFilter { limit: 50, ..Default::default() });
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|r| r.workflow_id == saved.id));
        assert!(all.iter().all(|r| r.status == workflow_exec::RunStatus::Success));

        // Filters that match nothing.
        assert!(workflow_exec::history(RunFilter {
            profile_id: "nobody".into(),
            limit: 50,
            ..Default::default()
        })
        .is_empty());
        assert!(workflow_exec::history(RunFilter {
            workflow_id: "other".into(),
            limit: 50,
            ..Default::default()
        })
        .is_empty());
        assert_eq!(
            workflow_exec::history(RunFilter {
                status: "failed".into(),
                limit: 50,
                ..Default::default()
            })
            .len(),
            0
        );
        assert_eq!(workflow_exec::get_run(&all[0].id).unwrap().id, all[0].id);

        // Clearing one workflow's history leaves the rest alone.
        assert_eq!(workflow_exec::clear_history(&saved.id).unwrap(), 2);
        assert!(workflow_exec::history(RunFilter::default()).is_empty());
    });
}

#[test]
fn the_trigger_node_decides_where_a_run_starts() {
    with_temp_root(|| {
        // The trigger is not the first node in the list, and a cycle exists —
        // `entry` must still find the trigger rather than loop forever looking
        // for a node with no incoming edge.
        let wf = wf_with(
            vec![
                node("a", "log", json!({ "message": "a" })),
                node("b", "log", json!({ "message": "b" })),
                node("t", "trigger", json!({})),
            ],
            vec![
                edge("t", Port::Out, "a"),
                edge("a", Port::Out, "b"),
                edge("b", Port::Out, "a"),
            ],
        );
        assert_eq!(wf.entry().unwrap().id, "t");
    });
}
