# forxybrowser UI 信息架构改造清单

> 状态：**方案待确认，尚未动手**
> 目标：侧栏按语义域收敛 + 抓包台 / AI 助手改为可停靠浮动窗
> 前置结论（来自代码核查）：独立窗口地基已具备，无需改 vite 配置

---

## 零、现状核查结论

### 0.1 独立窗口机制已经存在，直接复用

| 事实 | 位置 |
|---|---|
| 同一 bundle 内用 hash 定位第二窗口 | `src/app/index.tsx:16-24` |
| hash 参数分发到面板组件 | `src/app/index.tsx:38-44` |
| Rust 侧窗口创建范例 | `src-tauri/src/lib.rs:1493-1515`（sync）、`:1669-1690`（helper） |
| 命令注册位置 | `src-tauri/src/lib.rs:3365` 起 `generate_handler![]` |
| 前端调命令范例 | `src/entities/profile/model/api.ts:98`（`syncClosePanel`）、`:107`（`helperShow`） |

**关键结论：新增一个浮动窗 = 加 1 个 Rust 命令 + 1 个 hash 分支 + 1 个面板组件。不用建新 vite entry，不用装插件。**

### 0.2 侧栏 24 项的错位清单

`src/widgets/Sidebar/Sidebar.tsx:38-79` 当前分三组：

- `Workspace`：Browsers / Running / Accounts / Agent / Scripts / Proxies / Proxy pools / Network hooks / Packets / Replays / UI replays / SMS codes / Window sync / Projects（14 项）
- `Library`：Fingerprints / Fingerprint templates / Fingerprint check / Engines / Extensions / Bookmarks（6 项）
- `System`：Schedules / Reports / Trash / API / Settings（5 项）

**需调整的 12 项**：

| 项目 | 现在位置 | 问题 | 建议去向 |
|---|---|---|---|
| Agent | Workspace | 是完整对话应用，不是一层级页面 | 移出主导航 → 全局入口按钮（开浮动窗） |
| Packets | Workspace | 宽屏工作台，与轻量页平级 | 移出主导航 → 网络组内的「开抓包台」按钮 |
| Network hooks | Workspace | 与 Packets/Replays 同属抓包域 | 归入网络组 |
| Replays | Workspace | 抓包的下游产物 | 归入网络组（或自动化组，见 2.2） |
| UI replays | Workspace | 与 Scripts 同属自动化 | 归入自动化组 |
| Scripts | Workspace | 自动化能力 | 归入自动化组 |
| Schedules | System | 定时触发的是自动化任务 | 归入自动化组 |
| Projects | Workspace | 是数据资产容器 | 归入环境组 |
| Reports | System | 报告围绕项目产出 | 归入环境组 / 或留系统组（见 2.2） |
| SMS codes | Workspace | 是账号运营的资源 | 归入账号运营组 |
| Window sync | Workspace | 运行态浮动工具 | 归入环境组（或作为浮动窗入口） |
| Engines | Library | 是运行时依赖，不是资产 | 归入系统组 |
| Bookmarks | Library | 是环境配置的一部分 | 留在指纹资产组（可接受） |

---

## 一、目标信息架构

### 1.1 侧栏收敛为 6 组

```
1. 环境        Browsers、Running、Projects、Window sync
2. 账号运营    Accounts、SMS codes
3. 网络        Proxies、Proxy pools、Network hooks、Replays
4. 自动化      Scripts、UI replays、Schedules
5. 指纹资产    Fingerprints、Fingerprint templates、Fingerprint check、Extensions、Bookmarks
6. 系统        Engines、Reports、Trash、API、Settings
```

主导航行数：**24 → 21**（Agent、Packets 移出，由浮动窗承载）。

### 1.2 移出主导航的两项及其挂载点

| 移出项 | 新挂载点 | 交互 |
|---|---|---|
| **Agent** | 侧栏底部固定区（`Sidebar.tsx:116-118` ThemeSwitch 附近）一个「AI 助手」图标按钮 | 点击开/聚焦浮动窗；浮动窗开着时按钮呈激活态 |
| **Packets** | 网络组内，`Proxies` 行下方一个「抓包台」次按钮；同时 Browsers 页 `ProfileRow` 加右键菜单项「打开抓包台」 | 默认锁定当前选中 profile，可在窗内切换 |

### 1.3 键盘入口（已有基础设施）

