import { describe, expect, it } from "vitest";
import {
  COUNTRY_TABLE,
  countryIso,
  countryLabel,
  countryZh,
  operatorLabel,
  productLabel,
} from "./labels";

describe("接码中心展示名映射", () => {
  it("映射表本身是干净的：中文名非空、ISO 合法、归一化后不撞键", () => {
    const keys = new Set<string>();
    for (const [slug, [zh, iso]] of Object.entries(COUNTRY_TABLE)) {
      expect(zh.trim(), `${slug} 缺中文名`).not.toBe("");
      expect(iso, `${slug} 的 ISO 不合法`).toMatch(/^[A-Z]{2}$/);
      const normalized = slug.toLowerCase().replace(/[\s\-_.]/g, "");
      expect(keys.has(normalized), `${slug} 归一化后与已有键冲突`).toBe(false);
      keys.add(normalized);
    }
    expect(keys.size).toBeGreaterThan(150);
  });

  it("常见国家译成中文", () => {
    expect(countryLabel("russia")).toBe("俄罗斯");
    expect(countryLabel("england")).toBe("英国");
    expect(countryLabel("usa")).toBe("美国");
    expect(countryLabel("czech")).toBe("捷克");
    expect(countryLabel("bih")).toBe("波黑");
  });

  it("港澳台按国名规范输出", () => {
    expect(countryLabel("hongkong")).toBe("中国香港");
    expect(countryLabel("macau")).toBe("中国澳门");
    expect(countryLabel("taiwan")).toBe("中国台湾");
  });

  it("slug 大小写 / 空格 / 连字符都能命中", () => {
    expect(countryLabel("Hong Kong")).toBe("中国香港");
    expect(countryLabel("south-korea")).toBe("韩国");
    expect(countryLabel("  RUSSIA  ")).toBe("俄罗斯");
  });

  it("未知 slug 依次回退到英文名、再回退到 slug 本身", () => {
    expect(countryLabel("atlantis", "Atlantis")).toBe("Atlantis");
    expect(countryLabel("atlantis")).toBe("atlantis");
    expect(countryZh("atlantis")).toBe("");
    expect(countryIso("atlantis")).toBe("");
  });

  it("ISO 代码大写输出，供国旗组件使用", () => {
    expect(countryIso("usa")).toBe("US");
    expect(countryIso("hongkong")).toBe("HK");
    expect(countryIso("england")).toBe("GB");
  });

  it("产品名走品牌写法，其余首字母大写", () => {
    expect(productLabel("tiktok")).toBe("TikTok");
    expect(productLabel("whatsapp")).toBe("WhatsApp");
    expect(productLabel("instagram")).toBe("Instagram");
    // 5sim 的 virtualNN 是激活类型，不做特判，只做首字母大写
    expect(productLabel("virtual21")).toBe("Virtual21");
    expect(productLabel("")).toBe("");
  });

  it("运营商 any 是平台分配哨兵值", () => {
    expect(operatorLabel("any")).toBe("任意运营商");
    expect(operatorLabel("")).toBe("任意运营商");
    expect(operatorLabel("beeline")).toBe("beeline");
  });
});
