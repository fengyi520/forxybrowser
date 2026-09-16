import { describe, expect, it } from "vitest";
import { mergeOlder } from "./merge";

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
