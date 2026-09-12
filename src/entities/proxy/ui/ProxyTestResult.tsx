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
