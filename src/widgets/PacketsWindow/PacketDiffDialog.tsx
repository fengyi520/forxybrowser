import { useMemo, useState } from "react";
import { DialogModal } from "@proxyshard/shardx-ui-kit";
import type { PacketRecord } from "../../entities/packets";

/**
 * 两条请求的逐字段对比。
 *
 * 排查时的常见问题：「同一条接口，这次的响应和上次有什么不一样？」——
 * 参数变了？多了一个字段？状态码从 200 变成 403？靠肉眼在两个详情页之间
 * 来回看很累。
 *
 * 对比维度：URL / 方法 / 状态码 / 耗时 / 响应体大小 / 请求头 / 响应头 /
 * 请求体 / 响应体（JSON 逐 key 路径比，非 JSON 退化成文本差异）。
 */

type Row = {
  field: string;
  a: string;
  b: string;
  same: boolean;
};

/** 头名归一化：大小写不敏感，但展示时保留 A 侧写法。 */
function headerRows(
  a: Record<string, string>,
  b: Record<string, string>,
  label: string,
): Row[] {
  const keys = Array.from(new Set([...Object.keys(a), ...Object.keys(b)])).sort();
  const lower = new Map(keys.map((k) => [k.toLowerCase(), k]));
  const rows: Row[] = [];
  for (const lk of Array.from(new Set(keys.map((k) => k.toLowerCase()))).sort()) {
    const ak = lower.get(lk);
    const av = ak ? (a[ak] ?? "") : "";
    const bv = ak ? (b[ak] ?? "") : "";
    rows.push({
      field: `${label}:${ak ?? lk}`,
      a: av,
      b: bv,
      same: av === bv,
    });
  }
  return rows;
}

/** JSON 扁平化到 `a.b[].c` 路径（与后端 packet_diff 同口径）。 */
function flatten(v: unknown, prefix = "", depth = 0, out: Record<string, string> = {}) {
  if (depth > 6) return out;
  if (v === null || v === undefined) {
    out[prefix || "$"] = String(v);
    return out;
  }
  if (Array.isArray(v)) {
    if (!prefix) out["$"] = `array(${v.length})`;
    v.forEach((item, i) => flatten(item, `${prefix}[${i}]`, depth + 1, out));
    return out;
  }
  if (typeof v === "object") {
    const obj = v as Record<string, unknown>;
    const keys = Object.keys(obj);
    if (!prefix) out["$"] = `object(${keys.length})`;
    for (const k of keys) flatten(obj[k], prefix ? `${prefix}.${k}` : k, depth + 1, out);
    return out;
  }
  out[prefix || "$"] = String(v);
  return out;
}

function bodyRows(a: PacketRecord, b: PacketRecord): Row[] {
  const at = a.body_text ?? "";
  const bt = b.body_text ?? "";
  if (!at && !bt) return [];
  let aj: unknown;
  let bj: unknown;
  let isJson = false;
  try {
    aj = JSON.parse(at);
    bj = JSON.parse(bt);
    isJson = true;
  } catch {
    isJson = false;
  }
  if (!isJson) {
    return [
      {
        field: "响应体",
        a: at.length > 400 ? `${at.slice(0, 400)}…` : at,
        b: bt.length > 400 ? `${bt.slice(0, 400)}…` : bt,
        same: at === bt,
      },
    ];
  }
  const af = flatten(aj);
  const bf = flatten(bj);
  const paths = Array.from(new Set([...Object.keys(af), ...Object.keys(bf)])).sort();
  return paths.map((p) => ({
    field: `响应体.${p}`,
    a: af[p] ?? "(无)",
    b: bf[p] ?? "(无)",
    same: af[p] === bf[p],
  }));
}

function requestBodyRows(a: PacketRecord, b: PacketRecord): Row[] {
  const at = a.post_data ?? "";
  const bt = b.post_data ?? "";
  if (!at && !bt) return [];
  return [
    {
      field: "请求体",
      a: at.length > 400 ? `${at.slice(0, 400)}…` : at,
      b: bt.length > 400 ? `${bt.slice(0, 400)}…` : bt,
      same: at === bt,
    },
  ];
}

