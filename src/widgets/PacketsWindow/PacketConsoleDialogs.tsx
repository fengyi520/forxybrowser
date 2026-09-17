import { useCallback, useEffect, useState } from "react";
import { Alert, Button, DialogModal, Input, Textarea } from "@proxyshard/shardx-ui-kit";
import {
  packetArchiveDelete,
  packetArchiveList,
  packetArchiveLoad,
  packetArchiveSave,
  packetImportHar,
  packetLoadPersisted,
} from "../../entities/packets";
import { toast } from "../../shared/lib/toast";
import { fmtBytes } from "./format";

/// 这个文件只留「导入 / 归档」。断点从 P-C1 起有了独立的一整屏
/// （`PacketBreakpointsScreen`）—— 它要做的事（多规则编辑 + 待决队列 + 试匹配）
/// 塞不进一个弹窗，硬塞的结果就是以前那个「只有一个开关 + 一个 URL 框」的版本。
///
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
