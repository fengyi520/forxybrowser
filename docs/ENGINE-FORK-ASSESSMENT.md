# 自建 Chromium fork 补丁评估

> 评估目的：判断「从官方 Chromium 源码自建 fork、自行实现指纹补丁」取代上游闭源引擎的可行性与工作量。
> 评估方式：只读分析现有代码反推「引擎必须提供什么」+ 外部公开资料校准工作量。
> 结论日期：2026-09-14

---

## 一、为什么必须自建（前置结论）

本项目的指纹能力**全部建立在引擎的私有接口上**，而非配置文件的处理逻辑。代码取证：

| 依赖类型 | 具体内容 | 官方 Chrome 是否支持 |
|---|---|---|
| 私有启动开关 | `--fingerprint-profile=<path>` | ❌ 私有 |
| 私有策略开关 | 11 个 `--shardx-*` 开关（见下表） | ❌ 私有 |
| 私有 CDP 域 | `ShardX.*`（18 处引用）、`chrome://shardx/` 内置页 | ❌ 私有 |
| 引擎内 C++ 实现 | WebGL/WebGPU/Canvas/字体/TLS/WebRTC 的实际伪装逻辑 | ❌ 不存在 |

`launch.rs:270` 每次启动都传 `--fingerprint-profile`，而全仓检索该开关仅出现在自家三处代码（`launch.rs`、`sdks/node/src/browser.ts`、`sdks/rust/src/browser.rs`），无任何官方 Chromium 来源 —— 证实这是上游引擎的私有协议。

**上游仓库现状（已核实）**：`ProxyShard/ShardBrowser` 只开源 launcher（MIT），引擎以**闭源二进制**分发，仓库内**无任何 Chromium 源码或补丁文件**。因此自建 fork 不是「复用上游补丁」，而是**从官方 Chromium 从零实现同等能力**。

---

## 二、补丁交付契约（工作量标尺）

### 2.1 配置面：fingerprint.json 共 119 个可配置叶子字段

从实际产物 `temp/sdk-e2e-udd/*/fingerprint.json` 反推，引擎需解析并生效的字段：

| 分组 | 字段数 | 内容 |
|---|---|---|
| `webgpu.limits` | 30 | WebGPU 各项 limit（maxBufferSize、maxTextureDimension2D…） |
| `webgl` | 9 | renderer / vendor / masked 版本 / extensions(32) / max_texture_size … |
| `noise` | 18 | canvas / webgl / audio / fonts / client_rects / sensors 的开关+种子+强度 |
| `client_hints` | 12 | Sec-CH-UA 全栈 + GREASE 品牌/版本 |
| `screen` | 12 | width/height/avail*/DPR/color_depth/color_gamut/dynamic_range_high |
| `navigator` | 9 | UA、platform、platform_value、hardware_concurrency、device_memory、max_touch_points … |
| `webgpu` 基础 | 4 | vendor / architecture / device / description |
| `tls` | 3 | cipher_suites(15) / signature_algorithms(11) / shuffle_extensions |
| `connection` | 4 | downlink / effective_type / rtt / save_data |
| `media_devices` | 3 | audio/video 设备数量 |
| `audio` | 2 | sample_rate / channel_count |
| `battery` | 4 | level / charging / charging_time / discharging_time |
| `geolocation` | 4 | mode / lat / lng / accuracy |
| `memory` / `storage_estimate` | 2 | heap_size_limit / quota_gb |
| `window` | 4 | inner/outer width/height |
| 其他 | ~11 | icu_locale、timezone、webauthn.uvpa、speech.voices(21 条)、notes、name |

### 2.2 私有开关面：11 个 `--shardx-*`

| 开关 | 功能 | 对应 Chromium 改动区域 |
|---|---|---|
| `--fingerprint-profile` | 加载指纹配置（核心） | 全局：需贯穿 browser + renderer 进程 |
| `--shardx-webrtc-policy` | block / tcp_only / auto | `services/network` + WebRTC ICE 策略 |
| `--shardx-webrtc-public-ip` | 合成候选地址 | WebRTC 候选生成 |
| `--shardx-real-screen` | 真实分辨率模式 | `ui/display` + Blink screen |
| `--shardx-bus` / `--shardx-bus-token` | 多窗同步总线 | 需新增 IPC 通道（chrome 层） |
| `--shardx-sync-profile` / `--shardx-sync-group` | 同步组标识 | chrome 层 |
| `--shardx-profile-icon` | 每 profile 窗口图标 | `chrome/browser/ui`（各平台分支） |
| `--shardx-profile-pill-color` | 窗口色标记 | `chrome/browser/ui` |
| `--shardx-helper` | 填充助手面板 | `chrome/browser/ui` + 新 WebUI |
| `--shardx-camera` | 摄像头伪装 | `media/capture` |

