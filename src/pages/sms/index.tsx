import { useCallback, useEffect, useRef, useState } from "react";
import { Alert, Button, DialogModal, Input, Select } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Metric } from "../../shared/ui/Metric";
import {
  CopyIcon,
  DeleteIcon,
  PlayIcon,
  RefreshIcon,
  StopIcon,
  NavSmsIcon,
} from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { confirmModal } from "../../shared/model/confirm";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import {
  DEFAULT_SMS_PREFS,
  SMS_ACTIVE_STATUSES,
  SMS_STATUS_CANCELED,
  SMS_STATUS_EXPIRED,
  SMS_STATUS_FINISHED,
  SMS_STATUS_PENDING,
  SMS_STATUS_TEXT_RECEIVED,
  smsCancel,
  smsCheck,
  smsCountries,
  smsDelete,
  smsFinish,
  smsHistory,
  smsOrder,
  smsPrices,
  smsProfile,
  smsSettingsGet,
  smsSettingsSet,
} from "../../entities/sms";
import type { SmsCountry, SmsOrder, SmsPrefs, SmsPricesResult, SmsProfile } from "../../entities/sms";

// ---- shared helpers ----

function fmtTime(ts: string | null | undefined): string {
  if (!ts) return "\u2014";
  try {
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return ts;
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  } catch {
    return ts;
  }
}

function statusMeta(status: string): { label: string; className: string } {
  switch (status) {
    case SMS_STATUS_PENDING:
      return { label: "等待短信", className: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24" };
    case SMS_STATUS_TEXT_RECEIVED:
      return { label: "已收到", className: "bg-success-alpha-10 text-success-base ring-success-alpha-24" };
    case SMS_STATUS_FINISHED:
      return { label: "已完成", className: "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200" };
    case SMS_STATUS_CANCELED:
      return { label: "已取消", className: "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200" };
    case SMS_STATUS_EXPIRED:
      return { label: "已过期", className: "bg-error-alpha-10 text-error-base ring-error-alpha-24" };
    default:
      return { label: status, className: "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200" };
  }
}

async function copyText(text: string, what = "内容"): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
    toast.ok(`已复制${what}`);
  } catch {
    toast.err("复制失败");
  }
}

function latestCode(order: SmsOrder): string | null {
  if (order.sms.length === 0) return null;
  const withCode = order.sms.filter((m) => m.code);
  return withCode.length > 0 ? withCode[withCode.length - 1].code! : null;
}

function phoneDisplay(phone: string): string {
  return phone || "\u2014";
}

// ---- provider settings dialog (配置接码平台) ----

