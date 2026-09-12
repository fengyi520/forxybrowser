import { Topbar } from "../../shared/ui/Topbar";
import { InfoIcon } from "../../shared/icons";
import { EngineManagerCard } from "./EngineManagerCard";

/// Engine download source, surfaced here so users know exactly where the
/// browser engines come from before installing anything.
const SOURCES = [
  {
    name: "版本清单 runtime.json",
    url: "https://raw.githubusercontent.com/ProxyShard/ShardBrowser/main/runtime.json",
    desc: "引擎列表、版本号、校验信息由 GitHub 仓库的 runtime.json 提供；应用启动时请求一次以检测可用的引擎与更新。",
  },
  {
    name: "安装包 CDN",
    url: "https://pub-e57a7c60f6934eb09a6600bf2fc59cdc.r2.dev/",
    desc: "引擎压缩包托管在 Cloudflare R2 对象存储（公网桶）上，按版本清单里的归档键下载，约 100–200 MB/个。",
  },
];

export function EnginesPage() {
  return (
    <div>
      <Topbar crumbs={["Library", "Engines"]} search="" onSearch={() => {}} />

      <div className="mb-3.5 flex items-end justify-between gap-4">
        <div>
          <h2 className="m-0 text-title-h6 text-text-strong-950">浏览器引擎</h2>
          <p className="m-0 mt-1 text-paragraph-xs text-text-soft-400">
            管理浏览器运行时内核。引擎不会在打开软件时自动下载，请在这里手动安装、更新或删除；多个引擎可以同时并存。
          </p>
        </div>
      </div>

      <EngineManagerCard />

      <div className="mt-5 rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200">
        <div className="mb-2 flex items-center gap-1.5 text-label-xs text-text-strong-950">
          <InfoIcon className="size-4 text-primary-base" />
          引擎从哪里下载
        </div>
        <div className="flex flex-col gap-2.5">
          {SOURCES.map((s) => (
            <div key={s.url} className="rounded-lg bg-bg-weak-50 p-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-label-xs text-text-sub-600">{s.name}</span>
                <code className="mono rounded-4 bg-bg-white-0 px-1.5 py-0.5 text-[10.5px] text-primary-base">
                  {s.url}
                </code>
              </div>
              <p className="m-0 mt-1 text-paragraph-xs text-text-soft-400">{s.desc}</p>
            </div>
          ))}
        </div>
        <p className="m-0 mt-2.5 text-paragraph-xs text-text-soft-400">
          提示：如需更换为你自己的下载源，可以联系维护者把
          <code className="mono mx-1 rounded-4 bg-bg-weak-50 px-1 py-px text-[10.5px]">runtime.json</code>
          与 CDN 密钥替换为私有地址。
        </p>
      </div>
    </div>
  );
}
