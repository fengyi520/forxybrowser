import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { Alert, Button, DialogModal, Input, Select } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { CountryFlag } from "../../shared/ui/CountryFlag";
import {
  CheckCircleIcon,
  CloseIcon,
  CopyIcon,
  DeleteIcon,
  GlobeIcon,
  InfoIcon,
  NavSmsIcon,
  PlayIcon,
  RefreshIcon,
  StopIcon,
  TimerIcon,
  WalletIcon,
} from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { confirmModal } from "../../shared/model/confirm";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import {
  DEFAULT_SMS_PREFS,
  POPULAR_PRODUCTS,
  SMS_ACTIVE_STATUSES,
  SMS_STATUS_CANCELED,
  SMS_STATUS_EXPIRED,
  SMS_STATUS_FINISHED,
  SMS_STATUS_PENDING,
  SMS_STATUS_TEXT_RECEIVED,
  countryIso,
  countryLabel,
  operatorLabel,
  productLabel,
  smsCancel,
  smsCheck,
  smsCountries,
  smsDelete,
  smsFinish,
  smsHistory,
  smsOrder,
  smsPrices,
  smsProducts,
  smsProfile,
  smsSettingsGet,
  smsSettingsSet,
} from "../../entities/sms";
import type { SmsCountry, SmsOrder, SmsPrefs, SmsPricesResult, SmsProduct, SmsProfile } from "../../entities/sms";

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

function money(v: number | null | undefined): string {
  return typeof v === "number" ? `$${v.toFixed(2)}` : "\u2014";
}

// ---- presentational bits ----

const CARD = "rounded-xl bg-bg-white-0 ring-1 ring-inset ring-stroke-soft-200 shadow-[var(--shadow-xs)]";

const TONES = {
  primary: "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24",
  success: "bg-success-alpha-10 text-success-base ring-success-alpha-24",
  warning: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
  neutral: "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200",
} as const;

type Tone = keyof typeof TONES;

function StatCard({
  label,
  value,
  hint,
  icon,
  tone = "neutral",
}: {
  label: string;
  value: string;
  hint?: string;
  icon: ReactNode;
  tone?: Tone;
}) {
  return (
    <div className={`${CARD} flex items-center gap-3 px-4 py-3.5`}>
      <span className={`grid size-9 shrink-0 place-items-center rounded-lg ring-1 ring-inset ${TONES[tone]}`}>
        {icon}
      </span>
      <div className="min-w-0 flex-1">
        <div className="text-subheading-2xs text-text-soft-400">{label}</div>
        <div className="mt-0.5 truncate text-title-h6 tabular-nums text-text-strong-950">{value}</div>
        {hint && <div className="truncate text-[10.5px] leading-4 text-text-soft-400">{hint}</div>}
      </div>
    </div>
  );
}

/// 国旗 + 兜底：ISO 未知（提供方新上架的国家）时退回地球图标，避免留白。
/// 用项目既有的 CountryFlag（flag-icons 雪碧图），和代理 / 环境页保持同一套视觉。
function FlagChip({ slug, height = 12 }: { slug: string; height?: number }) {
  const cc = countryIso(slug);
  if (!cc) return <GlobeIcon className="size-3.5 shrink-0 text-text-soft-400" />;
  return <CountryFlag cc={cc} height={height} />;
}

