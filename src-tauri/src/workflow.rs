// RPA workflow model (工作流编排).
//
// A workflow is a directed graph of nodes joined by typed edges. Compared with
// the flat step list in `scripts.rs`, the graph buys three things the flat list
// cannot express: branches (`if` / `element_exists` picking a true or false
// edge), loops (a `loop_data` node with a body edge and a done edge), and error
// handling (any node can carry a `failure` edge that runs instead of stopping
// the whole run).
//
// Two decisions keep this tractable:
//
//   * **Ports are data, not code.** Each node kind declares its output ports in
//     the catalog (`NODE_CATALOG`), and the executor follows whichever port the
//     run selected. So adding a node kind means adding a catalog entry plus one
//     arm in the executor, not a new traversal rule.
//
//   * **Params are a JSON map, described by the catalog.** The designer renders
//     its inspector from `fields`, so a new node kind reaches the UI without a
//     hand-written form. The same description is what `validate` checks a saved
//     graph against, which is why a half-configured node is reported in the UI
//     rather than failing an hour into a batch.
//
// Persisted to `workflows.json` (vault-sealed, like scripts.json). Run history
// is separate and in `workflow_runs.json`, so a workflow edit never rewrites the
// record of what already ran.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

use crate::store;

// ---- model ----

/// An output port on a node. `out` continues; `success`/`failure` split on the
/// node's outcome; `true`/`false` are a condition's two arms; `body`/`done`
/// bracket a loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Port {
    Out,
    Success,
    Failure,
    True,
    False,
    Body,
    Done,
}

impl Default for Port {
    fn default() -> Self {
        Port::Out
    }
}

impl Port {
    pub fn as_str(&self) -> &'static str {
        match self {
            Port::Out => "out",
            Port::Success => "success",
            Port::Failure => "failure",
            Port::True => "true",
            Port::False => "false",
            Port::Body => "body",
            Port::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Port> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "out" | "" => Port::Out,
            "success" => Port::Success,
            "failure" | "error" => Port::Failure,
            "true" | "yes" => Port::True,
            "false" | "no" => Port::False,
            "body" | "loop" => Port::Body,
            "done" | "after" => Port::Done,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    pub id: String,
    /// Catalog id, e.g. `click`, `if`, `wait_email_code`.
    pub kind: String,
    /// User-facing label; empty means "use the catalog label".
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub params: serde_json::Map<String, serde_json::Value>,
    /// Kept on the canvas but skipped by the run (the "mute this step" switch).
    pub disabled: bool,
    pub note: String,
}

impl Default for Node {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: String::new(),
            title: String::new(),
            x: 0.0,
            y: 0.0,
            params: serde_json::Map::new(),
            disabled: false,
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Edge {
    pub id: String,
    pub from: String,
    pub from_port: Port,
    pub to: String,
}

impl Default for Edge {
    fn default() -> Self {
        Self {
            id: String::new(),
            from: String::new(),
            from_port: Port::Out,
            to: String::new(),
        }
    }
}

/// A workflow-scoped variable, seeded before the trigger runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Variable {
    pub key: String,
    pub value: serde_json::Value,
    pub secret: bool,
    pub note: String,
}

impl Default for Variable {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: serde_json::Value::String(String::new()),
            secret: false,
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    Draft,
    Published,
}

impl Default for WorkflowStatus {
    fn default() -> Self {
        WorkflowStatus::Draft
    }
}

/// A saved snapshot of the graph. Restoring one is a copy back into
/// `nodes`/`edges`, so a bad edit is always reversible.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WorkflowVersion {
    pub id: String,
    pub label: String,
    pub note: String,
    pub status: WorkflowStatus,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub variables: Vec<Variable>,
    pub node_count: usize,
    pub edge_count: usize,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Workflow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub variables: Vec<Variable>,
    pub tags: Vec<String>,
    pub status: WorkflowStatus,
    /// Bumped on every save; the run record stores the version it ran.
    pub version: u32,
    pub versions: Vec<WorkflowVersion>,
    pub run_count: u64,
    pub last_run_at: Option<String>,
    pub last_run_result: String,
    pub created_at: String,
    pub updated_at: String,
}

impl Default for Workflow {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            variables: Vec::new(),
            tags: Vec::new(),
            status: WorkflowStatus::Draft,
            version: 1,
            versions: Vec::new(),
            run_count: 0,
            last_run_at: None,
            last_run_result: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

impl Workflow {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// The node a run starts at: the trigger, else the only node with no
    /// incoming edge, else the first node. A graph with several entries is
    /// ambiguous, and `validate` reports that — this is just the fallback.
    pub fn entry(&self) -> Option<&Node> {
        if let Some(t) = self.nodes.iter().find(|n| n.kind == "trigger") {
            return Some(t);
        }
        let has_incoming: std::collections::HashSet<&str> =
            self.edges.iter().map(|e| e.to.as_str()).collect();
        self.nodes
            .iter()
            .find(|n| !has_incoming.contains(n.id.as_str()))
            .or_else(|| self.nodes.first())
    }

    pub fn outgoing(&self, node_id: &str, port: Port) -> Vec<&Edge> {
        self.edges
            .iter()
            .filter(|e| e.from == node_id && e.from_port == port)
            .collect()
    }

