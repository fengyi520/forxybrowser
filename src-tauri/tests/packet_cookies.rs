//! Cookie 导出的纯逻辑：域名后缀匹配、Cookie 头分组去重。
//!
//! 「按抓包域名导 Cookie」最容易出错的不是写文件，是**筛错范围**：Cookie 域
//! `.example.com` 必须覆盖 `api.example.com` 的请求，否则用户看到的是「抓到了
//! 20 个站点，只导出了 2 个 Cookie」。这里把那条规则钉死。

use forxybrowser_lib::cookies::Cookie;
use forxybrowser_lib::packet_cookies::{cookie_matches, header_text};

fn c(domain: &str, name: &str, value: &str, path: &str) -> Cookie {
    Cookie {
        domain: domain.to_string(),
        name: name.to_string(),
        value: value.to_string(),
        path: path.to_string(),
        expires: None,
        secure: false,
        http_only: false,
        same_site: None,
    }
}

#[test]
fn domain_suffix_covers_subdomains_but_not_lookalikes() {
    let hosts = vec!["api.example.com".to_string(), "other.org".to_string()];

    // 父域 Cookie 覆盖子域请求（这是「按域名导 Cookie」能不能用的关键）。
    assert!(cookie_matches(&c(".example.com", "sid", "1", "/"), &hosts));
    assert!(cookie_matches(&c("example.com", "sid", "1", "/"), &hosts));
    assert!(cookie_matches(&c(".api.example.com", "sid", "1", "/"), &hosts));
    assert!(cookie_matches(&c("other.org", "sid", "1", "/"), &hosts));

    // 后缀必须落在点边界上：`notexample.com` 不是 `example.com` 的子域。
    assert!(!cookie_matches(&c(".notexample.com", "sid", "1", "/"), &hosts));
    assert!(!cookie_matches(&c("example.co", "sid", "1", "/"), &hosts));
    // 空域名的记录直接丢掉，不参与匹配。
    assert!(!cookie_matches(&c("", "sid", "1", "/"), &hosts));
}

#[test]
fn header_groups_by_domain_and_keeps_one_value_per_name() {
    let list = vec![
        c(".example.com", "sid", "root", "/"),
        c(".example.com", "sid", "scoped", "/app"),
        c(".example.com", "theme", "dark", "/"),
        c("other.org", "sid", "o", "/"),
    ];
    let text = header_text(&list);

    // 每个域名一个 Cookie 头。
    assert_eq!(text.matches("Cookie: ").count(), 2, "{text}");
    // 同名只留一个，且是 path 更长的那个（浏览器发送时也是这个优先级）。
    assert!(text.contains("Cookie: sid=scoped; theme=dark"), "{text}");
    assert!(!text.contains("sid=root"), "{text}");
    assert!(text.contains("Cookie: sid=o"), "{text}");
    // 域名带注释行，方便人看。
    assert!(text.contains("# .example.com"), "{text}");
}
