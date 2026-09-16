import { useCallback, useEffect, useState } from "react";
import { Alert, Button, DialogModal, Input, Switch, Textarea } from "@proxyshard/shardx-ui-kit";
import {
  breakpointContinue,
  breakpointContinueAll,
  breakpointFail,
  breakpointGet,
  breakpointSet,
  packetArchiveDelete,
  packetArchiveList,
  packetArchiveLoad,
  packetArchiveSave,
  packetImportHar,
  packetLoadPersisted,
  type BreakpointConfig,
  type BreakpointHold,
} from "../../entities/packets";
import { toast } from "../../shared/lib/toast";
import { fmtBytes } from "./format";

/// Interactive breakpoint console: toggle, and a verdict queue for parked
/// requests (release / release-with-edits / fail). Parked requests hang their
/// page, so the dialog nudges towards resolving them.
export function BreakpointsDialog({ profileId, onClose }: { profileId: string; onClose: () => void }) {
  const [cfg, setCfg] = useState<BreakpointConfig | null>(null);
  const [holds, setHolds] = useState<BreakpointHold[]>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  const [editUrl, setEditUrl] = useState("");
  const [editBody, setEditBody] = useState("");

  const load = useCallback(async () => {
    try {
      const r = await breakpointGet(profileId);
      setCfg(r.breakpoint);
      setHolds(r.holds ?? []);
    } catch (e) {
      setErr(String(e));
    }
  }, [profileId]);

  useEffect(() => {
    void load();
  }, [load]);

  const toggle = async (enabled: boolean) => {
    setBusy(true);
    setErr("");
    try {
      await breakpointSet(profileId, {
        enabled,
        url: cfg?.url ?? "",
        method: cfg?.method ?? "",
      });
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const patch = async (p: Partial<BreakpointConfig>) => {
    setBusy(true);
    setErr("");
    try {
      await breakpointSet(profileId, {
        enabled: cfg?.enabled ?? false,
        url: cfg?.url ?? "",
        method: cfg?.method ?? "",
        ...p,
      });
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const release = async (h: BreakpointHold) => {
    setBusy(true);
    try {
      await breakpointContinue(profileId, h.key);
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const releaseEdited = async (h: BreakpointHold) => {
    setBusy(true);
    try {
      await breakpointContinue(profileId, h.key, {
        url: editUrl.trim() || undefined,
        post_data: editBody.trim() || undefined,
      });
      setEditing(null);
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const fail = async (h: BreakpointHold) => {
    setBusy(true);
    try {
      await breakpointFail(profileId, h.key);
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const releaseAll = async () => {
    setBusy(true);
    try {
      await breakpointContinueAll(profileId);
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="断点（拦停改包）"
      subtitle="命中的请求会停在发出前，等你决定放行、改参或失败"
      confirmLabel="完成"
      onConfirm={onClose}
      cancelLabel="关闭"
      onCancel={onClose}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-3">
        {err && <Alert status="error" title={err} />}

        <Switch
          label={`断点开关${cfg?.enabled ? "（生效中）" : ""}`}
          checked={cfg?.enabled ?? false}
          onChange={(v) => void toggle(v)}
        />
        <div className="grid grid-cols-[1fr_110px] gap-3">
          <Input
            label="URL 匹配（空 = 拦全部，支持 * 通配）"
            inputSize="small"
            value={cfg?.url ?? ""}
            onChange={(e) => void patch({ url: e.target.value })}
            placeholder="*/api/*"
            className="mono"
          />
          <Input
            label="方法（可选）"
            inputSize="small"
            value={cfg?.method ?? ""}
            onChange={(e) => void patch({ method: e.target.value })}
            placeholder="POST"
          />
        </div>

        <div className="flex items-center justify-between">
          <span className="text-label-xs text-text-strong-950">
            待决请求 <span className="ml-1 rounded-[4px] bg-bg-weak-50 px-1.5 py-px text-[10.5px] tabular-nums text-text-sub-600">{holds.length}</span>
          </span>
          {holds.length > 0 && (
            <Button variant="neutral" mode="stroke" size="2xsmall" isLoading={busy} onClick={() => void releaseAll()}>
              全部放行
            </Button>
          )}
        </div>

        {holds.length === 0 ? (
          <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
            {cfg?.enabled
              ? "断点已开启，等待命中。被拦下的请求会让页面一直等待——看完记得放行或失败。"
              : "断点未开启。打开开关并给出 URL 匹配后，浏览器发出的匹配请求会先停在这里。"}
          </p>
        ) : (
          <div className="flex flex-col divide-y divide-stroke-soft-200">
            {holds.map((h) => (
              <div key={h.key} className="py-2">
                {editing === h.key ? (
                  <div className="flex flex-col gap-2">
                    <Input
                      label="放行前改 URL"
                      inputSize="small"
                      value={editUrl}
                      onChange={(e) => setEditUrl(e.target.value)}
                      className="mono"
                    />
                    <Textarea
                      label="放行前改 body"
                      value={editBody}
                      onChange={(e) => setEditBody(e.target.value)}
                      className="mono"
                      rows={3}
                    />
                    <div className="flex items-center gap-2">
                      <Button variant="primary" mode="filled" size="2xsmall" isLoading={busy} onClick={() => void releaseEdited(h)}>
                        放行
                      </Button>
                      <Button variant="neutral" mode="ghost" size="2xsmall" onClick={() => setEditing(null)}>
                        取消
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="group flex items-center gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="shrink-0 rounded-[4px] bg-bg-weak-50 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600">
                          {h.method}
                        </span>
                        <code className="mono truncate text-label-xs text-text-strong-950" title={h.url}>
                          {h.url}
                        </code>
                      </div>
                      {h.post_data && (
                        <div className="mt-0.5 truncate font-mono text-[10.5px] text-text-soft-400" title={h.post_data}>
                          body: {h.post_data}
                        </div>
                      )}
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <Button variant="primary" mode="filled" size="2xsmall" isLoading={busy} onClick={() => void release(h)}>
                        放行
                      </Button>
                      <Button
                        variant="neutral"
                        mode="stroke"
                        size="2xsmall"
                        onClick={() => {
                          setEditing(h.key);
                          setEditUrl(h.url);
                          setEditBody(h.post_data ?? "");
                        }}
                      >
                        改参
                      </Button>
                      <Button variant="error" mode="ghost" size="2xsmall" isLoading={busy} onClick={() => void fail(h)}>
                        失败
                      </Button>
                    </div>
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </DialogModal>
  );
}

/// Import / archive console: paste a HAR, snapshot the current capture, and
/// manage saved archives.
export function ArchiveDialog({
  profileId,
  onClose,
  onLoaded,
}: {
  profileId: string;
  onClose: () => void;
  onLoaded: () => void;
}) {
  const [tab, setTab] = useState<"archives" | "import" | "tail">("archives");
  const [name, setName] = useState("");
  const [archives, setArchives] = useState<{ name: string; size_bytes: number; modified: number | null }[]>([]);
  const [harText, setHarText] = useState("");
  const [tailLimit, setTailLimit] = useState("2000");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const loadList = useCallback(async () => {
    try {
      const r = await packetArchiveList();
      setArchives(r.archives ?? []);
    } catch (e) {
      setErr(String(e));
    }
  }, []);

  useEffect(() => {
    void loadList();
  }, [loadList]);

  const save = async () => {
    if (!name.trim()) return;
    setBusy(true);
    setErr("");
    try {
      const r = await packetArchiveSave(profileId, name.trim());
      toast.ok(`已归档：${r.records} 条请求 / ${r.frames} 帧`);
      setName("");
      await loadList();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const importHar = async () => {
    setBusy(true);
    setErr("");
    try {
      const har = JSON.parse(harText);
      const r = await packetImportHar(profileId, har);
      toast.ok(`已导入 ${r.imported} 条请求`);
      setHarText("");
      onLoaded();
      onClose();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const loadArchive = async (n: string) => {
    setBusy(true);
    setErr("");
    try {
      await packetArchiveLoad(profileId, n);
      toast.ok(`已加载归档「${n}」`);
      onLoaded();
      onClose();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const del = async (n: string) => {
    try {
      await packetArchiveDelete(n);
      await loadList();
    } catch (e) {
      setErr(String(e));
    }
  };

  const loadTail = async () => {
    setBusy(true);
    setErr("");
    try {
      const n = Number.parseInt(tailLimit, 10);
      const r = await packetLoadPersisted(profileId, Number.isFinite(n) && n > 0 ? n : undefined);
      const extra = r.evicted > 0 ? `（缓冲已满，逐出 ${r.evicted} 条最旧记录）` : "";
      toast.ok(`已从磁盘装载 ${r.loaded} 条请求 / ${r.frames_loaded} 帧${extra}`);
      onLoaded();
      onClose();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="导入 / 归档"
      subtitle="HAR 文件可以进同一个检索与 AI 分析流程；归档把一次抓包完整存下来"
      confirmLabel="完成"
      onConfirm={onClose}
      cancelLabel="关闭"
      onCancel={onClose}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-3">
        {err && <Alert status="error" title={err} />}

        <div className="flex items-center gap-2">
          <Button
            variant="neutral"
            mode={tab === "archives" ? "filled" : "stroke"}
            size="2xsmall"
            onClick={() => setTab("archives")}
          >
            归档
          </Button>
          <Button
            variant="neutral"
            mode={tab === "import" ? "filled" : "stroke"}
            size="2xsmall"
            onClick={() => setTab("import")}
          >
            导入 HAR
          </Button>
          <Button
            variant="neutral"
            mode={tab === "tail" ? "filled" : "stroke"}
            size="2xsmall"
            onClick={() => setTab("tail")}
          >
            装载历史
          </Button>
        </div>

        {tab === "archives" ? (
          <>
            <div className="flex items-end gap-2">
              <div className="min-w-0 flex-1">
                <Input
                  label="把当前抓包存为归档"
                  inputSize="small"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="例如：注册流程 0916"
                />
              </div>
              <Button variant="primary" mode="filled" size="small" isLoading={busy} disabled={!name.trim()} onClick={() => void save()}>
                保存
              </Button>
            </div>
            {archives.length === 0 ? (
              <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">还没有归档。</p>
            ) : (
              <div className="flex flex-col divide-y divide-stroke-soft-200">
                {archives.map((a) => (
                  <div key={a.name} className="flex items-center gap-2 py-2">
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-label-xs text-text-strong-950">{a.name}</div>
                      <div className="text-[10.5px] text-text-soft-400">{fmtBytes(a.size_bytes)}</div>
                    </div>
                    <Button
                      variant="primary"
                      mode="stroke"
                      size="2xsmall"
                      isLoading={busy}
                      onClick={() => void loadArchive(a.name)}
                    >
                      载入
                    </Button>
                    <Button variant="error" mode="ghost" size="2xsmall" onClick={() => void del(a.name)}>
                      删除
                    </Button>
                  </div>
                ))}
              </div>
            )}
          </>
        ) : tab === "import" ? (
          <>
            <Textarea
              label="粘贴 HAR JSON（log.entries…）"
              value={harText}
              onChange={(e) => setHarText(e.target.value)}
              className="mono"
              rows={8}
              placeholder='{"log": {"entries": [...]}}'
            />
            <Button
              variant="primary"
              mode="filled"
              size="small"
              isLoading={busy}
              disabled={!harText.trim()}
              onClick={() => void importHar()}
            >
              导入到当前环境
            </Button>
          </>
        ) : (
          <>
            <Input
              label="装载条数（从 JSONL 尾部往回读）"
              inputSize="small"
              value={tailLimit}
              onChange={(e) => setTailLimit(e.target.value)}
              placeholder="2000"
            />
            <Button
              variant="primary"
              mode="filled"
              size="small"
              isLoading={busy}
              onClick={() => void loadTail()}
            >
              从磁盘装载历史
            </Button>
            <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
              装载进内存后，上次抓的包和实时抓包共用同一份存储与索引：搜索、过滤、域名聚合、AI 分析、基线 diff
              都能直接用，不需要环境在跑。只读尾部若干条，不会把几百 MB 的 JSONL 整个读进内存。
            </p>
          </>
        )}
      </div>
    </DialogModal>
  );
}