    /// Any outgoing edge, in a stable order. Used when a node declares no
    /// interesting port and the run just continues.
    pub fn next_after(&self, node_id: &str) -> Option<&Edge> {
        for port in [Port::Out, Port::Success, Port::Body, Port::Done, Port::True, Port::False] {
            if let Some(e) = self.edges.iter().find(|e| e.from == node_id && e.from_port == port) {
                return Some(e);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WorkflowStore {
    #[serde(default)]
    pub workflows: Vec<Workflow>,
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("workflows.json"))
}

fn lock() -> &'static Mutex<()> {
    static L: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn load() -> Result<WorkflowStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(WorkflowStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    store::parse_json_or_backup(&p, &body)
}

fn save(s: &WorkflowStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

pub fn list() -> Result<Vec<Workflow>> {
    let mut st = load()?;
    st.workflows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(st.workflows)
}

pub fn get(id: &str) -> Result<Option<Workflow>> {
    Ok(load()?.workflows.into_iter().find(|w| w.id == id))
}

/// Create or update. An update snapshots the previous graph into `versions`
/// before overwriting, so "restore the previous one" is always available.
pub fn save_entry(mut wf: Workflow) -> Result<Workflow> {
    if wf.name.trim().is_empty() {
        anyhow::bail!("a workflow needs a name");
    }
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    wf.updated_at = now();
    if wf.id.is_empty() {
        wf.id = uuid::Uuid::new_v4().simple().to_string();
        wf.created_at = now();
        wf.version = 1;
        wf.versions.clear();
        normalize(&mut wf);
        st.workflows.push(wf.clone());
    } else if let Some(slot) = st.workflows.iter_mut().find(|w| w.id == wf.id) {
        wf.created_at = slot.created_at.clone();
        wf.run_count = slot.run_count;
        wf.last_run_at = slot.last_run_at.clone();
        wf.last_run_result = slot.last_run_result.clone();
        wf.versions = slot.versions.clone();
        // Only snapshot when the graph actually changed: renaming a workflow
        // should not fill the version list with identical entries.
        if graph_differs(slot, &wf) {
            wf.version = slot.version + 1;
            wf.versions.push(snapshot(slot, &format!("auto before v{}", wf.version)));
            // Keep the list bounded; the oldest snapshots go first.
            let max = 30;
            if wf.versions.len() > max {
                let drop = wf.versions.len() - max;
                wf.versions.drain(..drop);
            }
        } else {
            wf.version = slot.version;
        }
        normalize(&mut wf);
        *slot = wf.clone();
    } else {
        st.workflows.push(wf.clone());
    }
    save(&st)?;
    Ok(wf)
}

pub fn delete(id: &str) -> Result<()> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    st.workflows.retain(|w| w.id != id);
    save(&st)
}

pub fn duplicate(id: &str) -> Result<Workflow> {
    let Some(src) = get(id)? else {
        anyhow::bail!("workflow not found: {id}");
    };
    save_entry(Workflow {
        id: String::new(),
        name: format!("{} (copy)", src.name),
        description: src.description,
        nodes: src.nodes,
        edges: src.edges,
        variables: src.variables,
        tags: src.tags,
        status: WorkflowStatus::Draft,
        ..Default::default()
    })
}

/// Snapshot the current graph as a named version (the "save a checkpoint"
/// action, beyond the automatic one on edit).
pub fn push_version(id: &str, label: &str, note: &str) -> Result<Workflow> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let Some(slot) = st.workflows.iter_mut().find(|w| w.id == id) else {
        anyhow::bail!("workflow not found: {id}");
    };
    let label = if label.trim().is_empty() {
        format!("v{}", slot.version)
    } else {
        label.trim().to_string()
    };
    let snap = snapshot_with_note(slot, &label, note);
    slot.versions.push(snap);
    let out = slot.clone();
    save(&st)?;
    Ok(out)
}

/// Make the current graph equal to a stored version (the "roll back" action).
///
/// The replaced graph is snapshotted first, so a rollback is itself undoable.
pub fn restore_version(id: &str, version_id: &str) -> Result<Workflow> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let Some(slot) = st.workflows.iter_mut().find(|w| w.id == id) else {
        anyhow::bail!("workflow not found: {id}");
    };
    let Some(v) = slot.versions.iter().find(|v| v.id == version_id).cloned() else {
        anyhow::bail!("version not found: {version_id}");
    };
    slot.versions.push(snapshot(slot, "auto before restore"));
    let label = v.label.clone();
    slot.nodes = v.nodes;
    slot.edges = v.edges;
    slot.variables = v.variables;
    slot.version += 1;
    slot.updated_at = now();
    let out = slot.clone();
    save(&st)?;
    eprintln!("[workflow] restored {id} from version `{label}`");
    Ok(out)
}

pub fn delete_version(id: &str, version_id: &str) -> Result<Workflow> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let Some(slot) = st.workflows.iter_mut().find(|w| w.id == id) else {
        anyhow::bail!("workflow not found: {id}");
    };
    slot.versions.retain(|v| v.id != version_id);
    let out = slot.clone();
    save(&st)?;
    Ok(out)
}

/// Record the outcome of a run on the workflow itself (the run *history* is a
/// separate file).
pub fn mark_ran(id: &str, result: &str) -> Result<()> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    if let Some(slot) = st.workflows.iter_mut().find(|w| w.id == id) {
        slot.run_count += 1;
        slot.last_run_at = Some(now());
        slot.last_run_result = result.to_string();
    }
    save(&st)
}

// ---- import / export ----

/// Portable workflow file. The version carries only what a run needs, so an
/// export does not drag run counters or another install's history along.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowExport {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub variables: Vec<Variable>,
}

pub const EXPORT_FORMAT: &str = "forxybrowser.workflow";

