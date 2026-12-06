import { describe, expect, it } from "vitest";
import { mergeFresh, mergeOlder } from "./merge";

const row = (id: string) => ({ id });

describe("mergeOlder", () => {
  it("抓包列表（新→旧）：更早的一页接在尾部", () => {
    const rows = [row("c"), row("b")];
    expect(mergeOlder(rows, [row("a")], true).map((r) => r.id)).toEqual(["c", "b", "a"]);
  });

  it("帧列表（旧→新）：更早的一页接在头部", () => {
    const rows = [row("c"), row("d")];
    expect(mergeOlder(rows, [row("a"), row("b")], false).map((r) => r.id)).toEqual(["a", "b", "c", "d"]);
  });

  it("按 id 去重：边界记录被实时流推过一次也不重复", () => {
    const rows = [row("c"), row("b")];
    expect(mergeOlder(rows, [row("b"), row("a")], true).map((r) => r.id)).toEqual(["c", "b", "a"]);
  });

  it("整页都是已加载过的 → 原样返回（引用不变，避免无意义的重渲染）", () => {
    const rows = [row("c"), row("b")];
    expect(mergeOlder(rows, [row("c"), row("b")], true)).toBe(rows);
    expect(mergeOlder(rows, [], true)).toBe(rows);
  });
});

describe("mergeFresh", () => {
  const rec = (id: string, pending = false) => ({ id, pending, status: pending ? null : 200 });

  it("第一页里的新记录接在头部，旧记录保留（翻出来的更早几页不丢）", () => {
    const rows = [rec("c"), rec("b"), rec("a")];
    const out = mergeFresh(rows, [rec("e"), rec("d"), rec("c"), rec("b")], false);
    expect(out.rows.map((r) => r.id)).toEqual(["e", "d", "c", "b", "a"]);
    expect(out.discontinuous).toBe(false);
  });

  it("同 id 的记录原地替换：进行中 → 已结束，位置不变", () => {
    const rows = [rec("c", true), rec("b")];
    const out = mergeFresh(rows, [rec("c"), rec("b")], false);
    expect(out.rows.map((r) => r.id)).toEqual(["c", "b"]);
    expect(out.rows[0].pending).toBe(false);
    expect(out.rows[0].status).toBe(200);
  });

  it("挂在列表里、但已被挤出第一页的进行中记录 → unresolved", () => {
    const rows = [rec("c", true), rec("b"), rec("a")];
    const out = mergeFresh(rows, [rec("c2"), rec("c")], false);
    expect(out.rows.map((r) => r.id)).toEqual(["c2", "c", "b", "a"]);
    expect(out.unresolved).toEqual([]);
    const stale = mergeFresh(rows, [rec("c2")], false);
    expect(stale.unresolved.map((r) => r.id)).toEqual(["c"]);
  });

  it("满页的最旧一条不在列表里 → 中间缺了一段，要求整表重取", () => {
    const rows = [rec("c"), rec("b")];
    const page = Array.from({ length: 3 }, (_, i) => rec(`n${i}`));
    expect(mergeFresh(rows, page, true).discontinuous).toBe(true);
    // 不满页时最旧一条不在列表里是正常的（列表本来就是另一批）。
    expect(mergeFresh(rows, page, false).discontinuous).toBe(false);
    // 列表为空 = 第一次取，不算断档。
    expect(mergeFresh([], page, true).discontinuous).toBe(false);
  });

  it("没有任何变化时引用不变（避免无意义的重渲染）", () => {
    const rows = [rec("c"), rec("b")];
    expect(mergeFresh(rows, [rec("c"), rec("b")], false).rows).toBe(rows);
  });
});
