import { useCallback, useEffect, useState } from "react";
import { Input, DialogModal } from "@proxyshard/shardx-ui-kit";
import {
  packetViewsList,
  packetViewsSave,
  packetViewsDelete,
  type PacketQuery,
  type SavedView,
} from "../../entities/packets";

/**
 * 保存的搜索视图：一组可复用的筛选条件。
 *
 * 排查一次问题的典型节奏是「筛 → 看 → 改条件 → 再看」。搜索框里的条件组合
 * （`status:4xx domain:api.example.com`）敲一次很费劲，改一次更费劲。
 * 视图把这组条件存下来，给它起个名字，点一下就回来了。
 */
export function SavedViewsBar({
  query,
  onApply,
}: {
  query: PacketQuery;
  onApply: (q: PacketQuery) => void;
}) {
  const [views, setViews] = useState<SavedView[]>([]);
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const refresh = useCallback(async () => {
    try {
      const r = await packetViewsList();
      setViews(r.views ?? []);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const save = async () => {
    const n = name.trim();
    if (!n) {
      setError("视图名称不能为空");
      return;
    }
    setBusy(true);
    setError("");
    try {
      await packetViewsSave(n, query);
      setName("");
      setOpen(false);
      await refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (id: string) => {
    setBusy(true);
    try {
      await packetViewsDelete(id);
      await refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <div className="flex flex-wrap items-center gap-1.5">
        {views.map((v) => (
          <span
            key={v.id}
            className="group inline-flex items-center gap-1 rounded-[4px] bg-bg-soft-200 px-1.5 py-0.5 text-[11px] text-text-sub-600"
          >
            <button
              type="button"
              className="hover:text-primary-base"
              onClick={() => onApply(v.query)}
              title={describe(v.query)}
            >
              {v.name}
            </button>
            <button
              type="button"
              className="text-text-soft-400 opacity-0 transition-opacity group-hover:opacity-100 hover:text-error-base"
              onClick={() => void remove(v.id)}
              title="删除视图"
              disabled={busy}
            >
              ×
            </button>
          </span>
        ))}
        <button
          type="button"
          className="rounded-[4px] border border-stroke-soft-200 px-1.5 py-0.5 text-[11px] text-text-soft-400 hover:border-primary-base hover:text-primary-base"
          onClick={() => setOpen(true)}
          title="把当前筛选条件存下来"
        >
          ＋ 保存视图
        </button>
      </div>

      {open && (
        <DialogModal
          open
          onClose={() => setOpen(false)}
          title="保存当前筛选条件"
          confirmLabel="保存"
          onConfirm={() => void save()}
          isDisabled={!name.trim() || busy}
          cancelLabel="取消"
          onCancel={() => setOpen(false)}
        >
          <div className="flex flex-col gap-3 py-4">
            <Input
              label="视图名称"
              inputSize="small"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="例如：注册接口 4xx"
            />
            <p className="m-0 text-[11px] text-text-soft-400">
              当前条件：{describe(query)}
            </p>
            {error && <p className="m-0 text-[11px] text-error-base">{error}</p>}
          </div>
        </DialogModal>
      )}
    </>
  );
}

/** 把查询条件渲染成一行可读文本（标题提示 + 保存确认都用它）。 */
export function describe(q: PacketQuery): string {
  const parts: string[] = [];
  if (q.q) parts.push(q.q);
  if (q.status) parts.push(`status:${q.status}`);
  if (q.domain) parts.push(`domain:${q.domain}`);
  if (q.method) parts.push(`method:${q.method}`);
  if (q.mime) parts.push(`mime:${q.mime}`);
  if (q.type) parts.push(`type:${q.type}`);
  if (q.min_size != null) parts.push(`larger-than:${q.min_size}`);
  if (q.slower_than != null) parts.push(`slower-than:${q.slower_than}`);
  return parts.length ? parts.join(" ") : "（无条件）";
}
