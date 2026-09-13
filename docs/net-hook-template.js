/**
 * forxybrowser 网络请求/响应改写 hook（方案A：页面 JS 层）
 * =========================================================
 * 用途：通过 agent 工具 inject_init_script 注入到 profile，在每个文档
 *       （含导航/刷新/新标签）自动生效，用来：
 *       - 改写请求头 / 请求体（fetch、XHR 双通道）
 *       - 改写响应体（读真实响应后替换）
 *       - 直接 mock 响应（不打网络）
 * 用法：复制本文件整体作为 inject_init_script 的 source 参数注入，
 *       在下方 DEFAULT_RULES 中配置规则。
 *
 * 规则字段：
 *   {
 *     id: 'r1',                    // 必填，唯一
 *     method: 'POST',              // 可选，不填=匹配所有方法
 *     urlPart: '/api/',            // 必填，URL 子串；支持 * 通配
 *     request: {
 *       headers: {'X-Fx': '1'},    // 可选：改写请求头
 *       body: 'a=1',               // 可选：用字符串替换请求体
 *       bodyFn: (body, url) => body// 可选：函数改写请求体（返回新 body）
 *     },
 *     response: {
 *       // --- mock 模式（不打网络，直接返回假响应）---
 *       mock: { "ok": true, "data": [1,2,3] },   // 可选：对象/字符串
 *       mockFn: () => ({ ok: true }),            // 可选：函数生成
 *       status: 200,                             // mock 状态码，默认 200
 *       headers: { 'Content-Type': 'application/json' }, // mock 响应头
 *       // --- 改写真实响应模式 ---
 *       body: '{"x":1}',                          // 可选：字符串整体替换响应体
 *       bodyFn: (text, status, url) => text,      // 可选：函数改写（解析 JSON 再改）
 *       contentType: 'application/json'           // 改写后强制 Content-Type
 *     }
 *   }
 *
 * 运行时：
 *   window.__fxNet.addRule(r) / removeRule(id) / rules / hits / clearHits()
 *   （addRule 仅当前文档有效；reload 后规则回到 DEFAULT_RULES）
 */

