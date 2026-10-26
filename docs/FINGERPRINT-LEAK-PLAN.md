# 指纹一致性加固方案（v2.0.13）

> 目标：把"能自检出来的泄漏"全部前移到自检里，把"引擎能遮蔽的泄漏"在 CDP 层强制遮蔽，
> 剩下遮蔽不了的（字体、TLS 描述符）明确标注为已知残余风险，不再假装干净。

---

## 1. 泄漏按四层归类

| 层 | 内容 | 平台能看到吗 | 本版处理 |
|---|---|---|---|
| **L0 网络层** | `Sec-CH-UA*`、`User-Agent`、TLS JA3/JA4 | 服务器在**任何 JS 执行前**就能看到 | 强制对齐（CDP UA override）+ 实测回显校验 |
| **L1 JS 层** | `navigator.*`、`screen`、`userAgentData` | 页面脚本 | 静态+实测双校验 |
| **L2 渲染层** | WebGL vendor/renderer、canvas、audio、字体枚举 | 页面脚本（最便宜） | 平台族白名单 + 实测比对 |
| **L3 行为层** | 鼠标/键盘/时序 | 行为风控 | 不在本版范围 |

关键认知：**L0 优先级最高**。JS 里 `navigator.platform` 写得再像 macOS，
只要请求头里 `Sec-CH-UA-Platform: "Windows"`，后端一对比就是假指纹——这就是之前的头号嫌疑。

---

## 2. 逐项诊断：问题 → 根因 → 修法

| # | 现象 | 根因（取证结论） | 修法 |
|---|---|---|---|
| 1 | macOS 档案的 HTTP 头暴露 Windows | UA 只改了 `navigator.userAgent`，`Emulation.setUserAgentOverride` 从未下发，`Sec-CH-UA*` 由引擎按真实平台生成 | `fetch_intercept` 在每个 page/iframe attach 后、`runIfWaitingForDebugger` 前下发完整 `userAgentMetadata` |
| 2 | 自检报"一切正常"却仍有泄漏 | `check_live` 只比对 UA/语言/平台三项；`detect` 明明采集了 `uaClientHints`、`webgl`、`fonts`，**从来没人比对** | 新增 4 组实测比对：`check_wire_headers` / `check_client_hints` / `check_webgl_live` / `check_fonts_live` |
| 3 | WebGL 渲染器泄漏宿主 GPU | 旧判定只认 `Apple`/`Microsoft` 关键词，Linux/AMD/Intel 全漏；严重级别是 warning | `webgl_family_mismatch()` 平台族白名单（Windows→D3D、macOS→Apple/Metal、Linux→Mesa/Vulkan），升为 **error** |
| 4 | 字体枚举跟宿主走 | 引擎未按平台裁字体；自查也没有字体维度 | `MAC_ONLY_FONTS` / `WIN_ONLY_FONTS` / `LINUX_ONLY_FONTS` 三张互斥表，实测越界即 error |
| 5 | `deviceMemory` 是 16/32 | **Chrome 只报 0.25/0.5/1/2/4/8**（真实内存向上取到 2 的幂，封顶 8）。旧 `randomize_hardware` 直接从 `[8,16,32]` 里抽，前端表单默认值就是 16 | `chrome_device_memory()` 统一量化；表单 `snapDeviceMemory()`；静态校验升 error |
| 6 | 自检对数字字段永久静默 | `str_at()` 只接受 JSON **字符串**，而 `hardware_concurrency`/`device_memory`/`max_touch_points` 是**数字** → 三个检查从来没生效过（88 个非法 deviceMemory 值就这么漏过去的） | 新增 `num_at()`，三处全部替换 |
| 7 | 内核版本号永远显示旧的 | `CHROMIUM_VERSION` 是编译期常量；`installed_version_in()` 的 Windows 分支 `return` 第一个匹配项；版本号写死导致 CDN 更新不可见，装完还会被迁回旧版 | `chromium_version()` 动态取实际安装版本；Windows 取最高版本；新增 CDN ETag 探测（HEAD + 缓存 300s） |
| 8 | 170 个模板互相"撞脸" | 全部模板 `noise.*.enabled=false` → 同一宿主上所有档案的 canvas/audio hash 完全一致，跨账号可聚类 | 每个模板写入独立 `seed`（canvas/audio 开启，webgl 保持关闭以免破坏渲染） |

---

## 3. 代码改动清单

### 3.1 自检（`src-tauri/src/coherence.rs`）

- `num_at()`：数字字段读取（修 #6 这个既有 bug）
- `webgl_family_mismatch(platform, renderer, vendor)` + `GpuMarks` / `gpu_marks()` / `platform_gpu_hint()`
- `check_wire_headers()` → `client_hints.platform.wire` / `client_hints.brands.wire` / `client_hints.platform_version.wire`
- `check_client_hints()` → `client_hints.*.live`
- `check_webgl_live()` → `webgl.renderer.live`
- `check_fonts_live()` → `fonts.live`
- `device_memory`（静态，error）/ `device_memory.live`（实测，error）/ `hardware_concurrency.live`（info，引擎会在区间内随机）

### 3.2 HTTP 层可观测（新增链路）

```
页面内 fetch(/__echo_headers)  →  api.rs: echo_headers（无鉴权，仅回显 sec-ch-* / sec-fetch-* / UA）
                              →  cdp_min.rs: probe_json_page（createTarget→attach→runIfWaitingForDebugger→轮询 innerText→close）
                              →  detect.rs: probe_http_headers（拼 127.0.0.1:<api_port>）
                              →  coherence.rs: check_wire_headers
```