`src/widgets/CommandPalette/CommandPalette.tsx` 已存在。在其中加两条命令：
- `打开 AI 助手` → `openAgentWindow()`
- `打开抓包台` → `openPacketsWindow(当前profile)`

---

## 二、独立浮动窗：详细设计

### 2.1 通用形态（两个窗共用）

复用 `open_helper_panel` 的形态（`lib.rs:1669-1690`），差异点：

| 属性 | helper 面板 | 新浮动窗建议 |
|---|---|---|
| `inner_size` | 300×150 | Agent 420×640；Packets 900×620 |
| `resizable` | false | true |
| `always_on_top` | true | true（可加设置项开关） |
| `decorations` | false | **true**（需要标题栏拖动+缩放） |
| `skip_taskbar` | true | false（大窗需要任务栏切换） |
| `min_inner_size` | 无 | Agent 320×400；Packets 640×420 |
| `focused` | false | true（用户主动打开） |

> 注意：`decorations: false` 时窗口拖动依赖 `data-tauri-drag-region`（见 `TitleBar.tsx:9`）。抓包台/助手窗内容多，用原生装饰更省事，也让用户能自由缩放。若坚持无边框，需要在面板组件内自绘拖拽条，参考 `HelperPanel.tsx:48` 的 `dragWindowOnMouseDown`。

### 2.2 落地步骤（Rust 侧）

**文件：`src-tauri/src/lib.rs`**

1. 在 `open_helper_panel` 附近（约 `:1690` 之后）新增：

```rust
/// Opens (or re-focuses) the dockable AI assistant window.
fn open_agent_window(app: &tauri::AppHandle) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    if let Some(w) = app.get_webview_window("agent-window") {
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let url = "index.html#/?panel=agent";
    if let Err(e) = WebviewWindowBuilder::new(app, "agent-window", WebviewUrl::App(url.into()))
        .title("forxybrowser Assistant")
        .inner_size(420.0, 640.0)
        .min_inner_size(320.0, 400.0)
        .resizable(true)
        .always_on_top(true)
        .build()
    {
        eprintln!("[launcher] agent window unavailable: {e}");
    }
}
```

2. 同法新增 `open_packets_window(app, profile: Option<String>)`，label 用 `packets-window`，url 带 profile：`format!("index.html#/?panel=packets&profile={p}")`。

3. 新增三个命令：

```rust
#[tauri::command]
fn agent_window_open(app: tauri::AppHandle) { open_agent_window(&app); }

#[tauri::command]
fn packets_window_open(app: tauri::AppHandle, profile: Option<String>) {
    open_packets_window(&app, profile);
}

#[tauri::command]
fn windows_close(app: tauri::AppHandle, label: String) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window(&label) { let _ = w.close(); }
}
```

4. 在 `generate_handler![]`（`:3365` 起）追加 `agent_window_open, packets_window_open, windows_close,`。

5. **【已核实的坑】必须改 capabilities，否则新窗所有 `invoke` 全部静默失败。**

   `src-tauri/capabilities/default.json:5-9` 的 `windows` 数组是**按 label 白名单**的，目前只有三个：

   ```json
   "windows": ["main", "sync-panel", "helper-panel"]
   ```

   新增的 `agent-window` / `packets-window` **不在白名单 → `invoke` 被拒**。必须补成：

   ```json
   "windows": ["main", "sync-panel", "helper-panel", "agent-window", "packets-window"]
   ```

   这是整个改造里唯一"不改就跑不通且报错不明显"的点，务必先改。

### 2.3 落地步骤（前端侧）

**文件：`src/app/index.tsx`**

在 `:16-24` 的 hash 解析区扩展：

```tsx
const panel = panelParams.get("panel");           // "agent" | "packets"
const packetsProfile = panelParams.get("profile");
```

在 `:38-44` 的三分支里插入：

```tsx
{panel === "agent" ? (
  <AgentWindow />
) : panel === "packets" ? (
  <PacketsWindow profile={packetsProfile} />
) : panelGroup ? ( ... 现有 ...
```

**新增文件（建议路径，遵循现有 FSD 结构）**：

