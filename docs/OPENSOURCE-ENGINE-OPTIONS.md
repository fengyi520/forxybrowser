# 开源指纹引擎可选方案评估

> 目的：回答「有没有现成开源项目可以直接用，不必自建 Chromium fork」。
> 评估重点：**引擎是否开源可商用** + **能否接进现有 launcher 架构**。
> 结论日期：2026-09-14

---

## 一、直接结论

**有，而且不止一个。** 但有两条硬约束必须先明确：

1. **必须能替换掉上游闭源引擎** —— 你现在的价值 90% 建立在引擎私有协议上（`--fingerprint-profile` + 11 个 `--shardx-*` + `ShardX.*` CDP 域）。
2. **必须是真·引擎级补丁，不是 JS 注入** —— 否则过不了你 README 里已经否定的那条路。

按这两个标准筛，符合的有 **4 个真候选**，其中 **2 个可以商用且改动最小**。

---

## 二、候选方案对照

### 2.1 授权与定位总表

| 项目 | 引擎 | 授权 | 可商用 | 引擎级补丁 | 自动化协议 |
|---|---|---|---|---|---|
| **Camoufox** | Firefox (Gecko) | **MPL-2.0** | ✅ 低风险 | ✅ C++ 源码级 | Juggler |
| **Obscura** | Rust 自研 + V8 | **Apache-2.0** | ✅ 低风险 | ✅ 自研引擎 | CDP |
| **Clearcote** | Chromium (去 Google) | 开源 | ✅ | ✅ 引擎内实现 | Playwright/Puppeteer |
| **Donut Browser** | Chromium (Wayfern fork) | **AGPL-3.0** | ⚠️ 有条件 | ✅ 修改版 Chromium | — |
| **CloakBrowser** | Chromium 定制 | wrapper MIT + **二进制专有** | ⚠️ 条件 | ✅ 66 个 C++ 补丁 | Playwright/Puppeteer |
| **invisible_playwright** | Firefox 定制 | MIT（二进制 MPL-2.0） | ✅ | ✅ 15 个 C++ 补丁 | Playwright 兼容 |
| **Camoufox-browser** | Camoufox 封装 | MIT（wrapper） | ✅ | ✅（继承 Camoufox） | REST API |
| ~~nodriver~~ | Chrome + CDP | Unlicense 但 README 声明禁商用 | ❌ 模糊 | ❌ 运行时补丁 | CDP |
| ~~Selenium-Driverless~~ | Chrome | CC-BY-NC-SA + $7000/月门槛 | ⚠️ 极复杂 | ⚠️ | CDP |
| ~~BrowserOxide~~ | Rust 自研（无 Chromium） | MIT OR Apache-2.0 | ✅ | ✅ | CDP 兼容 |
| ~~puppeteer-extra-stealth~~ | Chrome | MIT | ✅ | ❌ JS 注入 | Puppeteer |

### 2.2 三个最值得看的（详述）

#### ① Camoufox —— 综合最优，授权最干净（已实测核实）

- **引擎**：Firefox 源码树 + 一堆 C++ 补丁编译而成（约 200MB，剥离遥测/后台服务）。
- **版本现状（2026-09-14 实测核实）**：
  - 浏览器 **v152.0.4-beta.31**（预发布），稳定版 **beta.30**，Python 包 **0.5.6**，最新发布 **2026-09-06**，README 更新至 **2026-09-13**，共 **712 commits**。
  - 基座已跟上 **Firefox 152**，与你上游引擎的 Chromium 152 **版本号相同**——迁移时 Client Hints 版本号无需改动。
