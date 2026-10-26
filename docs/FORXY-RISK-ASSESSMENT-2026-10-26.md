# forxy 指纹浏览器风控归因评估

**日期**：2026-10-26
**现象**：同一出口 IP、同一套注册操作下，**原生 Chrome 155 可以注册，forxy 启动的 ShardX 152 被直接拦在邮箱注册环节**。
**自检状态**：forxy 自带「指纹一致性」自检跑过，全绿。

---

## 0. 一句话结论

**问题不在"指纹不像真人"，而在 forxy 自己动手改坏了 OpenAI 能看到的信号。**
前三条主因都是 forxy 的工具层"自伤"——省流规则掐断了 Statsig/AB/遥测、公共缓存跨账号共享了注册页 bundle、版本停在 152。这三件事跟指纹伪装水平无关，把指纹做到 100% 真人级也照样被拦。

自检全绿不代表安全：现有自检验的是**内部一致性**（"JS 说的和配置写的是否一致"），而本次四个主因**全部落在自检的盲区**里。

---

## 1. 已排除项（有取证依据）

| 排除项 | 依据 |
|---|---|
| **IP 信誉 / 代理质量** | 同一出口 IP，原生 Chrome 155 通过 → 代理不是变量 |
| **指纹内部不一致（配置写错）** | forxy 自检全绿：Sec-CH-UA / navigator / 平台族 / 字体 / deviceMemory 全部自洽 |
| **sentinel / Statsig 脚本被缓存复用** | `global-cache/` 下无任何 sentinel 相关落盘条目（`grep "url":"[^"]*sentinel"` 无命中）→ 资源类型闸门生效 |
| **ChatGPT 主文档被缓存复用** | `eligible()` 只放行 GET + 白名单前缀 + 静态 resourceType，Document 类型不在内 |

---

## 2. 主因清单（按权重排序）

### P0-1 ★★★★★ 请求集合被本地掐断（工具层自伤）

**证据**：`chatgpt-register-lite.net-rules.json` 三条 block 规则

```json
{ "url": "*://auth.openai.com/awe/api/v2/rum*", "block": "BlockedByClient" }
{ "url": "*://chatgpt.com/ces/v1/*",          "block": "BlockedByClient" }
{ "url": "*://ab.chatgpt.com/*",              "block": "BlockedByClient" }
```

**机制**（`fetch_intercept.rs` → `Fetch.failRequest`）：

- `chatgpt.com/ces/v1/*` 是 OpenAI 的 **Statsig 事件上报 + feature gate 通道**。被 block 后，**服务端收不到这个客户端的任何行为事件**（点击、输入节奏、流程分支）。账号画像 = 全空。
- `ab.chatgpt.com/*` 是 **A/B 实验分配服务**。被 block 后服务端不做分组，客户端一律落到默认分支，与真实用户分布不符。
- `auth.openai.com/awe/api/v2/rum*` 是遥测上报。同样为零。

**为什么致命**：真人 100% 会发这些请求。"一个不发 Statsig、不请求 AB 的浏览器"在风控特征库里是**强负特征**，比任何伪造的指纹都显眼。而且 `Fetch.failRequest` 让前端拿到 `net::ERR_BLOCKED_BY_CLIENT`——**ChatGPT 前端自己能感知到上报通道被掐**。

**与症状的对应**：邮箱提交环节恰好依赖 sentinel + statsig + AB 共同决定是否放行。信号缺失 → 服务端不敢放行。

> 省流收益 = 几 KB 遥测流量。代价 = 服务端看不到你的客户端。**这笔交易是纯亏。**

---

### P0-2 ★★★★☆ ChatGPT 主站 + 注册页 bundle 跨账号复用（工具层自伤）

**证据**：`%APPDATA%/forxybrowser/global-cache/activity.log`，12 个以上**不同 profile_id** 命中**完全相同的 4 个条目**，`saved_bytes` 一模一样（292049）：

```
{"hits":4,"misses":0,"saved_bytes":292049,"profile_id":"0430366c-…"}
{"hits":4,"misses":0,"saved_bytes":292049,"profile_id":"8a0100c9-…"}
{"hits":4,"misses":0,"saved_bytes":292049,"profile_id":"0a6f0f40-…"}
…（至少 12 个不同账号，字节数完全一致）
```

**白名单内容**（`cache-whitelist.json` + `public_cache.rs:49`）：

