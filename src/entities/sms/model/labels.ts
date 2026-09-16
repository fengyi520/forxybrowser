/// 接码中心展示名映射：5sim 的 slug（国家 / 产品 / 运营商）→ 中文或美化后的展示名。
///
/// 为什么用静态表而不是请求时翻译：
///   1. 订单历史（`SmsOrder.country` / `.product`）只落库 slug，展示中文不该依赖一次网络请求；
///   2. 国家接口失败时下拉框退化成自由输入，中文名依然能显示。
///
/// 国家名单对齐 https://5sim.net/v1/guest/countries（2026-09 抓取 153 条），
/// 另补了几个提供方偶发上下架的常见 slug。未知 slug 一律优雅降级
/// （回退英文名或 slug 本身），不会渲染成空白。

type Entry = readonly [zh: string, iso: string];

/// 原始映射表。导出是为了让调用方能自行构建完整国家选择器，
/// 也让 labels.test.ts 能校验「每条都有中文名 + 合法 ISO」这类不变量。
export const COUNTRY_TABLE: Record<string, Entry> = {
  afghanistan: ["阿富汗", "AF"],
  albania: ["阿尔巴尼亚", "AL"],
  algeria: ["阿尔及利亚", "DZ"],
  angola: ["安哥拉", "AO"],
  antiguaandbarbuda: ["安提瓜和巴布达", "AG"],
  argentina: ["阿根廷", "AR"],
  armenia: ["亚美尼亚", "AM"],
  aruba: ["阿鲁巴", "AW"],
  australia: ["澳大利亚", "AU"],
  austria: ["奥地利", "AT"],
  azerbaijan: ["阿塞拜疆", "AZ"],
  bahamas: ["巴哈马", "BS"],
  bahrain: ["巴林", "BH"],
  bangladesh: ["孟加拉国", "BD"],
  barbados: ["巴巴多斯", "BB"],
  belarus: ["白俄罗斯", "BY"],
  belgium: ["比利时", "BE"],
  belize: ["伯利兹", "BZ"],
  benin: ["贝宁", "BJ"],
  bhutane: ["不丹", "BT"],
  bih: ["波黑", "BA"],
  bolivia: ["玻利维亚", "BO"],
  botswana: ["博茨瓦纳", "BW"],
  brazil: ["巴西", "BR"],
  bulgaria: ["保加利亚", "BG"],
  burkinafaso: ["布基纳法索", "BF"],
  burundi: ["布隆迪", "BI"],
  cambodia: ["柬埔寨", "KH"],
  cameroon: ["喀麦隆", "CM"],
  canada: ["加拿大", "CA"],
  capeverde: ["佛得角", "CV"],
  centralafricanrepublic: ["中非", "CF"],
  chad: ["乍得", "TD"],
  chile: ["智利", "CL"],
  china: ["中国", "CN"],
  colombia: ["哥伦比亚", "CO"],
  comoros: ["科摩罗", "KM"],
  congo: ["刚果", "CG"],
  costarica: ["哥斯达黎加", "CR"],
  croatia: ["克罗地亚", "HR"],
  cyprus: ["塞浦路斯", "CY"],
  czech: ["捷克", "CZ"],
  denmark: ["丹麦", "DK"],
  djibouti: ["吉布提", "DJ"],
  dominicana: ["多米尼加", "DO"],
  easttimor: ["东帝汶", "TL"],
  ecuador: ["厄瓜多尔", "EC"],
  egypt: ["埃及", "EG"],
  england: ["英国", "GB"],
  equatorialguinea: ["赤道几内亚", "GQ"],
  estonia: ["爱沙尼亚", "EE"],
  ethiopia: ["埃塞俄比亚", "ET"],
  finland: ["芬兰", "FI"],
  france: ["法国", "FR"],
  frenchguiana: ["法属圭亚那", "GF"],
  gabon: ["加蓬", "GA"],
  gambia: ["冈比亚", "GM"],
  georgia: ["格鲁吉亚", "GE"],
  germany: ["德国", "DE"],
  ghana: ["加纳", "GH"],
  greece: ["希腊", "GR"],
  guadeloupe: ["瓜德罗普", "GP"],
  guatemala: ["危地马拉", "GT"],
  guinea: ["几内亚", "GN"],
  guineabissau: ["几内亚比绍", "GW"],
  guyana: ["圭亚那", "GY"],
  haiti: ["海地", "HT"],
  honduras: ["洪都拉斯", "HN"],
  hongkong: ["中国香港", "HK"],
  hungary: ["匈牙利", "HU"],
  india: ["印度", "IN"],
  indonesia: ["印度尼西亚", "ID"],
  ireland: ["爱尔兰", "IE"],
  israel: ["以色列", "IL"],
  italy: ["意大利", "IT"],
  ivorycoast: ["科特迪瓦", "CI"],
  jamaica: ["牙买加", "JM"],
  japan: ["日本", "JP"],
  jordan: ["约旦", "JO"],
  kazakhstan: ["哈萨克斯坦", "KZ"],
  kenya: ["肯尼亚", "KE"],
  korea: ["韩国", "KR"],
  kosovo: ["科索沃", "XK"],
  kuwait: ["科威特", "KW"],
  kyrgyzstan: ["吉尔吉斯斯坦", "KG"],
  laos: ["老挝", "LA"],
  latvia: ["拉脱维亚", "LV"],
  lesotho: ["莱索托", "LS"],
  liberia: ["利比里亚", "LR"],
  lithuania: ["立陶宛", "LT"],
  luxembourg: ["卢森堡", "LU"],
  macau: ["中国澳门", "MO"],
  madagascar: ["马达加斯加", "MG"],
  malawi: ["马拉维", "MW"],
  malaysia: ["马来西亚", "MY"],
  maldives: ["马尔代夫", "MV"],
  mali: ["马里", "ML"],
  mauritania: ["毛里塔尼亚", "MR"],
  mauritius: ["毛里求斯", "MU"],
  mexico: ["墨西哥", "MX"],
  moldova: ["摩尔多瓦", "MD"],
  mongolia: ["蒙古", "MN"],
  montenegro: ["黑山", "ME"],
  morocco: ["摩洛哥", "MA"],
  mozambique: ["莫桑比克", "MZ"],
  namibia: ["纳米比亚", "NA"],
  nepal: ["尼泊尔", "NP"],
  netherlands: ["荷兰", "NL"],
  newcaledonia: ["新喀里多尼亚", "NC"],
  nicaragua: ["尼加拉瓜", "NI"],
  niger: ["尼日尔", "NE"],
  nigeria: ["尼日利亚", "NG"],
  northmacedonia: ["北马其顿", "MK"],
  norway: ["挪威", "NO"],
  oman: ["阿曼", "OM"],
  pakistan: ["巴基斯坦", "PK"],
  panama: ["巴拿马", "PA"],
  papuanewguinea: ["巴布亚新几内亚", "PG"],
  paraguay: ["巴拉圭", "PY"],
  peru: ["秘鲁", "PE"],
  philippines: ["菲律宾", "PH"],
  poland: ["波兰", "PL"],
  portugal: ["葡萄牙", "PT"],
  puertorico: ["波多黎各", "PR"],
  reunion: ["留尼汪", "RE"],
  romania: ["罗马尼亚", "RO"],
  russia: ["俄罗斯", "RU"],
  rwanda: ["卢旺达", "RW"],
  saintkittsandnevis: ["圣基茨和尼维斯", "KN"],
  saintlucia: ["圣卢西亚", "LC"],
  saintvincentandgrenadines: ["圣文森特和格林纳丁斯", "VC"],
  salvador: ["萨尔瓦多", "SV"],
  samoa: ["萨摩亚", "WS"],
  saudiarabia: ["沙特阿拉伯", "SA"],
  senegal: ["塞内加尔", "SN"],
  serbia: ["塞尔维亚", "RS"],
  seychelles: ["塞舌尔", "SC"],
  sierraleone: ["塞拉利昂", "SL"],
  slovakia: ["斯洛伐克", "SK"],
  slovenia: ["斯洛文尼亚", "SI"],
  solomonislands: ["所罗门群岛", "SB"],
  southafrica: ["南非", "ZA"],
  southkorea: ["韩国", "KR"],
  spain: ["西班牙", "ES"],
  srilanka: ["斯里兰卡", "LK"],
  suriname: ["苏里南", "SR"],
  swaziland: ["斯威士兰", "SZ"],
  sweden: ["瑞典", "SE"],
  taiwan: ["中国台湾", "TW"],
  tajikistan: ["塔吉克斯坦", "TJ"],
  tanzania: ["坦桑尼亚", "TZ"],
  thailand: ["泰国", "TH"],
  tit: ["特立尼达和多巴哥", "TT"],
  togo: ["多哥", "TG"],
  tunisia: ["突尼斯", "TN"],
  turkey: ["土耳其", "TR"],
  turkmenistan: ["土库曼斯坦", "TM"],
  uganda: ["乌干达", "UG"],
  ukraine: ["乌克兰", "UA"],
  uruguay: ["乌拉圭", "UY"],
  usa: ["美国", "US"],
  uzbekistan: ["乌兹别克斯坦", "UZ"],
  venezuela: ["委内瑞拉", "VE"],
  vietnam: ["越南", "VN"],
  zambia: ["赞比亚", "ZM"],
};