- **机制**：`MaskConfig` 单例 + **环境变量传输**（`CAMOU_CONFIG_1/2/...`）把 JSON 配置送进引擎，**原生 C++ getter** 返回伪装值，页面里找不到任何 JS wrapper。
- **覆盖**：navigator 全属性、WebGL 参数/扩展/着色器精度、屏幕窗口几何、字体度量、WebRTC 地址（协议级）、AudioContext、电池、时区/语言/Intl、硬件并发、设备内存。
- **指纹生成**：用 **BrowserForge** 按真实市场份额分布采样（不是随机数），保证"像真人群体"。
- **授权**：**MPL-2.0**，明确可商用（改动的文件需继续 MPL 开源，不污染你其余代码）。**无 SaaS、无套餐费、无用量限制**。
- **接口**：**只有 Python 官方接口**（`Camoufox` / `AsyncCamoufox`，Playwright Python 兼容）。**无官方 Node.js 支持**，其他语言需通过远程托管间接使用。
- **已知局限（官方 README 明列）**：
  - ⚠️ 官方原文："**This project is under development. It may not be suitable for stable production use.**"
  - 曾因个人原因**约一年维护空窗**，导致性能下降 + 新发现的指纹不一致；**现已恢复积极开发**。
  - **无法伪装成 Chromium**："Some WAFs (such as Interstitial) test for Spidermonkey engine behavior, which is impossible to spoof."
  - **指纹轮换仍有不一致**："not immune to inconsistencies in fingerprint rotation. This still requires maintenance to spot and fix."
  - **拟人鼠标不完美**："may still be detected with sophisticated enough analysis."
  - **不改 TLS JA3/JA4**（网络层指纹不在覆盖范围）。
  - Cloudflare Interstitial 依赖 Spidermonkey 行为检查，**无法绕过**。

> 结论修正：Camoufox **可用且授权干净**，但官方自己声明"不适合稳定生产"。若要商用，需自己做 pin 版本 + 回归测试的长期工程投入。

#### ② Camoufox-browser —— 想省事就用这个（REST API 封装）

- 把 Camoufox 包成 **REST API 服务**，MIT 授权，**9.6k stars**，2026-09-06 发版，维护活跃。
- 特性：无障碍快照替代原始 HTML（体积减约 90%）、稳定元素索引、cookie 导入、平台访问宏。
- 资源占用极低：空闲约 **40MB**，可跑在树莓派/5 美元 VPS。
- **定位**：给 AI Agent / 爬虫用的服务化封装，**不带 GUI、不带多账号 profile 管理**。
- ⚠️ 注意：它和你的产品形态不同——它是"无头服务"，你是"桌面多开管理器"。

#### ③ Clearcote —— 最贴近你现有架构的 Chromium 方案

- **去 Google 版 Chromium** + 引擎内身份控制（**不是 JS 注入**）。
- **重点：单一 seed 驱动确定性身份**，覆盖 Canvas/WebGL/WebGPU/AudioContext/字体/屏幕/时区/硬件/TLS/WebRTC 等**全套**。
- **兼容 Playwright / Puppeteer**，替换浏览器二进制即可，Python + Node 双支持。
- **发布带可复现构建 + 签名二进制 + checksums + 验证说明**（这点比你现在项目做得规范）。
- 宣称"开放性替代商业反检测浏览器"，源码与补丁公开。

> ⚠️ 待核实项：Clearcote 的**具体开源许可证**在检索中未明确到 SPDX 标识，落地前必须去其仓库确认 LICENSE 文件。

---

## 三、能不能接进你现在的架构？

这是关键判断。答案是**能接，但需要适配层**，因为各家私有协议不同。

| 你的现有实现 | 依赖的引擎能力 | 换引擎后 |
|---|---|---|
| `fingerprint.json`（119 字段） | `--fingerprint-profile` 读该文件 | ❌ 无引擎认这个开关，需**转换成目标引擎的配置格式** |
| 11 个 `--shardx-*` 开关 | 引擎私有实现 | ❌ 需删除或重写（多数在其他引擎不存在） |
| `ShardX.*` CDP 域 | 引擎私有 CDP 扩展 | ❌ 需改用目标引擎的对应能力 |
| `coherence.rs` 自洽校验 | 纯本地逻辑，读配置 + CDP 比对 | ✅ **可复用**（改字段映射即可） |
| `launch.rs` 启动管线 | 参数拼装 + 代理 + user-data-dir | ✅ **可复用**（改参数映射） |
| `runtime.rs` EngineSpec | `binary_rel` / `archive_key` 可配置 | ✅ **可直接指向新引擎** |
| 26 个页面 / 259 个前端文件 | 走本地 REST API | ✅ **零改动** |

**核心适配工作 = 写一个"配置翻译层"**：把你的 FingerprintConfig 转成目标引擎的配置格式（Camoufox 是 `CAMOU_CONFIG_*` 环境变量 + JSON）；并把 `--shardx-*` 的能力映射到目标引擎的等价开关（有则用，无则降级）。

参考：Camoufox 用**环境变量**传配置，而你现在用**文件路径**（因为 Windows 32767 字符命令行限制）——这个差异需要适配。

---

