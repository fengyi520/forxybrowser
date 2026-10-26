# forxy 风控修复方案（2026-10-27）

> 上游：`docs/FORXY-RISK-ASSESSMENT-2026-10-26.md`（风控归因评估）
> 本轮定位：**止血 + 根治工具层**，未动内核、未动批量流程。

---

## 0. 方案总纲

评估里六个主因按「谁能改、收益多大、风险多大」分三档落地：

| 档 | 目标 | 本轮状态 |
|---|---|---|
| **A 止血** | 掐断信号线 / 断掉跨账号聚类 / 补 WebGPU | ✅ 已落地（代码 + 配置） |
| **B 根治** | 内核版本追平、UA 双写收敛 | ⏸ 待老张确认（内核 208MB 替换） |
| **C 流程** | 批量节奏、出口 IP | ⏸ 工具层解决不了，见 §5 |

**核心思路一句话**：让 forxy 的行为**对齐原生 Chrome**，而不是"比原生更省流量"。省流量省出来的那几 KB 遥测，代价是服务端完全看不到这个客户端 —— 亏得离谱。

---

## 1. 本轮已落地的改动

### 1.1 公共缓存：三件事（`src-tauri/src/public_cache.rs`）

| 改动 | 语义 | 解决的主因 |
|---|---|---|
| **总开关 `enabled`** | 默认 **false**。关掉后既不缓存也不回放，而且 `fetch_enable_patterns` 一个 pattern 都不挂 → 静态资源恢复 Chromium 的并发预取与 HTTP 缓存查找 | 被 CDP 拦截会跳过 HTTP 缓存查找 + 资源被串行化（与原生 Chrome 不一致） |
| **作用域 `scope`** | `global`（跨 profile 共享）/ `profile`（**profile 内复用、跨 profile 隔离**）。默认 `profile` | **ChatGPT bundle 按 AB 实验组编译、hash 编码实验版本，跨账号复用 = 强聚类** |
| **key 掺入作用域** | `scoped_cache_key(url, scope)` = sha256(url + \0 + profile_id)。key 仍是 64 位十六进制，分片目录结构不变 → `entries()` / `clear()` 不用改 | 同上 |

新配置字段写在 `cache-whitelist.json`：`enabled` / `scope` / `prefixes` / `learned` / `auto_learn`。
`set_whitelist()` / `reset_whitelist()` 会把 `enabled` 置回 true（显式设置白名单 = 主动要开），`scope` 原样保留。

### 1.2 网络规则：信号线守卫（`src-tauri/src/fetch_intercept.rs`）

```rust
pub fn blocked_signal_domains(profile_id: &str) -> Vec<String>   // 查：哪些信号域被 block
pub fn unblock_signal_domains(profile_id: &str) -> Result<Value> // 删：该 profile 的信号线规则
pub fn unblock_signal_domains_all() -> Result<Value>             // 删：所有 profile
```

信号域判定：`chatgpt.com/ces/`（Statsig 事件上报）、`ab.chatgpt.com`（A/B 分流）、
`awe/api/v2/rum`（遥测）、`sentinel.openai.com` / `backend-api/sentinel`、`statsig`。

> 为什么是删除而不是把 `block` 置空：`set_rule()` 要求规则至少有 block/request/response/fault
> 之一副作用，无副作用规则会被拒；而且一条只为了省流量的 block 规则本身就没有存在价值。

### 1.3 WebGPU：默认不禁用（`src-tauri/src/launch.rs`）

```rust
// 旧：档案没写 webgpu 字段 → 默认加 --disable-features=WebGPU
// 新：只有显式写了 webgpu: false 才禁用；字段缺失按「有 WebGPU」处理
```

真实 Windows/macOS Chrome 恒有 `navigator.gpu`，缺失是一行 JS 探针即中的破绽。

### 1.4 自检补 4 个盲区（`src-tauri/src/coherence.rs` + `detect.rs`）

新增 `pub fn check_anti_detection(cfg, actual, profile_id)`，在 `run_for()` 里与 `check_live()` 并列调用。
**不改动 `check_live()` 签名** → 既有测试零影响。

| field | 判什么 | 级别 |
|---|---|---|
| `webgpu.present` | 安全上下文下 `navigator.gpu` 缺失（且档案未显式声明 `webgpu:false`） | error |
| `webgl.software_renderer` | 渲染器是 SwiftShader / llvmpipe / Basic Render（= 自曝无 GPU） | error |
| `browser.version.engine` | 档案 UA 声明的 Chrome 主版本 ≠ 引擎实际版本（UA 双写单边漂移） | error |
| `net_rules.signal_block` | 当前 profile 有规则掐断了 OpenAI 的信号线 | error |

