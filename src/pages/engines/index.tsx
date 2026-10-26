import { Topbar, PageHead, Panel, CardHead } from "../../shared/ui";
import { InfoIcon } from "../../shared/icons";
import { EngineManagerCard } from "./EngineManagerCard";

/// Engine download source, surfaced here so users know exactly where the
/// browser engines come from before installing anything.
const SOURCES = [
  {
    name: "版本清单 remote-manifest.json",
    url: "本地缓存（未配置仓库地址）",
    desc: "当前未配置远程仓库地址：引擎版本号与校验信息取自应用数据目录下缓存的 remote-manifest.json。此时是否「有新版本」改用 CDN 上安装包的 ETag 判断，因此上游一换包这里就会出现更新按钮；版本号本身取自本地已解压引擎的版本标记。",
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
      <Topbar crumbs={["Library", "Engines"]} />

      <PageHead
        title="浏览器引擎"
        description="管理浏览器运行时内核。引擎不会在打开软件时自动下载，请在这里手动安装、更新或删除；多个引擎可以同时并存。"
      />

      <Panel>
        <EngineManagerCard />
      </Panel>

      <Panel className="mt-5">
        <CardHead title="引擎从哪里下载" actions={<InfoIcon className="size-4 text-primary-base" />} />
        <div className="p-4">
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
            <code className="mono mx-1 rounded-4 bg-bg-weak-50 px-1 py-px text-[10.5px]">remote-manifest.json</code>
            与 CDN 密钥替换为私有地址。
          </p>
        </div>
      </Panel>
    </div>
  );
}
