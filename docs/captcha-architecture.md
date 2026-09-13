# 验证码识别分级 + 打码平台 + AI 兜底 技术方案

> forxybrowser · 协议重放器（P0/P1）验证码闭环
> 现状锚点：重放器已有 `captcha_js` 槽位（页面会话执行 JS、结果并入变量池、`{{captcha}}` 占位），但无内置打码平台客户端 / 本地 OCR / AI 视觉兜底；AI 网关（settings.rs `AiGateway`）现为 chat-completions、未支持多模态；代理池（`proxy_pool.rs`）与养号机器人（`robot.rs`）已就绪。

---

## 一、核心结论（先定调）

1. **图形码的主力是打码平台，不是 AI**：主流平台 95%+ 通过率、按次计费、毫秒~秒级；多模态 LLM 贵、慢、没有置信度，只配做“兜底保险”。
2. **滑块/行为型验证码“靠识别”只是 20%**：通过率主要由**拖动轨迹模拟**（滑块）和**身份画像**（指纹 + 代理 + 养号历史）决定——这正是本产品的看家本领，与 AI 无关。
3. **reCAPTCHA v3 / Turnstile 类“无感验证”根本不需识别**：低风险分 = 指纹一致性 + 代理干净 + 浏览行为正常；重放时优先读页面会话里的现成 token。
4. **合规安全阀**：识别出结果后保留“人工确认”点（默认批量确认一次），既是免责证据，也避免“绕过验证码”被平台直接定性封号。

---

## 二、总体架构（识别分级）

```mermaid
flowchart TD
    A[重放模板含验证码配置 captcha_type] --> B{类型分发}
    B -->|图形字符码 4~6位| C[L2 本地OCR<br>快/免费/居前]
    C -- 失败或低置信 --> D[L1 打码平台<br>2Captcha/CapSolver/图鉴/快识别]
    D -- 失败或超时 --> E[L3 AI视觉兜底<br>复用现有 AiGateway 扩展 vision]
    E -- 失败 --> F[人工确认通道<br>UI 弹出识别结果/原图]
    B -->|滑块| G[打码平台识别缺口坐标] --> H[human-motion 轨迹注入<br>CDP Input.dispatchMouseEvent]
    H --> I[页面内校验通过]
    B -->|点选顺序| J[打码平台或 AI 识别元素顺序] --> H2[CDP 点击注入<br>按序 + 行为节奏]
    B -->|reCAPTCHA v3/Turnstile| K[不识别<br>指纹/代理/养号维持低风险]
    K --> L[读页面会话现成 token / 直接放行]

    F --> M[确认后并入变量池 captcha 变量]
    I --> M
    L --> M
    M --> N[build_fetch_js 用 {{captcha}} 重放]
```

**调度原则**：默认顺序 L2 本地OCR → L1 打码平台 → L3 AI 兜底 → F 人工；每层可开关可调序；只在“上一步失败/超时/置信度不足”时降级，AI 兜底调用占比预期 < 5%。

---

## 三、分层设计

### L0 行为型验证码（不做识别；走现有能力 + 一个新增模块）

| 子类 | 方案 | 复用/新增 |
|---|---|---|
| 滑块（拖到缺口） | ①打码平台返回缺口 x 坐标（2Captcha coordinates / 图鉴返回）②`human_motion` 生成真人轨迹：贝塞尔分段、速度抖动、起点过冲+末端滞回、随机暂停；CDP `Input.dispatchMouseEvent` 按帧注入 ③平台/页面校验 token | **新增** `src-tauri/src/human_motion.rs`；CDP 复用 `cdp_min` |
| 点选（按序点击汉字/图） | 平台/AI 返回顺序坐标；CDP 注入带间隔的点击序列（间隔 300~900ms 抖动） | 同上 |
| reCAPTCHA v3 / Turnstile | 不识别：指纹一致性（`fingerprints.rs`）+ 代理干净（`proxy_pool.rs`）+ 养号历史（`robot.rs`）维持低风险分；重放前尝试读页面会话 token（`captcha_js` 或自动 `document` 探测） | 全复用 |

