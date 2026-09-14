# forxybrowser 改造计划

> 底座：ShardX Launcher v2.0.1（MIT）· 克隆自 ProxyShard/ShardBrowser（remote: upstream）
> 目标：自有品牌指纹浏览器 —— 界面重构 + API 增强 + 爬虫/自动化支持 + 前置代理
> 参考产品：RoxyBrowser（只参考形态与 API 风格，**不带任何付费/订阅逻辑**）

---

## 一、底座现状盘点

### 技术栈
| 层 | 技术 | 说明 |
|---|---|---|
| 桌面壳 | Tauri 2（Rust） | 窗口/托盘/单实例 |
| 后端 | Rust + axum | 本地 HTTP API `127.0.0.1:40325`，JWT Bearer 认证 |
| 前端 | React 19 + Vite + Tailwind 4 + zustand | FSD 架构（pages/widgets/features/entities/shared） |
| UI 组件库 | ui-kit/（本地包 @proxyshard/shardx-ui-kit） | `file:` 依赖，prebuild 先构建 |
| 浏览器引擎 | 闭源二进制 Chromium 152 补丁版 | runtime.json 定义版本+MD5，运行时从官方 CDN 下载 |
| SDK | sdks/{node,python,rust} | Python/Node 底层 patchright（隐身 Playwright） |
| MCP | mcp/index.js | AI agent 编排入口 |

### 关键源码位置
```
src-tauri/src/
  api.rs          # axum 路由：/profiles CRUD+start/stop+cookies、/proxies、
                  # /fingerprints、/running、/extensions、/bookmarks、/trash、/health
  launch.rs       # 浏览器启动管线（代理注入、CDP、headless 参数）→ 链式代理插桩点
  proxy.rs        # 代理数据模型与测速
  profile.rs      # profile 存储
  runtime.rs      # 引擎下载/校验（runtime.json）→ 本地化改造点
  fingerprints.rs # 指纹生成（种子确定性）
  mcp_setup.rs    # MCP 集成
src/pages/        # browsers / proxies / fingerprints / extensions / bookmarks /
                  # settings / trash / proxyshard(要移除) / patchlog
src/widgets/      # Sidebar / ProfileTable / ProxyTable / FingerprintLibrary / TitleBar ...
src/features/     # manage-profiles / manage-proxies / manage-fingerprints / proxyshard(要移除)
```

### 引擎相关（重要）
- `runtime.json`：`ShardX-Windows.zip` 等 7 个包的 MD5 + `chromium_version 152.0.7977.65`
- **引擎是闭源二进制（约 150MB），允许自用、禁止重分发/逆向** —— 不得进 git、不得对外分发含引擎的包
- CDN 依赖 = 供应商锁定风险 → P1 必须做本地缓存

---

## 二、分阶段路线图

### P0 底座跑通（先验证再动刀）
1. ✅ `npm install`（淘宝镜像 registry.npmmirror.com；npmjs.org 直连会卡死）
2. ✅ ui-kit 组件库构建（坑：npm ci 被 safe-delete 中断致 node_modules 残缺，需 rm 后整装）
3. ✅ `cargo build`（dev profile 通过）——MSVC 环境用 `scripts/msvc-env.sh`：
   - Git Bash 的 GNU link 会抢 MSVC link.exe → PATH 前置 MSVC bin
   - MSVC 14.29（VS2019 BuildTools）+ WinSDK 10.0.19041.0，需设 INCLUDE/LIB
4. ⏳ `npm run tauri dev` 启动 → 触发引擎下载 → 建 1 个 profile
5. ⏳ 指纹实测：browserleaks / pixelscan / browserscan 三件套 + browserleaks.com/quic
6. ⏳ patchright SDK 连 CDP 跑一次导航截图，验证自动化链路