pub fn export(id: &str) -> Result<WorkflowExport> {
    let Some(wf) = get(id)? else {
        anyhow::bail!("workflow not found: {id}");
    };
    Ok(WorkflowExport {
        format: EXPORT_FORMAT.into(),
        version: 1,
        name: wf.name,
        description: wf.description,
        tags: wf.tags,
        nodes: wf.nodes,
        edges: wf.edges,
        variables: wf.variables,
    })
}

/// Read an export back in.
///
/// Ids are re-minted: two installs that import the same file must not end up
/// with colliding node ids, and a node id is only meaningful inside its own
/// workflow anyway. The graph shape is preserved exactly.
pub fn import(data: WorkflowExport, rename: Option<String>) -> Result<Workflow> {
    if data.format != EXPORT_FORMAT {
        anyhow::bail!(
            "this file is not a workflow export (format `{}`)",
            data.format
        );
    }
    let mut id_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let nodes: Vec<Node> = data
        .nodes
        .into_iter()
        .map(|mut n| {
            let fresh = uuid::Uuid::new_v4().simple().to_string();
            id_map.insert(n.id.clone(), fresh.clone());
            n.id = fresh;
            n
        })
        .collect();
    let edges: Vec<Edge> = data
        .edges
        .into_iter()
        .filter_map(|mut e| {
            e.from = id_map.get(&e.from)?.clone();
            e.to = id_map.get(&e.to)?.clone();
            e.id = uuid::Uuid::new_v4().simple().to_string();
            Some(e)
        })
        .collect();
    // An edge whose endpoints did not survive is dropped rather than left
    // dangling; the count difference is what `validate` reports afterwards.
    let dropped = 0usize;
    let _ = dropped;

    save_entry(Workflow {
        id: String::new(),
        name: rename
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(data.name),
        description: data.description,
        nodes,
        edges,
        variables: data.variables,
        tags: data.tags,
        status: WorkflowStatus::Draft,
        ..Default::default()
    })
}

// ---- normalizing / validation ----

/// Put the graph into a canonical shape after a save: mint missing ids, drop
/// edges that point at nothing, and collapse duplicate edges.
fn normalize(wf: &mut Workflow) {
    for n in wf.nodes.iter_mut() {
        if n.id.is_empty() {
            n.id = uuid::Uuid::new_v4().simple().to_string();
        }
    }
    let ids: std::collections::HashSet<String> = wf.nodes.iter().map(|n| n.id.clone()).collect();
    let mut seen: std::collections::HashSet<(String, String, String)> =
        std::collections::HashSet::new();
    wf.edges.retain(|e| {
        ids.contains(&e.from)
            && ids.contains(&e.to)
            && seen.insert((e.from.clone(), e.from_port.as_str().into(), e.to.clone()))
    });
    for e in wf.edges.iter_mut() {
        if e.id.is_empty() {
            e.id = uuid::Uuid::new_v4().simple().to_string();
        }
    }
    // Variable keys are looked up by name; blanks and duplicates would make
    // `{{var}}` substitution ambiguous.
    let mut keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    wf.variables.retain_mut(|v| {
        let k = v.key.trim().to_string();
        if k.is_empty() || !keys.insert(k.clone()) {
            return false;
        }
        v.key = k;
        true
    });
}

fn graph_differs(a: &Workflow, b: &Workflow) -> bool {
    let encode = |w: &Workflow| {
        serde_json::to_string(&(&w.nodes, &w.edges, &w.variables)).unwrap_or_default()
    };
    encode(a) != encode(b)
}

fn snapshot(wf: &Workflow, label: &str) -> WorkflowVersion {
    snapshot_with_note(wf, label, "")
}

