import { translate } from "./index";

/// Render a backend-produced diagnostic in the UI language.
///
/// The launcher's Rust side cannot pick the language — the choice lives in the
/// renderer — so it sends a stable `code` plus positional `params` alongside the
/// English `message`. This resolves that pair against a table here and falls
/// back to the English message for a code this build does not know yet (an
/// older UI against a newer backend, or the reverse).
///
/// `{0}`, `{1}`… in the table stand for the params.
export function backendText(
  code: string | undefined,
  params: string[] | undefined,
  fallback: string,
  table: Record<string, string>,
): string {
  const template = code ? table[code] : undefined;
  if (!template) return fallback;
  let out = template;
  (params ?? []).forEach((p, i) => {
    out = out.split(`{${i}}`).join(p);
  });
  return out;
}

/// Validation problems from `workflow::validate`.
export const VALIDATION_TEXT: Record<string, string> = {
  no_nodes: "工作流里没有任何节点",
  no_entry: "没有触发器节点，也没有可作为入口的无入边节点",
  unknown_kind: "未知的节点类型 `{0}`",
  required: "`{0}` 是必填项",
  port_missing: "`{0}` 没有 `{1}` 输出（它有的是：{2}）",
  no_outgoing: "没有出线 —— 运行会停在这里",
  unconnected: "`{0}` 输出未连接",
  disabled: "已静音：运行会沿它的 `out` 连线继续",
};

/// Why a subscription node cannot be used, from `proxy_sub`.
export const SKIPPED_TEXT: Record<string, string> = {
  unsupported:
    "{0} 需要本地协议中转（xray / sing-box）才能交给浏览器；本版本只能启动 http、https 与 socks5 出口",
  malformed: "{0} 节点格式有问题：{1}",
  unmatched: "{0} 行不匹配任何已知的代理格式",
};

/// Localize a validation issue.
export function validationText(issue: {
  code?: string;
  params?: string[];
  message: string;
}): string {
  return backendText(issue.code, issue.params, issue.message, VALIDATION_TEXT);
}

/// Localize a skipped-node reason.
export function skippedText(node: {
  code?: string;
  params?: string[];
  reason: string;
}): string {
  return backendText(node.code, node.params, node.reason, SKIPPED_TEXT);
}

/// Keep `translate` reachable for callers that already have a key.
export { translate };
