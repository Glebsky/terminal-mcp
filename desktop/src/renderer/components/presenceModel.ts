// R2c, the screen's side (SPEC-012 FR-9): turns a monitor snapshot into the "who is connected" block.
// No JSX and no clock of its own, so that tests/shell/presence.test.mjs can load it as it is. A status
// comes only from what the server observed; where the server said nothing the answer is "no data",
// never a guess and never the last known state.
import type { MonitorSnapshot } from "../../types";

/** Snapshots come once a second. After this long without one, what they said is no longer shown. */
export const STALE_AFTER_MS = 3000;

export type PresenceStatus = "connected" | "requesting" | "seen" | "disconnected";
export type PresenceTransport = "legacy-sse" | "stateless-http";

export interface PresenceLine {
  /** Tells the lines apart for React; two rows of one name are two lines. */
  key: string;
  /** The display name of a known client, or null for an unidentified one. */
  name: string | null;
  transport: PresenceTransport;
  status: PresenceStatus;
  statusKey: `presence.status.${PresenceStatus}`;
  /** Shown beside the text of the status, so that the status never rests on colour alone. */
  mark: string;
  /** Long-lived sessions open now, apart from the number of requests. */
  sessions: number;
  requests: number;
  /** Unix epoch ms of the last confirmed contact. */
  lastSeen: number | null;
}

export type PresenceView =
  | { kind: "off" }
  | { kind: "stopped" }
  | { kind: "noData" }
  | { kind: "rows"; lines: PresenceLine[] };

// What is alive now comes first, history after it.
const ORDER: PresenceStatus[] = ["connected", "requesting", "seen", "disconnected"];
const MARKS: Record<PresenceStatus, string> = { connected: "●", requesting: "◐", seen: "○", disconnected: "✕" };
const TRANSPORTS: PresenceTransport[] = ["legacy-sse", "stateless-http"];

/** Every text the block shows; the test checks each of them in all three dictionaries. */
export const PRESENCE_KEYS = [
  "presence.title", "presence.server", "presence.channel",
  "presence.channel.disabled", "presence.channel.starting", "presence.channel.connected", "presence.channel.unverified", "presence.channel.error",
  "presence.status.connected", "presence.status.requesting", "presence.status.seen", "presence.status.disconnected",
  "presence.unknown", "presence.sessions", "presence.lastSeen",
  "presence.noData", "presence.noDataHint", "presence.off", "presence.stopped", "presence.empty",
] as const;

const count = (value: unknown): number => (typeof value === "number" && Number.isFinite(value) && value >= 0 ? Math.floor(value) : 0);

function line(row: unknown, index: number): PresenceLine | null {
  if (!row || typeof row !== "object") return null;
  const { name, transport, state, sessions, requests, lastSeen } = row as Record<string, unknown>;
  const status = ORDER.find((known) => known === state);
  const carrier = TRANSPORTS.find((known) => known === transport);
  if (!status || !carrier) return null;
  return {
    key: `${index}:${carrier}`,
    name: typeof name === "string" && name ? name : null,
    transport: carrier,
    status,
    statusKey: `presence.status.${status}`,
    mark: MARKS[status],
    sessions: count(sessions),
    requests: count(requests),
    lastSeen: typeof lastSeen === "number" && Number.isFinite(lastSeen) ? lastSeen : null,
  };
}

export function presenceView(input: { snapshot: MonitorSnapshot | null; monitoring: boolean; running: boolean; now: number }): PresenceView {
  const { snapshot, monitoring, running, now } = input;
  if (!monitoring) return { kind: "off" };
  if (!running) return { kind: "stopped" };
  if (!snapshot || now - snapshot.sampledAt > STALE_AFTER_MS) return { kind: "noData" };
  // The TS server sends no presence: that is "no data", not "nobody".
  if (!Array.isArray(snapshot.presence)) return { kind: "noData" };
  const lines = snapshot.presence.map(line).filter((found): found is PresenceLine => found !== null);
  lines.sort((a, b) => ORDER.indexOf(a.status) - ORDER.indexOf(b.status));
  return { kind: "rows", lines };
}