function SmsSettingsDialog({
  initial,
  onClose,
  onSaved,
}: {
  initial: SmsPrefs;
  onClose: () => void;
  onSaved: (p: SmsPrefs) => void;
}) {
  const [draft, setDraft] = useState<SmsPrefs>(initial);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [error, setError] = useState("");
  const [testMsg, setTestMsg] = useState("");

  const num = (s: string, fallback: number): number => {
    const n = Number(s);
    return Number.isFinite(n) && n > 0 ? Math.floor(n) : fallback;
  };

  const test = async () => {
    setTesting(true);
    setError("");
    setTestMsg("");
    try {
      await smsSettingsSet(draft);
      const prof = await smsProfile();
      const bal = typeof prof.balance === "number" ? prof.balance.toFixed(2) : "\u2014";
      setTestMsg(`连接成功：余额 ${bal} ${prof.currency}${prof.email ? ` · ${prof.email}` : ""}`);
    } catch (e) {
      setError(String(e));
    } finally {
      setTesting(false);
    }
  };

  const save = async () => {
    if (!draft.api_key.trim()) {
      setError("请填写 API Key（可在 5sim.net 个人中心获取）");
      return;
    }
    setSaving(true);
    setError("");
    try {
      const saved = await smsSettingsSet({
        provider: draft.provider.trim() || "5sim",
        base_url: draft.base_url.trim() || DEFAULT_SMS_PREFS.base_url,
        api_key: draft.api_key.trim(),
        poll_interval_ms: num(String(draft.poll_interval_ms), DEFAULT_SMS_PREFS.poll_interval_ms),
        expiry_secs: num(String(draft.expiry_secs), DEFAULT_SMS_PREFS.expiry_secs),
      });
      toast.ok("接码平台配置已保存");
      onSaved(saved);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="接码平台配置"
      subtitle="租号 + 收短信走 5sim.net（或兼容 API）。API Key 随 settings.json 一起被 vault 加密保存。"
      maxWidthClassName="max-w-xl"
      showClose
      footer={
        <div className="flex w-full items-center gap-2">
          <span className="mr-auto text-label-xs text-text-soft-400">保存后回到页面即可租号</span>
          <Button variant="neutral" mode="stroke" size="small" isLoading={testing} onClick={() => void test()}>
            测试连接
          </Button>
          <Button variant="neutral" mode="ghost" size="small" onClick={onClose}>取消</Button>
          <Button variant="primary" mode="filled" size="small" isLoading={saving} onClick={() => void save()}>
            保存
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-4 py-4">
        {error && <Alert status="error" title={error} />}
        {testMsg && <Alert status="information" title={testMsg} />}
        <div className="grid grid-cols-2 gap-3">
          <Input
            label="服务商"
            inputSize="small"
            value={draft.provider}
            onChange={(e) => setDraft({ ...draft, provider: e.target.value })}
            placeholder="5sim"
          />
          <Input
            label="API Key *"
            inputSize="small"
            type="password"
            value={draft.api_key}
            onChange={(e) => setDraft({ ...draft, api_key: e.target.value })}
            placeholder="5sim API Key"
          />
        </div>
        <Input
          label="API 地址"
          inputSize="small"
          className="font-mono"
          value={draft.base_url}
          onChange={(e) => setDraft({ ...draft, base_url: e.target.value })}
          placeholder={DEFAULT_SMS_PREFS.base_url}
        />
        <div className="grid grid-cols-2 gap-3">
          <Input
            label="轮询间隔（毫秒）"
            inputSize="small"
            value={String(draft.poll_interval_ms)}
            onChange={(e) => setDraft({ ...draft, poll_interval_ms: num(e.target.value, DEFAULT_SMS_PREFS.poll_interval_ms) })}
          />
          <Input
            label="号码有效期（秒）"
            inputSize="small"
            value={String(draft.expiry_secs)}
            onChange={(e) => setDraft({ ...draft, expiry_secs: num(e.target.value, DEFAULT_SMS_PREFS.expiry_secs) })}
          />
        </div>
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          5sim 使用国家码（russia / china / india…）+ 产品名（instagram / telegram / whatsapp…）租号；
          到期未收到短信会自动标记「已过期」，可取消退款。
        </p>
      </div>
    </DialogModal>
  );
}

// ---- page ----

export function SmsPage() {
  const [prefs, setPrefs] = useState<SmsPrefs>(DEFAULT_SMS_PREFS);
  const [profile, setProfile] = useState<SmsProfile | null>(null);
  const [orders, setOrders] = useState<SmsOrder[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [countries, setCountries] = useState<SmsCountry[]>([]);

  // rent form
  const [country, setCountry] = useState("");
  const [product, setProduct] = useState("instagram");
  const [operator, setOperator] = useState("any");
  const [prices, setPrices] = useState<SmsPricesResult | null>(null);
  const [pricesLoading, setPricesLoading] = useState(false);
  const [ordering, setOrdering] = useState(false);
  const [orderError, setOrderError] = useState("");

  const [busyId, setBusyId] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [profileLoading, setProfileLoading] = useState(false);

  const refresh = useCallback(async () => {
    try {
      const [pr, ords] = await Promise.all([smsSettingsGet(), smsHistory()]);
      setPrefs(pr);
      setOrders(ords);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  const loadProfile = useCallback(async () => {
    if (!prefs.api_key.trim()) {
      setProfile(null);
      return;
    }
    setProfileLoading(true);
    try {
      setProfile(await smsProfile());
    } catch (e) {
      setError(String(e));
    } finally {
      setProfileLoading(false);
    }
  }, [prefs.api_key]);

  const loadCountries = useCallback(async () => {
    try {
      setCountries(await smsCountries());
    } catch {
      // guest endpoint; if it fails the user can still type slugs manually
    }
  }, []);

  useEffect(() => {
    void loadCountries();
  }, [loadCountries]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    void loadProfile();
  }, [loadProfile]);

  useStoreChanged(() => void refresh());

  // auto-poll active orders on the configured interval
  const tickRef = useRef(false);
  const tick = useCallback(async () => {
    if (tickRef.current) return;
    tickRef.current = true;
    try {
      let ords = await smsHistory();
      const active = ords.filter((o) => SMS_ACTIVE_STATUSES.includes(o.status));
      let changed = false;
      for (const o of active) {
        try {
          const updated = await smsCheck(o.id);
          if (updated.updated_at !== o.updated_at) changed = true;
        } catch {
          // individual poll errors surface on manual actions; keep polling
        }
      }
      if (changed || active.length > 0) {
        ords = await smsHistory();
      }
      setOrders(ords);
    } catch {
      // keep last known state during background polls
    } finally {
      tickRef.current = false;
    }
  }, []);

  useEffect(() => {
    const iv = window.setInterval(() => void tick(), prefs.poll_interval_ms || 3000);
    return () => window.clearInterval(iv);
  }, [tick, prefs.poll_interval_ms]);

  const fetchPrices = async () => {
    if (!country.trim() || !product.trim()) return;
    setPricesLoading(true);
    setOrderError("");
    try {
      setPrices(await smsPrices(country.trim(), product.trim()));
    } catch (e) {
      setPrices(null);
      setOrderError(String(e));
    } finally {
      setPricesLoading(false);
    }
  };

  const doOrder = async () => {
    if (!prefs.api_key.trim()) {
      setOrderError("请先配置接码平台 API Key（点右上角「配置」）");
      return;
    }
    if (!country.trim() || !product.trim()) {
      setOrderError("请填写国家码和产品名");
      return;
    }
    setOrdering(true);
    setOrderError("");
    try {
      const o = await smsOrder(country.trim(), operator === "any" ? "any" : operator, product.trim());
      toast.ok(`已租号：+${o.phone}（${o.product}）`);
      setPrices(null);
      await refresh();
      await loadProfile();
    } catch (e) {
      setOrderError(String(e));
    } finally {
      setOrdering(false);
    }
  };

  const manualCheck = async (id: string) => {
    setBusyId(id);
    try {
      const updated = await smsCheck(id);
      await refresh();
      if (updated.sms.length > 0) toast.ok("已刷新短信");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyId(null);
    }
  };

  const doFinish = async (o: SmsOrder) => {
    const ok = await confirmModal({
      title: "完成订单",
      message: `确认完成 +${o.phone} 的订单？之后不再轮询该号码。`,
      buttons: [
        { label: "取消", value: false },
        { label: "完成", value: true, primary: true },
      ],
    });
    if (ok !== true) return;
    setBusyId(o.id);
    try {
      await smsFinish(o.id);
      toast.ok("订单已完成");
      await refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyId(null);
    }
  };

  const doCancel = async (o: SmsOrder) => {
    const ok = await confirmModal({
      title: "取消订单",
      message: `取消 +${o.phone}？5sim 通常按已用时长部分退款。`,
      buttons: [
        { label: "再想想", value: false },
        { label: "取消订单", value: true, danger: true },
      ],
    });
    if (ok !== true) return;
    setBusyId(o.id);
    try {
      await smsCancel(o.id);
      toast.ok("已取消");
      await refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyId(null);
    }
  };

  const doDelete = async (o: SmsOrder) => {
    const ok = await confirmModal({
      title: "删除记录",
      message: `从本地列表删除 +${o.phone}（不会影响 5sim 侧订单）？`,
      danger: true,
    });
    if (!ok) return;
    try {
      await smsDelete(o.id);
      toast.ok("已删除");
      await refresh();
    } catch (e) {
      toast.err(String(e));
    }
  };

  const stats = {
    active: orders.filter((o) => SMS_ACTIVE_STATUSES.includes(o.status)).length,
    codes: orders.reduce((n, o) => n + o.sms.filter((m) => m.code).length, 0),
  };

  const balance = profile && typeof profile.balance === "number"
    ? `${profile.balance.toFixed(2)} ${profile.currency}`
    : profile
      ? "\u2014"
      : "未配置";

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "SMS codes"]} search="" onSearch={() => {}} />
      <div className="mb-3.5 flex items-end justify-between gap-4">
        <div>
          <h2 className="m-0 text-title-h6 text-text-strong-950">接码中心</h2>
          <p className="m-0 mt-1 max-w-3xl text-paragraph-xs text-text-soft-400">
            从 5sim 这类接码平台租用虚拟号码，自动轮询短信并提取验证码。
            号码是临时的——请尽快完成注册/绑定，然后手动「完成」或「取消」以退订。
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <Button
            variant="neutral"
            mode="stroke"
            size="small"
            leftIcon={<RefreshIcon className="size-4" />}
            isLoading={profileLoading}
            onClick={() => { void loadProfile(); void refresh(); }}
          >
            刷新
          </Button>
          <Button variant="primary" mode="filled" size="small" leftIcon={<NavSmsIcon className="size-4" />} onClick={() => setSettingsOpen(true)}>
            配置
          </Button>
        </div>
      </div>

      {error && (
        <div className="mb-3">
          <Alert status="error" title={error} />
        </div>
      )}

      <div className="mb-3.5 grid grid-cols-3 gap-3">
        <Metric label="平台余额" value={balance} accent={!!profile && typeof profile.balance === "number"} />
        <Metric label="等待中的号码" value={String(stats.active)} pulse={stats.active > 0} />
        <Metric label="已提取验证码" value={String(stats.codes)} />
      </div>

      <div className="mb-3.5 grid grid-cols-1 gap-3.5 xl:grid-cols-[minmax(0,1fr)_320px]">
        {/* rent form */}
        <div className="rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200 shadow-[var(--shadow-xs)]">
          <div className="mb-3 flex items-center justify-between">
            <h3 className="m-0 text-subheading-sm text-text-strong-950">租用号码</h3>
            <span className="text-paragraph-xs text-text-soft-400">5sim：国家支持下拉补全（小写 slug），选择后产品自动补全</span>
          </div>
          <div className="flex flex-wrap items-end gap-3">
            <div className="w-36">
              <Input
                label="国家"
                inputSize="small"
                value={country}
                onChange={(e) => setCountry(e.target.value)}
                list="sms-countries"
                placeholder="afghanistan（支持下拉补全）"
              />
            </div>
            <div className="min-w-40 flex-1">
              <Input
                label="产品名"
                inputSize="small"
                value={product}
                onChange={(e) => setProduct(e.target.value)}
                list="sms-products"
                placeholder="instagram / telegram / whatsapp"
              />
            </div>
            <Button variant="neutral" mode="stroke" size="small" isLoading={pricesLoading} onClick={() => void fetchPrices()}>
              查价格
            </Button>
          </div>

          {countries.length > 0 && (
            <datalist id="sms-countries">
              {countries.map((c) => (
                <option key={c.slug} value={c.slug}>
                  {c.name} {c.prefix}
                </option>
              ))}
            </datalist>
          )}
          {(() => {
            const key = country.trim().toLowerCase();
            const prods = countries.find((c) => c.slug === key)?.products ?? [];
            return prods.length > 0 ? (
              <datalist id="sms-products">
                {prods.map((pr) => (
                  <option key={pr} value={pr} />
                ))}
              </datalist>
            ) : null;
          })()}

          {prices && (
            <div className="mt-3">
              <div className="mb-2 flex items-center justify-between">
                <span className="text-label-xs text-text-sub-600">
                  {prices.country} / {prices.product} 运营商（按价格升序）
                </span>
                <span className="text-paragraph-xs text-text-soft-400">共 {prices.operators.length} 个</span>
              </div>
              <div className="grid max-h-56 grid-cols-1 gap-1.5 overflow-y-auto pr-1 sm:grid-cols-2">
                {prices.operators.map((op) => (
                  <button
                    key={op.name}
                    className={`flex cursor-pointer items-center justify-between gap-2 rounded-lg px-3 py-2 text-left ring-1 ring-inset transition-colors ${
                      operator === op.name
                        ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
                        : "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200 hover:bg-bg-weak-100"
                    }`}
                    onClick={() => setOperator(op.name)}
                  >
                    <span className="flex items-center gap-1.5">
                      <span className="text-label-xs">{op.name}</span>
                      {op.count != null && (
                        <span className="rounded-4 bg-bg-white-0 px-1 py-px text-[10px] text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
                          {op.count} 个
                        </span>
                      )}
                    </span>
                    <span className="font-mono text-label-xs tabular-nums">
                      {typeof op.price === "number" ? `$${op.price.toFixed(2)}` : "\u2014"}
                    </span>
                  </button>
                ))}
              </div>
            </div>
          )}

          <div className="mt-3 flex flex-wrap items-end gap-3">
            <div className="w-52">
              <Select
                label="运营商（或 any 随机）"
                size="small"
                isSearchable={false}
                value={operator}
                onChange={(v) => setOperator(v || "any")}
                options={[
                  { value: "any", label: "any（平台分配）" },
                  ...(prices?.operators.map((op) => ({ value: op.name, label: `${op.name}  $${typeof op.price === "number" ? op.price.toFixed(2) : "?"}` })) ?? []),
                ]}
              />
            </div>
            <Button variant="primary" mode="filled" size="small" leftIcon={<PlayIcon className="size-4" />} isLoading={ordering} onClick={() => void doOrder()}>
              租号
            </Button>
          </div>
          {orderError && (
            <div className="mt-3">
              <Alert status="error" title={orderError} />
            </div>
          )}
        </div>

        {/* side info */}
        <div className="flex flex-col gap-3">
          <div className="rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200 shadow-[var(--shadow-xs)]">
            <h3 className="m-0 mb-2 text-subheading-sm text-text-strong-950">使用提示</h3>
            <ul className="m-0 flex list-disc flex-col gap-1.5 pl-4 text-paragraph-xs text-text-sub-600">
              <li>下单后每 {Math.round((prefs.poll_interval_ms || 3000) / 1000)} 秒自动轮询一次。</li>
              <li>收到含 code/验证码 关键词的短信会自动提取验证码（4-8 位）。</li>
              <li>号码过期或被平台取消的订单会显示「已过期」。</li>
              <li>用完请「完成」，不用请「取消」，否则持续计费。</li>
            </ul>
          </div>
          {profile && (
            <div className="rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200 shadow-[var(--shadow-xs)]">
              <h3 className="m-0 mb-2 text-subheading-sm text-text-strong-950">平台账号</h3>
              <dl className="m-0 flex flex-col gap-1 text-paragraph-xs">
                <div className="flex justify-between gap-2">
                  <dt className="text-text-soft-400">邮箱</dt>
                  <dd className="m-0 truncate text-text-sub-600">{profile.email || "\u2014"}</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt className="text-text-soft-400">评分</dt>
                  <dd className="m-0 text-text-sub-600">{typeof profile.rating === "number" ? profile.rating.toFixed(2) : "\u2014"}</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt className="text-text-soft-400">服务商</dt>
                  <dd className="m-0 text-text-sub-600">{profile.provider || "5sim"}</dd>
                </div>
              </dl>
            </div>
          )}
        </div>
      </div>

      {/* orders table */}
      <div className="rounded-xl bg-bg-white-0 ring-1 ring-inset ring-stroke-soft-200 shadow-[var(--shadow-xs)]">
        <div className="flex items-center justify-between border-b border-stroke-soft-200 px-4 py-3">
          <h3 className="m-0 text-subheading-sm text-text-strong-950">订单记录</h3>
          <span className="text-paragraph-xs text-text-soft-400">{orders.length} 条</span>
        </div>
        {loading ? (
          <div className="px-4 py-8 text-center text-paragraph-xs text-text-soft-400">加载中…</div>
        ) : orders.length === 0 ? (
          <div className="px-4 py-10 text-center">
            <NavSmsIcon className="mx-auto mb-2 size-8 text-icon-soft-400" />
            <div className="text-paragraph-sm text-text-sub-600">还没有接码订单</div>
            <div className="mt-1 text-paragraph-xs text-text-soft-400">填好国家和产品，点「租号」开始。</div>
          </div>
        ) : (
          <div className="overflow-x-auto">
            {orders.map((o) => {
              const sm = statusMeta(o.status);
              const code = latestCode(o);
              const last = o.sms.length > 0 ? o.sms[o.sms.length - 1] : null;
              const active = SMS_ACTIVE_STATUSES.includes(o.status);
              return (
                <div
                  key={o.id}
                  className="grid min-w-[860px] grid-cols-[130px_1fr_110px_96px_150px_150px_150px] items-center gap-3 border-b border-stroke-soft-200 px-4 py-2.5 last:border-b-0"
                >
                  <div className="min-w-0">
                    <div className="truncate font-mono text-label-xs text-text-strong-950">{phoneDisplay(o.phone)}</div>
                    <div className="text-[10.5px] text-text-soft-400">
                      {o.country}/{o.product}
                      {o.operator && o.operator !== "any" ? ` · ${o.operator}` : ""}
                    </div>
                  </div>
                  <div className="min-w-0">
                    {last ? (
                      <>
                        <div className="truncate text-label-xs text-text-sub-600" title={last.text}>
                          {last.sender ? `${last.sender}: ` : ""}{last.text}
                        </div>
                        <div className="text-[10.5px] text-text-soft-400">{fmtTime(last.created_at)}</div>
                      </>
                    ) : (
                      <span className="text-label-xs text-text-soft-400">暂无短信</span>
                    )}
                  </div>
                  <div className="min-w-0">
                    {code ? (
                      <button
                        className="flex cursor-pointer items-center gap-1.5 rounded-4 bg-bg-weak-50 px-1.5 py-px font-mono text-label-xs text-success-base ring-1 ring-inset ring-success-alpha-24 hover:bg-bg-weak-100"
                        title="点击复制验证码"
                        onClick={() => void copyText(code, "验证码")}
                      >
                        {code}
                        <CopyIcon className="size-3.5" />
                      </button>
                    ) : (
                      <span className="text-label-xs text-text-soft-400">\u2014</span>
                    )}
                  </div>
                  <div>
                    <span className={`rounded-4 px-1.5 py-px text-[10.5px] ring-1 ring-inset ${sm.className}`}>{sm.label}</span>
                  </div>
                  <div className="font-mono text-[11px] tabular-nums text-text-sub-600">
                    {typeof o.price === "number" ? `$${o.price.toFixed(2)}` : "\u2014"}
                  </div>
                  <div className="text-[11px] tabular-nums text-text-sub-600">
                    <div>{fmtTime(o.created_at)}</div>
                    <div className="text-[10.5px] text-text-soft-400">{active ? `exp ${fmtTime(o.expires_at)}` : ""}</div>
                  </div>
                  <div className="flex justify-end gap-1">
                    <Button
                      variant="neutral"
                      mode="stroke"
                      size="xsmall"
                      onlyIcon
                      leftIcon={<RefreshIcon />}
                      isLoading={busyId === o.id}
                      onClick={() => void manualCheck(o.id)}
                      title="立即轮询"
                    />
                    {active && (
                      <>
                        <Button
                          variant="primary"
                          mode="filled"
                          size="xsmall"
                          leftIcon={<StopIcon />}
                          onClick={() => void doFinish(o)}
                          title="完成（停止轮询）"
                        >
                          完成
                        </Button>
                        <Button
                          variant="neutral"
                          mode="stroke"
                          size="xsmall"
                          onlyIcon
                          leftIcon={<DeleteIcon />}
                          onClick={() => void doCancel(o)}
                          title="取消订单"
                        />
                      </>
                    )}
                    <Button
                      variant="neutral"
                      mode="ghost"
                      size="xsmall"
                      onlyIcon
                      leftIcon={<DeleteIcon />}
                      onClick={() => void doDelete(o)}
                      title="删除记录"
                    />
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {settingsOpen && (
        <SmsSettingsDialog
          initial={prefs}
          onClose={() => setSettingsOpen(false)}
          onSaved={(p) => {
            setPrefs(p);
            setSettingsOpen(false);
            void refresh();
            void loadProfile();
          }}
        />
      )}
    </section>
  );
}