export function PacketDiffDialog({
  a,
  b,
  onClose,
}: {
  a: PacketRecord;
  b: PacketRecord;
  onClose: () => void;
}) {
  const rows = useMemo<Row[]>(() => {
    const base: Row[] = [
      {
        field: "方法",
        a: a.method,
        b: b.method,
        same: a.method === b.method,
      },
      {
        field: "URL",
        a: a.url,
        b: b.url,
        same: a.url === b.url,
      },
      {
        field: "状态码",
        a: a.status == null ? "-" : String(a.status),
        b: b.status == null ? "-" : String(b.status),
        same: a.status === b.status,
      },
      {
        field: "耗时",
        a: a.duration_ms == null ? "-" : `${a.duration_ms} ms`,
        b: b.duration_ms == null ? "-" : `${b.duration_ms} ms`,
        same: a.duration_ms === b.duration_ms,
      },
      {
        field: "响应体大小",
        a: `${a.body_bytes} B`,
        b: `${b.body_bytes} B`,
        same: a.body_bytes === b.body_bytes,
      },
      {
        field: "缓存",
        a: a.cache_source ?? (a.cached ? "cached" : "-"),
        b: b.cache_source ?? (b.cached ? "cached" : "-"),
        same: (a.cache_source ?? "") === (b.cache_source ?? ""),
      },
    ];
    return [
      ...base,
      ...headerRows(a.request_headers ?? {}, b.request_headers ?? {}, "请求头"),
      ...headerRows(a.response_headers ?? {}, b.response_headers ?? {}, "响应头"),
      ...requestBodyRows(a, b),
      ...bodyRows(a, b),
    ];
  }, [a, b]);

  const diffs = rows.filter((r) => !r.same);
  const [showOnlyDiff, setShowOnlyDiff] = useState(true);
  const visible = showOnlyDiff ? diffs : rows;

  return (
    <DialogModal
      open
      onClose={onClose}
      title="请求对比"
      confirmLabel="关闭"
      onConfirm={onClose}
      cancelLabel="关闭"
      onCancel={onClose}
    >
      <div className="flex flex-col gap-2 py-3">
        <div className="flex items-center gap-3 text-[11px] text-text-soft-400">
          <span>
            A：{a.method} {a.url.slice(0, 60)}
          </span>
          <span>
            B：{b.method} {b.url.slice(0, 60)}
          </span>
        </div>
        <div className="flex items-center gap-3 text-[11px]">
          <span className="text-text-sub-600">
            共 {rows.length} 个字段，{diffs.length} 处不同
          </span>
          <button
            type="button"
            className="rounded-[4px] border border-stroke-soft-200 px-1.5 py-0.5 text-text-soft-400 hover:border-primary-base hover:text-primary-base"
            onClick={() => setShowOnlyDiff(!showOnlyDiff)}
          >
            {showOnlyDiff ? "显示全部字段" : "只看差异"}
          </button>
        </div>
        <div className="max-h-[420px] overflow-y-auto rounded-[6px] ring-1 ring-inset ring-stroke-soft-200">
          <table className="w-full border-collapse text-[11px]">
            <thead>
              <tr className="bg-bg-weak-50 text-left text-text-soft-400">
                <th className="px-2 py-1.5 font-medium">字段</th>
                <th className="px-2 py-1.5 font-medium">A</th>
                <th className="px-2 py-1.5 font-medium">B</th>
              </tr>
            </thead>
            <tbody>
              {visible.map((r) => (
                <tr
                  key={r.field}
                  className={r.same ? "border-t border-stroke-soft-200" : "border-t border-stroke-soft-200 bg-error-alpha-10"}
                >
                  <td className="px-2 py-1 align-top text-text-soft-400">{r.field}</td>
                  <td className="max-w-[220px] break-all px-2 py-1 align-top">{r.a || "-"}</td>
                  <td className="max-w-[220px] break-all px-2 py-1 align-top">{r.b || "-"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </DialogModal>
  );
}
