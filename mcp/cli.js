#!/usr/bin/env node
// forxy CLI: run test cases / baselines from a terminal or CI pipeline.
//
// Exit codes: 0 = passed, 1 = failed, 2 = usage/connection error — so a
// pipeline can gate on `node mcp/cli.js run-case ...` directly.
//
// Usage:
//   FORXY_TOKEN=<jwt> node mcp/cli.js list-cases
//   FORXY_TOKEN=<jwt> node mcp/cli.js run-case --profile <id> --case <id>
//   FORXY_TOKEN=<jwt> node mcp/cli.js run-matrix --case <id> --profiles <id1,id2>
//
// Options: --base http://127.0.0.1:40326 (default), --token <jwt>
// (or env FORXY_TOKEN), --timeout <secs> (default 300).

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const i = args.indexOf(`--${name}`);
  return i >= 0 && args[i + 1] && !args[i + 1].startsWith("--") ? args[i + 1] : fallback;
};
const command = args[0];
const BASE = flag("base", "http://127.0.0.1:40326").replace(/\/+$/, "");
const TOKEN = flag("token", process.env.FORXY_TOKEN || "");
const TIMEOUT_SECS = Number(flag("timeout", "300")) || 300;

function die(msg, code = 2) {
  console.error(`error: ${msg}`);
  process.exit(code);
}

