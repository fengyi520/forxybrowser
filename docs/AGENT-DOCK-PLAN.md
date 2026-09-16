# AGENT-DOCK-PLAN — AI 助手改为可收放 / 可固定的主窗口侧栏

> 状态：**P0 + P1 已落地**（2026-09-14）。老张拍板：默认 `overlay`、独立窗口保留为「分离」入口、`⌘/Ctrl+J` 无冲突、持久化用 localStorage。
> 目标：把 AI 助手从「全屏页面 / 独立窗口」两个极端宿主，收敛为**主窗口内可收起、可固定（pin）的右侧侧栏**。

## 0. 落地结果（已实现）

| 项 | 结果 |
|---|---|
| 三态 | `hidden` / `overlay` / `docked`，默认 `hidden`（不打扰），唤起后默认 `overlay` |
| 固定 pin | dock 顶栏 📌 在 overlay ⇄ docked 间切换；docked 参与布局挤压内容区、切页面不消失 |
| 收起 | dock 顶栏 ✕；侧栏底部「AI Assistant」按钮与命令面板命令均为**切换**语义，面板打开时按钮高亮 |
| 分离 | dock 顶栏 ↗ 隐藏 dock 并打开原有 `agent-window`（Rust 侧与 capabilities 白名单未动） |
| 宽度 | 左侧边缘拖拽，360–480px，松手才落盘 |
| 持久化 | `localStorage["forxybrowser.agentDock"]` = `{mode, width, visibleMode}` |
| 快捷键 | `⌘/Ctrl+J` 全局切换（监听器在 `App`，不在 dock 内 —— dock 隐藏时会卸载） |
| 页面态 | `section === "agent"` 已删除（含 `Section` 类型里的 `"agent"`），只保留 dock 一种主窗口内宿主 |
| 确认弹窗 | `AgentConfirmBridge` 判据由 `section !== "agent"` 改为 `!agentDockVisible`，避免两个确认框 |

**新增文件**：`src/entities/agent/model/dockStore.ts`、`src/widgets/AgentDock/{AgentDock.tsx,index.ts}`
**新增图标**：`PinOffIconApp`、`ExternalIcon`（`src/shared/icons/index.tsx`）
**未实测**：只做了静态验证（tsc / vitest / vite build），运行时行为需 `npm run tauri dev` 实点一遍。

### 与方案的两处偏离（有意）

1. **overlay 不做「点击外部关闭」**，只保留 `Esc` 与 ✕。聊天面板在复制文本时被误关比留着更烦人。
2. **dock 态不显示模型名、Clear 改为纯图标**。400px 宽度下带标签的按钮会把会话 chip 挤没。

---


## 1. 问题

| # | 现象 | 期望 |
|---|------|------|
| 1 | AI 助手会**占满全屏**，不是那种可收起的侧边栏 | 从右侧滑出、可折叠、宽度可控 |
| 2 | **不支持固定窗口** | 能钉住（pin）常驻，切页面也不消失 |

---

## 2. 现状（源码事实）

AI 助手 = `AgentPage`（`src/pages/agent/index.tsx`），当前有**两个宿主**：

### 2.1 页面态（占满全屏，且是死代码）

- `src/app/App.tsx:77`：`{section === "agent" && <AgentPage />}`
- 渲染在 `<main>`（grid 第二列 `1fr`）内，高度写死
  `calc(100vh - var(--titlebar-h) - 3rem)`（`src/pages/agent/index.tsx:136-144`）
- 左侧再挂一个 240px 会话栏（`:146-157`）
- **关键**：`Section` 类型里有 `"agent"`（`src/shared/types/index.ts:5`），但**全项目没有任何地方调用 `setSection("agent")`**
  - 侧栏底部「AI Assistant」按钮 → `openToolWindow("agent")`（`Sidebar.tsx:167`）
  - 命令面板 → `openToolWindow(cmd.window)`（`CommandPalette.tsx:116,156-159`）
  - ⟹ 页面态不可达，是遗留代码，但仍是「占满全屏」观感的来源

### 2.2 独立窗口态（当前唯一入口）

入口 `Sidebar.tsx:165-174` → `shared/lib/toolWindow.ts:9` → Rust `lib.rs:1810 agent_window_open`
→ `lib.rs:1747 open_agent_window`：

```rust
WebviewWindowBuilder::new(app, "agent-window",
    WebviewUrl::App("index.html#/?panel=agent".into()))
  .title("forxybrowser AI Assistant")
  .inner_size(420.0, 660.0)
  .min_inner_size(320.0, 420.0)
  .resizable(true)
  .skip_taskbar(false)
  .build()
```