(() => {
  if (window.__fxNet) return; // 已在本文档安装过

  /* ======= agent 在此配置你的规则 ======= */
  const DEFAULT_RULES = [
    // 示例：把 /api/user 的响应 name 改成 injected
    // {
    //   id: 'user-fake',
    //   urlPart: '/api/user',
    //   response: {
    //     bodyFn: (text) => {
    //       try {
    //         const j = JSON.parse(text);
    //         j.name = 'injected';
    //         return JSON.stringify(j);
    //       } catch (e) { return text; }
    //     }
    //   }
    // },
    // 示例：直接 mock /api/status
    // {
    //   id: 'status-mock',
    //   urlPart: '/api/status',
    //   response: { mock: { state: 'ok', ts: 0 } }
    // }
  ];
  /* ==================================== */

  const R = {
    version: 1,
    rules: [],
    hits: [],
    config: { maxHits: 200, log: true },
    addRule(r) {
      if (!r || !r.id || !r.urlPart) throw new Error('rule needs id + urlPart');
      this.removeRule(r.id);
      this.rules.push(r);
      return this.rules.length;
    },
    removeRule(id) {
      this.rules = this.rules.filter(r => r.id !== id);
      return this.rules.length;
    },
    clearHits() { this.hits = []; },
  };
  R.rules = DEFAULT_RULES.map(r => Object.assign({}, r));
  window.__fxNet = R;

  const esc = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  function matchUrl(pattern, url) {
    if (!pattern) return true;
    if (String(pattern).indexOf('*') >= 0) {
      const re = new RegExp('^' + String(pattern).split('*').map(esc).join('.*') + '$');
      return re.test(url);
    }
    return url.indexOf(pattern) >= 0;
  }
  function findRule(url, method) {
    const m = (method || 'GET').toUpperCase();
    for (const r of R.rules) {
      if (r.method && r.method.toUpperCase() !== m) continue;
      if (matchUrl(r.urlPart, url)) return r;
    }
    return null;
  }
  function hit(r, url, kind) {
    R.hits.unshift({ id: r.id, ts: Date.now(), url, kind });
    if (R.hits.length > R.config.maxHits) R.hits.length = R.config.maxHits;
  }
  function applyRequestHeaders(req, rule, set) {
    if (!rule || !rule.request || !rule.request.headers) return;
    for (const k in rule.request.headers) {
      try { set(k, rule.request.headers[k]); } catch (e) {}
    }
  }
  function applyRequestBody(body, rule, url) {
    if (!rule || !rule.request) return body;
    if (typeof rule.request.bodyFn === 'function') return rule.request.bodyFn(body, url);
    if (typeof rule.request.body === 'string') return rule.request.body;
    return body;
  }
  function buildMock(rule, url) {
    let payload = null;
    if (typeof rule.response.mockFn === 'function') payload = rule.response.mockFn(url);
    else payload = rule.response.mock;
    const text = typeof payload === 'string' ? payload : JSON.stringify(payload);
    return { text, status: rule.response.status || 200 };
  }
  function transformRealBody(text, rule, status, url) {
    if (!rule.response) return text;
    if (typeof rule.response.bodyFn === 'function') return rule.response.bodyFn(text, status, url);
    if (typeof rule.response.body === 'string') return rule.response.body;
    return text;
  }

  /* ---------- fetch 通道 ---------- */
  const origFetch = window.fetch;
  if (origFetch && !window.__fxNetOrigFetch) {
    window.__fxNetOrigFetch = origFetch;
    window.fetch = async function (input, init) {
      init = init || {};
      let url;
      if (typeof input === 'string') url = input;
      else if (input && input.url) url = input.url;
      else url = String(input);
      const method = (init.method || (input && input.method) || 'GET');
      const rule = findRule(url, method);

      if (rule) {
        hit(rule, url, 'fetch-request');
        // 统一构造 Headers：input 可能是 Request 对象
        const h = new Headers(init.headers || (input && input.headers) || {});
        applyRequestHeaders(h, rule, (k, v) => h.set(k, v));
        init.headers = h;
        if (rule.request) {
          if (rule.request.bodyFn !== undefined || rule.request.body !== undefined) {
            init.body = applyRequestBody(init.body !== undefined ? init.body : (input && input.body), rule, url);
          }
        }
        // mock：直接返回假响应
        if (rule.response && (rule.response.mock !== undefined || rule.response.mockFn)) {
          hit(rule, url, 'fetch-mock');
          const mk = buildMock(rule, url);
          const mh = new Headers(rule.response.headers || { 'Content-Type': 'application/json' });
          return new Response(mk.text, { status: mk.status, headers: mh });
        }
      }

      let res;
      try {
        res = await window.__fxNetOrigFetch.call(this, input, init);
      } catch (e) {
        throw e;
      }
      if (rule && rule.response && (rule.response.bodyFn || rule.response.body !== undefined)) {
        hit(rule, url, 'fetch-response');
        const text = await res.clone().text();
        const out = transformRealBody(text, rule, res.status, url);
        if (out !== text) {
          const nh = new Headers(res.headers);
          if (rule.response.contentType) nh.set('Content-Type', rule.response.contentType);
          return new Response(out, { status: res.status, statusText: res.statusText, headers: nh });
        }
      }
      return res;
    };
  }

  /* ---------- XHR 通道 ---------- */
  const XHR = XMLHttpRequest;
  if (XHR && !window.__fxNetOrigOpen) {
    window.__fxNetOrigOpen = XHR.prototype.open;
    window.__fxNetOrigSend = XHR.prototype.send;
    XHR.prototype.open = function (method, url) {
      this.__fx = { method: String(method || 'GET'), url: String(url) };
      return window.__fxNetOrigOpen.apply(this, arguments);
    };
    XHR.prototype.send = function (body) {
      const meta = this.__fx || null;
      let rule = null;
      if (meta) {
        rule = findRule(meta.url, meta.method);
        if (rule) {
          hit(rule, meta.url, 'xhr-request');
          applyRequestHeaders(this, rule, (k, v) => { try { this.setRequestHeader(k, v); } catch (e) {} });
          if (rule.request && (rule.request.bodyFn !== undefined || rule.request.body !== undefined)) {
            body = applyRequestBody(body, rule, meta.url);
          }
          if (rule.response && (rule.response.mock !== undefined || rule.response.mockFn)) {
            hit(rule, meta.url, 'xhr-mock');
            const mk = buildMock(rule, meta.url);
            const status = mk.status;
            const text = mk.text;
            try {
              Object.defineProperty(this, 'status', { configurable: true, get: () => status });
              Object.defineProperty(this, 'statusText', { configurable: true, get: () => 'OK' });
              Object.defineProperty(this, 'readyState', { configurable: true, get: () => 4 });
              Object.defineProperty(this, 'responseText', { configurable: true, get: () => text });
              Object.defineProperty(this, 'response', { configurable: true, get: () => {
                try { return JSON.parse(text); } catch (e) { return text; }
              }});
              Object.defineProperty(this, 'getResponseHeader', {
                configurable: true, value: (n) => {
                  const hh = rule.response.headers || { 'Content-Type': 'application/json' };
                  const nn = String(n).toLowerCase();
                  for (const k in hh) if (k.toLowerCase() === nn) return hh[k];
                  return null;
                }
              });
              Object.defineProperty(this, 'getAllResponseHeaders', {
                configurable: true, value: () => {
                  const hh = rule.response.headers || { 'Content-Type': 'application/json' };
                  return Object.keys(hh).map(k => k + ': ' + hh[k]).join('\\r\\n');
                }
              });
            } catch (e) {}
            const self = this;
            setTimeout(() => {
              self.dispatchEvent(new Event('readystatechange'));
              if (typeof self.onreadystatechange === 'function') self.onreadystatechange();
              self.dispatchEvent(new Event('load'));
              if (typeof self.onload === 'function') self.onload();
              self.dispatchEvent(new Event('loadend'));
            }, 0);
            return;
          }
        }
      }
      return window.__fxNetOrigSend.apply(this, arguments);
    };
  }
})();