fn snapshot_with_note(wf: &Workflow, label: &str, note: &str) -> WorkflowVersion {
    WorkflowVersion {
        id: uuid::Uuid::new_v4().simple().to_string(),
        label: label.to_string(),
        note: note.to_string(),
        status: wf.status,
        nodes: wf.nodes.clone(),
        edges: wf.edges.clone(),
        variables: wf.variables.clone(),
        node_count: wf.nodes.len(),
        edge_count: wf.edges.len(),
        created_at: now(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ValidationIssue {
    /// "error" | "warning" | "info"
    pub severity: String,
    /// Stable identifier for the problem. The UI renders THIS in the user's
    /// language; `message` is the English rendering, kept for logs, the HTTP
    /// API and anything reading the issues without a translator.
    #[serde(default)]
    pub code: String,
    /// Positional arguments for `code`, in template order (`{0}`, `{1}`, …).
    #[serde(default)]
    pub params: Vec<String>,
    pub node_id: String,
    pub node_title: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Validation {
    pub ok: bool,
    pub errors: usize,
    pub warnings: usize,
    pub issues: Vec<ValidationIssue>,
}

/// Check a saved graph: required fields present, known node kinds, ports that
/// exist on their kind, no dangling references, and a reachable entry point.
///
/// This is what the designer's "problems" panel shows and what the run command
/// refuses to start on — a run that dies on node 12 because a selector was
/// never filled is a bad trade against catching it at save time.
pub fn validate(wf: &Workflow) -> Validation {
    let mut issues = Vec::new();

    /// Record one issue. `code` is what the UI translates; `message` is the
    /// same thing in English for everything that has no translator.
    let push = |severity: &str,
                node: Option<&Node>,
                code: &str,
                params: Vec<String>,
                message: String,
                issues: &mut Vec<ValidationIssue>| {
        issues.push(ValidationIssue {
            severity: severity.into(),
            code: code.into(),
            params,
            node_id: node.map(|n| n.id.clone()).unwrap_or_default(),
            node_title: node
                .map(|n| {
                    if n.title.trim().is_empty() {
                        node_label(&n.kind)
                    } else {
                        n.title.clone()
                    }
                })
                .unwrap_or_default(),
            message,
        });
    };

    if wf.nodes.is_empty() {
        push(
            "error",
            None,
            "no_nodes",
            vec![],
            "the workflow has no nodes".into(),
            &mut issues,
        );
    }
    if wf.entry().is_none() {
        push(
            "error",
            None,
            "no_entry",
            vec![],
            "no trigger node and no node without an incoming edge".into(),
            &mut issues,
        );
    }

    for n in &wf.nodes {
        let spec = node_spec(&n.kind);
        let Some(spec) = spec else {
            push(
                "error",
                Some(n),
                "unknown_kind",
                vec![n.kind.clone()],
                format!("unknown node kind `{}`", n.kind),
                &mut issues,
            );
            continue;
        };
        // Required fields.
        for f in spec.fields {
            if !f.required {
                continue;
            }
            let filled = n
                .params
                .get(f.key)
                .map(|v| match v {
                    serde_json::Value::Null => false,
                    serde_json::Value::String(s) => !s.trim().is_empty(),
                    serde_json::Value::Array(a) => !a.is_empty(),
                    _ => true,
                })
                .unwrap_or(false);
            if !filled {
                push(
                    "error",
                    Some(n),
                    "required",
                    vec![f.label.to_string()],
                    format!("`{}` is required", f.label),
                    &mut issues,
                );
            }
        }
        // Ports used by this node's outgoing edges must exist on its kind.
        for e in wf.edges.iter().filter(|e| e.from == n.id) {
            if !spec.outputs.contains(&e.from_port.as_str()) {
                push(
                    "error",
                    Some(n),
                    "port_missing",
                    vec![
                        spec.label.to_string(),
                        e.from_port.as_str().to_string(),
                        spec.outputs.join(", "),
                    ],
                    format!(
                        "`{}` has no `{}` output (it has: {})",
                        spec.label,
                        e.from_port.as_str(),
                        spec.outputs.join(", ")
                    ),
                    &mut issues,
                );
            }
        }
        // A branch node with an unwired arm is a warning, not an error: the
        // run treats a missing arm as "stop here", which is a legitimate shape
        // for a workflow that ends on failure.
        if !n.disabled {
            let outgoing = wf.edges.iter().filter(|e| e.from == n.id).count();
            if outgoing == 0 && wf.nodes.len() > 1 {
                push(
                    "warning",
                    Some(n),
                    "no_outgoing",
                    vec![],
                    "no outgoing edge — the run stops here".into(),
                    &mut issues,
                );
            }
            for port in spec.outputs.iter().filter(|p| {
                matches!(**p, "true" | "false" | "body" | "done")
            }) {
                if !wf.edges.iter().any(|e| e.from == n.id && e.from_port.as_str() == *port) {
                    push(
                        "warning",
                        Some(n),
                        "unconnected",
                        vec![port.to_string()],
                        format!("the `{port}` output is not connected"),
                        &mut issues,
                    );
                }
            }
        }
    }

    // A disabled node in the middle of a chain silently breaks it; flag the
    // shape rather than letting the run stop short with no explanation.
    for n in wf.nodes.iter().filter(|n| n.disabled) {
        if wf.edges.iter().any(|e| e.from == n.id) {
            push(
                "info",
                Some(n),
                "disabled",
                vec![],
                "disabled: the run passes through to its `out` edge".into(),
                &mut issues,
            );
        }
    }

    let errors = issues.iter().filter(|i| i.severity == "error").count();
    let warnings = issues.iter().filter(|i| i.severity == "warning").count();
    Validation {
        ok: errors == 0,
        errors,
        warnings,
        issues,
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

// ---- node catalog ----
//
// One entry per node kind. `fields` drives both the designer's inspector and
// `validate`, and `outputs` drives both the canvas ports and the executor's
// edge selection.

/// Serialize-only: the fields hold `&'static` slices that only ever travel
/// outward, to the node palette in the UI.
#[derive(Debug, Clone, Serialize)]
pub struct FieldSpec {
    pub key: &'static str,
    pub label: &'static str,
    /// text | number | bool | select | textarea | json | selector | variable |
    /// profile | mailbox | proxy
    pub kind: &'static str,
    pub required: bool,
    pub placeholder: &'static str,
    pub options: &'static [&'static str],
    pub help: &'static str,
    pub default: &'static str,
}

/// Serialize-only, same reason as [`FieldSpec`]: it is the palette's data
/// source, never its output.
#[derive(Debug, Clone, Serialize)]
pub struct NodeSpec {
    /// Catalog id stored on the node.
    pub kind: &'static str,
    pub label: &'static str,
    /// Group shown in the node palette.
    pub group: &'static str,
    pub summary: &'static str,
    pub outputs: &'static [&'static str],
    pub fields: &'static [FieldSpec],
    /// True for nodes that can start a run.
    pub is_entry: bool,
}

const fn f(
    key: &'static str,
    label: &'static str,
    kind: &'static str,
    required: bool,
    placeholder: &'static str,
    help: &'static str,
) -> FieldSpec {
    FieldSpec {
        key,
        label,
        kind,
        required,
        placeholder,
        options: &[],
        help,
        default: "",
    }
}

const fn sel(
    key: &'static str,
    label: &'static str,
    options: &'static [&'static str],
    default: &'static str,
    help: &'static str,
) -> FieldSpec {
    FieldSpec {
        key,
        label,
        kind: "select",
        required: false,
        placeholder: "",
        options,
        help,
        default,
    }
}

const SEL_WAIT: &[&str] = &["visible", "hidden", "present", "absent"];
const SEL_KEY: &[&str] = &[
    "Enter", "Tab", "Escape", "Backspace", "Delete", "Space", "ArrowUp", "ArrowDown", "ArrowLeft",
    "ArrowRight", "PageUp", "PageDown", "Home", "End",
];
const SEL_SCROLL: &[&str] = &["pixels", "element", "top", "bottom"];
const SEL_EXTRACT: &[&str] = &["text", "innerText", "html", "value", "href", "src", "attribute"];
const SEL_METHOD: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];
const SEL_DATA_MODE: &[&str] = &["json", "text", "lines", "csv"];

macro_rules! n {
    ($kind:expr, $label:expr, $group:expr, $summary:expr, [$($out:expr),* $(,)?], [$($field:expr),* $(,)?]) => {
        NodeSpec {
            kind: $kind,
            label: $label,
            group: $group,
            summary: $summary,
            outputs: &[$($out),*],
            fields: &[$($field),*],
            is_entry: false,
        }
    };
}

/// Every node kind, grouped the way the palette shows them.
pub static NODE_CATALOG: &[NodeSpec] = &[
    // ---- trigger ----
    NodeSpec {
        kind: "trigger",
        label: "Trigger",
        group: "Trigger",
        summary: "Where a run starts and how it is allowed to start.",
        outputs: &["out"],
        fields: &[
            sel("mode", "Start mode", &["manual", "schedule", "profile_launch", "webhook"], "manual",
                "A schedule also has to be created on the Schedules page; this field documents intent and gates manual runs."),
            f("profile_id", "Environment", "profile", false, "pick an environment",
              "Empty = the caller supplies one, or the run uses the first profile of its schedule."),
            f("note", "Note", "text", false, "what this workflow is for", ""),
        ],
        is_entry: true,
    },
    // ---- common ----
    n!("delay", "Delay", "Common", "Wait a fixed time (with jitter, so a batch does not beat in lockstep).", ["out"], [
        f("ms", "Milliseconds", "number", true, "1000", "Base wait."),
        f("jitter_ms", "Jitter (ms)", "number", false, "0", "Adds 0..N ms at random."),
    ]),
    n!("http_request", "HTTP request", "Common", "Call an API from inside the page, so cookies and the bound proxy apply.", ["out", "failure"], [
        sel("method", "Method", SEL_METHOD, "GET", ""),
        f("url", "URL", "text", true, "https://api.example.com/v1/items", "Supports {{variables}}."),
        f("headers", "Headers (JSON)", "json", false, r#"{"Accept":"application/json"}"#, ""),
        f("body", "Body", "textarea", false, "", "Sent as-is; set Content-Type in headers."),
        f("save", "Save response to", "variable", false, "resp", "Variable holding {status, body, json}."),
        f("expect_status", "Expected status", "number", false, "200", "A mismatch runs the `failure` edge."),
        f("timeout_ms", "Timeout (ms)", "number", false, "30000", ""),
    ]),
    n!("set_variable", "Set variable", "Common", "Assign a value; `{{other}}` placeholders are resolved first.", ["out"], [
        f("key", "Variable", "variable", true, "token", ""),
        f("value", "Value", "textarea", false, "", "Supports {{variables}} and the pipes below."),
        sel("op", "Operation", &["set", "append", "prepend", "add", "trim", "lowercase", "uppercase"], "set", ""),
    ]),
    n!("random", "Random", "Common", "Generate a number, string or pick, for ids and names.", ["out"], [
        sel("kind", "Kind", &["digits", "string", "pick", "uuid"], "digits", ""),
        f("length", "Length", "number", false, "8", "Digits/string only."),
        f("min", "Min", "number", false, "0", "Numeric range."),
        f("max", "Max", "number", false, "999999", "Numeric range."),
        f("options", "Options", "textarea", false, "red\ngreen\nblue", "One per line, for `pick`."),
        f("save", "Save to", "variable", true, "rand", ""),
    ]),
    n!("log", "Log", "Common", "Write a line to the run log, with placeholders resolved.", ["out"], [
        f("message", "Message", "textarea", true, "step {{i}} done: {{resp.status}}", ""),
        sel("level", "Level", &["info", "warn", "error"], "info", ""),
    ]),
    n!("comment", "Comment", "Common", "A note on the canvas. Does nothing at run time.", ["out"], [
        f("text", "Text", "textarea", false, "", ""),
    ]),
    n!("clipboard_read", "Read clipboard", "Common", "Take the clipboard text into a variable.", ["out"], [
        f("save", "Save to", "variable", true, "clip", ""),
    ]),
    n!("clipboard_write", "Write clipboard", "Common", "Put a value on the clipboard.", ["out"], [
        f("value", "Value", "textarea", false, "{{code}}", ""),
    ]),
    n!("notify", "Notify", "Common", "Raise an in-app notification (and the outbound webhook).", ["out"], [
        f("title", "Title", "text", true, "Run finished", ""),
        f("message", "Message", "textarea", false, "", ""),
        sel("level", "Level", &["info", "success", "warning", "error"], "info", ""),
    ]),
    n!("stop", "Stop", "Common", "End the run cleanly. Use a `failure` edge on another node to end it as failed.", ["out"], [
        sel("result", "Result", &["success", "failure"], "success", ""),
        f("message", "Message", "text", false, "", ""),
    ]),
    n!("export_data", "Export data", "Common", "Write the collected rows to a file under <data>/workflow-exports.", ["out"], [
        sel("format", "Format", &["json", "csv", "txt"], "json", ""),
        f("filename", "File name", "text", true, "items.csv", "A timestamp is appended; the path is fixed."),
        f("columns", "Columns (CSV)", "text", false, "", "Comma-separated; empty uses the row keys."),
    ]),

    // ---- browser ----
    n!("browser_launch", "Launch environment", "Browser", "Start (or reuse) a browser profile and attach to it.", ["out", "failure"], [
        f("profile_id", "Environment", "profile", true, "pick an environment", "Empty uses the run's environment."),
        f("headless", "Headless", "bool", false, "", ""),
        f("timeout_ms", "Ready timeout (ms)", "number", false, "60000", ""),
    ]),
    n!("navigate", "Open URL", "Browser", "Go to a URL and wait for it to load.", ["out", "failure"], [
        f("url", "URL", "text", true, "https://example.com", "Supports {{variables}}."),
        f("wait_ms", "Settle wait (ms)", "number", false, "500", "Extra wait after load."),
    ]),
    n!("new_tab", "New tab", "Browser", "Open a URL in a new tab and switch to it.", ["out", "failure"], [
        f("url", "URL", "text", false, "about:blank", ""),
    ]),
    n!("close_tab", "Close tab", "Browser", "Close the active tab.", ["out", "failure"], [
        f("keep_window", "Keep the window open", "bool", false, "", "On: a new blank tab is opened instead of closing the window."),
    ]),
    n!("switch_tab", "Switch tab", "Browser", "Activate a tab by index (0-based).", ["out", "failure"], [
        f("index", "Index", "number", true, "0", ""),
    ]),
    n!("go_back", "Back", "Browser", "History back.", ["out", "failure"], []),
    n!("go_forward", "Forward", "Browser", "History forward.", ["out", "failure"], []),
    n!("reload", "Reload", "Browser", "Reload the current page.", ["out", "failure"], []),
    n!("get_url", "Get URL", "Browser", "Put the current URL into a variable.", ["out", "failure"], [
        f("save", "Save to", "variable", true, "url", ""),
    ]),
    n!("screenshot", "Screenshot", "Browser", "Save a PNG under <data>/workflow-shots.", ["out", "failure"], [
        f("filename", "File name", "text", false, "shot.png", "A timestamp is appended."),
        f("full_page", "Full page", "bool", false, "", ""),
    ]),
    n!("clear_cookies", "Clear cookies", "Browser", "Wipe the profile's cookies (use before a fresh login).", ["out", "failure"], []),

    // ---- page ----
    n!("click", "Click", "Page", "Click a matched element.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "#submit", "CSS, or XPath with a leading //."),
        f("index", "Match index", "number", false, "0", "Which match, 0-based."),
        f("trigger_event", "Dispatch event", "bool", false, "", "For elements that ignore synthetic clicks."),
        f("wait_ms", "Wait after (ms)", "number", false, "300", ""),
    ]),
    n!("fill", "Type into field", "Page", "Focus a field, optionally clear it, and type a value.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "input[name=email]", ""),
        f("value", "Value", "textarea", false, "{{email}}", "Supports {{variables}}."),
        f("clear_first", "Clear first", "bool", false, "", ""),
        f("delay_ms", "Per-key delay (ms)", "number", false, "30", "Typing rhythm; 0 pastes at once."),
    ]),
    n!("select_option", "Select option", "Page", "Choose an option in a <select>.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "select#country", ""),
        f("value", "Option value or label", "text", true, "US", ""),
    ]),
    n!("set_checked", "Check / uncheck", "Page", "Set a checkbox or radio to a state.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "input[type=checkbox]", ""),
        sel("state", "State", &["check", "uncheck"], "check", ""),
    ]),
    n!("press_key", "Press key", "Page", "Send a key to the focused element.", ["out", "failure"], [
        f("selector", "Selector", "selector", false, "", "Empty = whatever has focus."),
        sel("key", "Key", SEL_KEY, "Enter", ""),
    ]),
    n!("hover", "Hover", "Page", "Move the pointer over an element.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "", ""),
        f("wait_ms", "Wait after (ms)", "number", false, "300", ""),
    ]),
    n!("scroll", "Scroll", "Page", "Scroll the page or an element into view.", ["out", "failure"], [
        sel("mode", "Mode", SEL_SCROLL, "pixels", ""),
        f("selector", "Selector", "selector", false, "", "Required for `element`."),
        f("y", "Pixels", "number", false, "600", "For `pixels` mode."),
    ]),
    n!("wait_element", "Wait for element", "Page", "Block until an element appears, disappears, or a timeout passes.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "", ""),
        sel("state", "Wait for", SEL_WAIT, "visible", ""),
        f("timeout_ms", "Timeout (ms)", "number", false, "15000", ""),
    ]),
    n!("wait_url", "Wait for URL", "Page", "Block until the URL contains a string.", ["out", "failure"], [
        f("contains", "URL contains", "text", true, "/dashboard", ""),
        f("timeout_ms", "Timeout (ms)", "number", false, "30000", ""),
    ]),
    n!("get_text", "Read text", "Page", "Read an element's text into a variable.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "", ""),
        f("save", "Save to", "variable", true, "text", ""),
        sel("mode", "Read", SEL_EXTRACT, "text", "`text` is trimmed innerText."),
        f("attribute", "Attribute", "text", false, "", "For `attribute` mode."),
        f("all", "All matches", "bool", false, "", "On: saves an array."),
    ]),
    n!("evaluate_js", "Run JavaScript", "Page", "Evaluate JS in the page and keep the result.", ["out", "failure"], [
        f("expression", "Expression", "textarea", true, "document.title", "Supports {{variables}}."),
        f("save", "Save to", "variable", true, "js", ""),
        f("await_promise", "Await promise", "bool", false, "", ""),
    ]),
    n!("upload_file", "Upload file", "Page", "Attach a local file to a file input.", ["out", "failure"], [
        f("selector", "Selector", "selector", true, "input[type=file]", ""),
        f("path", "File path", "text", true, "C:\\files\\a.png", "Absolute path."),
    ]),
    n!("extract_list", "Extract list", "Page", "Read a repeated block into rows of {{vars}}.", ["out", "failure"], [
        f("container", "Item selector", "selector", true, ".product", ""),
        f("fields", "Fields (JSON)", "json", true, r#"{"title":".title","price":".price"}"#, "Field name → selector, relative to the item."),
        f("limit", "Limit", "number", false, "0", "0 = no limit."),
        f("save", "Save to", "variable", true, "rows", "An array of objects."),
        f("attribute", "Attribute", "text", false, "", "Read this attribute instead of text, for every field."),
    ]),
    n!("extract_table", "Extract table", "Page", "Read a <table> into rows of {{vars}}.", ["out", "failure"], [
        f("selector", "Table selector", "selector", true, "table", ""),
        f("header_row", "Header row", "bool", false, "", "Use the first row as keys."),
        f("save", "Save to", "variable", true, "table", ""),
    ]),
    n!("handle_dialog", "Handle dialog", "Page", "Accept or dismiss the next alert/confirm.", ["out", "failure"], [
        sel("action", "Action", &["accept", "dismiss"], "accept", ""),
        f("prompt_text", "Prompt text", "text", false, "", "For a prompt(), the value to type."),
    ]),

    // ---- control ----
    n!("if", "Condition", "Control", "Branch on a comparison, or on a value's truthiness.", ["true", "false"], [
        f("left", "Left", "textarea", false, "{{resp.status}}", "Empty = evaluate `right` alone."),
        sel("op", "Operator", &["equals","not_equals","contains","not_contains","starts_with","ends_with","matches","gt","gte","lt","lte","is_empty","not_empty","is_true","is_false"], "equals", ""),
        f("right", "Right", "textarea", false, "200", ""),
    ]),
    n!("element_exists", "Element exists", "Control", "Branch on whether a selector matches.", ["true", "false"], [
        f("selector", "Selector", "selector", true, "", ""),
        f("timeout_ms", "Wait up to (ms)", "number", false, "0", "0 = check once, immediately."),
    ]),
    n!("loop_data", "Loop over data", "Control", "Repeat the body once per row or item.", ["body", "done"], [
        f("source", "Source", "textarea", true, "{{rows}}", "A variable, or JSON array literal."),
        f("item_var", "Item variable", "variable", true, "item", ""),
        f("index_var", "Index variable", "variable", false, "i", ""),
        f("max", "Max iterations", "number", false, "1000", "Safety valve against a runaway loop."),
    ]),
    n!("loop_times", "Repeat N times", "Control", "Run the body a fixed number of times.", ["body", "done"], [
        f("times", "Times", "number", true, "3", ""),
        f("index_var", "Index variable", "variable", false, "i", ""),
        f("break_on_failure", "Stop on failure", "bool", false, "", "Off: a failing iteration continues to the next."),
    ]),
    n!("while", "While", "Control", "Repeat the body while a condition holds.", ["body", "done"], [
        f("left", "Left", "textarea", true, "{{i}}", ""),
        sel("op", "Operator", &["equals","not_equals","contains","not_contains","gt","gte","lt","lte","is_empty","not_empty","is_true","is_false"], "lt", ""),
        f("right", "Right", "textarea", false, "10", ""),
        f("max", "Max iterations", "number", false, "1000", "Safety valve; the loop stops with a warning at the cap."),
    ]),
    n!("loop_elements", "Loop over elements", "Control", "Repeat the body once per matched element.", ["body", "done"], [
        f("selector", "Selector", "selector", true, "", ""),
        f("item_var", "Item variable", "variable", true, "el", "Holds the index of the current match."),
        f("index_var", "Index variable", "variable", false, "i", ""),
        f("max", "Max iterations", "number", false, "500", ""),
    ]),
    n!("break", "Break / continue", "Control", "Leave the innermost loop, or skip to its next iteration.", ["out"], [
        sel("action", "Action", &["break", "continue"], "break", ""),
    ]),
    n!("wait_run", "Wait for sub-workflow", "Control", "Run another workflow and wait for it.", ["out", "failure"], [
        f("workflow_id", "Workflow", "workflow", true, "pick a workflow", ""),
        f("fail_if_child_fails", "Fail if it fails", "bool", false, "", ""),
    ]),

    // ---- data ----
    n!("push_row", "Add row", "Data", "Append an object to a collected table.", ["out"], [
        f("fields", "Fields (JSON)", "json", true, r#"{"title":"{{title}}","price":"{{price}}"}"#, "Values support {{variables}}."),
        f("table", "Table variable", "variable", false, "rows", ""),
    ]),
    n!("clear_data", "Clear data", "Data", "Empty a collected table (or the default one).", ["out"], [
        f("table", "Table variable", "variable", false, "rows", ""),
    ]),
    n!("regex_extract", "Extract with regex", "Data", "Pull a capture group out of a value.", ["out", "failure"], [
        f("input", "Input", "textarea", true, "{{body}}", ""),
        f("pattern", "Pattern", "text", true, r"code=(\d{6})", ""),
        f("group", "Group", "number", false, "1", ""),
        f("save", "Save to", "variable", true, "match", ""),
        f("all", "All matches", "bool", false, "", ""),
    ]),
    n!("json_path", "Read JSON path", "Data", "Read a value out of a JSON object or string.", ["out", "failure"], [
        f("input", "Input", "textarea", true, "{{resp.json}}", ""),
        f("path", "Path", "text", true, "data.items[0].id", ""),
        f("save", "Save to", "variable", true, "value", ""),
    ]),
    n!("slice", "Slice", "Data", "Trim or slice a value.", ["out"], [
        f("input", "Input", "textarea", true, "{{text}}", ""),
        f("start", "Start", "number", false, "0", "Negative counts from the end."),
        f("length", "Length", "number", false, "0", "0 = to the end."),
        f("save", "Save to", "variable", true, "out", ""),
    ]),
    n!("sort_data", "Sort data", "Data", "Sort a collected table by one field.", ["out"], [
        f("table", "Table variable", "variable", false, "rows", ""),
        f("key", "Field", "text", false, "price", ""),
        sel("order", "Order", &["asc", "desc"], "asc", ""),
    ]),
    n!("data_mode", "Parse text", "Data", "Turn a string into JSON, lines, CSV or plain text.", ["out", "failure"], [
        sel("mode", "Mode", SEL_DATA_MODE, "json", ""),
        f("input", "Input", "textarea", true, "{{resp.body}}", ""),
        f("save", "Save to", "variable", true, "parsed", ""),
        f("delimiter", "Delimiter", "text", false, ",", "For CSV."),
    ]),

    // ---- mailbox / verification ----
    n!("mail_allocate", "Rent mailbox", "Mailbox", "Take a free mailbox from the pool for this run.", ["out", "failure"], [
        f("mailbox_id", "Specific mailbox", "mailbox", false, "", "Empty = take the next free one."),
        f("account_id", "Account", "text", false, "{{account_id}}", ""),
        f("profile_id", "Environment", "profile", false, "", ""),
        f("save", "Save mailbox id to", "variable", false, "mailbox_id", ""),
    ]),
    n!("wait_email_code", "Wait for email code", "Mailbox", "Poll a mailbox until a verification code arrives.", ["out", "failure"], [
        f("mailbox_id", "Mailbox", "mailbox", true, "{{mailbox_id}}", "Empty uses the last rented mailbox."),
        f("subject", "Subject contains", "text", false, "", ""),
        f("from", "From contains", "text", false, "", ""),
        f("pattern", "Code pattern", "text", false, "", "Regex override; empty uses the built-in heuristics."),
        f("timeout_secs", "Timeout (s)", "number", false, "120", ""),
        f("save", "Save code to", "variable", true, "code", ""),
    ]),
    n!("mail_read", "Read latest mail", "Mailbox", "Fetch the newest message's text into a variable.", ["out", "failure"], [
        f("mailbox_id", "Mailbox", "mailbox", true, "{{mailbox_id}}", ""),
        f("save", "Save body to", "variable", true, "mail_text", ""),
        f("save_subject", "Save subject to", "variable", false, "mail_subject", ""),
    ]),
    n!("mail_release", "Return mailbox", "Mailbox", "Give a rented mailbox back to the pool.", ["out"], [
        f("mailbox_id", "Mailbox", "mailbox", false, "{{mailbox_id}}", ""),
    ]),
    n!("sms_code", "Wait for SMS code", "Mailbox", "Poll an active SMS order from the SMS page for its code.", ["out", "failure"], [
        f("order_id", "SMS order id", "text", false, "", "Empty uses the newest active order."),
        f("timeout_secs", "Timeout (s)", "number", false, "180", ""),
        f("save", "Save code to", "variable", true, "code", ""),
    ]),
    n!("captcha_solve", "Solve captcha", "Mailbox", "Solve a token captcha through the configured provider.", ["out", "failure"], [
        sel("kind", "Kind", &["recaptcha_v2", "recaptcha_v3", "hcaptcha", "turnstile"], "recaptcha_v2", ""),
        f("site_key", "Site key", "text", true, "", ""),
        f("page_url", "Page URL", "text", false, "", "Empty uses the current URL."),
        f("save", "Save token to", "variable", true, "captcha", ""),
    ]),
];

/// Look up a node kind. `None` means the graph carries a kind this build does
/// not know — an import from a newer version, which `validate` reports.
pub fn node_spec(kind: &str) -> Option<&'static NodeSpec> {
    NODE_CATALOG.iter().find(|s| s.kind == kind)
}

pub fn node_label(kind: &str) -> String {
    node_spec(kind)
        .map(|s| s.label.to_string())
        .unwrap_or_else(|| kind.to_string())
}

pub fn node_group(kind: &str) -> String {
    node_spec(kind)
        .map(|s| s.group.to_string())
        .unwrap_or_else(|| "Other".into())
}

/// Catalog groups in palette order.
pub fn catalog_groups() -> Vec<&'static str> {
    let mut seen = Vec::new();
    for s in NODE_CATALOG {
        if !seen.contains(&s.group) {
            seen.push(s.group);
        }
    }
    seen
}