回显端点只列出白名单头，且带 `Access-Control-Allow-Origin: *`；不含任何密钥。

### 3.3 UA-CH 强制对齐（`src-tauri/src/fetch_intercept.rs`）

- `build_ua_override(cfg)`：从**同一份** fingerprint.json 生成 `Emulation.setUserAgentOverride`
  （`userAgent` + `platform` + 完整 `userAgentMetadata`：brands / fullVersionList / platformVersion / architecture / bitness / wow64）
- `set_ua_override(profile_id, params)`：`launch.rs` 在 `maybe_spawn_worker` 之前登记；attach 时下发
- 逃生开关：`FORXY_NO_UA_OVERRIDE=1` 可整体关掉（排查用）

一条数据源 → UA / UA-CH / `navigator.platform` 三者天然一致，不再有"改一处忘一处"。

### 3.4 硬件与内存

- `lib.rs: chrome_device_memory(gb)`：向上取到 2 的幂并封顶 8；mobile 与 desktop 两条路径都在写入前过一遍
- `src/entities/profile/model/form.ts: snapDeviceMemory()`：老档案里 16/32 读到即吸附到 8，下次保存自动落盘修正
- `src/features/manage-profiles/ui/InlineEditor.tsx`：换 GPU 时同样吸附

### 3.5 引擎版本链路（`src-tauri/src/runtime.rs`）

- `chromium_version()` 动态解析（manifest → 实际安装目录 → 常量兜底）
- `installed_version_in()` Windows 取最高版本号（原为第一个）
- `probe_cdn_etag()` + `CDN_ETAG_CACHE`（TTL 300s）：`MANIFEST_URL` 为空时也能发现 CDN 上有新版
- 安装目标版本优先级：远端 manifest → 本地已装 → 编译期常量

### 3.6 前端展示

- `src/pages/engines/EngineManagerCard.tsx`：远端版本为空时显示"CDN 上有新版本"
- `src/pages/engines/index.tsx`：源说明同步

---

## 4. 指纹库修复统计（170 个模板：120 Windows / 31 macOS / 19 Linux）

| 项 | 修复前 | 修复后 |
|---|---|---|
| `device_memory` 非法值 | 88 | **0** |
| Linux WebGL 扩展数不足 | 19（12–19 项） | **0**（35 项，与 Windows 参考集对齐） |
| 缺 `client_hints.platform_version` | 1 | **0** |
| `noise` 全关（跨账号同指纹） | 170 | **0**（每个模板独立 seed） |
| 缺 `navigator.platform` | 0 | 0 |

复检脚本：`temp/fp_final_check.py`（ASCII 输出，GBK 控制台也能读，`GATE=PASS` 才放行）。
注：macOS `avail_top=37` 与 `heap_size_limit=4GB` 是**误报**——MBP 14/16 的刘海菜单栏正是 37，
Chrome 桌面版 `heap_size_limit` 固定 4GB 不随内存变，未作改动。

---

## 5. 验证结果（v2.0.13）

| 门禁 | 结果 |
|---|---|
| `cargo check --all-targets` | Finished，0 error（仅既有 warning） |
| `cargo test --test coherence` | **71 passed**，新增 `device_memory_must_be_chrome_quantised` 等 7 例 |
| `tsc --noEmit` | exit 0 |
| `vitest run` | 71 passed / 10 files |
| 指纹库硬门禁 | `GATE=PASS` |

---

## 6. 已知残余风险（遮蔽不了，别指望它干净）

1. **字体枚举**：launcher 的 profile schema 没有 `fonts` 字段，引擎侧无法裁剪字体表。
   macOS 档案在 Windows 宿主上仍能探到 Segoe UI。→ 现状只能"探到就报警"（`fonts.live` error），根治要改 launcher。
2. **TLS 指纹（JA3/JA4）**：由内核决定，工具层改不了。本地内核 `152.0.7977.65`，
   CDN 上的 `ShardX-Windows.zip` 已是 `156.0.8078.48`（ETag `9418227a…-25` vs 本地 `dc9da890…-24`），
   官方 stable 已到 `157.0.8103.15`。**156 比 152 多出 `locales/*_FEMININE.pak` 变体**，
   JA4 的扩展集合与 ALPN 顺序也会随版本变——这是唯一一条"版本落后能被看出来"的路径。
   本版只修好了"发现新版 + 装上新版"的链路，**208MB 的实际替换没有执行**，需要你确认后再装。
3. **canvas/audio 噪声**：现在每个档案有独立 seed，解决了跨账号聚类；
   但噪声版画布与真实 GPU 输出仍有分布差异，高阶检测（creepjs 的 "lies" 面板）仍可能命中。
4. **`hardware_concurrency` 与宿主核数同区间**：设计如此（避免 4 核宿主假装 32 核被识破），属取舍不是 bug。

---

## 7. 上线后自查流程（按顺序，别跳）

1. 用修好的档案启动，访问 `bot.sannysoft.com` → 只接受 **WebDriver / Chrome / Permissions / Plugins** 全绿。
2. `abrahamjuliot.github.io/creepjs` → 看 **"lies"** 面板是否还有 `platform`/`deviceMemory`/`WebGL` 条目；
   `resistance` 分数低于 40% 说明噪声强度不够。
3. `iphey.com` → 时区/语言/WebRTC 出口 IP 三项必须与代理出口一致。
4. 在应用内跑「指纹一致性」自检：`httpHeaders` 段必须出现（否则说明回显链路没通，实测校验是空转）。
5. 三项都过了再拿去做注册对比测试；未过就先看 `logs\app-*.jsonl` 里有没有 `[net-intercept] ... setUserAgentOverride` 报错。
