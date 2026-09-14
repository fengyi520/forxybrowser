import Badge from "../../../shared/ui/Badge";
import type { ProxyEntry, ProxyTestSnapshot } from "../model/types";

export function ProxyTestResult({ snap, kind, busy }: {
  snap?: ProxyTestSnapshot;
  kind: ProxyEntry["kind"];
  busy: boolean;
}) {
  if (busy) return <span className="text-paragraph-xs text-text-soft-400">testing…</span>;
  if (!snap) return <span className="text-paragraph-xs text-text-soft-400">not tested</span>;

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      <Badge
        color={snap.tcp_ms != null ? "success" : "error"}
        variant='filled'
        size="small"
        dot
        title={snap.tcp_ms != null ? `TCP ${snap.tcp_ms} ms` : "TCP failed"}
      >
        {snap.tcp_ms != null ? "Active" : "Failed"}
      </Badge>
      {/* UDP pill: clickable to docs explaining what the presence/absence of
          UDP means for QUIC + WebRTC. HTTP proxies never have UDP, but the
          badge still tells the user why QUIC will be force-disabled at launch. */}
      {snap.udp_ms != null && kind === "socks5" && (
        <Badge
          color="primary"
          variant="filled"
          size="small"
          title={`UDP relay works (${snap.udp_ms} ms) — QUIC enabled at launch.`}
        >UDP</Badge>
      )}
      {snap.udp_ms == null && (
        <Badge
          color="error"
          variant="filled"
          size="small"
          className="status-pill-no-udp relative"
          title="No UDP support — QUIC/HTTP-3 disabled at launch."
        >UDP</Badge>
      )}

      {/* IP purity / fraud risk (F2: 代理质量体检) — fed by ipwho.is security
          block and optionally IPQualityScore when a key is set in Settings. */}
      {snap.risk && snap.risk !== "unknown" && snap.risk !== "" && (
        <Badge
          color={snap.risk === "high" ? "error" : snap.risk === "medium" ? "warning" : "success"}
          variant="filled"
          size="small"
          title={`IP 风险等级: ${snap.risk}`}
        >
          Risk {snap.risk}
        </Badge>
      )}
      {snap.fraud_score != null && (
        <Badge
          color={snap.fraud_score >= 75 ? "error" : snap.fraud_score >= 40 ? "warning" : "success"}
          variant="light"
          size="small"
          title={`欺诈分 0-100（IPQualityScore）: ${snap.fraud_score}`}
        >
          Fraud {snap.fraud_score}
        </Badge>
      )}
      {snap.is_vpn === true && (
        <Badge color="warning" variant="light" size="small" title="被标记为 VPN/代理">VPN</Badge>
      )}
      {snap.is_tor === true && (
        <Badge color="error" variant="light" size="small" title="被标记为 TOR 出口">TOR</Badge>
      )}
      {snap.is_hosting === true && (
        <Badge color="warning" variant="light" size="small" title="数据中心/托管 IP">Hosting</Badge>
      )}
      {snap.proxy_type && (
        <Badge color="information" variant="light" size="small" title={`代理类型: ${snap.proxy_type}`}>
          {snap.proxy_type}
        </Badge>
      )}
      {snap.tcp_ms != null && snap.ip && (
        <span
          className="mono max-w-[15ch] overflow-hidden text-ellipsis whitespace-nowrap rounded-4 bg-primary-alpha-10 px-1.5 py-px text-[11.5px] text-primary-base"
          title={snap.isp}
        >
          {snap.ip}
        </span>
      )}
    </div>
  );
}