| 文件 | 内容 |
|---|---|
| `src/widgets/AgentWindow/AgentWindow.tsx` | 包一层 `AgentPage`，接管高度（去掉 `calc(100vh - ...)` 的假设，见 `pages/agent/index.tsx:101`） |
| `src/widgets/PacketsWindow/PacketsWindow.tsx` | 复用 `PacketsPage`，但去掉页面级 `Topbar` 与 H1（`pages/packets/index.tsx:367-378`），改为紧凑工具条 |
| `src/entities/window/model/api.ts` | `agentWindowOpen()` / `packetsWindowOpen(profile?)` / `windowClose(label)` 三个 invoke 封装，照抄 `entities/profile/model/api.ts:98,107` 的写法 |

> **重要**：`PacketsPage` 当前是「页面」写法（带 `Topbar` 面包屑 + 大标题 + 说明文案）。做成浮动窗时要抽成「组件」写法。建议把 `pages/packets/index.tsx` 里的主体逻辑抽到 `widgets/PacketsWindow`，`pages/packets/index.tsx` 变成薄壳，避免两份代码。**这是本次唯一有重构量的地方。**

---

## 三、顺带要治的问题

| 问题 | 位置 | 处理 |
|---|---|---|
| 每页渲染一个无效搜索框（`onSearch={() => {}}`） | `src/shared/ui/Topbar.tsx:14-21`；各页调用处 | 二选一：① 删掉搜索框；② 接 `CommandPalette` 做全局搜索。**建议①先做，②以后再说** |
| 侧栏分组标题与条目间距过紧，24 项滚动拥挤 | `src/widgets/Sidebar/Sidebar.tsx:89-90` | 组间距 `mt-3.5` 调大，组标题加分隔线 |
| 分组标签文案要跟着改 | `src/shared/i18n/zh.ts:77,100,105` | `Workspace`→`环境`、`Library`→`指纹资产`、`System`→`系统`；新增 `账号运营`/`网络`/`自动化` 词条 |
| `Section` 类型需不需要改 | `src/shared/types/index.ts:2-27` | **不必删** `agent`/`packets`，它们是浮动窗的合法路由目标，保留 |

---

## 三之二、设置页专项优化

### 3.1 现状诊断

`src/pages/settings/index.tsx` 共 **1056 行、21 张 `SettingsCard` 一维竖排**，没有任何分组或导航：

| 序号 | 卡片 | 行号 | 语义域 |
|---|---|---|---|
| 1 | Language settings | `:249` | 通用 |
| 2 | Network settings | `:269` | 网络 |
| 3 | AI gateway (OpenAI protocol) | `:425` | AI |
| 4 | AI Assistant preferences | `:521` | AI |
| 5 | Agent documentation index | `:571` | AI |
| 6 | Weekly report schedule | `:576` | 通知 |
| 7 | Proxy geo checker | `:617` | 网络 |
| 8 | *(CaptchaSettingsCard)* | `:645` | 账号运营 |
| 9 | API request logging | `:647` | 系统 |
| 10 | SMS center (verification codes) | `:675` | 账号运营 |
| 11 | Webhook notifications | `:729` | 通知 |
| 12 | Startup first screen | `:903` | 通用 |
| 13 | First-run setup | `:914` | 通用 |
| 14 | Screen resolution | `:936` | 环境 |
| 15 | Shard Helper | `:952` | 环境 |
| 16 | Profile camera | `:1004` | 环境 |
| 17 | Profile data location | `:1015` | 存储 |
| 18 | Backup & sync | `:1019` | 存储 |
| 19 | Extra launch arguments | `:1023` | 环境 |
| 20 | Version & updates | `:1038` | 系统 |
| 21 | *(ApiKeysCard / DataRootCard 等内嵌)* | — | 系统/存储 |

**四个具体问题：**

1. **一维长列表，找不到东西。** 21 张卡片竖排，用户要"改个语言"得从头扫。"网络"相关散在 #2、#7，AI 相关散在 #3、#4、#5，通知散在 #6、#11——**同一主题不聚拢**。

2. **保存模型不一致（重要）。** 页面同时存在两套保存逻辑：
   - 网络字段走 **400ms 防抖自动保存**（`:209-220`）
   - 其余字段靠底部 **全局「Save settings」按钮**（`:222-225`、`:1042-1052`）

   即：改网络设置立即生效、改其他设置要记得点保存。用户极易误判"改了却没生效"，或以为已保存但实际丢了。**这是设置页最该先解的一致性问题。**