/// 只给品牌大小写和中文语义明显更省的条目；其余按「首字母大写」处理。
const PRODUCT_TABLE: Record<string, string> = {
  any: "任意产品",
  other: "其他",
  instagram: "Instagram",
  telegram: "Telegram",
  whatsapp: "WhatsApp",
  tiktok: "TikTok",
  youtube: "YouTube",
  facebook: "Facebook",
  twitter: "Twitter",
  google: "Google",
  discord: "Discord",
  microsoft: "Microsoft",
  apple: "Apple",
  amazon: "Amazon",
  netflix: "Netflix",
  linkedin: "LinkedIn",
  snapchat: "Snapchat",
  viber: "Viber",
  signal: "Signal",
  line: "LINE",
  wechat: "WeChat",
  uber: "Uber",
  tinder: "Tinder",
};

/// 归一化 slug：去空白、转小写、去掉连字符/下划线/点，
/// 这样 `Antigua and Barbuda`、`south-korea`、`South Korea` 都能命中。
function normalize(slug: string): string {
  return slug.trim().toLowerCase().replace(/[\s\-_.]/g, "");
}

/// 中文国家名。未知返回空串，交给调用方决定回退策略。
export function countryZh(slug: string): string {
  return COUNTRY_TABLE[normalize(slug)]?.[0] ?? "";
}