### 2.3 附加交付面

- `ShardX.*` 私有 CDP 域（含 `Motion.*` 人类输入模拟：贝塞尔轨迹 + Fitts 定律 + 打字节奏），需并入 **browser-level** 协议且**不出现在 `/json/protocol`**。
- `chrome://shardx/` 内置欢迎页。
- 21 条 `speechSynthesis.getVoices()` 逐平台枚举（macOS 200+/Windows SAPI+Google/Linux）。
- 系统字体枚举按 profile 钉死（font 相关代码在 Rust 侧出现 76 次，说明这是本地重点联动项）。
- TLS ClientHello 定制（cipher suites + signature algorithms + 扩展顺序洗牌），需改 `net/socket/ssl_client_socket_impl.cc` 一层。
- QUIC/HTTP-3 经 SOCKS5 UDP relay —— 这是 upstream 的 p0f + UDP relay 组合能力，**自建时需自己实现**。

---

## 三、工作量评估

### 3.1 硬件与时间基线（外部公开资料校准）

| 项目 | 数据 | 来源 |
|---|---|---|
| 源码体积 | Chromium 25M+ 行 C++，checkout 20-30GB | 公开资料 |
| 内存 | 最低 16GB，推荐 32GB，工程级 64-128GB | 多家一致 |
| 磁盘 | SSD 100-200GB | 公开资料 |
| 首次编译 | 32 核 + 128GB ≈ **2 小时**；常规 8 核 ≈ **4+ 小时** | 公开资料 |
| 全量指纹补丁增量 | 基础 Canvas 补丁 +15-20 分钟；全向量覆盖**编译时间翻倍** | 公开资料 |
| 平台数 | 需 Windows x64 / macOS arm64 / Linux x64 **三套独立构建** | 本项目 runtime.rs 三平台定义 |

**建议构建服务器**：≥32 核 / 128GB / NVMe 1TB，三平台各一台或 CI 矩阵。这是**硬性固定资产投入**，不是软件工作量。

### 3.2 补丁工作量分解

| 阶段 | 内容 | 相对难度 | 说明 |
|---|---|---|---|
| **A. 构建链打通** | depot_tools + GN 配置 + 三平台首次出包 | 中 | 网络是最大障碍（需稳定代理拉 30GB 源码） |
| **B. 配置管道** | `--fingerprint-profile` + JSON 解析 + browser↔renderer 进程传递 | 中 | 需设计 Mojo 参数传递，贯穿多进程 |
| **C. Navigator/Screen/CH 层** | UA、platform、hardware_concurrency、Sec-CH-UA 全栈 + GREASE | **低** | 简单值替换，改动集中在固定函数 |
| **D. Canvas/Audio/Rect 噪声** | 确定性种子噪声，不能写死偏移 | **高** | 图形管线挂钩；种子须每次重绘稳定、跨 profile 不同 |
| **E. WebGL/WebGPU** | renderer/vendor/limits/extensions 全套 | **极高** | 30 个 WebGPU limit + 32 个 WebGL extension，需深改 graphics stack |
| **F. 字体枚举钉死** | 系统级字体列表按 profile 返回 | **高** | 需同时覆盖 `document.fonts`、canvas 字体渲染、CSS 探测 |
| **G. TLS ClientHello** | cipher suites + sig algs + 扩展洗牌 | **极高** | 需改 BoringSSL/OpenSSL 层，且须与真实 Chrome 版本对齐 |
| **H. WebRTC 策略 + 候选合成** | 三种策略 + 公网 IP 替换 | **极高** | network service 层，且要防真 IP 泄露 |
| **I. 私有 CDP 域 + Motion** | 人类输入模拟（贝塞尔/Fitts/打字节奏） | **中高** | 协议实现不难，难点在"不出现在 /json/protocol" |
| **J. UI 层定制** | profile 图标、pill color、helper 面板、bus 同步、chrome://shardx | **中高** | 三平台 UI 分支各自适配，工作量大但风险低 |
| **K. QUIC/HTTP3 over SOCKS5 UDP** | UDP relay 打通 | **极高** | upstream 靠自家代理生态实现，自建需完整重做 |