### L1 打码平台统一适配层（**本轮 P0 主体**，新模块 `captcha.rs`）

统一抽象，屏蔽各家差异：

```rust
pub trait CaptchaProvider {
    fn id(&self) -> &'static str;                       // "2captcha" | "capsolver" | ...
    // 建任务 → 轮询 → 结果；统一入参出参
    async fn create_task(&self, task: &CaptchaTask) -> Result<CaptchaTaskRef>;
    async fn poll_result(&self, r: &CaptchaTaskRef) -> Result<Option<CaptchaResult>>;
}

pub struct CaptchaTask {
    pub kind: CaptchaKind,          // Text | RecaptchaV2 | RecaptchaV3 | Hcaptcha | Turnstile | Slider | Click
    pub image: Option<String>,      // base64（图形码/点选）
    pub site_key: Option<String>,   // reCAPTCHA/Turnstile
    pub page_url: Option<String>,
    pub extra: BTreeMap<String, Value>,
}

pub struct CaptchaResult {
    pub value: String,              // 识别文本 / token / 坐标序列
    pub source: String,             // "2captcha" | "ai" | "ocr" | "manual"
    pub provider_took_ms: u64,
    pub cost: Option<f64>,          // 平台币/分，用于统计
}

pub enum CaptchaKind { Text, RecaptchaV2, RecaptchaV3, Hcaptcha, Turnstile, Slider, Click }
```

一期内置适配器（每个 ~60-120 行）：
- **2Captcha**：`in.php`（JSON）建任务 → `res.php` 轮询 → token/文本
- **CapSolver**：`POST /createTask` + `getTaskResult`，支持 RecaptchaV2/V3/Hcaptcha/Turnstile（`type: ReCaptchaV2TaskProxyLess` 等）
- **图鉴 / 快识别**（可选，端口类似）：`POST /api/register/upload` + `POST /api/predict`

### L2 本地 OCR（低成本层，二期可插拔）
- 图形码：优先用平台（省维护）；如要离线本地 OCR，接 Rust OCR 库（tesseract 绑定 or `rten`/自训），**统一走 `CaptchaProvider` trait**，仅当配置 `ocr.enabled` 且置信度阈值达标才返回
- 默认**关**（避免误识别拖慢主链路），作可选项

### L3 AI 兜底（多模态）
- **前提改造**：`AiGateway`（`settings.rs` 121 行）现只有 `base_url/api_key/model`；在 `openai_api.rs` 增加对 `image_url`（data URL）content 块的透传（多数 OpenAI 兼容网关原生支持），**不动现有对话链路**，单开一个 `complete_vision()`
- 提示词策略：把验证码 base64 作为图 + 明确指令（“只输出 4 位文本”“输出坐标 JSON”）；对 Text/Click 类出结果；对滑块**不出坐标**（交给 L1 + human-motion）
- 治理：超时（如 20s）、失败自动降级、周/日调用上限（防 401/限流放大成本，文档里已有 AI upstream 401 的常见错误先例）
- 置信度：让模型同时输出自信度（0-1），< 0.6 直接走人工，不硬填

### 人工确认（合规安全阀）
- 设置开关 `captcha.require_confirm`（默认：单条 false，批量 true）
- UI：弹出「验证码识别确认」——显示左图（或站点名）+ 识别值 + 来源 → 用户「确认 / 修改后确认 / 放弃」
- 批量：同模板同类型可“本批确认一次后放行”

---

## 四、与现有代码的集成点（可执行清单）

