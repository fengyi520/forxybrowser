# UI 重构方案 V2 —— 设计稿落地（视觉统一，功能零丢失）

> 状态：**方案待确认，尚未动手**
> 依据：`docs/mockups/ui-redesign/` 26 页设计稿 + 2026-09-17 前端现状盘点
> 前作：`docs/UI-REFACTOR-PLAN.md`（侧栏 6 组信息架构收敛）**已落地**，本轮不动侧栏结构
> 原则：**功能零丢失** —— 只动展示层，数据流 / 交互绑定 / 轮询语义一律保留
> **范围排除：抓包台（`src/pages/packets/` + `src/widgets/PacketsWindow/`）已重构完成，本轮不碰**

---

## 1. 现状结论（工作量比预想小）

盘完发现三成基建已经统一，这次实际是「补齐 + 推广」，不是「重写」：

| 资产 | 现状 | 重构动作 |
|---|---|---|
| `Topbar`（面包屑+搜索） | **26 页全部已用** `shared/ui/Topbar.tsx` | ✅ 不动 |
| `Badge`（6 色×4 变体） | 27 个文件已用 shared Badge | 只清理少量手写残留（`ui-replays/index.tsx:403,547` 状态圆点等） |
| `Metric` 统计卡 | 组件已有，但只有 6 处在用（accounts、proxy-pool、replays:1013、runtime:94、scripts:153、BrowsersMetrics） | 抽 `StatsRow` 容器推广 |
| `EmptyState` / `LoadError` | 组件已有 | 推广到手写空态的页面 |
| `Modal` 三层体系 | ui-kit Modal + ConfirmHost + Toast，约 50 文件 | ✅ 机制不动，只统一弹窗内部排版 |
| 表格 widget 化 | browsers/proxies/fingerprints 已抽出；accounts、sms、schedules、ui-replays 等仍是页面本地组件 | 本地表格只升级视觉，**不强推 widget 化** |
| `.xxx-cols` 网格类 | app.css 已有 9 个；`ui-replays/index.tsx:34` 用内联 grid 破坏约定 | 收编进 app.css（`.uir-cols`） |

**真正的差距**三点：
1. **页头模式重复 23 处**（22 个页面文件）——「标题+描述+右侧按钮」每页手写，间距字号有漂移；
2. **留白与卡片质感不统一**——设计稿全局修正那一档事（18px 水平节奏、卡片圆角描边）；
3. **千行大页** settings(1174) / replays(1113) / sms(1060) / test-cases(995) / network-hooks(943) / agent(661)——体量大、硬编码中文多，是主要风险区。

---

## 2. 重构策略：三层递进，每层可独立验收

### 第一层：全局样式节奏（低风险，一次到位）
- `src/app/styles/app.css`：统一卡片规范（`rounded-xl + ring-1 ring-stroke-soft-200 + shadow-xs`）、表头灰底 `bg-bg-weak-50 text-subheading-2xs`、分页条；
- 页面容器留白对齐设计稿节奏（`main` 的 `px-7 py-6` → 24/32）；
- 收编 ui-replays 内联 grid 为 `.uir-cols`。

改动集中 1~2 个文件 + 少量 className 替换，**不动任何逻辑**。

### 第二层：公共组件沉淀（`src/shared/ui/` 新增 5 个）

| 新组件 | 职责 | 替换掉的模式 |
|---|---|---|
| `PageHead` | 标题 + 描述 + 右侧 actions 槽 | 23 处手写 page-head（如 `schedules/index.tsx:457-463`） |
| `StatsRow` | Metric 行容器（cols 3/4） | 4 处相同的 `grid grid-cols-3 gap-[10px]` |
| `CardHead` | 卡头（标题+计数徽标+右侧按钮） | network-hooks / test-cases / replays 等卡头 |
| `ToolbarRow` | 工具条（搜索+筛选+主按钮，flex-wrap） | 各页手写 `flex items-center gap-2 flex-wrap` |
| `ContextMenuItem`（可选） | 右键菜单公共化 | ProfileRow / ProxyRow / FolderTabs 4 处手写 onContextMenu |

