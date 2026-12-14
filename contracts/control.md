# Desktop ↔ server control protocol (SPEC-009)

This is a private, local parent/child pipe, **not** MCP's stdio transport and not an HTTP endpoint. The MCP client is unchanged. The launcher supplies `MCP_CONTROL=stdio` and owns the child's stdin, stdout and stderr. Node IPC is not required. Existing parents that fork a Node server with IPC still receive the same event objects; with both channels attached the same event is sent to both. The desktop uses only stdio, so it never counts an event twice.

## Framing

UTF-8, one compact JSON object per line; LF or CRLF. The parent sends **bare JSON lines** on stdin. The child prefixes event lines on stdout with the six literal characters `[CTL] ` (including the space). Other stdout lines remain logs; `[AUDIT]` lines keep their existing format. Stderr is diagnostic text only. Pipe chunks, UTF-8 characters and lines need not have the same boundaries. Flush ready/error events before returning/exiting. Never send credentials, auth headers, file contents or command bodies in an event; the one exception is the masked, bounded `summary` of `approval:request` (SPEC-013), because the owner has to see what they allow. The TS producer also redacts known credential values before either delivery.

The receiver ignores unknown event types and non-JSON control lines rather than displaying their payload as a log. Keep snapshots bounded; desktop accepts a framed line up to 2 Mi UTF-16 code units including the prefix, ignoring over-limit frames. This limit applies to a *single record*, not a pipe read. Ordinary logs still use the previous line buffer. Only a structured ready event changes the desktop to running; a log that says “listening” is not a readiness signal.

## Commands: desktop → server

| Object | Meaning |
| --- | --- |
| `{"type":"monitor:set","enabled":true}` (or `false`) | Set sampling to the given boolean. The current implementation resets the interval and totals on changes, as before. The desktop sends its current setting on launch. |
| `{"type":"shutdown"}` | Graceful stop; repeated requests are harmless. In stdio mode EOF on stdin also means the owner is gone. Normal shutdown exits 0. |
| `{"type":"approval:response","id":"<id>","decision":"allow"}` (or `"deny"`) | SPEC-013, Rust server only: the owner's answer to one waiting call. Only an `id` that is still waiting is answered, and only once; any other `id`, a repeated or a late answer does nothing. |
| `{"type":"history:list","request_id":"<r>","session":"<s>","limit":200}` | SPEC-014, Rust server with `HISTORY=on` only: the recorded operations, newest first; `session` and `limit` are optional. |
| `{"type":"history:rollback","request_id":"<r>","id":"<operation>"}` | Puts one operation back while its paths are as it left them. |
| `{"type":"history:rollback_session","request_id":"<r>","session":"<s>"}` | Puts back every operation of a session, newest first; refused with `BARRIER` when `terminal_execute` ran in it. |
| `{"type":"token:create","request_id":"<r>","name":"Cursor","scope":"read","limit_per_min":1200,"expires_in_days":30}` | SPEC-015, Rust server with `ACCESS_TOKENS=on` only: a named token; `scope` is `read` or `full`, `limit_per_min` and `expires_in_days` are optional. |
| `{"type":"token:list","request_id":"<r>"}` | The tokens, without their secrets or hashes. |
| `{"type":"token:revoke","request_id":"<r>","id":"<token id>"}` | Revokes a token; it stops at the next request. |

## Events: server → desktop