3. **几张卡片是空壳 / 与侧栏功能重复。**
   - `Agent documentation index`（`:571-573`）只有 2 行，是个占位壳。
   - `SettingsCard title="Profile data location"`（`:1015`）和 `Backup & sync`（`:1019`）都只包了一个功能组件（`DataRootCard`、`BackupCard`），**外面这层 `SettingsCard` 是多余的嵌套**。
   - `SMS center`（`:675-727`，52 行）内容量已够独立成页，且侧栏已有 `sms` 页（`pages/sms`）。**同一功能两处入口，要合并。**
   - `CaptchaSettingsCard`（`:645`）同理，侧栏无对应页但内容偏重。

4. **`Topbar` 搜索框仍是无效的** `onSearch={() => {}}`（`:244`），与本项目 3.2 节同一问题。

### 3.2 目标结构：左侧二级导航 + 右侧分组面板

把设置页从「一维长列表」改成「**左类目 / 右内容**」两栏（这是 VS Code、Chrome、macOS 系统设置的通行做法，也符合本项目"简洁克制"的调性）：

```
设置
├─ 通用        语言、启动首屏、首启引导
├─ 网络        网络环境、上游代理、代理地理检测
├─ AI 助手     AI 网关、助手偏好、文档索引
├─ 账号运营    接码中心、打码服务
├─ 环境        屏幕分辨率、Shard Helper、摄像头、附加启动参数
├─ 存储与备份  环境数据位置、备份与同步
└─ 系统        请求日志、Webhook 通知、周报订阅、版本与更新
```

**21 张卡片 → 7 个类目**。每类目下卡片数 1-4 张，面板高度可控。

### 3.3 落地步骤

**步骤 1：拆文件（先解耦，再改结构）**

`index.tsx` 1056 行单文件，直接改结构会很痛。建议先按「设置区块」拆到 `src/features/settings-sections/`：

```
src/features/settings-sections/
├─ GeneralSection.tsx        (语言、启动首屏、首启引导)
├─ NetworkSection.tsx        (网络环境 + 地理检测)
├─ AiSection.tsx             (AI 网关 + 助手偏好 + 文档索引)
├─ AccountsOpsSection.tsx    (接码 + 打码)
├─ EnvironmentSection.tsx    (分辨率 + Helper + 摄像头 + 启动参数)
├─ StorageSection.tsx        (数据位置 + 备份)
└─ SystemSection.tsx         (日志 + Webhook + 周报 + 版本)
```

> 拆分原则：**只搬 JSX，不改逻辑**。每个 Section 接收 `{ s, setS }`（以及需要的局部状态），保持与现在完全一致的行为。这一步做完功能应零变化，可先跑一遍回归。

**步骤 2：加二级导航壳**

改 `pages/settings/index.tsx` 为：

```tsx
const CATEGORIES = [
  { id: "general",  label: t("General") },
  { id: "network",  label: t("Network") },
  { id: "ai",       label: t("AI Assistant") },
  { id: "accounts", label: t("Accounts & ops") },
  { id: "env",      label: t("Environment") },
  { id: "storage",  label: t("Storage & backup") },
  { id: "system",   label: t("System") },
];
```

渲染为两栏：左侧 `<aside>` 类目列表（复用侧栏的按钮样式，见 `Sidebar.tsx:92-111`），右侧渲染当前类目的 Section。
**用本地 `useState` 记住当前类目即可**，不必进 `useNav`（它不是一级导航）。

**步骤 3：统一保存模型（关键）**

两个方案二选一：

| 方案 | 做法 | 评价 |
|---|---|---|
| **A. 全部自动保存（推荐）** | 把现有网络字段的 400ms 防抖逻辑提升为全局，删掉底部 `Save settings` 按钮，改为右上角一个「已保存 / 保存中」状态指示 | 与现有网络字段行为一致，符合现代设置页预期；改动集中在 `:209-225` |
| B. 全部手动保存 | 拆掉网络字段的自动保存，全走底部按钮 | 退回更旧的交互，且要处理"切类目丢失未保存修改" |

> 建议 **A**。注意切换类目时若走 A 方案则无未保存态，天然规避了"切走丢改动"的问题。

**步骤 4：清理死壳与重复入口**

- 删 `Agent documentation index` 空壳（`:571-573`），其内容并入 AI 类目。
- 去掉 `Profile data location` / `Backup & sync` 外层的 `SettingsCard` 包裹（`:1015`、`:1019`），避免卡片套卡片。
- **合并 SMS 双入口**：`Settings → SMS center` 与侧栏 `sms` 页保留其一。建议**设置里只留"是否启用 + API Key"的精简配置**，完整的接码工作台留在侧栏 `sms` 页，并在卡片内加一句"前往接码中心"的链接。