### P1 品牌化 + 去 ProxyShard 绑定
- [ ] 全局更名：`productName: forxybrowser`、identifier `com.forxy.browser`、窗口标题、README、package.json name
- [ ] 移除 ProxyShard 商业化：删 pages/proxyshard、widgets/ProxyShard、features/proxyshard；清 README/侧边栏入口/utm 推广链接
- [ ] **引擎本地化**：runtime.rs 下载逻辑改为「本地目录优先（如 `E:\forxybrowser\engine-cache\`）→ 缺失才走 CDN」；把 ShardX-Windows.zip 手动缓存入库（不入 git，放 .gitignore）
- [ ] 检查启动时对官方 version check / telemetry 的调用并摘除
- [ ] ui-kit 包更名 forxy-ui-kit

### P2 前置代理 / 链式代理（启动器层，不碰引擎）
- [x] proxy.rs 数据模型加 `chain` 类型：`{hop1, hop2}`，各跳支持 HTTP/SOCKS5 + user:pass（用 `use_upstream` 标志 + chain.rs 桥实现，未另造类型）
- [x] 启动管线（launch.rs）：profile 启动前 spawn 本地桥进程（chain.rs 内置轻量 SOCKS5 forwarder，随机 loopback 端口，`--proxy-server` 指向本地桥）
- [x] profile 停止时回收桥进程（process.rs 引擎退出清理 + chain::clear_port）
- [x] 连通性测试 API：`POST /proxies/:id/test/chain` + `proxy_chain_test`，两跳分别测 + 全链路测（延迟/出口 IP 地理位置）
- [x] UI：代理编辑器支持链式配置 + 链路测试按钮（hop1/hop2/全链 + 出口 geo）；ProfileRow 已有链式状态标记

### P3 爬虫 / 自动化 API 增强
现有基础已可用：`POST /profiles/:id/start?cdp=true&headless=` 返回 `cdp_url`，cookies 导入导出，`GET /running`。
新增（薄 API 原则——生命周期归启动器，页面操作交 patchright/CDP）：
- [x] 批量启停：`POST /profiles/batch/start|stop`（带并发上限、错峰、失败重试）
- [x] `/running` 增强：cdp_url/pid/启动时长 + 桥端口（chain_port）+ project_id/engine_id
- [x] API Key 管理：多 key + 过期 + 权限位（只读 / 读写）+ 项目绑定（`src-tauri/src/api_keys.rs` + `/api-keys*` + 设置页卡片）
- [x] 启动预热：批量启动时错峰 stagger，防 CPU 尖峰（`stagger_ms` + `concurrency` + `preflight`，见 `api.rs` batch start）
- [x] Python/Node SDK 增补以上方法 + 用法示例（`LauncherClient`：open/close/delete + batch start/stop + `/running`，见 `sdks/*/README.md`）
- [ ] 借鉴 Roxy 的 automation-control-extension：做一个 forxy 自动化扩展（CDP 之外的页面级钩子），按需做

### P4 界面重构（参考 Roxy 形态）
布局基调：左侧 Sidebar（环境/代理/扩展/书签/爬虫工作台/设置）+ 主区表格。风格延续 Tailwind 4，简洁克制、紧凑布局、无浮夸渐变。
- [x] 侧边栏重构 + 中文优先（i18n 可后置）
- [x] ProfileTable 增强：分组/标签/批量操作栏/状态徽标
- [x] **快捷启动码**（Roxy 特色）：每 profile 一个 code，Ctrl+K 面板秒开
- [x] 批量创建向导：CSV/Excel 导入（name/notes/folder/quick_code/proxy_id；不含 fingerprint 种子，完整指纹仍由 .fxprofile 承载）
- [x] 运行工作台页（新）：运行实例列表 + cdp_url 一键复制 + batch 操作（实时日志与爬虫专用动作后续再做）
- [ ] 代理页：链式代理编辑器 + 测速/健康面板

---

## 三、环境与约定

- 构建：Node 22（已有）+ Rust 1.95 MSVC（已有）+ WebView2（Win11 自带）
- git：`upstream` = ProxyShard/ShardBrowser（只拉不推）；日常在 `dev` 分支，稳定合 `main`
- 提交规范：feat/fix/chore 前缀，中文描述
- 敏感约定：引擎二进制与 engine-cache/ 永不入库；不对外分发含引擎的安装包
- 引擎版本锁定：`chromium_version 152.0.7977.65 / engine_build 2`，升级需重新过指纹三件套实测

## 四、验收标准（每个 P 结束时）

| 阶段 | 验收 |
|---|---|
| P0 | dev 起得来；profile 启动；pixelscan 无明显不一致；patchright 连通 |
| P1 | 全程无 ProxyShard 字样残留；断网冷启动可用（引擎本地缓存） |
| P2 | 链式代理 profile 启动后，browserleaks 显示第二跳出口 IP；DNS/WebRTC 无泄漏 |
| P3 | 一个脚本批量起 5 个 profile 拿到 5 个 CDP 并各自导航 |
| P4 | Roxy 老张上手 10 分钟内完成：建 profile→绑链式代理→启动→复制 CDP |