### 后端
| 文件 | 改动 |
|---|---|
| `src-tauri/src/captcha.rs` | **新增**：Provider trait、2Captcha/CapSolver 适配器、pipeline 调度（`solve`）、vault 存取 key |
| `src-tauri/src/lib.rs` | 注册 Tauri 命令：`captcha_providers` / `captcha_solve` / `captcha_test` / `captcha_confirm` |
| `src-tauri/src/api.rs` | REST：`GET /captcha/providers`、`POST /captcha/solve`、`POST /captcha/test`、`POST /captcha/confirm` |
| `src-tauri/src/packet_replay.rs` | `ReplayTemplate` 增 `captcha_type/captcha_provider/captcha_site_key`；`run_template` 在 `params_js` 之前调 pipeline，结果并入变量池；`captcha_js` 保留为自定义高级槽位（pipeline 之后执行、可覆盖） |
| `src-tauri/src/settings.rs` | `Settings` 增 `CaptchaPrefs { default_provider, require_confirm, pipeline_order, ai_fallback, daily_ai_budget }` |
| `src-tauri/src/human_motion.rs` | **新增**：滑块轨迹生成 + `Input.dispatchMouseEvent` 序列注入（走 `cdp_min`） |

**关键数据流（一次重放）**：

```
replay_run(profile, template)
 → run_template
   → captcha pipeline（captcha_type=Slider 时）
      打码平台 create_task/poll → 缺口坐标
      human_motion 注入拖拽序列（CDP 帧级）
      页面校验通过 → token
   → merge vars { captcha, ... }
   → build_fetch_js({{captcha}}) → 页面会话 fetch（指纹/TLS/代理/cookie 三件套）
```

### 前端（FSD 结构）
| 文件 | 改动 |
|---|---|
| `src/pages/settings/index.tsx` | 新增「验证码（打码平台）」区块：平台下拉 + API Key（写 vault）+ 时延/配额 + 「测试」按钮 |
| `src/pages/replays/index.tsx` 模板编辑器 | 验证码从纯 textarea 升级：类型选择 + 平台 + 站点 key + 「测试」；保留高级 `captcha_js` 折叠槽位 |
| 重放 RunDialog / BatchDialog | `needs_manual` → 确认弹窗（图 + 识别值 + 来源） |
| `src/entities/captcha/` | **新增** entity 层：types/api/index（对齐 `entities/replays` 惯例） |

---

## 五、里程碑（可执行）

| 里程碑 | 内容 | 预估 |
|---|---|---|
| **M0 · 打码平台闭环（P0）** | `captcha.rs` + 2Captcha/CapSolver 适配器 + 4 个命令 + 设置页 API Key + 模板编辑器可视化 + `captcha_test`；模板重放接入 pipeline | 1~1.5 天 |
| **M1 · AI 兜底 + 人工确认（P1）** | `AiGateway` 扩展 vision + `complete_vision()` + 调度降级 + 置信度 + 确认弹窗 | 1~1.5 天 |
| **M2 · 行为型验证码（P1）** | `human_motion` 滑块轨迹 + 图鉴/快识别适配器 + 点选序列注入 | 1~2 天 |
| **M3 · 批量联动（P2）** | batch 每行独立 captcha、费用/通过率统计、reCAPTCHA/Turnstile 页面 token 自动探测 | 1 天 |

> 按上一轮结论：**先做 M0**（把验证码从“预留槽位”变成“真能用”），M1 净化 token 成本、M2 打行为验证、M3 收尾。

---

## 六、验收指标

| 指标 | 目标 |
|---|---|
| 图形码通过率（打码平台） | ≥ 95% |
| 平均时延（平台主链路） | < 10s/次 |
| AI 兜底调用占比 | < 5%（防成本失控） |
| 滑块轨迹 | 缺口命中率 > 90%，人工抽查不判机器 |
| AI upstream 401/限流 | 自动跳过 AI 层并告警，不阻塞主链路 |
| 密钥安全 | 全部进 vault，日志/导出脱敏 |

---

## 七、风险与合规

1. **平台 TOS**：自动过验证码可能被平台写入封号条款 → 保留人工确认点 + 界面免责提示（“确认”= 用户知情授权）。
2. **成本**：按次计费 + AI 贵 → 结果缓存/去重、AI 日预算、默认平台优先。
3. **安全**：API Key 只进 vault（沿用 `vault.rs`）；打码平台请求日志不落明文 key；`packet_capture` 对验证码请求沿用现有脱敏。
4. **失败兜底**：任何一层失败都不得让重放“静默假成功”——最终走人工通道或明确报错。