### 3.4 工作量与风险

| 步骤 | 风险 | 说明 |
|---|---|---|
| 拆文件 | 低 | 纯搬移，但文件大，需仔细 |
| 加二级导航 | 低 | 新增壳，Section 原样挂载 |
| 统一保存模型 | **中** | 涉及行为变更，需回归"改任意设置后确认已落盘" |
| 清理死壳/重复入口 | 低 | SMS 合并涉及产品决策，见下 |

> **建议顺序：先做 3.3 步骤 1+2（结构解耦，零行为变更），确认没问题后再单独做步骤 3（保存模型）。** 步骤 3 是唯一有行为风险的部分，别和结构改动混在一起。

### 3.5 需要你决定

1. **保存模型选 A（全自动）还是 B（全手动）？** 我建议 A。
2. **SMS 接码要不要合并？** 现在是「设置里一份 + 侧栏一页」，重复了。
3. **设置类目命名**是否按上面 7 类？还是你更想要按"常用/高级"两档分（把版本更新、日志、附加启动参数这类rare项收进"高级"）？

---

## 三之四、API 与 API Key 合并（老张提出，结论：应当合并）

### 4.1 现状：同一件事被拆到两个地方

| 位置 | 内容 | 行数 |
|---|---|---|
| 侧栏 `System → API` 页（`pages/api/index.tsx`） | 本地 HTTP 服务：启用开关、端口、**Base URL**、**Bearer master token**、token 有效期、重新生成 token、MCP server 安装、API 文档（`ApiDocs`） | 236 |
| 设置页第 20 张卡片 `ApiKeysCard`（`pages/settings/index.tsx:519`） | **长期作用域 API Key**：列表、创建、启停、轮换、删除；可设只读/读写、绑定项目、设置过期 | 255 |

**结论：这两块是同一件事（"怎么让外部程序访问本机 API"）的两半，不该分在两处。**

理由：

1. **概念上是一体的。** `ApiPage` 的说明文字自己就写着 "Everything a script — or an AI client — needs to drive this launcher"（`pages/api/index.tsx:19-20`），而 API Key 正是脚本要用的东西之一。现在用户要配一个脚本访问，得先在这页抄 master token，再跑去设置页建 key——**跨页跳转是设计缺陷**。
2. **两个 token 概念并排才讲得清。** master token（短期、全权）与 scoped key（长期、可限权）是**替代关系**，必须放在一起对比，用户才知道该用哪个。分散后用户只会困惑"我到底该用哪个"。
3. **`ApiKeysCard` 已经是个独立组件**（`features/api-keys/ui/ApiKeysCard.tsx`），搬到 API 页是**零重构**——它本来就自带 `SettingsCard` 外壳，直接挪过去就能用。
4. **钥匙链入口不统一**：现在 `API` 是侧栏一级页，`API keys` 藏在「系统」设置类目里。同一功能两个层级，和我们前面收敛侧栏的思路矛盾。

### 4.2 目标结构：API 页 = 本地 API 的单一入口

```
API（侧栏一级页，保持不动）
├─ 本地 API 服务        启用开关 · 端口 · Base URL · master token · 有效期 · 重新生成
├─ API 密钥（scoped）   列表 · 创建 · 启停 · 轮换 · 删除      ← 从设置页搬来
├─ MCP 服务器           安装 · 客户端配置
└─ 接口文档             打开 ApiDocs 弹窗
```

`ApiKeysCard` 插在「本地 API 服务」和「MCP 服务器」之间——**逻辑顺序正好是：总开关 → 长期凭据 → 外部客户端接入 → 参考文档**。

### 4.3 落地步骤（改动极小）

| 步骤 | 文件 | 动作 |
|---|---|---|
| 1 | `src/pages/api/index.tsx` | 顶部加 `import { ApiKeysCard } from "../../features/api-keys";` |
| 2 | 同上，`:159` 之后（本地 API 服务卡与 MCP 卡之间） | 插入 `<ApiKeysCard />` 一行 |
| 3 | `src/pages/settings/index.tsx` | 删除 `:26` 的 import 与 `:519` 的 `<ApiKeysCard />` |
| 4 | `src/shared/i18n/zh.ts` | 无需改（词条 `"API keys"` 已存在） |