每个组件抽完立即有消费方替换验证，不留悬空 API。

### 第三层：逐页改造（四批）

| 批次 | 页面 | 特点 |
|---|---|---|
| **B0 打样** | runtime、bookmarks、trash、engines | 最小页面，确立组件 API 与节奏，跑通验证门 |
| **B1 小页** | extensions、fingerprint-templates、fingerprints、fingerprint-check、reports、api、ui-replays | 纯视觉替换 |
| **B2 中页** | sync、schedules、scripts、proxy-pool、proxies、accounts、projects | 有本地表格/卡片网格，注意拖拽与轮询 |
| **B3 大页** | settings、replays、sms、test-cases、network-hooks、agent | 每页单独一批、单独提交、可单页回滚 |

全局壳（TitleBar/Sidebar/AgentDock）与设计稿基本一致，**不列入本轮**；AgentDock 工具卡片流增强单独评估（§4-#1）。

---

## 3. 功能零丢失检查单（每页必过）

- [ ] **拖拽**：FolderTabs 拖环境、ProfileRow draggable（`FolderTabs.tsx:60-100` 的 preventDefault 语义脆弱，**只改 className 不改事件处理**）
- [ ] **右键菜单**：ProfileRow / ProxyRow / FolderTabs 菜单项全数保留
- [ ] **快捷键**：Ctrl+K（CommandPalette.tsx:98）、Ctrl+J（App.tsx:134）不碰
- [ ] **轮询**：17 处定时器 cleanup 与间隔语义不动（runtime 3s / sync 1.5s / sms / schedules / ui-replays / scripts / projects / PacketsWindow 5s）
- [ ] **i18n**：改英文原文=换 key，同步 `zh.ts`；**保护区**：`i18n.test.ts`（Cancel→取消 等断言词条）、`sms/labels.test.ts`（中文国名映射）
- [ ] **批量操作/筛选/游标分页**行为不变（merge.ts 有测试）
- [ ] **验证门**：`tsc --noEmit` + `vitest run` + `vite build` + dist 取证（grep 类名/文案）；build 前旧 `dist` 改名 `dist.stale-<ts>`

i18n 存量硬编码中文（replays 146 行 / sms 122 / network-hooks 93 / test-cases 83，pages 共 540 行）**本轮不顺手修**——行为面改动单独开批，避免与视觉重构混滚。新增文案一律「英文 key + zh.ts」。

---

## 4. 设计稿 → 代码差异决策点（待拍板）

设计稿里属于**现状没有的新增能力**的项：

| # | 页面 | 设计稿新增项 | 建议 |
|---|---|---|---|
| 1 | agent | 工具调用从进度一行字改成**可回溯 toolcard 卡片流**（图标+工具名+轮次+状态） | 建议做，进度数据已有 |
| 2 | agent | AI 结果内实体可点击跳转（环境名→browsers 高亮行） | 二期，涉及跨页路由参数 |
| 3 | accounts | 状态分布**可点筛选的分段彩条** | 建议做，纯前端 |
| 4 | replays | 「最近失败」Metric 红色脉冲 | 顺手做 |
| 5 | projects | 项目健康分 chip（绿≥90/黄≥70/红） | 健康分数据已有则做 |
| 6 | settings | 左分类导航固定 184px | 现状已是此结构，仅调样式 |

其余全部是现有功能的视觉重排，无新增逻辑。

---

## 5. 工作量与节奏

- 涉及文件：最小闭环 **80~90 个**（features 卡片与 entities UI 不动）；全套 130~150 个。
- 节奏：每批独立提交；**B0 打样 4 页先出给老张过目**，确认节奏后放量 B1→B2→B3。
- 每批跑 §3 验证门；B3 每页单独提交。

**待确认三件事**：
1. §4 决策点取舍（尤其 #1 toolcard、#3 彩条筛选）；
2. 先 B0 打样还是直接按批放量；
3. 全局壳（Sidebar/TitleBar）本轮确认真不动？