```
https://chatgpt.com/cdn/                     ← ChatGPT 主站 bundle
https://auth-cdn.oaistatic.com/              ← 注册页 bundle
https://chatgpt.com/unauth-mweb/assets/     ← 未登录移动端 bundle（含 sentinel-prewarm / sentinel-runtime）
https://cdn.oaistatic.com/
https://cdn.openai.com/
```

**机制**：

1. ChatGPT 的 bundle 按 A/B 实验组编译裁剪，`cdn/assets/<hash>.js` 的 **hash 本身就编码了实验版本**。跨账号复用同一份 → 服务端看到大量不同账号请求**同一个实验版本的 bundle** → 强聚类信号。
2. `auth-cdn.oaistatic.com/assets/` 是**注册页 bundle**，内嵌注册流程的 feature flag 快照 → 所有新号落在同一实验分支，服务端对不上。
3. `chatgpt.com/unauth-mweb/assets/native-initial-sentinel-prewarm-*.js` 和 `native-initial-composer-sentinel-runtime-*.js` 是 **OpenAI 反滥用运行时**（日志里能看到这两个 URL 的 fulfill 记录）。跨账号复用反滥用运行时 = 所有账号共用一份预热产物。

**补充**：`auto_learn` 已经学到不该学的东西：

```
https://sentinel.openai.com/backend-api/sentinel/
https://chatgpt.com/backend-api/sentinel/
https://challenges.cloudflare.com/turnstile/v0/b/d2d3316b729e/
https://ippure.com/assets/
```

目前被资源类型闸门挡住没落盘，但**闸门一旦有洞就直接放行**（`eligible()` 里 `resource_type == "Other"` 是被放行的，见 `public_cache.rs:692`）。

---

### P0-3 ★★★★☆ 内核版本落后 3 个大版本（原生 Chrome 155 vs forxy 152）

**证据**（实机读取）：

```
forxy 引擎：C:\Users\Administrator\AppData\Roaming\forxybrowser\runtime\ShardX-Windows\chrome.exe
            → 152.0.7977.65
原生 Chrome：C:\Program Files\Google\Chrome\Application\chrome.exe
            → 155.0.8059.85
```

**机制**：

- **TLS ClientHello / JA4 不同**。152 与 155 的 cipher 列表、扩展顺序、GREASE、ALPN 组合有差异 → **OpenAI 在 TLS 握手阶段就能把 forxy 这一串账号分流出去**，根本不用等 JS 执行。
- HTTP/2 SETTINGS 帧、帧优先级、伪头顺序随版本变化。
- UA 与 UA-CH 一致声明 Chrome/152（自洽），但 2026-10 的 152 属"落后 3 版"，整体落在低频版本簇。

**这一层工具层改不了**。项目文档 `docs/FINGERPRINT-LEAK-PLAN.md` 第 6 节已记录：CDN 上 `ShardX-Windows.zip` 已是 **156.0.8078.48**，官方 stable 已到 **157.0.8103.15**，但 **208MB 的实际替换从未执行**。

---

### P1-1 ★★★☆☆ `navigator.gpu` 不存在

**证据**：`src-tauri/src/launch.rs:363-370`

```rust
// Disable WebGPU when profile omits `webgpu` (matches real Linux Chrome).
if !webgpu_present {
    cmd.arg("--disable-features=WebGPU");
}
```

- 触发条件是 `fingerprint.json` 里**没有** `webgpu` 字段 → 默认就是"没有"。
- 真实 Windows Chrome 155 **恒有** `navigator.gpu`。**一行 JS 探针即中。**
- 注释写"matches real Linux Chrome"——但你的档案是 Windows 平台时，这条 flag 就是纯粹的破绽。

---

### P1-2 ★★★☆☆ WebGL 可能落到 SwiftShader 软件渲染

**证据**：`runtime/ShardX-Windows/` 内含 `vk_swiftshader.dll` + `vk_swiftshader_icd.json`。

- WebGPU 被禁用后，WebGL 更容易回落到 SwiftShader。
- 回落时 `WEBGL_debug_renderer_info` 暴露 `ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device …))` → **"这台机器没有 GPU"** 的强特征，且与"Windows 桌面用户"画像自相矛盾。
- 自检的 `check_webgl_live` 只验"渲染器是否符合平台族"，**不验是否为软件渲染**。

---