/// ISO 3166-1 alpha-2（大写）。未知返回空串。
export function countryIso(slug: string): string {
  return COUNTRY_TABLE[normalize(slug)]?.[1] ?? "";
}

/// 展示用国家名：优先中文名，其次调用方给的英文名，最后回退原始 slug。
/// `fallback` 传提供方返回的 `name` 时，新上架的国家不会显示成空白。
export function countryLabel(slug: string, fallback?: string): string {
  return countryZh(slug) || (fallback ?? "").trim() || slug;
}

/// 展示用产品名：品牌按标准写法，其余首字母大写。
export function productLabel(slug: string): string {
  const k = slug.trim().toLowerCase();
  if (!k) return slug;
  return PRODUCT_TABLE[k] ?? k.charAt(0).toUpperCase() + k.slice(1);
}

/// 展示用运营商名：`any` 是 5sim 的「平台分配」哨兵值。
export function operatorLabel(slug: string): string {
  const k = slug.trim().toLowerCase();
  return !k || k === "any" ? "任意运营商" : slug;
}

/// 租号表单「产品名」的候选项，仅作输入补全用（产品名仍是自由文本）。
///
/// 注意：不要再拿 `guest/countries` 里的 `products` 当候选——那里返回的是
/// `virtual2` / `virtual21` / `virtual34` 这类**激活类型**，不是 instagram /
/// telegram 这类**服务名**，用它补全会把人带偏。
export const POPULAR_PRODUCTS = [
  "instagram",
  "telegram",
  "whatsapp",
  "tiktok",
  "facebook",
  "twitter",
  "discord",
  "google",
  "youtube",
  "uber",
  "amazon",
  "netflix",
  "microsoft",
  "apple",
  "linkedin",
  "snapchat",
  "viber",
  "signal",
  "line",
  "other",
];