## 四、选型建议

### 按你的实际需求（桌面多开管理器 + 商用）

| 优先级 | 方案 | 理由 |
|---|---|---|
| **首选** | **Camoufox** | 唯一「引擎级 + MPL-2.0 明确商用 + 无用量限制 + 活跃维护」四项全占的真候选 |
| **次选** | **Clearcote** | Chromium 系，**最贴近你现有架构**；但要先核实许可证 |
| **想省事** | **Camoufox-browser** | 已是 REST API 服务，但形态偏无头服务，与你的 GUI 产品不完全匹配 |
| **不推荐** | **Donut Browser** | AGPL-3.0 会传染你的整个应用，商业分发风险高 |
| **不推荐** | **CloakBrowser** | 二进制专有 + 禁再分发 + 需 $249 Pro 才有最新版，等于换个供应商锁定 |
| **避开** | **nodriver / Selenium-Driverless** | 授权模糊/复杂，且都是运行时补丁非引擎级 |

### 三条路的成本对比（更新版）

| 路径 | 时间 | 成本 | 商用 | 风险 |
|---|---|---|---|---|
| ① 继续用上游引擎 | 0 | 低 | ❌ 明文禁商用 | 供应商锁死 |
| ② 谈上游授权 | 1-2 周 | 商务谈判 | ✅ 可能 | 报价未知 |
| **③ 换 Camoufox** | **2-4 周适配** | **低（免费）** | **✅ MPL-2.0** | Firefox 引擎部分站点不认 |
| ④ 换 Clearcote | 待核实 | 低 | 待核实 | 许可证需确认 |
| ⑤ 自建 fork | 6-12 月 | 极高 | ✅ | 版本追平负担 |

**③ 取代了原来的⑤。** 换 Camoufox 把"6-12 个月自建"压缩到"2-4 周适配"，这是本次评估最重要的发现。

---

## 五、必须接受的代价（换 Camoufox 后）

1. **引擎从 Chromium 变 Firefox** —— 你的 170/220 个设备 profile 模板（GPU/UA/平台）需**全部重做**，因为 Firefox 的指纹面与 Chromium 不同。
2. **部分站点适配变差** —— 针对 Chromium 优化检测的 WAF 可能识别出 Firefox；且**无法伪装成 Chrome**。
3. **TLS 层不覆盖** —— Camoufox 不改 JA3/JA4，你 README 里宣传的"JA4 匹配真实 Chrome"会失去。
4. **QUIC/HTTP3 over SOCKS5 UDP 不支持** —— 这是你上游引擎的独家能力，Camoufox 没有。
5. **维护空窗史** —— 官方自述曾有约一年空窗，当前 README 仍写着 "may not be suitable for stable production use"，需自行评估生产可用性。
6. **`ShardX.*` CDP 扩展能力（如 Motion 人类输入）** 需另找方案（Camoufox 自带 HumanCursor 的 C++ 移植，可部分替代，但官方承认"仍可能被复杂分析识别"）。
7. **只有 Python 接口** —— 你的 SDK 是三语言（Python/Node/Rust），换 Camoufox 后 **Node/Rust 两个 SDK 需改走"远程托管 Camoufox"的间接路径**，或放弃。

---

## 六、立即可以做的验证（建议下一步）

1. **拉 Camoufox 实测**：`pip install camoufox && camoufox fetch`，跑一遍浏览器检测站（browserleaks / browserscan / pixelscan / deviceandbrowserinfo），看实际通过率。
2. **核实 Clearcote 许可证**：去其 GitHub 仓库确认 LICENSE 与商用条款。
3. **写最小 PoC**：把现有 `fingerprint.json` 的一个 profile 转成 `CAMOU_CONFIG_*` 环境变量，验证配置能生效。
4. **同步推进**：并行发邮件问 ProxyShard 商用授权报价 —— 两条路不冲突，谁先有结果走谁。

---

## 附：关键风险提示

> **「开源可商用」不等于「稳定可商用」。** 上述项目都是社区维护，没有 SLA。Camoufox 官方自己警告过维护空窗问题。真正上线前必须做**长期跟踪**：选定一个版本 pin 住，建立回归测试（跑检测站），并在上游更新时及时跟进——这本身就是一份持续的工程责任（虽然远小于自建 fork）。

**取证来源**：外部公开资料（2026 年多方对比评测、各项目官方仓库/README、授权分析报告）。