`detect.rs` 的 WebGL 采集新增 `software` 布尔标志（正则识别 SwiftShader/llvmpipe/softpipe/basic render）。

> 设计前提：现有自检验的是**内部一致性**（「JS 说的和配置写的是否一致」），
> 所以一份自洽的档案照样能被风控识别。这一组专门补「即使自洽、是否仍会被识别」。

### 1.5 新增接口

**REST**
```
GET  /cache-whitelist              → 响应新增 enabled / scope
PUT  /cache-whitelist/enabled      { enabled: bool }
PUT  /cache-whitelist/scope        { scope: "global" | "profile" }
POST /net-rules/unblock-signals    → 一键解除所有 profile 的信号线拦截
```

**Tauri command**
```
cache_whitelist_enabled(enabled: bool)
cache_whitelist_scope(scope: String)
net_rules_unblock_signals()
```

**MCP**（`mcp/index.js`）
```
unblock_openai_signal_rules   一键解除信号线拦截（所有 profile）
set_public_cache_scope         设 scope / enabled，回读当前配置
```

### 1.6 前端设置页（`src/pages/settings/index.tsx`）

「全局公共缓存」卡片新增：
- **启用公共缓存** 开关 —— 关掉后静态资源恢复并发加载 + 浏览器自身的 HTTP 缓存
- **共享作用域** 二选一：`按环境隔离` / `跨环境共享`，附一段说明为什么批量注册要用前者

i18n 词条已同步进 `src/shared/i18n/zh.ts`（英文原文即 key）。
API 文档页（`src/pages/api/ApiDocs.tsx`）补了 3 个新端点。

### 1.7 运行时配置已改（`%APPDATA%\forxybrowser\cache-whitelist.json`）

```json
{
  "enabled": true,
  "scope": "profile",
  "prefixes": [ "https://chatgpt.com/cdn/", ... 5 条原样保留 ],
  "learned": [],
  "auto_learn": false
}
```

- `learned` 清空：原来学到了 `sentinel.openai.com/backend-api/sentinel/`、
  `chatgpt.com/backend-api/sentinel/`、`challenges.cloudflare.com/turnstile/...`、
  `ippure.com/assets/` —— 这些不该进缓存目录。
- `auto_learn: false`：不再自动把「看着像静态资源」的目录学进来。
- 备份：`cache-whitelist.json.bak-20261027`、`net-rules.json.bak-20261027`。

### 1.8 规则模板已清（`chatgpt-register-lite.net-rules.json`）

三条 block 规则（rum / ces-v1 / ab）全部移除，`rules` 置空。
**线上加密的 `net-rules.json` 仍需在应用内用这个模板覆盖，或直接调 `POST /net-rules/unblock-signals`。**

### 1.9 顺带修掉的两个既有门禁问题

| 问题 | 根因 | 修法 |
|---|---|---|
| `cargo test --test coherence` 整组 public_cache 用例挂起、进程异常退出 | **`set_cache_enabled` / `set_cache_scope` / `set_whitelist` 持有 `WHITELIST` 锁时又调用 `load_config()`** —— Mutex 不可重入 → 自死锁（本次改动引入，已修） | 先单独 `load_config()` 再取锁 |
| `test_case_crud_and_validation` 断言 `kinds().len() == 9` 失败（实际 12） | 2.0.13 新增 `count_equals` / `order_before` / `json_path` 三种断言时漏改数字（**既有问题**，与本轮无关） | 改成逐个断言 12 种 kind 存在 —— 清单才是要守的东西 |

---

## 2. 验证矩阵（老张亲跑，单变量）

| # | 变更 | 判读 |
|---|---|---|
| **E0** | 现状 forxy（未重新编译） | 复现被拦（基线） |
| **E1** | 重编译新版 + **只**调用 `unblock_openai_signal_rules` | **通过 → 主因就是自伤，收工**；仍被拦 → E2 |
| **E2** | E1 + `scope=profile`（清空旧 global-cache 后） | 通过 → 跨账号 bundle 聚类是第二主因 |
| **E3** | E2 + `enabled=false` | 通过 → CDP 串行化 / 跳过 HTTP 缓存也是主因 |
| **E4** | E3 + 内核升 156 | 通过 → TLS/JA4 是主因（工具层改不了的那层） |
| **E5** | E4 + 去掉 `--disable-features=WebGPU`（新版已默认不禁） | 通过 → 补齐最后一层 |

