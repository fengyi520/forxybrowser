/// 分页合并：把「更早的一页」拼进已加载的行里。
///
/// 两个调用方的展示方向是相反的：
/// - 抓包列表是**新→旧**，更早的页接在**尾部**（`append = true`）；
/// - WS 帧是**旧→新**，更早的页接在**头部**（`append = false`）。
///
/// 两边都必须按 `id` 去重：游标是"上一页最旧那条的 seq"，而在翻页期间实时流
/// 可能刚好把边界那条推进来过一次，直接拼接会出现重复键（React 也会报 key 冲突）。
export function mergeOlder<T extends { id: string }>(rows: T[], older: T[], append: boolean): T[] {
  if (older.length === 0) return rows;
  const seen = new Set(rows.map((r) => r.id));
  const fresh = older.filter((r) => !seen.has(r.id));
  if (fresh.length === 0) return rows;
  return append ? [...rows, ...fresh] : [...fresh, ...rows];
}