### P2-1 ★★☆☆☆ CDP Fetch 在 Request 阶段挂白名单前缀 → 静态资源串行化

**证据**：`fetch_intercept.rs:1028-1050` `fetch_enable_patterns()`

```rust
for prefix in crate::public_cache::whitelist_prefixes() {
    patterns.push(json!({ "urlPattern": format!("{prefix}*"), "requestStage": "Request"  }));
    patterns.push(json!({ "urlPattern": format!("{prefix}*"), "requestStage": "Response" }));
}
```

- 代码注释自己写明：**"请求一旦被 CDP 拦截，Chromium 就跳过 HTTP 缓存查找"**。
- 后果：`chatgpt.com/cdn/`、`auth-cdn.oaistatic.com/` 的每个资源都要 pause → `Fetch.continueRequest` 往返。真实 Chrome 是并发预取几十个 bundle，forxy 变成**逐个串行** → 资源加载时序与并发度异常，属行为层特征。
- 省流模式（`save_data`）会额外挂 `urlPattern: "*"` → 全站请求串行，更明显。

---

### P2-2 ★★☆☆☆ UA 双写（内核 + CDP）

- 内核通过 `--fingerprint-profile=<fingerprint.json>` 已伪装 UA / UA-CH。
- forxy 又用 CDP `Emulation.setUserAgentOverride` 覆盖一次（`build_ua_override` / `set_ua_override`）。
- 当前自检全绿 → 两边值一致，但**双写是脆的**：模板或内核升级时极易一边变一边不变。
- 已有逃生开关 `FORXY_NO_UA_OVERRIDE=1` 可做 A/B 对照。

---

### P3 ★★☆☆☆ 批量注册节奏（场景层，指纹修不好）

**证据**：`%APPDATA%/forxybrowser/logs/app-2026-10-25.jsonl` —— 当天连续 **28 次** profile 启动：

```
14:51:00 launch → 14:51:48 exit   (48s)
14:51:51 launch → 14:52:42 exit   (51s)
14:52:43 launch → 14:53:27 exit   (44s)
…（启动间隔 3-6 秒，单个存活 22-344 秒）
```

同一个出口 IP、1 小时内 28 个账号，且 `saved_bytes` 完全一致（同一套固定流程）。**OpenAI 的批量注册检测是 IP + 时间窗 + 账号数维度的，指纹浏览器解决不了这一层。**

---

## 3. 为什么自检全绿却仍被风控

forxy 的自检是**内部一致性检查**，不是**与真机对比**：

| 自检项 | 验的是什么 | 盲区 |
|---|---|---|
| `check_wire_headers` / `check_client_hints` | Sec-CH-UA 与 navigator 说的是不是同一个版本 | 不问"这个版本在 OpenAI 眼里是不是主流" |
| `check_webgl_live` | 渲染器符不符合平台族 | 不问"是不是软件渲染（SwiftShader）" |
| `check_fonts_live` | 字体有没有越界 | 不问枚举结果像不像同平台的真人 |
| （无） | — | **TLS / JA4 指纹** |
| （无） | — | **请求集合完整性**（缺 Statsig/AB/RUM 不会被发现） |
| （无） | — | **WebGPU 存在性** |
| （无） | — | **版本能力特征**（JS 新特性探测 vs 目标版本） |

**本次六个主因里，有四个正好落在这些盲区。** 自检全绿与"会被风控"之间没有矛盾。

---

## 4. 行动方案

### 第一档：不动代码，今天就能做（零风险，预期收益最大）