**清空旧缓存**（旧条目是 global scope，新代码不会再命中，但留着就是证据）：
```powershell
$root = "$env:APPDATA\forxybrowser\global-cache"
Copy-Item $root "$root.bak-20261027" -Recurse -Force   # 先备份
Remove-Item "$root\*" -Recurse -Force                    # 再清内容，保留目录
```

**旁证取证（强烈建议做）**：原生 Chrome 155 上用 mitmproxy 录一次完整注册流量，
forxy 用抓包功能导出同样流程的 HAR，**做请求集合 diff** —— 原生能过的流量里
一定有 forxy 没有的请求，那份 diff 就是剩余答案清单。

---

## 3. 仍需老张决策的三件事

### 3.1 内核升级 152 → 156（权重高，工具层改不了）

- 本地：`%APPDATA%\forxybrowser\runtime\ShardX-Windows\chrome.exe` = **152.0.7977.65**
- 系统原生 Chrome = **155.0.8059.85**
- CDN 上 `ShardX-Windows.zip` 已是 **156.0.8078.48**（`docs/FINGERPRINT-LEAK-PLAN.md` §6 记录）
- 影响：TLS JA4 / ALPN / HTTP2 SETTINGS / JS 能力特征 —— 服务端在握手阶段就能分流
- 代价：208MB 下载 + 目录替换 + release 全量重编译 ~4min
- 风险：换完内核后档案 UA 若仍写 Chrome/152 → **UA 与内核不一致**，新版自检的
  `browser.version.engine` 会直接报 error（这正是要补的那一项）

### 3.2 线上 net-rules 的三条 block 规则

文件是加密的（`FORXYV1` 头 + 密文），只能走应用内规则编辑器，或用新加的
`POST /net-rules/unblock-signals` / MCP 工具一键解除。

### 3.3 批量节奏与出口

2026-10-25 日志：同 IP **1 小时 28 个号**，启动间隔 3-6 秒。
指纹修好也救不了 IP + 时间窗 + 账号数这一维。建议：同 IP 每 5-10 分钟 1 个号，
或每号独立出口。

---

## 4. 回滚方案

| 改动 | 回滚 |
|---|---|
| `cache-whitelist.json` | `Copy-Item cache-whitelist.json.bak-20261027 cache-whitelist.json -Force` |
| `net-rules.json` | `Copy-Item net-rules.json.bak-20261027 net-rules.json -Force`（需重启应用解密） |
| 代码 | 全部改动在 git 工作区未提交，`git diff` 可逐文件回退 |
| global-cache | `global-cache.bak-20261027` |

---

## 5. 这次方案为什么这样切

| 决策 | 理由 |
|---|---|
| 默认 `scope=profile` 而不是直接关掉公共缓存 | 关掉最安全，但每号流量从 ~8MB 涨到 ~50MB（回到原生水平）。先隔离，保留省流；流量真扛不住再切 `enabled=false` |
| 不动 `eligible()` 里 `resource_type == "Other"` 的放行 | 那是「请求阶段放行 + 落盘阶段按 content-type/扩展名把关」的双闸门设计，收紧会打掉 sprites-*.svg 之类的合法静态资源，且现有测试依赖它 |
| 不改 `check_live()` 签名 | 既有测试 7 处调用，改签名要连带改测试；新检查拆成独立的 `check_anti_detection` 更干净 |
| 解除拦截用「删规则」而不是「清 block 字段」 | `set_rule()` 拒绝无副作用规则 |
| 保留 5 条默认白名单前缀 | 现有测试断言它们存在；真正要切的是「共享 vs 隔离」，由 `scope` 解决，不必动白名单 |

---

## 6. 验证结果（2026-10-27 00:4x）

| 门禁 | 结果 |
|---|---|
| `cargo check --all-targets` | exit 0，**0 error**（既有 warning 14 条，未新增） |
| `cargo test --test coherence` | **75 passed / 0 failed**（原 71 + 新增 4） |
| `tsc --noEmit` | exit 0 |
| `vitest run` | **10 files / 71 tests passed** |
| `node --check mcp/index.js` | exit 0 |

**新增测试**（`tests/coherence.rs`）：
- `public_cache_profile_scope_isolates_accounts` —— profile 作用域同 profile 命中、跨 profile 不命中；global 作用域恢复共享
- `public_cache_master_switch_disables_everything` —— 总开关关闭后白名单为空、eligible 全拒
- `openai_signal_line_blocks_are_detected_and_removable` —— 信号线规则识别准确、一键解除、无关规则保留
- `anti_detection_flags_webgpu_and_software_renderer` —— WebGPU 缺失 / 软件渲染报 error；非安全上下文不误报；显式 `webgpu:false` 不报

### 6.1 二进制取证：并发构建的 2.0.14 包是半成品

