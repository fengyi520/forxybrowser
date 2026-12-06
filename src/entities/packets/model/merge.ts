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

/// 定时刷新（没有实时流时的 3 秒轮询）的合并：把服务器第一页写回已加载的行。
///
/// - 已在列表里的：**原地替换** —— 「进行中」的请求这时可能已经结束，同一条记录
///   （同 id）的内容变了，位置不变；
/// - 不在列表里的：是比列表还新的记录，接在头部（列表是新→旧）；
/// - 比「第一页」更早的那些行（「加载更早」翻出来的）：第一页里没有它们，原样
///   保留。以前的定时刷新是整表换成第一页，每 3 秒就把翻页结果丢一次。
///
/// 返回值里的 `unresolved` 是「列表里还挂着『进行中』、但第一页里已经找不到」
/// 的行：它后面来了太多新记录，把它挤出了第一页 —— 真实状态只能逐条去问。
/// `discontinuous` 表示第一页（满页）最旧的那条不在列表里：中间缺了一大段，
/// 拼不起来，调用方应该整表重取。
function sameRow<T extends object>(a: T, b: T): boolean {
  const ka = Object.keys(a);
  const kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  for (const k of ka) if ((a as Record<string, unknown>)[k] !== (b as Record<string, unknown>)[k]) return false;
  return true;
}

export function mergeFresh<T extends { id: string; pending?: boolean }>(
  rows: T[],
  fresh: T[],
  fullPage: boolean,
): { rows: T[]; unresolved: T[]; discontinuous: boolean } {
  if (fresh.length === 0) return { rows, unresolved: rows.filter((r) => r.pending), discontinuous: false };
  const rowIds = new Set(rows.map((r) => r.id));
  if (rows.length > 0 && fullPage && !rowIds.has(fresh[fresh.length - 1].id)) {
    return { rows, unresolved: [], discontinuous: true };
  }
  const incoming = new Map(fresh.map((r) => [r.id, r] as const));
  let changed = false;
  const merged = rows.map((r) => {
    const next = incoming.get(r.id);
    // 内容没变就保留原对象：整表引用才可能不变，列表不用重渲染。
    if (!next || sameRow(r, next)) return r;
    changed = true;
    return next;
  });
  const added = fresh.filter((r) => !rowIds.has(r.id));
  const matched = new Set(fresh.map((r) => r.id));
  const unresolved = merged.filter((r) => r.pending && !matched.has(r.id));
  if (!changed && added.length === 0) return { rows, unresolved, discontinuous: false };
  return { rows: added.length > 0 ? [...added, ...merged] : merged, unresolved, discontinuous: false };
}