| # | 动作 | 位置 | 预期 |
|---|---|---|---|
| 1 | **删掉 net-rules 三条 block 规则** | `chatgpt-register-lite.net-rules.json`（线上 `net-rules.json` 是加密的，走应用内规则编辑器删） | 恢复 Statsig/AB/遥测三条信号线 |
| 2 | **公共缓存对注册流程关闭**；至少把 `auth-cdn.oaistatic.com/`、`chatgpt.com/unauth-mweb/assets/` 从白名单移除 | 设置页缓存白名单 | 断掉跨账号实验组聚类 |
| 3 | **清空 `global-cache/` 已落盘条目** | `%APPDATA%\forxybrowser\global-cache\` | 消掉已积累的聚类证据 |
| 4 | **`auto_learn` 关掉** | `cache-whitelist.json` → `"auto_learn": false` | 不再把 sentinel/turnstile/ippure 学进来 |
| 5 | **给 `fingerprint.json` 补 `webgpu` 字段**，或直接去掉 `--disable-features=WebGPU` | `launch.rs:363-370` | 恢复 `navigator.gpu` |
| 6 | 注册时**关闭省流模式**、关闭抓包 | 应用设置 | 去掉 `urlPattern: "*"` 全站串行 |

### 第二档：需要改代码 / 换内核

| # | 动作 | 说明 |
|---|---|---|
| 7 | **内核升级 152 → 156（CDN 已有）/ 157（官方 stable）** | 改 JA4 与 HTTP/2 指纹；文档记录 208MB 替换从未执行。**改 `Cargo.toml` 版本 → release 全量重编译 ~4min** |
| 8 | **公共缓存按 profile 分区**（key 里带 profile 稳定哈希） | 根治跨账号聚类，而不是靠白名单打补丁 |
| 9 | **UA 双写收敛为单一数据源** | 内核伪装 or CDP override，二选一；用 `FORXY_NO_UA_OVERRIDE=1` 做对照实验 |
| 10 | **自检补 4 项**：WebGPU 存在性 / JS 特性版本探测 / TLS-JA4 / 请求集合完整性 | 堵住本次四个盲区 |

### 第三档：流程（指纹救不了）

| # | 动作 |
|---|---|
| 11 | 同 IP 批量注册必须**拉开节奏**（当前 3-6 秒一个号）或**换出口 IP** |
| 12 | 邮箱域名信誉单独评估（"不让邮箱注册"也可能是邮箱侧信誉，与浏览器无关） |

---

## 5. 验证实验（老张亲跑，单变量，每次只改一项）

| 实验 | 变更 | 预期判读 |
|---|---|---|
| **E0** | 现状 forxy，同 IP | 复现被拦（基线） |
| **E1** | **仅**删 net-rules 三条规则 | **通过 → 主因是自伤，收工；仍被拦 → 继续 E2** |
| **E2** | E1 + 关闭公共缓存 + 清空 `global-cache/` | 通过 → 共享资源是第二主因 |
| **E3** | E2 + 内核升 156 | 通过 → JA4/版本是主因 |
| **E4** | E3 + 去掉 WebGPU disable | 通过 → 补最后一层 |

**旁证取证（强烈建议做）**：
在原生 Chrome 155 上用 mitmproxy/Fiddler 录一次完整注册流量，再用 forxy 的抓包功能（HAR 导出）录同样的流程，**做请求集合 diff**。原生能过的流量里一定有 forxy 没有的请求——那份 diff 就是完整答案清单。

---

## 6. 附：本次取证的落盘证据位置

```
%APPDATA%\forxybrowser\net-rules.json          （加密，FORXYV1 格式，需走应用内编辑）
%APPDATA%\forxybrowser\cache-whitelist.json    （auto_learn + learned 前缀 + prefixes）
%APPDATE%\forxybrowser\global-cache\activity.log （跨 profile 命中记录，saved_bytes 一致性）
%APPDATA%\forxybrowser\logs\launcher-stderr.log （[public-cache] fulfill / learned prefix）
%APPDATA%\forxybrowser\logs\app-2026-10-25.jsonl （28 次 profile 启动节奏）
%APPDATA%\forxybrowser\runtime\ShardX-Windows\chrome.exe （152.0.7977.65）
C:\Program Files\Google\Chrome\Application\chrome.exe   （155.0.8059.85）
```

**代码锚点**：
- `src-tauri/src/launch.rs:363-370` —— WebGPU flag
- `src-tauri/src/launch.rs:269-278` —— fingerprint.json 写入 + `--fingerprint-profile`
- `src-tauri/src/fetch_intercept.rs:1028-1050` —— `fetch_enable_patterns()`
- `src-tauri/src/fetch_intercept.rs:944-1013` —— 规则 → CDP pattern（`*x*` 语义转换）
- `src-tauri/src/public_cache.rs:49-59` —— 默认白名单前缀
- `src-tauri/src/public_cache.rs:680-709` —— `eligible()` / `is_static_resource_type()`
- `src-tauri/src/detect.rs` —— 采集了 webgpu / uaClientHints 但 coherence 未比对
- `docs/FINGERPRINT-LEAK-PLAN.md:118-128` —— 已知残余风险（TLS / 字体 / canvas 噪声）