- 前端 `app/index.tsx:24,52-53`：`?panel=agent` → `<AgentPage embedded />`
- `always_on_top` **被故意关掉**（`lib.rs:1743-1746` 注释：这是「工作的地方」，遮挡浏览器更糟）
- 它是**真正的第二个 OS 窗口**：独立任务栏项、独立生命周期，和主窗口布局毫无关系

---

## 3. 技术约束（方案的前提）

> **Tauri / WebView2 的第二个窗口无法被「钉」进主窗口的 DOM 布局。**

- 第二个窗口是独立 OS 窗口，不能作为主窗口布局的一部分参与排版
- `always_on_top(true)` 只能让它浮在最上层，**不等于**固定到主窗口
- 因此「可收侧边栏 + 固定」**必须**在主窗口内的 React 布局里实现

---

## 4. 目标方案：AgentDock（主窗口内三态侧栏）

把 AI 助手变成主窗口布局的**第三种参与方**（不是 page、不是 window）：

```
主窗口
├── Sidebar (240/280px)          ← 不变
└── 右区 (flex 行)               ← 由 grid 单列改为 flex row
    ├── <main> flex-1            ← 内容区，docked 时自动变窄
    └── <AgentDock>              ← 新增
```

### 三态

| 状态 | 行为 | 布局参与 | 默认 |
|------|------|----------|------|
| **hidden 收起** | 完全不渲染；侧栏按钮 / `⌘J` 唤起 | 否 | — |
| **overlay 浮层** | `absolute` 覆盖在右区之上，宽度可拖；`Esc` / 点击外部关闭 | 否（不挤压内容） | ✅ 默认 |
| **docked 固定** | 参与 flex 布局，挤压内容区；切换页面不消失（pin 住）；再点 pin 取消 | 是 | — |

**选择「overlay 为默认」的理由**：和现有 `agent-window` 关闭 `always_on_top` 的取舍一致 —— 不打扰用户正在做的事。用户需要常驻时再点 pin 固定。

---

## 5. 交互细节

### 5.1 Dock 顶部工具条

```
[ ✦ 会话名 ▾ ]  [ + 新建 ]        ......      [ 📌 pin ] [ ⤢ 分离 ] [ ✕ 收起 ]
```

- `✦ 会话名 ▾`：会话切换 → 直接复用现有的**抽屉 / 下拉**方案（窄宽度下 240px 会话栏放不下，`AgentPage` 已有一套 `drawerOpen` 逻辑，`:84,336-366`）
- `📌 pin`：overlay ⇄ docked 切换（图标项目已有 `PinIconApp`，`src/shared/icons/index.tsx:122`）
- `⤢ 分离`（可选）：走原有 `openToolWindow("agent")` 弹独立窗口
- `✕`：回 hidden

### 5.2 宽度

- 默认 400px，范围 **360 – 480px**，右侧边缘 drag handle 调宽
- ui-kit **没有** Drawer / Sheet / Resizable 组件（现有：AlertModal、Modal、Tabs、SegmentControl…）→ 需自建 drag handle（`onPointerDown` + `setPointerCapture`），或后续沉淀进 ui-kit
- **窄屏保护**：`tauri.conf.json` 主窗口 `minWidth: 1280`。240 侧栏 + 400 dock 后内容区只剩 ~640px，而 Profile 表最小需求约 900px（`app.css` 的 `.t-cols`）⟹ **窗口宽度 < 1440 时默认 overlay，pin 时给内容区一个最小宽度阈值并提示**

### 5.3 持久化

```ts
// key: forxybrowser.agentDock
{ mode: "hidden" | "overlay" | "docked", width: number }
```

项目已有 localStorage 先例：`WhatsNewGate.tsx:23`、`entities/profile/lib/useProfile.tsx:26`、`features/manage-profiles/ui/BatchLaunchDialog.tsx:17`。

### 5.4 快捷键

`⌘/Ctrl + J` 切换 dock（需接进 CommandPalette 的快捷键体系）。

### 5.5 与确认弹窗的关系（重要）

现在 `App.tsx:106` 是 `{section !== "agent" && <AgentConfirmBridge />}` —— 因为页面态的 `AgentPage` 自己会渲染确认弹窗，避免重复。

改为 dock 后，dock 只要可见就自己渲染确认弹窗，所以规则应改成：

```tsx
{!dockVisible && <AgentConfirmBridge />}
```

否则会出现**两个确认框**。

### 5.6 实例唯一性

同一渲染进程内 `useAgent` 是模块级单例。若「页面态 + dock 态」同时渲染，会出现两个视图共用一份会话、两个确认框。⟹ **必须删掉页面态**，只保留 dock 一种主窗口内宿主。

---

## 6. 改动清单