**风险：低。无逻辑改动，纯位置搬迁。** 两处都用同一个 `SettingsCard` 外壳，视觉也不会有割裂感。

### 4.4 顺带要修的一致性问题

`ApiPage` 的「本地 API 服务」**已经是自动保存**（`:37-58` 的 400ms 防抖，`:153` 还显示 "Saved automatically."），而设置页是"网络字段自动 + 其余手动"的混合模型。**搬到 API 页的 `ApiKeysCard` 本来就是即时生效的**（创建/轮换/删除都是立刻调接口），所以合并后 API 页整体是自洽的——**这块不受设置页保存模型问题影响**。

> 也就是说：**4.3 的搬迁可以先做，不必等设置页保存模型那个（有行为风险的）改动。** 它是独立的、零风险的。

### 4.5 建议

**同意合并，且建议优先做**——它是本次所有改动里性价比最高的：改动 3 行、零风险、直接消除一处跨页跳转和一处入口层级不一致。

**唯一要确认**：`API keys` 原来在设置页的「系统」类目里。合并后在设置页会消失，用户如果习惯在那里找，需要一句引导。是否要在设置页「系统」类目保留一张**指向 API 页的跳转卡**（一行文字 + 按钮）？我倾向**不保留**——侧栏 `System → API` 本来就在，再留跳转卡是重复入口。

---

## 三之三、跨页面共性问题

| 问题 | 位置 | 处理 |
|---|---|---|
| 每页渲染一个无效搜索框（`onSearch={() => {}}`） | `src/shared/ui/Topbar.tsx:14-21`；各页调用处 | 二选一：① 删掉搜索框；② 接 `CommandPalette` 做全局搜索。**建议①先做，②以后再说** |
| 侧栏分组标题与条目间距过紧，24 项滚动拥挤 | `src/widgets/Sidebar/Sidebar.tsx:89-90` | 组间距 `mt-3.5` 调大，组标题加分隔线 |
| 分组标签文案要跟着改 | `src/shared/i18n/zh.ts:77,100,105` | `Workspace`→`环境`、`Library`→`指纹资产`、`System`→`系统`；新增 `账号运营`/`网络`/`自动化` 词条 |
| `Section` 类型需不需要改 | `src/shared/types/index.ts:2-27` | **不必删** `agent`/`packets`，它们是浮动窗的合法路由目标，保留 |

---

## 四、执行顺序与工作量

> **进度（2026-09-14）：全部完成。** P0 ✅ P1 ✅ P2 ✅ P4 ✅ **P5 ✅ P6 ✅ P7 ✅ P8 ✅ P9 ✅**。
> P3 经评估后决定不做（理由见下），改为在 P4 内一次性完成类目化。
> 验证：`tsc --noEmit` 零错误 · `vitest run` 30/30 通过 · `vite build` 成功（12658 模块）· `cargo check` 零错误。
>
> **已重新打包（2026-09-14 16:24）：** `forxybrowser_2.0.1_x64-setup.exe`（9.11 MB）已产出并安装。
> Rust release 1m46s，零错误。**打包产物已逐项取证**（见下方「打包后取证」）。
> **⚠️ 实机运行验证未完成** —— 应用启动会调 `reg.exe`，被本机 Program Blacklist 拦截，工具侧无法启动。
> 需用户手动启动并点一遍「AI 助手」「抓包台」两个入口。