async function api(path, init) {
  if (!TOKEN) die("missing token: pass --token <jwt> or set FORXY_TOKEN (copy it from the API page)");
  let resp;
  try {
    resp = await fetch(`${BASE}${path}`, {
      ...init,
      headers: { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json", ...(init?.headers || {}) },
      signal: AbortSignal.timeout(TIMEOUT_SECS * 1000),
    });
  } catch (e) {
    die(`cannot reach ${BASE}: ${e.message}`);
  }
  const text = await resp.text();
  let body = null;
  try {
    body = JSON.parse(text);
  } catch {
    body = { raw: text };
  }
  if (!resp.ok) {
    const detail = body?.error || body?.message || text.slice(0, 200);
    die(`HTTP ${resp.status} on ${path}: ${detail}`, 2);
  }
  return body;
}

function printRun(run, profileId) {
  const head = profileId ? `[${profileId}]` : "";
  console.log(`${head} ${run.passed ? "PASS" : "FAIL"} · ${run.total} assertions · ${run.failed} failed · observed ${run.observed} packets · ${run.duration_ms} ms`);
  if (run.note) console.log(`  note: ${run.note}`);
  for (const r of run.results || []) {
    console.log(`  ${r.passed ? "  ok " : "  FAIL"} ${r.label} — ${r.detail}`);
  }
}

async function main() {
  switch (command) {
    case "list-cases": {
      const { cases } = await api("/test-cases");
      if (!cases.length) {
        console.log("no test cases saved");
        return;
      }
      for (const c of cases) {
        const last = c.last_run ? (c.last_run.passed ? "PASS" : "FAIL") : "never run";
        console.log(`${c.id}  ${c.name}  (${c.assertions.length} assertions, ${c.window_ms / 1000}s window, last: ${last})`);
      }
      break;
    }
    case "run-case": {
      const profile = flag("profile");
      const caseId = flag("case");
      if (!profile || !caseId) die("usage: run-case --profile <id> --case <id>");
      const cid = await resolveCase(caseId);
      const out = await api(`/profiles/${encodeURIComponent(profile)}/test-cases/${encodeURIComponent(cid)}/run`, { method: "POST" });
      printRun(out.run, out.profile_id);
      process.exit(out.run.passed ? 0 : 1);
      break;
    }
    case "run-matrix": {
      const caseId = flag("case");
      const profiles = (flag("profiles") || "").split(",").map((s) => s.trim()).filter(Boolean);
      if (!caseId || profiles.length === 0) die("usage: run-matrix --case <id> --profiles <id1,id2,...>");
      const cid = await resolveCase(caseId);
      const out = await api(`/test-cases/${encodeURIComponent(cid)}/run-matrix`, {
        method: "POST",
        body: JSON.stringify({ profile_ids: profiles }),
      });
      console.log(`${out.case_name}: ${out.passed}/${out.total} environments passed`);
      for (const r of out.results) {
        if (r.run) printRun(r.run, r.profile_id);
        else console.log(`[${r.profile_id}] FAIL · ${r.error || "no result"}`);
      }
      process.exit(out.all_passed ? 0 : 1);
      break;
    }
    case "aggregate": {
      const profile = flag("profile");
      const by = flag("by", "host");
      if (!profile) die("usage: aggregate --profile <id> [--by host|method|type|status]");
      const d = await api(`/profiles/${encodeURIComponent(profile)}/packets/aggregate?by=${encodeURIComponent(by)}`);
      const fmtB = (n) => (n >= 1048576 ? `${(n / 1048576).toFixed(1)} MB` : n >= 1024 ? `${(n / 1024).toFixed(1)} KB` : `${n} B`);
      console.log(`${d.total} packets · ${d.bucket_count} buckets (by ${d.by})`);
      for (const b of d.buckets) {
        console.log(`  ${String(b.key).padEnd(30)} ${String(b.count).padStart(6)}  errs ${b.errors}  ${fmtB(b.bytes).padStart(10)}  avg ${Math.round(b.avg_ms)} ms  max ${Math.round(b.max_ms)} ms`);
      }
      break;
    }
    case "diff-baseline": {
      const profile = flag("profile");
      const name = flag("name");
      if (!profile || !name) die("usage: diff-baseline --profile <id> --name <baseline>");
      const d = await api(`/profiles/${encodeURIComponent(profile)}/har-baselines/${encodeURIComponent(name)}/diff`);
      console.log(`${d.ok ? "NO CHANGES" : "CHANGES"} · baseline ${d.summary.baseline_endpoints} → current ${d.summary.current_endpoints} endpoints (+${d.summary.added} -${d.summary.removed} ~${d.summary.changed})`);
      for (const e of d.added || []) console.log(`  + ${e.key}`);
      for (const e of d.removed || []) console.log(`  - ${e.key}`);
      for (const e of d.changed || []) console.log(`  ~ ${e.key}${e.status ? ` status ${e.status.from}→${e.status.to}` : ""}`);
      process.exit(d.ok ? 0 : 1);
      break;
    }
    case "run-vars": {
      const profile = flag("profile");
      const caseId = flag("case");
      const setsRaw = flag("vars");
      if (!profile || !caseId) die("usage: run-vars --profile <id> --case <id> --vars '<json array of objects>'");
      let varSets = null;
      if (setsRaw) {
        try {
          varSets = JSON.parse(setsRaw);
        } catch (e) {
          die(`--vars must be a JSON array of objects: ${e.message}`);
        }
        if (!Array.isArray(varSets)) die("--vars must be a JSON array of objects");
      }
      const cid = await resolveCase(caseId);
      const out = await api(`/profiles/${encodeURIComponent(profile)}/test-cases/${encodeURIComponent(cid)}/run-vars`, {
        method: "POST",
        body: JSON.stringify({ var_sets: varSets, timeout_ms: null }),
      });
      console.log(`${out.case_name}: ${out.passed}/${out.total} variable sets passed`);
      for (const r of out.results) {
        const label = Object.entries(r.vars || {}).map(([k, v]) => `${k}=${v}`).join(" ") || "(no vars)";
        if (r.run) printRun(r.run, label);
        else console.log(`[${label}] FAIL · ${r.error || "no result"}`);
      }
      process.exit(out.all_passed ? 0 : 1);
      break;
    }
    case "compare-archives": {
      const baseline = flag("baseline");
      const current = flag("current");
      if (!baseline || !current) die("usage: compare-archives --baseline <archive> --current <archive>");
      const d = await api(
        `/packet-compares?baseline=${encodeURIComponent(baseline)}&current=${encodeURIComponent(current)}`,
      );
      console.log(
        `${d.identical ? "IDENTICAL" : "DIFFERENT"} · ${d.baseline_name} → ${d.current_name} · ${d.differences.length} differences (${d.summary.regressions} regressions)`,
      );
      for (const e of d.differences || []) console.log(`  ${e.kind.padEnd(18)} ${e.detail}`);
      // Regressions (added/removed endpoints, status changes) fail the run;
      // pure latency/body drift is reported but does not gate the pipeline.
      process.exit(d.summary.regressions > 0 ? 1 : 0);
      break;
    }
    default:
      die(`usage: cli.js <list-cases | run-case | run-vars | run-matrix | aggregate | diff-baseline | compare-archives> [options]`);
  }
}

// A case may be referenced by id (tc_...) or by its human name.
async function resolveCase(idOrName) {
  if (/^tc_/.test(idOrName)) return idOrName;
  const { cases } = await api("/test-cases");
  const hit = (cases || []).find((c) => c.name === idOrName || c.id === idOrName);
  if (!hit) die(`no test case \`${idOrName}\``);
  return hit.id;
}

main().catch((e) => die(e.message));