function CardHead({ title, hint, right }: { title: string; hint?: string; right?: ReactNode }) {
  return (
    <div className="mb-3 flex items-center justify-between gap-3">
      <div className="min-w-0">
        <h3 className="m-0 text-label-sm text-text-strong-950">{title}</h3>
        {hint && <p className="m-0 mt-0.5 text-paragraph-xs text-text-soft-400">{hint}</p>}
      </div>
      {right}
    </div>
  );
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
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2.5 ring-1 ring-inset ring-stroke-soft-200">
          <p className="m-0 text-paragraph-xs text-text-soft-400">
            5sim 使用国家码（russia / china / india…）+ 产品名（instagram / telegram / whatsapp…）租号；
            到期未收到短信会自动标记「已过期」，可取消退款。
          </p>
        </div>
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
  /// 该国家的真实服务目录（instagram / telegram…），来自 sms_products。
  const [products, setProducts] = useState<SmsProduct[]>([]);
  const [productsLoading, setProductsLoading] = useState(false);
  /// 目录是按国家取的（单个国家 40KB+），缓存一份，来回切国家不重复拉。
  const productCache = useRef<Map<string, SmsProduct[]>>(new Map());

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

  const configured = !!prefs.api_key.trim();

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

  // 产品目录跟着国家走：改了国家就重拉（命中缓存则直接用）。
  // 运营商切换不重拉——目录用 `any` 取该国家全量，具体运营商的可达性交给下单时校验。
  useEffect(() => {
    const slug = country.trim().toLowerCase();
    if (!slug) {
      setProducts([]);
      return;
    }
    const cached = productCache.current.get(slug);
    if (cached) {
      setProducts(cached);
      return;
    }
    let cancelled = false;
    setProductsLoading(true);
    void smsProducts(slug, "any")
      .then((list) => {
        productCache.current.set(slug, list);
        if (!cancelled) setProducts(list);
      })
      .catch(() => {
        // 目录拿不到就退回自由输入，绝不因为一个补全失败挡住下单
        if (!cancelled) setProducts([]);
      })
      .finally(() => {
        if (!cancelled) setProductsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [country]);

  // 换国家后原产品可能不在新目录里：清掉，否则 Select 显示空但 state 还留着值。
  useEffect(() => {
    if (products.length === 0) return;
    setProduct((cur) => (cur && !products.some((p) => p.name === cur) ? "" : cur));
  }, [products]);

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

  // 国家下拉：中文名优先，检索同时匹配中文 label 与英文 slug（Select 内部两者都比对）
  const countryOptions = useMemo(
    () =>
      countries.map((c) => ({
        value: c.slug,
        label: `${countryLabel(c.slug, c.name)}  ${c.prefix}`.trim(),
      })),
    [countries],
  );

  // 产品下拉：直接来自 provider 的真实服务目录，label 做品牌大小写美化。
  const productOptions = useMemo(
    () => products.map((p) => ({ value: p.name, label: productLabel(p.name) })),
    [products],
  );

  const pickCountry = (slug: string) => {
    setCountry(slug);
    // 运营商与价格都是按国家取的，换国家就得作废
    setOperator("any");
    setPrices(null);
    setOrderError("");
  };

  // 价格表按价格升序（空价排最后），保证表头那句「按价格升序」是真的
  const priceOps = useMemo(
    () =>
      [...(prices?.operators ?? [])].sort(
        (a, b) => (a.price ?? Number.POSITIVE_INFINITY) - (b.price ?? Number.POSITIVE_INFINITY),
      ),
    [prices],
  );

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
      setOrderError("请填写国家和产品名");
      return;
    }
    setOrdering(true);
    setOrderError("");
    try {
      const o = await smsOrder(country.trim(), operator === "any" ? "any" : operator, product.trim());
      toast.ok(`已租号：+${o.phone}（${productLabel(o.product)}）`);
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

  const pollSecs = Math.round((prefs.poll_interval_ms || 3000) / 1000);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "SMS codes"]} />

      {/* ---- page header ---- */}
      <div className="mb-3.5 flex items-start justify-between gap-4">
        <div className="flex min-w-0 items-center gap-3">
          <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
            <NavSmsIcon className="size-5" />
          </span>
          <div className="min-w-0">
            <h2 className="m-0 text-title-h6 text-text-strong-950">接码中心</h2>
            <p className="m-0 mt-0.5 truncate text-paragraph-xs text-text-soft-400">
              5sim 虚拟号码 · 自动轮询 · 验证码提取
            </p>
          </div>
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

      <div className="mb-3.5 flex items-start gap-2 rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
        <InfoIcon className="mt-px size-3.5 shrink-0 text-text-soft-400" />
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          号码是临时的——请尽快完成注册 / 绑定，然后手动「完成」或「取消」退订，否则持续计费。
        </p>
      </div>

      {error && (
        <div className="mb-3">
          <Alert status="error" title={error} />
        </div>
      )}

      {/* ---- stats ---- */}
      <div className="mb-3.5 grid grid-cols-1 gap-3 sm:grid-cols-3">
        <StatCard
          label="平台余额"
          value={balance}
          hint={configured ? (profile?.email || prefs.provider) : "点右上角「配置」填写 API Key"}
          icon={<WalletIcon className="size-[18px]" />}
          tone={configured ? "primary" : "neutral"}
        />
        <StatCard
          label="等待中的号码"
          value={String(stats.active)}
          hint={`每 ${pollSecs} 秒轮询一次`}
          icon={<TimerIcon className="size-[18px]" />}
          tone={stats.active > 0 ? "warning" : "neutral"}
        />
        <StatCard
          label="已提取验证码"
          value={String(stats.codes)}
          hint={`共 ${orders.length} 条订单`}
          icon={<CheckCircleIcon className="size-[18px]" />}
          tone={stats.codes > 0 ? "success" : "neutral"}
        />
      </div>

      <div className="mb-3.5 grid grid-cols-1 gap-3.5 xl:grid-cols-[minmax(0,1fr)_300px]">
        {/* ---- rent form ---- */}
        <div className={`${CARD} p-4`}>
          <CardHead
            title="租用号码"
            hint={
              products.length > 0
                ? `${countryLabel(country)} 可用服务 ${products.length} 个，可直接搜索选择`
                : "先选国家 / 地区，产品名会自动变成可搜索的服务下拉"
            }
            right={
              country ? (
                <span className="flex shrink-0 items-center gap-2 text-label-xs text-text-sub-600">
                  <FlagChip slug={country} height={13} />
                  {countryLabel(country)}
                </span>
              ) : null
            }
          />

          <div className="flex flex-wrap items-end gap-3">
            <div className="w-[210px]">
              {countries.length > 0 ? (
                <Select
                  label="国家 / 地区"
                  size="small"
                  isSearchable
                  searchPlaceholder="搜国家（中文或拼音 slug）"
                  placeholder="选择国家"
                  value={country || undefined}
                  onChange={(v) => pickCountry(v)}
                  options={countryOptions}
                />
              ) : (
                <Input
                  label="国家 / 地区"
                  inputSize="small"
                  value={country}
                  onChange={(e) => pickCountry(e.target.value)}
                  placeholder="russia（可手填 slug）"
                />
              )}
            </div>
            <div className="min-w-52 flex-1">
              {products.length > 0 ? (
                <Select
                  label="产品"
                  size="small"
                  isSearchable
                  searchPlaceholder="搜服务（instagram / telegram…）"
                  placeholder="选择要注册的服务"
                  value={product || undefined}
                  onChange={(v) => setProduct(v)}
                  options={productOptions}
                />
              ) : (
                <>
                  <Input
                    label="产品名"
                    inputSize="small"
                    value={product}
                    onChange={(e) => setProduct(e.target.value)}
                    list="sms-products"
                    placeholder={productsLoading ? "正在加载服务目录…" : "instagram / telegram / whatsapp"}
                  />
                  <datalist id="sms-products">
                    {POPULAR_PRODUCTS.map((p) => (
                      <option key={p} value={p} />
                    ))}
                  </datalist>
                </>
              )}
            </div>
            <Button variant="neutral" mode="stroke" size="small" isLoading={pricesLoading} onClick={() => void fetchPrices()}>
              查价格
            </Button>
          </div>

          {prices && (
            <div className="mt-3 rounded-lg bg-bg-weak-50 p-3 ring-1 ring-inset ring-stroke-soft-200">
              <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                <span className="flex items-center gap-2 text-label-xs text-text-sub-600">
                  <FlagChip slug={prices.country} height={13} />
                  {countryLabel(prices.country)} · {productLabel(prices.product)}
                </span>
                <span className="text-paragraph-xs text-text-soft-400">
                  按价格升序 · 共 {priceOps.length} 个运营商
                </span>
              </div>
              <div className="grid max-h-56 grid-cols-1 gap-1.5 overflow-y-auto pr-1 sm:grid-cols-2">
                {priceOps.map((op) => {
                  const picked = operator === op.name;
                  return (
                    <button
                      key={op.name}
                      className={`flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left ring-1 ring-inset transition-colors ${
                        picked
                          ? "bg-primary-alpha-10 ring-primary-alpha-24"
                          : "bg-bg-white-0 ring-stroke-soft-200 hover:bg-bg-soft-200"
                      }`}
                      onClick={() => setOperator(op.name)}
                    >
                      <span className="flex min-w-0 items-center gap-1.5">
                        <span className={`truncate text-label-xs ${picked ? "text-primary-base" : "text-text-sub-600"}`}>
                          {op.name}
                        </span>
                        {op.count != null && (
                          <span className="shrink-0 rounded-[4px] bg-bg-weak-50 px-1 py-px text-[10px] text-text-soft-400">
                            {op.count}
                          </span>
                        )}
                      </span>
                      <span className={`shrink-0 font-mono text-label-xs tabular-nums ${picked ? "text-primary-base" : "text-text-strong-950"}`}>
                        {money(op.price)}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          <div className="mt-3 flex flex-wrap items-end gap-3">
            <div className="w-56">
              <Select
                label="运营商（或任意随机）"
                size="small"
                isSearchable={false}
                value={operator}
                onChange={(v) => setOperator(v || "any")}
                options={[
                  { value: "any", label: "任意（平台分配）" },
                  ...priceOps.map((op) => ({ value: op.name, label: `${op.name}  ${money(op.price)}` })),
                ]}
              />
            </div>
            <Button variant="primary" mode="filled" size="small" leftIcon={<PlayIcon className="size-4" />} isLoading={ordering} onClick={() => void doOrder()}>
              租号
            </Button>
            {operator !== "any" && (
              <span className="pb-1.5 text-paragraph-xs text-text-soft-400">
                已选：{operatorLabel(operator)}
              </span>
            )}
          </div>
          {orderError && (
            <div className="mt-3">
              <Alert status="error" title={orderError} />
            </div>
          )}
        </div>

        {/* ---- side info ---- */}
        <div className="flex flex-col gap-3">
          <div className={`${CARD} p-4`}>
            <CardHead title="使用提示" />
            <ul className="m-0 flex list-disc flex-col gap-1.5 pl-4 text-paragraph-xs text-text-sub-600">
              <li>下单后每 {pollSecs} 秒自动轮询一次。</li>
              <li>收到含 code / 验证码 关键词的短信会自动提取验证码（4-8 位）。</li>
              <li>号码过期或被平台取消的订单会显示「已过期」。</li>
              <li>用完请「完成」，不用请「取消」，否则持续计费。</li>
            </ul>
          </div>
          {profile && (
            <div className={`${CARD} p-4`}>
              <CardHead title="平台账号" />
              <dl className="m-0 flex flex-col gap-1.5 text-paragraph-xs">
                <div className="flex justify-between gap-2">
                  <dt className="shrink-0 text-text-soft-400">邮箱</dt>
                  <dd className="m-0 truncate text-text-sub-600">{profile.email || "\u2014"}</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt className="shrink-0 text-text-soft-400">评分</dt>
                  <dd className="m-0 text-text-sub-600">{typeof profile.rating === "number" ? profile.rating.toFixed(2) : "\u2014"}</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt className="shrink-0 text-text-soft-400">服务商</dt>
                  <dd className="m-0 text-text-sub-600">{profile.provider || "5sim"}</dd>
                </div>
              </dl>
            </div>
          )}
        </div>
      </div>

      {/* ---- orders table ---- */}
      <div className="overflow-hidden rounded-xl bg-bg-white-0 ring-1 ring-inset ring-stroke-soft-200 shadow-[var(--shadow-xs)]">
        <div className="flex items-center justify-between gap-3 border-b border-stroke-soft-200 px-4 py-3">
          <h3 className="m-0 text-label-sm text-text-strong-950">订单记录</h3>
          <span className="text-paragraph-xs text-text-soft-400">{orders.length} 条</span>
        </div>

        {loading ? (
          <div className="overflow-x-auto">
            {[0, 1, 2].map((i) => (
              <div key={i} className="sms-cols animate-pulse border-b border-stroke-soft-200 last:border-b-0">
                <div className="h-3.5 w-24 rounded-[4px] bg-bg-weak-50" />
                <div className="h-3.5 w-40 rounded-[4px] bg-bg-weak-50" />
                <div className="h-5 w-16 rounded-[6px] bg-bg-weak-50" />
                <div className="h-4 w-16 rounded-full bg-bg-weak-50" />
                <div className="h-3.5 w-10 rounded-[4px] bg-bg-weak-50" />
                <div className="h-3.5 w-20 rounded-[4px] bg-bg-weak-50" />
                <div className="ml-auto h-7 w-28 rounded-lg bg-bg-weak-50" />
              </div>
            ))}
          </div>
        ) : orders.length === 0 ? (
          <div className="flex flex-col items-center px-4 py-12 text-center">
            <span className="mb-3 grid size-12 place-items-center rounded-full bg-bg-weak-50 text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
              <NavSmsIcon className="size-6" />
            </span>
            <div className="text-label-sm text-text-sub-600">还没有接码订单</div>
            <div className="mt-1 text-paragraph-xs text-text-soft-400">
              {configured ? "选好国家和产品，点「租号」开始。" : "先配置 5sim API Key，再租号。"}
            </div>
            {!configured && (
              <div className="mt-4">
                <Button variant="primary" mode="filled" size="small" onClick={() => setSettingsOpen(true)}>
                  配置接码平台
                </Button>
              </div>
            )}
          </div>
        ) : (
          <div className="overflow-x-auto">
            <div className="sms-cols border-b border-stroke-soft-200 bg-bg-weak-50 text-subheading-2xs text-text-soft-400">
              <div>号码</div>
              <div>最新短信</div>
              <div>验证码</div>
              <div>状态</div>
              <div>价格</div>
              <div>时间</div>
              <div className="text-right">操作</div>
            </div>
            {orders.map((o) => {
              const sm = statusMeta(o.status);
              const code = latestCode(o);
              const last = o.sms.length > 0 ? o.sms[o.sms.length - 1] : null;
              const active = SMS_ACTIVE_STATUSES.includes(o.status);
              return (
                <div key={o.id} className="border-b border-stroke-soft-200 last:border-b-0">
                  <div className="sms-cols transition-colors hover:bg-bg-weak-50">
                    {/* 号码 + 国家 / 产品 */}
                    <div className="min-w-0">
                      <div className="flex items-center gap-1">
                        <span className="truncate font-mono text-label-xs text-text-strong-950">
                          {o.phone ? `+${o.phone}` : "\u2014"}
                        </span>
                        {o.phone && (
                          <button
                            className="shrink-0 cursor-pointer rounded-[4px] p-0.5 text-text-soft-400 transition-colors hover:bg-bg-soft-200 hover:text-text-strong-950"
                            title="复制号码"
                            onClick={() => void copyText(o.phone, "号码")}
                          >
                            <CopyIcon className="size-3" />
                          </button>
                        )}
                      </div>
                      <div className="mt-1 flex items-center gap-1.5 overflow-hidden">
                        <FlagChip slug={o.country} height={11} />
                        <span className="truncate text-[10.5px] text-text-soft-400">
                          {countryLabel(o.country)} · {productLabel(o.product)}
                          {o.operator && o.operator !== "any" ? ` · ${o.operator}` : ""}
                        </span>
                      </div>
                    </div>

                    {/* 最新短信 */}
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

                    {/* 验证码 */}
                    <div className="min-w-0">
                      {code ? (
                        <button
                          className="group inline-flex cursor-pointer items-center gap-1.5 rounded-[6px] bg-success-alpha-10 px-2 py-1 font-mono text-[13px] font-semibold text-success-base ring-1 ring-inset ring-success-alpha-24 transition-shadow hover:shadow-[var(--shadow-xs)]"
                          title="点击复制验证码"
                          onClick={() => void copyText(code, "验证码")}
                        >
                          {code}
                          <CopyIcon className="size-3.5 opacity-50 transition-opacity group-hover:opacity-100" />
                        </button>
                      ) : (
                        <span className="text-label-xs text-text-soft-400">\u2014</span>
                      )}
                    </div>

                    {/* 状态 */}
                    <div>
                      <span className={`inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[10.5px] ring-1 ring-inset ${sm.className}`}>
                        <span className="size-1.5 rounded-full bg-current opacity-70" />
                        {sm.label}
                      </span>
                    </div>

                    {/* 价格 */}
                    <div className="font-mono text-[11px] tabular-nums text-text-sub-600">{money(o.price)}</div>

                    {/* 时间 */}
                    <div className="text-[11px] tabular-nums text-text-sub-600">
                      <div className="truncate">{fmtTime(o.created_at)}</div>
                      <div className="truncate text-[10.5px] text-text-soft-400">
                        {active ? `exp ${fmtTime(o.expires_at)}` : ""}
                      </div>
                    </div>

                    {/* 操作 */}
                    <div className="flex items-center justify-end gap-1">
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
                            leftIcon={<CloseIcon />}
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
