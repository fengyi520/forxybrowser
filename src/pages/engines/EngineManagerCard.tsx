import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Button, ProgressBar } from "@proxyshard/shardx-ui-kit";
import { DownloadIcon, RefreshIcon, DeleteIcon } from "../../shared/icons";
import type { RtEngineStatus, RtProgress } from "../../shared/types";
import { toast } from "../../shared/model/toast";

const fmt = (b: number) =>
  b < 1024 * 1024 ? `${(b / 1024).toFixed(0)} KB` : `${(b / (1024 * 1024)).toFixed(1)} MB`;

/**
 * Settings - Browser engines. Listing + manual download/update/delete of every
 * engine available on this host. Nothing is downloaded on app start: the user
 * picks what they need, and can keep several engines installed side by side.
 */
export function EngineManagerCard() {
  const [engines, setEngines] = useState<RtEngineStatus[] | null>(null);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [prog, setProg] = useState<RtProgress | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const refresh = useCallback(async () => {
    setRefreshing(true);
    try {
      setEngines(await invoke<RtEngineStatus[]>("runtime_engines"));
    } catch {
      /* keep the last known list; errors surface on actions */
    } finally {
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    let unProg: UnlistenFn | undefined;
    let unDone: UnlistenFn | undefined;
    (async () => {
      unProg = await listen<RtProgress>("runtime:progress", (e) => setProg(e.payload));
      unDone = await listen("runtime:done", () => {
        setProg(null);
        setActiveId(null);
        refresh();
      });
    })();
    void refresh();
    return () => {
      unProg?.();
      unDone?.();
    };
  }, [refresh]);

  const install = async (engine: RtEngineStatus, force: boolean) => {
    setActiveId(engine.id);
    setProg(null);
    try {
      await invoke("runtime_install", { engineId: engine.id, force });
      toast.ok(force ? `${engine.label} 已更新` : `${engine.label} 已安装`);
    } catch (e: any) {
      setActiveId(null);
      setProg(null);
      const msg = typeof e === "string" ? e : (e?.message ?? String(e));
      toast.err(msg);
      if (/未知引擎|unknown engine/.test(msg)) void refresh();
    }
    // `runtime:done` also refreshes; this covers the no-Tauri dev preview.
    if (!("__TAURI_INTERNALS__" in window)) {
      setActiveId(null);
      void refresh();
    }
  };

  const uninstall = async (engine: RtEngineStatus) => {
    try {
      await invoke("runtime_uninstall", { engineId: engine.id });
      toast.ok(`${engine.label} 已删除`);
    } catch (e: any) {
      const msg = typeof e === "string" ? e : (e?.message ?? String(e));
      toast.err(msg);
    }
    void refresh();
  };

  const setEngine = async (engine: RtEngineStatus) => {
    try {
      const list = await invoke<RtEngineStatus[]>("runtime_set_engine", {
        engineId: engine.id,
      });
      setEngines(list);
      toast.ok(`已切换到 ${engine.label}`);
    } catch (e: any) {
      const msg = typeof e === "string" ? e : (e?.message ?? String(e));
      toast.err(msg);
    }
  };

  if (engines === null) {
    return (
      <div className="text-paragraph-xs text-text-soft-400">
        {refreshing ? "正在读取引擎列表…" : "读取引擎列表失败"}
      </div>
    );
  }

  if (engines.length === 0) {
    return (
      <div className="text-paragraph-xs text-text-soft-400">
        当前平台暂无可用的浏览器引擎。
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          引擎不会在打开软件时自动下载。在这里手动下载、更新或删除；多个引擎可以同时安装，安装后点「设为默认引擎」选择启动时使用的引擎。
        </p>
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          leftIcon={<RefreshIcon className="size-4" />}
          isLoading={refreshing}
          onClick={refresh}
        >
          刷新
        </Button>
      </div>

      {engines.map((engine) => {
        const isActive = activeId === engine.id;
        return (
          <div
            key={engine.id}
            className="rounded-8 border border-stroke-soft-200 bg-bg-weak-50 p-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-col">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-label-xs text-text-strong-950">{engine.label}</span>
                  {engine.current && (
                    <span className="rounded-4 bg-primary-alpha-10 px-1.5 py-0.5 text-label-xs text-primary-base">
                      当前使用
                    </span>
                  )}
                </div>
                <span className="text-paragraph-xs text-text-soft-400">
                  {engine.needs_newer_launcher
                    ? "此引擎需要更新软件版本后才能安装"
                    : !engine.installed
                      ? "未安装"
                      : engine.update_available
                        ? engine.remote_version
                          ? `已安装 v${engine.installed_version ?? "—"} · 可更新到 v${engine.remote_version}`
                          : `已安装 v${engine.installed_version ?? "—"} · CDN 上有新版本`
                        : `已安装 v${engine.installed_version ?? "—"}`}
                </span>
              </div>
              <div className="flex items-center gap-2">
                {!engine.installed && !engine.needs_newer_launcher && (
                  <Button
                    variant="primary"
                    mode="filled"
                    size="small"
                    leftIcon={<DownloadIcon className="size-4" />}
                    isLoading={isActive}
                    disabled={activeId !== null && !isActive}
                    onClick={() => void install(engine, false)}
                  >
                    下载
                  </Button>
                )}
                {engine.installed && engine.update_available && (
                  <Button
                    variant="primary"
                    mode="filled"
                    size="small"
                    isLoading={isActive}
                    disabled={activeId !== null && !isActive}
                    onClick={() => void install(engine, true)}
                  >
                    更新
                  </Button>
                )}
                {engine.installed && !engine.current && (
                  <Button
                    variant="primary"
                    mode="stroke"
                    size="small"
                    disabled={activeId !== null}
                    onClick={() => void setEngine(engine)}
                  >
                    设为默认引擎
                  </Button>
                )}
                {engine.installed && (
                  <Button
                    variant="error"
                    mode="stroke"
                    size="small"
                    leftIcon={<DeleteIcon className="size-4" />}
                    disabled={activeId !== null}
                    onClick={() => void uninstall(engine)}
                  >
                    删除
                  </Button>
                )}
              </div>
            </div>

            {isActive && prog && (
              <div className="mt-2.5">
                <div className="mb-1 text-left text-paragraph-xs text-text-soft-400">
                  {prog.label} ·{" "}
                  {prog.phase === "download" &&
                    `${fmt(prog.received)} / ${fmt(prog.total)} (${prog.percent}%)`}
                  {prog.phase === "retry" &&
                    `下载失败，正在重试 (${prog.attempt ?? 1}/${prog.max ?? 3})…`}
                  {prog.phase === "local" &&
                    "正在从本地缓存解压…"}
                  {prog.phase === "extract" && "解压中…"}
                </div>
                <ProgressBar value={prog.percent} color="primary" />
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}