| `type` | Additional fields and observable effect |
| --- | --- |
| `server:ready` | No fields required. The local HTTP listener has bound. This does **not** prove tunnel/client connectivity. |
| `server:error` | `code: string`, `port: number`, `message: string`. Startup failures exit 1. For `EADDRINUSE`, keep the port-specific error visible after process exit. |
| `tunnel:status` | `provider: none/ngrok/tuna/cloudflare/localtunnel`; `state: disabled/starting/connected/unverified/error`. Optional `url` and `error`. Missing values clear any previous values. `url` is an origin, not a credential or a URL for a tool to invoke. |
| `approval:request` | SPEC-013, Rust server with `APPROVALS=on` only. `id` (32 hex characters), `tool`, `risk` (`low`, `high`, `critical`), `cwd`, `summary` (the arguments that tell what the call does, masked like every output, at most 2000 characters), `expires_in_ms`. The call does not start until `approval:response` allows it. SPEC-015 OAuth consent (`OAUTH=on`) uses the same card whatever `APPROVALS` says: `tool` is `OAuth: <client name>`, `risk` is `high` for `mcp:read` and `critical` for `mcp:full`, `cwd` is empty, 120 s. SPEC-013 second slice adds optional `commands` (array of strings, masked, at most 2000 characters in all, at most 512 items), `commands_truncated` (boolean), `reason` (why `critical`, e.g. `parse_failed`, `parse_timeout`, `redirection`, `cmd_operator`, `not_on_the_lists`; at most 64 characters) and `diff` (object: `added`, `removed`, `text` at most 120 lines and 16 KiB, `truncated`; or `unavailable` (`too_large`, `binary`, `unknown`) with `before_bytes` and `after_bytes`). They are shown on the card only and never audited. |
| `approval:closed` | `id`, `outcome`: `allow`, `deny`, `timeout`, `unavailable`, `cancel` or `shutdown`. The card for `id` is taken away. |
| `history:result` | SPEC-014: the answer to one `history:*` command with its `request_id`: `ok`, and `items` (operations with `id`, `session`, `tool`, `time_ms`, `rolled_back`, `barrier`, `paths` with `kind`, `size` and `sha` before and after) or `done`; on failure `error` (`OFF`, `MISSING`, `ALREADY`, `CONFLICT`, `BARRIER`, `REFUSED`, `FAILED`, `INVALID`), `message` and sometimes `path`. File contents are never sent. |
| `token:result` | SPEC-015: the answer to one `token:*` command with its `request_id`: `ok`, and `tokens` (each with `id`, `name`, `scope`, `limit_per_min`, `created_at_ms`, `expires_at_ms`, `revoked_at_ms`, `live`) or `token`; only the answer to `token:create` carries `secret`, once. On failure `error` (`OFF`, `INVALID`, `TAKEN`, `MISSING`, `FAILED`) and `message`. |
| `room:result` | SPEC-021 (`SWARM=on`): the answer to one `room:*` command with its `request_id`: `ok`, then `rooms` for `room:list` (number, goal, members with name, token, role, state; tasks with id, to, phase; handoffs), `room` and a one-time `code` for `room:open` and `room:invite`, `body` for `room:report`; or `error` (`OFF`, `INVALID`, `NOT_FOUND`, `LIMIT`, `DENIED`, `CLOSED`, `CONFLICT`, `NOT_READY`) and `message`. The code goes to the window only and is never logged. |
| `monitor:snapshot` | `snapshot` object as below. Only when monitoring is enabled and a control channel is attached. Not displayed as a log line. |

A monitor snapshot has numeric `received`, `sent` (bytes this interval), `totalReceived`, `totalSent`, `totalRequests`, `activeRequests`, `activeSse`, `activeHttp`, `sampledAt` (Unix epoch ms); `recentClients` and `operations` are arrays. A recent client contains `client`, `displayName`, optional `version`, `peer`, `operation`, `lastSeen` (ISO timestamp), and `requests` (number). An operation contains `operation`, `received`, `sent`. The counter semantics and cadence are unchanged. Extra fields do not require a renderer update. A disconnected child is never sent commands through a closed input pipe.

A snapshot may carry the optional array `presence` (SPEC-012, R2c): what the server itself observed about who is connected. The Rust server sends it; the TS server does not, and a receiver treats its absence as "no data", never as "nobody". A row contains `name` (the display name of a known client, or `null`), `transport` (`legacy-sse` or `stateless-http`), `state`, `sessions` (long-lived sessions open now), `requests` (accepted messages) and `lastSeen` (Unix epoch ms of the last accepted message, or `null`). `state` is `connected` for an open authorized event stream, `disconnected` once the server saw that stream end, `requesting` while an authorized stateless request is being answered and `seen` after it. A row is one event stream, or the stateless requests under one declared name; rows are never merged by name, because a name is a caption and not an identity. A refused request, `/health` and a failed authorization make no row and change none. Closed streams are kept as history up to a bound; switching monitoring off and on keeps only the streams that are still open. No key, session identifier, address or request content is ever in a row.

## Checks

`npm run test:conformance` verifies ready/error, redacted snapshots, tunnel disabled, shutdown and EOF using a real isolated server. `npm run test:desktop-control` runs the real desktop manager against a child that **has no IPC channel**, including fragmented frames, a large snapshot, ordinary logs, and a busy-port error. `npm run test:monitor` exercises the legacy IPC path. See the [test modes and prerequisites](../tests/conformance/README.md).