另一个会话挂的 `temp/watch_and_build.ps1` 在 **00:38:12 起构建、00:42:54 出包**，
而本场的 Tauri 命令（`cache_whitelist_enabled` / `cache_whitelist_scope` /
`net_rules_unblock_signals`）是 **00:44 之后**才加的 —— 那个包**不含**它们。

对 `target\release\forxybrowser.exe` 做字符串取证：

| 标记 | 在旧包里 |
|---|---|
| `net-rules/unblock-signals` | ✅ |
| `net_rules.signal_block` / `webgpu.present` / `webgl.software_renderer` / `browser.version.engine` | ✅ |
| `cache_whitelist_enabled` / `cache_whitelist_scope` | ❌ 缺失 |

→ **必须重出包**。

### 6.2 重出包与最终取证

```
构建：TEMP/TMP 指 E 盘 + CARGO_INCREMENTAL=0，4m30s，exit 0
产物：target\release\bundle\nsis\forxybrowser_2.0.14_x64-setup.exe（20 MB，01:00:05）
SHA256 AD52C333AFC4C57A74E026432A7CA00FDB3296C9D04A39CD4EF4F51BF2945EF6
exe   ：target\release\forxybrowser.exe（53.5 MB，01:00:08）
```

最终取证（ASCII + UTF-16LE 双路）：

| 标记 | 结果 |
|---|---|
| `net-rules/unblock-signals`（REST 路由） | ✅ |
| `cache-whitelist/enabled` / `cache-whitelist/scope`（REST 路由） | ✅ |
| `cache_whitelist_enabled` / `cache_whitelist_scope`（Tauri 命令） | ✅ |
| `net_rules.signal_block` / `webgpu.present` / `webgl.software_renderer` / `browser.version.engine` | ✅ |

> **取证方法的坑**：整串 `Contains` 会出**假阴性**。Rust 的常量字符串池做尾部共享，
> `net_rules_unblock_signals` 在 exe 里不是连续字节，而是 `net_rules_unbloc` + `unblock_signals`
> 两段拼出来的（`unblock_signals` 已被 REST 路由 `/net-rules/unblock-signals` 占用）。
> 查 Tauri 命令要抽**命令名表**（连续 ASCII 串），不能只搜整串。

> 教训：并发会话下「构建成功」不等于「包含全部改动」。出包时间点要和改动时间点对齐，
> 出包后必须做二进制取证，不能只看 build 退出码。

---

## 7. ⚠️ 顺带发现：C 盘已经 0 GB 剩余

构建过程中撞到 `ENOSPC` / `LNK1104`，根因不是代码：

```
C  350 GB 已用 / 剩余 0 GB
E  409 GB 已用 / 剩余 67 GB
```

rustc 链接器的临时目录在 `C:\Users\Administrator\AppData\Local\Temp`，
C 盘满 → 链接失败、incremental 缓存写不进去。

**本轮绕过办法**（已验证有效）：
```bash
TMPDIR=/e/forxybrowser/_tmp TEMP=/e/forxybrowser/_tmp TMP=/e/forxybrowser/_tmp \
CARGO_INCREMENTAL=0 cargo test --test coherence
```

**C 盘占用分布**（只统计，未删除任何文件）：

| 位置 | 大小 | 说明 |
|---|---|---|
| `AppData\Local\LoomArt` | 27.3 GB | LoomArt 项目数据 |
| `~\.android` | 24.5 GB | Android SDK / 模拟器镜像 |
| `~\.workbuddy` | 16.0 GB | WorkBuddy 自身数据 |
| `AppData\Local\uv` | 9.3 GB | uv 缓存，`uv cache clean` 可清 |
| `AppData\Local\Temp` | 8.8 GB | 临时文件，标准清理目标 |
| `~\.codex` | 10.6 GB | Codex 会话历史 |
| `AppData\Roaming\Tencent` | 8.1 GB | 腾讯系应用数据 |
| `AppData\Local\Google` | 7.5 GB | Chrome 用户数据 |
| `~\.copaw` | 5.5 GB | — |
| `AppData\Local\Docker` | 6.0 GB | Docker 数据 |
| `AppData\Local\wsl` | 6.2 GB | WSL 发行版 |
| `E:\forxybrowser\src-tauri\target` | **76.0 GB** | Rust 构建产物（E 盘） |

最省事的三步：`AppData\Local\Temp` 清空（+8.8GB）、`uv cache clean`（+9.3GB）、
`target\debug\incremental` 清掉（E 盘，能给 C 盘争不到但能加快构建）。
**以上只是建议，实际删除前请自行确认。**