**难度分布**：C 类（简单）约 20%，D/I/J 类（高）约 35%，E/F/G/H/K 类（极高）约 45%。

### 3.3 致命风险：版本追平

外部资料明确指出：**修改后的 Chromium 二进制会在每次 Chrome 安全更新后 30-60 天内失效**，且上游补丁会随版本更新产生冲突。

本项目当前锚定 `152.0.7977.65`。自建后需建立**持续跟进机制**：
- 每个 Chrome stable 版本（约 4 周一次）都要 rebase 补丁、重新编译三平台、重跑全套指纹测试。
- 这不是一次性项目，而是**长期维护负担**（相当于养一个 2-3 人的内核小组）。

---

## 四、结论与建议路径

### 4.1 工作量总评

| 维度 | 评估 |
|---|---|
| 一次性工程 | 打通 A-C 类（能编译出带基础伪装的自己引擎）：**1-2 个月** |
| 达到现有能力 | 补齐 D-K 类全部向量：**6-12 个月**（假设有内核经验的人） |
| 团队要求 | 至少 1 名 Chromium/C++ 内核工程师 + 1 名构建运维；不建议纯前端/业务团队硬啃 |
| 固定资产 | 三平台构建服务器（≥32 核/128GB/1TB NVMe） |
| 长期成本 | 每次 Chrome 大版本需 rebase + 三平台重编译 + 全量回归 |

### 4.2 三条路径对比

| 路径 | 能力自主 | 商用合规 | 成本 | 建议 |
|---|---|---|---|---|
| **① 继续用上游引擎** | ❌ | ❌ 明文禁商用 | 低 | 仅适用个人/自用，商业走不通 |
| **② 与上游谈授权** | ❌ | ✅ 可能 | 中（商务成本） | **最优先尝试**：先问 ProxyShard 商用授权报价，可能远低于自建 |
| **③ 自建 fork** | ✅ | ✅ | 高（6-12 月 + 团队 + 服务器） | 唯一彻底的解法，但须先确认业务量能支撑 |

### 4.3 推荐执行顺序

1. **先谈授权**（1-2 周）—— 问清 ProxyShard 商用授权条款与报价。这一步成本最低，可能直接解决问题。
2. **若授权谈崩，评估"降级自建"** —— 先只做 C+D+E 三类（Navigator/Screen/Canvas/WebGL），跳过 TLS/WebRTC/QUIC 三个极高难度项。虽不完备，但能覆盖 70% 的检测场景，工作量可压缩到 2-3 个月。
3. **若必须全量自建** —— 需先确认：是否愿意承担 6-12 个月 + 常驻内核工程师 + 三平台构建资产，以及后续每月的版本跟进成本。

### 4.4 关键提醒

- 自建 fork **不影响现有 launcher 代码**：`launch.rs` 的私有开关调用、`runtime.rs` 的引擎规格定义都是可配置的（`binary_rel` / `archive_key` 均可指向自建产物）。现有 36k 行 Rust 与 30k 行前端**全部可复用**。
- 自建后建议**保留同一套私有协议**（`--fingerprint-profile` + `--shardx-*` + `ShardX.*` CDP 域），这样 SDK、MCP、API 层零改动。
- 自建引擎可**自主决定开源/闭源**，彻底摆脱上游 LICENSE 限制 —— 这是路径③的核心价值。

---

## 附：取证依据

| 结论 | 证据位置 |
|---|---|
| 私有开关仅自家使用 | `src-tauri/src/launch.rs:270`、`sdks/node/src/browser.ts:157`、`sdks/rust/src/browser.rs:203` |
| 11 个 `--shardx-*` 开关 | 全仓 grep（仅 `--shardx-*` 模式） |
| 119 个配置字段 | `temp/sdk-e2e-udd/*/fingerprint.json` 实际产物 |
| `ShardX.*` CDP 域 18 处 | 全仓 grep |
| 引擎规格可配置 | `src-tauri/src/runtime.rs` EngineSpec / platform_layout |
| 引擎路径可替换 | `src-tauri/src/launch.rs:20-43` resolve_binary |
| 上游仅闭源二进制 | GitHub ProxyShard/ShardBrowser 仓库结构 + README Licensing 段 |
| 编译硬件/时间基线 | 外部公开资料（多家一致） |
