import { describe, expect, it } from "vitest";
import { parseSearch, queryToSearch, removeSearchChip, removeSearchField, searchFields } from "./search";

describe("packet console search", () => {
  it("separates resource type, MIME, and targeted payload fields", () => {
    const { query, warnings } = parseSearch('type:XHR mime:json url:*/api/* request:"hello world" response:success header:Authorization body:needle');
    expect(query).toEqual({ type: "XHR", mime: "json", url: "*/api/*", request_body: "hello world", response_body: "success", header: "Authorization", body: "needle" });
    expect(warnings).toEqual([]);
  });
  it("keeps unknown, invalid and incomplete conditions searchable", () => {
    const result = parseSearch("status:banana larger-than:1.2.3mb slower-than:-1s foo:bar domain:");
    expect(result.query.q).toBe("status:banana larger-than:1.2.3mb slower-than:-1s foo:bar domain:");
    expect(result.query.min_size).toBeUndefined();
    expect(result.warnings).toHaveLength(4);
    expect(result.active).toBe(true);
  });
  it("validates and normalizes units and status", () => {
    expect(parseSearch("status:4XX method:post larger-than:1.5kb slower-than:.5s").query)
      .toEqual({ status: "4xx", method: "POST", min_size: 1536, slower_than: 500 });
    expect(parseSearch("larger-than:1gb slower-than:1day").query.q).toBe("larger-than:1gb slower-than:1day");
  });
  it("handles apostrophes and escaped quotes without losing text", () => {
    expect(parseSearch("don't token").query.q).toBe("don't token");
    expect(parseSearch('request:"say \\"hello\\""').query.request_body).toBe('say "hello"');
    const result = parseSearch('request:"hello world');
    expect(result.query.request_body).toBe("hello world");
    expect(result.warnings.length).toBe(1);
  });
  it("shows and removes plain keyword chips and individual quoted fields", () => {
    const input = 'login request:"hello world" status:500';
    const parsed = parseSearch(input);
    expect(parsed.chips).toHaveLength(3);
    expect(removeSearchChip(input, parsed.chips[1])).toBe("login status:500");
  });
  it("keeps colon-containing full-text keywords literal when restoring views", () => {
    const query = { q: "status:404 don't", method: "POST" };
    expect(parseSearch(queryToSearch(query)).query).toEqual(query);
  });
  it("restores every saved field without converting resource type to MIME", () => {
    const query = { q: "login token", url: "*/api/*", type: "XHR", mime: "json", status: ">=400", domain: "example.com", method: "POST", request_body: 'say "hello"', response_body: "hello world", body: "needle", header: "content-type", min_size: 2048, slower_than: 1000 };
    expect(parseSearch(queryToSearch(query)).query).toEqual(query);
  });
});

describe("removeSearchField / searchFields", () => {
  it("只摘掉指定字段，其余词和顺序不变", () => {
    expect(removeSearchField("api.com status:404 method:POST", "status")).toBe("api.com method:POST");
    expect(removeSearchField("status:404 api.com status:5xx", "status")).toBe("api.com");
    expect(removeSearchField("api.com", "status")).toBe("api.com");
  });

  it("带引号的值不是字段条件，不会被误摘", () => {
    expect(removeSearchField('"status:404" method:POST', "status")).toBe('"status:404" method:POST');
  });

  it("searchFields 列出搜索框写了哪些字段", () => {
    expect([...searchFields("api.com status:404 method:POST")].sort()).toEqual(["method", "status"]);
    expect(searchFields("api.com").size).toBe(0);
  });
});
