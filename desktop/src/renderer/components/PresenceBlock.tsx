import React, { useEffect, useState } from "react";
import { Users } from "lucide-react";
import type { MonitorSnapshot, ServerStatus } from "../../types";
import { useI18n } from "../i18n";
import { presenceView, STALE_AFTER_MS } from "./presenceModel";

interface Props { snapshot: MonitorSnapshot | null; status: ServerStatus }

const TRANSPORT_LABELS = { "legacy-sse": "SSE", "stateless-http": "HTTP" } as const;

/** R2c: who is connected now, apart from the history of recent clients (SPEC-012 FR-9). */
export const PresenceBlock: React.FC<Props> = ({ snapshot, status }) => {
  const { t, locale } = useI18n();
  const [now, setNow] = useState(() => Date.now());
  // Not a clock of who is online: it only notices that the snapshots stopped coming.
  useEffect(() => {
    setNow(Date.now());
    if (!snapshot) return;
    const timer = setTimeout(() => setNow(Date.now()), STALE_AFTER_MS + 100);
    return () => clearTimeout(timer);
  }, [snapshot]);

  const view = presenceView({ snapshot, monitoring: true, running: status.state === "running", now });
  const time = (value: number) => new Date(value).toLocaleTimeString(locale);
  const note = view.kind === "off" ? t("presence.off") : view.kind === "stopped" ? t("presence.stopped") : view.kind === "noData" ? t("presence.noData") : null;
  return (
    <div className="presence-block">
      <div className="clients-heading">
        <span><Users size={14}/> {t("presence.title")}</span>
        <span className="presence-summary">
          <span>{t("presence.server", { state: t(`state.${status.state}`) })}</span>
          <span>{t("presence.channel", { state: t(`presence.channel.${status.tunnelState}`) })}</span>
        </span>
      </div>
      <div className="client-list">
        {note !== null && <div className="client-empty"><strong>{note}</strong>{view.kind === "noData" && <> · {t("presence.noDataHint")}</>}</div>}
        {view.kind === "rows" && !view.lines.length && <div className="client-empty">{t("presence.empty")}</div>}
        {view.kind === "rows" && view.lines.map(line => (
          <div className="client-row" key={line.key}>
            <span className="presence-status" data-status={line.status}>
              <span aria-hidden="true">{line.mark}</span>
              {t(line.statusKey, { time: line.lastSeen === null ? "" : time(line.lastSeen) })}
            </span>
            <span className="client-name"><strong className="client-title">{line.name ?? t("presence.unknown")}</strong></span>
            <span className="presence-transport">{TRANSPORT_LABELS[line.transport]}</span>
            {line.transport === "legacy-sse" && <span className="client-count">{t("presence.sessions", { count: line.sessions })}</span>}
            <span className="client-count">{t("monitor.requests", { count: line.requests })}</span>
            {line.lastSeen !== null && line.status !== "seen" && <time dateTime={new Date(line.lastSeen).toISOString()}>{t("presence.lastSeen", { time: time(line.lastSeen) })}</time>}
          </div>
        ))}
      </div>
    </div>
  );
};