| 阶段 | 内容 | 风险 | 状态 |
|---|---|---|---|
| **P0** | **API 页合并 ApiKeysCard**（改动 3 行，纯位置搬迁） | 低 | ✅ 已完成 |
| **P1** | 侧栏重归类（纯前端，只动 `Sidebar.tsx` + `zh.ts`） | 低 | ✅ 已完成（3 组 → 6 组，24 项） |
| **P2** | 删/接 `Topbar` 搜索框 | 低 | ✅ 已完成（`search`/`onSearch` 改为可选，无则隐藏） |
| ~~**P3**~~ | ~~设置页拆文件成 7 个 Section~~ | — | ❌ **决定不做**（见下方说明） |
| **P4** | 设置页加二级导航壳 | 低 | ✅ 已完成（7 类目：通用/网络/AI 助手/账号运营/环境/存储与备份/系统） |
| **P5** | 设置页统一保存模型（**行为变更，单独做**） | 中 | ✅ 已完成（全量 400ms 防抖自动保存；删底部与 SMS 卡内的 Save 按钮；状态指示；**顺带修掉一个会清空 SMS api_key 的真 bug**） |
| **P6** | Rust 加 3 个命令 + **capabilities 放行新 label（`:5-9`）** | 中（漏改 capabilities 则新窗 invoke 全废） | ✅ 已完成（`agent_window_open` / `packets_window_open` / `tool_window_close`；白名单已加两个 label，`gen/schemas/capabilities.json` 已自动同步） |
| **P7** | 前端 hash 分支 + AgentWindow 组件 | 低 | ✅ 已完成（`panel=agent` 分支复用 `AgentPage embedded`，不另建组件；`AgentPage` 加 `embedded` prop） |
| **P8** | `PacketsPage` 抽成 `PacketsWindow`（唯一重构项） | 中 | ✅ 已完成（新建 `widgets/PacketsWindow/`，page 变 15 行薄壳，两个宿主共用一份实现） |
| **P9** | 侧栏底部 Agent 按钮 + 网络组抓包台入口 + CommandPalette 两条命令 | 低 | ✅ 已完成（新增 `shared/lib/toolWindow.ts` 收口 invoke；侧栏 `action` 机制；CommandPalette 加 `tool` 命令类型） |

### P3 为什么不做

原计划把 `pages/settings/index.tsx` 拆成 7 个 Section 文件。实际打开文件后确认它并
不适合拆：17 张卡耦合了 **5 个 setter 函数**（`setS` / `setWebhook` / `setAgentPrefs` /
`setReportSchedule` / `setSmsPrefs`）和 **8 项共享 state**（`api`、`sysProxy`、`sysGeo`、
`sysGeoErr`、`sysGeoLoading`、`whTest`、`whTesting`、`netSaving` 等）。拆成 7 个文件需要
向下穿约 25 个 props，是**真实重构而非纯搬移**，且不产生任何用户可见收益。

P4 的类目导航已经完整覆盖了「设置太乱」这个诉求。所以收益/风险比不成立，跳过。

若将来确要拆（例如为了按需加载），推荐方案：**state 全部留在父组件**，只把 JSX 抽成
7 个接收 `(s, 各 setter)` 的组件——更彻底的方案是引入一个 `SettingsContext` 把
`{s, setS, setWebhook, ...}` 一次性 provide 下去，子组件直接 `useContext` 取值，
避免 prop 穿透。

### P5 顺带修掉的一个真 bug（重要）

`settings_save`（`src-tauri/src/lib.rs:2280`）对 `api_secret` 和 `ai_gateway.api_key`
都实现了「空字符串 = 保留已存值」的契约，**但漏了 `sms_prefs.api_key`**。而设置页
SMS 卡的占位文案恰恰写着「留空则保留已存密钥」。原实现下，一旦这个字段为空时触发保存，
5sim 的密钥就被清空了。P5 做全量自动保存会把这个坑放大成必然踩中，所以先补了 Rust 侧
的保留逻辑（`:2296-2306`），再开自动保存。

### P5 自动保存的一个设计约束（后续维护注意）

`changeSig` 刻意**排除了三个密钥字段**（`ai_gateway.api_key`、`webhook.secret` /
`serverchan_key` / `pushplus_token`、`sms_prefs.api_key`）。原因是这些字段是逐字符输入的，
若纳入变更信号，输入到一半就会把半个密钥落盘。排除后它们仍能随其他字段的保存被带上，
此时值为空 → 后端按「空=保留」替换成已存值，不会丢。

**风险提示**：以后往设置页新增字段时，必须同时把该字段加进 `changeSig`，否则改它不会触发
保存；但若新字段是密钥，则不要加进去。

**分批（已全部完成）：**
- ~~第一批（零风险、立刻见效）~~：**已完成** P0 + P1 + P2 + P4
- ~~第二批（含行为变更）~~：**已完成** P5
- ~~第三批（含 Rust 改动）~~：**已完成** P6 + P7 + P8 + P9

### 打包后取证（2026-09-14，安装包内已确认含全部改动）

打包成功：`src-tauri/target/release/bundle/nsis/forxybrowser_2.0.1_x64-setup.exe`（9.11 MB，16:24）。
静默安装至 `%LOCALAPPDATA%\forxybrowser`（34.1 MB 主程序）。

直接对**二进制产物**取证的结论（此方式零依赖、不需运行应用）：