| 文件 | 改动 | 量级 |
|------|------|------|
| `src/entities/agent/model/dockStore.ts` | **新增**：三态 + 宽度 + pin 状态，localStorage 持久化 | 小 |
| `src/widgets/AgentDock/AgentDock.tsx` | **新增**：dock 外壳（工具条、pin、收起、宽度拖拽） | 中 |
| `src/pages/agent/index.tsx` | `AgentPage` 增加 `variant: "dock" \| "window"`（替换/扩展 `embedded`）；高度改 `h-full`；窄态走抽屉会话栏 | 中 |
| `src/app/App.tsx` | 右区改 `flex` 行；条件渲染 `<AgentDock />`；删除 `section === "agent"` 分支；ConfirmBridge 判据改为 `!dockVisible` | 中 |
| `src/widgets/Sidebar/Sidebar.tsx:165-174` | 按钮从 `openToolWindow("agent")` 改为 `toggleAgentDock()`；dock 可见时呈激活态 | 小 |
| `src/widgets/CommandPalette/CommandPalette.tsx:116` | 命令改为「切换 AI 侧栏」；可另留「在独立窗口打开」 | 小 |
| `src/shared/types/index.ts:5` | 删除 `"agent"` section（页面态移除后） | 小 |
| `src/shared/i18n/zh.ts` | 新增文案：固定 / 取消固定 / 收起 / 展开 / 独立窗口打开… | 小 |
| `src/app/styles/app.css` | `calc(100vh - ...)` 硬编码高度清理；如需 dock 过渡动画 | 小 |

**Rust 侧无需改动**：`agent_window_open` / `tool_window_close` 保留（分离窗口仍可用），`capabilities/default.json:5-11` 白名单不动。

---

## 7. 分阶段实施

| 阶段 | 内容 | 验收 |
|------|------|------|
| **P0** | dockStore + 右区 flex 改造 + `AgentDock` 骨架（overlay/hidden 两态 + 收起按钮）+ 侧栏按钮改指向 + 删除页面态死代码 | 点侧栏 AI 按钮，右侧滑出面板，不占满内容区；再点收起 |
| **P1** | pin 态（docked，挤压内容区）+ 宽度拖拽 + 状态落盘 + `⌘J` | 重启后 pin/宽度保持；pin 住切页面仍在 |
| **P2** | 顶部工具条完善（会话下拉复用既有 drawer）、ConfirmBridge 判据修正、窄屏保护、i18n 补全 | 窄屏不挤压到内容不可用；无重复确认框 |
| **P3**（可选） | 「分离到独立窗口」按钮，保留 `agent_window_open` 通路 | 需要多屏时仍可分离 |

---

## 8. 风险与注意点

1. **grid → flex 改造**：`App.tsx:71-107` 现在 grid 容器里还有 `CommandPalette` / `ToastHost` / `ConfirmHost`，改造时要确保这些 fixed/overlay 节点不占 flex 空间。
2. **硬编码高度**：`AgentPage` 现用 `calc(100vh - var(--titlebar-h) - 3rem)`，dock 态须改 `h-full`，否则面板高度算错。
3. **窗口最小宽度**：见 5.2，`minWidth: 1280` 下 docked 会挤压内容区，需要阈值或提示。
4. **确认弹窗重复**：见 5.5，规则必须同步改。
5. **会话栏复用**：窄 dock 里 240px 会话栏不可用，复用现有 `drawerOpen` 逻辑，不要另写一套。
6. **`useAgent` 单例**：见 5.6，页面态必须删，避免双视图。

---

## 9. 决策与后续

### 已拍板（2026-09-14）

1. **默认态**：`overlay`（浮层，不挤压内容区）。✅
2. **独立窗口**：保留，作为 dock 顶栏的「分离」入口。Rust `agent_window_open` / capabilities 白名单不动。✅
3. **持久化**：localStorage（`forxybrowser.agentDock`），非后端 settings。✅
4. **快捷键**：`⌘/Ctrl + J`，与现有快捷键无冲突。✅

### 仍待处理

5. **窄屏保护（未做，P2）**：`tauri.conf.json` 主窗口 `minWidth: 1280`。240 侧栏 + 400 dock 后内容区只剩 ~640px，而 Profile 表最小需求约 900px（见 `app.css` 的 `.t-cols`）。建议：窗口 < 1440 时禁止 pin，或 pin 时给出最小内容宽度提示。
6. **Dock 位置（未做）**：当前仅右侧。
7. **实机验证（必须做）**：`npm run tauri dev` 点一遍 —— 侧栏 AI 按钮开关、pin 后切页面、拖宽、`⌘ + J`、分离按钮、重启后状态保持。