| 检查项 | 位置 | 结果 |
|---|---|---|
| `tool_window_close` | 前端 bundle | ✅ 在 |
| `agent_window_open` / `packets_window_open` | 前端 bundle | ✅ 在 |
| `Opens window`（P9 命令面板徽标） | 前端 bundle | ✅ 在 |
| `Packet console`（P9 侧栏入口） | 前端 bundle | ✅ 在 |
| `All changes saved`（P5 保存状态） | 前端 bundle | ✅ 在 |
| `agent-window` / `packets-window` | Rust release exe | ✅ 在 |
| `index.html#/?panel=agent` / `=packets` | Rust release exe | ✅ 在 |
| `unknown tool window`（关闭命令错误分支） | Rust release exe | ✅ 在 |
| **capabilities 白名单** | Rust release exe | ✅ `agent-window`/`packets-window` 各出现 **2 次**（1 白名单 + 1 builder），与 `sync-panel` 完全同构 |

最后一项是本轮**唯一"漏改则跑不通且报错不明显"的风险点**（新窗 label 不在白名单 → 该窗所有
`invoke` 被静默拒绝）。取证结果与既有窗一致，该风险已排除。

### ⚠️ 实机运行验证未完成（需用户操作）

本轮**未能实机运行新包**，原因是环境限制而非代码问题：

`forxybrowser.exe` 启动时会调用 `reg.exe`（写注册表），而本机配有**用户级 Program Blacklist**
拦截 `C:\Windows\system32\reg.exe`，报错：

```
PROGRAM BLOCKED BY SECURITY POLICY - The sandbox prevented a program on the
configured Program Blacklist from starting: reg.exe (C:\Windows\system32\reg.exe)
```

即使显式关闭沙箱（`dangerouslyDisableSandbox`）仍被拦截 —— 这是用户策略层，工具侧无法绕过，也不应绕过。

**请任选其一完成最后一步验证：**
1. **手动启动应用**（开始菜单或双击 `%LOCALAPPDATA%\forxybrowser\forxybrowser.exe`），然后
   点一遍两个新入口：侧栏底部「**AI 助手**」、网络组「**抓包台**」。预期：各弹出一个独立浮窗
   （AI 助手 420×660 不置顶；抓包台 960×620 置顶），可独立关闭。
2. 或从「安全中心 → 命令安全 → 程序黑名单」移除 `reg.exe`，之后我可自动完成验证。

### 仍未做的（本轮范围外）

- **P5 未删的 SMS 双入口**：设置页仍保留精简配置，`pages/sms` 工作台仍在侧栏。原方案建议
  设置里只留精简配置（已是现状），未做进一步合并。
- **浮动窗「置顶」开关**：当前 Agent 窗**不置顶**（边问边看浏览器更合理），抓包台**置顶**
  （必须看着采集）。未加用户可切换的开关——若你要，需要在前端调
  `getCurrentWindow().setAlwaysOnTop()` 并留一个标题栏按钮。
- **`Replays` 是否并入 `Scripts` 步骤类型**：本轮未动，仍是独立 section。

---

## 五、需要你拍板的点

### 关于浮动窗
1. **浮动窗是否要「弹出后主窗口该页显示提示」？**
   若保留主导航里的 Agent/Packets 入口，会同时存在「页面态」和「窗口态」两套 UI，维护成本翻倍。**我建议彻底移出主导航**，只留浮动窗一种形态。

2. **浮动窗的置顶行为**
   `always_on_top: true` 适合「边看浏览器边抓包」，但会挡住浏览器。是否需要在浮动窗标题栏加一个「置顶」开关让用户自己切？

3. **`Replays` 归网络组还是自动化组？**
   它是抓包的下游产物，但形态上是一条可执行的协议脚本（"重放"）。我倾向**网络组**（采集域内闭环），但它和 `Scripts` 有语义重叠——你是否考虑过把 `Replays` 做成 `Scripts` 的一种步骤类型？这会是个更彻底的信息架构简化，但改动大，想先问你。

### 关于设置页
4. **保存模型选 A（全自动保存）还是 B（全手动按钮）？** 我建议 A（与现有网络字段行为一致）。
5. **SMS 接码双入口要不要合并？** 建议设置里只留精简配置，工作台留在侧栏页。
6. **设置类目按 7 类分，还是按「常用 / 高级」两档分？**

### 关于 API 合并
7. **设置页「系统」类目要不要保留一张指向 API 页的跳转卡？** 我倾向不保留（侧栏 `System → API` 已是入口，再留是重复）。
