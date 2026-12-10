# SPEC-015 · OAuth 2.1, второй срез

Шаг 2.3 [плана](PLAN.md#steps), после [именных токенов](SPEC-015-access.md). Решения владельца: [10.12.2026](DECISIONS.md#d-2026-12-10). Журнал: [LOG-015](LOG-015.md#s015-log). Основа: спецификация MCP Authorization, ревизия 2025-11-25; разбор Программиста 10.12.2026 на `df1c998`.

<a id="s015o-scope"></a>
## Что входит

Клиент MCP сам находит сервер авторизации, регистрируется (DCR), получает код после согласия владельца в трее и меняет его на токен. Сервер ресурса и сервер авторизации — один Rust-процесс. TS-сервер и контракт инструментов не меняются.

Не входит: CIMD — следующим этапом; клиенты с секретом; DPAPI.

<a id="s015o-requirements"></a>
## Требования

- FR-1. Настройка `OAUTH`: `off` (по умолчанию) или `on`; другое значение и `on` без `ACCESS_TOKENS=on` останавливают запуск с `INVALID_CONFIG`. При `off` новых адресов нет, 401 без новых заголовков, как у TS.
- FR-2. Адрес сервера (`issuer`) и ресурса (`{issuer}/mcp`) берутся из настроек, а не из запроса: для запроса через туннель — `https://` и адрес туннеля, для локального — `http://127.0.0.1:{PORT}`; другой `Host` отклоняется до этого, как сейчас.
- FR-3. `GET /.well-known/oauth-protected-resource` и `…/mcp`: `resource`, `authorization_servers`, `scopes_supported` (`mcp:read`, `mcp:full`), `bearer_methods_supported: ["header"]`. 401 на `/mcp` и `/sse` несёт `WWW-Authenticate: Bearer resource_metadata="…"`.
- FR-4. `GET /.well-known/oauth-authorization-server`: `issuer`, `authorization_endpoint`, `token_endpoint`, `registration_endpoint`, `response_types_supported: ["code"]`, `grant_types_supported` (`authorization_code`, `refresh_token`), `code_challenge_methods_supported: ["S256"]`, `token_endpoint_auth_methods_supported: ["none"]`, `scopes_supported`.
- FR-5. DCR, `POST /register`: только публичные клиенты; `redirect_uris` — только loopback (`http://127.0.0.1`, `http://localhost`, `http://[::1]`, любой порт) или `https://` без фрагмента; `client_name` до 64 знаков. Не более 100 клиентов и 10 регистраций в минуту. Регистрация ничего не разрешает.
- FR-6. `GET /authorize`: `response_type=code`, известный `client_id`, `redirect_uri` равен зарегистрированному (для loopback — кроме порта, RFC 8252), `code_challenge` с `S256` (`plain` и без него — отказ), `resource` равен нашему, `scope` — `mcp:read` или `mcp:full` (без него — `mcp:read`). Пока `client_id` и `redirect_uri` не проверены, ошибка показывается страницей 400 без перехода; после — переходом с `error` и тем же `state`.
- FR-7. Согласие: сервер шлёт оболочке `consent:request` (`id`, `client_name`, `client_id`, адрес возврата без запроса, `resource`, `scope`, `expires_in_ms` = 120 000) и держит страницу `/authorize` до `consent:response`. Разрешение — переход с кодом и `state`; отказ, 120 с без ответа, нет оболочки — `error=access_denied`. Сам сервер никогда не разрешает.
- FR-8. `POST /token`, `authorization_code`: код одноразовый, живёт 60 с, привязан к клиенту, `redirect_uri`, `resource` и `code_challenge`; неверный `code_verifier` — `invalid_grant`. Ответ: `access_token` (1 ч), `refresh_token` (30 дней), `token_type: Bearer`, `expires_in`, `scope`.
- FR-9. `refresh_token`: каждый обмен выдаёт новую пару и гасит старый refresh; повтор погашенного отзывает всю цепочку.
- FR-10. Токен доступа — именной токен SPEC-015 (имя — имя клиента, право из `scope`, вид `oauth`): принимается только в заголовке `Authorization`, виден в панели «Токены…»; отзыв там гасит и его refresh. Хранятся только хэши: коды — в памяти, клиенты и refresh — в `oauth.json` рядом с `tokens.json`.
- FR-11. Аудит: `OAUTH_REGISTER`, `OAUTH_CONSENT` (исход), `OAUTH_TOKEN`, `OAUTH_REFRESH`, `OAUTH_REFRESH_REUSE` с именем клиента; ни кодов, ни токенов, ни `code_verifier`. Ответы `/authorize` и `/token` — с `Cache-Control: no-store` и `Referrer-Policy: no-referrer`.
- FR-12. Оболочка: карточка согласия поверх окна, как карточка одобрения: имя клиента, адрес возврата, ресурс, право, отсчёт, «Разрешить» и «Отклонить» (фокус на нём).

<a id="s015o-criteria"></a>
## Критерии и проверки

Проверки — в конце, по образцу `oauth-test.mjs` из аудита и наших; согласие даёт тест по каналу управления, время подменяется только в отладочной сборке (`MCP_ACCESS_NOW_MS`).

- AC1 (FR-1). При `off` адреса `/.well-known/*`, `/register`, `/authorize`, `/token` дают то же, что до шага, 401 без `resource_metadata`; `OAUTH=on` без токенов — `INVALID_CONFIG`.
- AC2 (FR-2, FR-3, FR-4). Метаданные для loopback и для адреса туннеля называют свой `issuer`; 401 несёт `resource_metadata`.
- AC3 (FR-5). Регистрация с `http://evil.example/cb`, с фрагментом и сверх предела отклонена; с loopback и `https` — принята.
- AC4 (FR-6). Без PKCE, с `plain`, с чужим `resource`, с другим путём или схемой `redirect_uri` — отказ без кода; неверный `redirect_uri` не даёт перехода.
- AC5 (FR-7). Согласие даёт код и тот же `state`; отказ, истечение и нет оболочки — `access_denied`, токена нет.
- AC6 (FR-8). Повтор кода, код старше 60 с, код другого клиента и неверный `code_verifier` — `invalid_grant`.
- AC7 (FR-8, FR-10). Выданный токен проходит `/mcp` с правом из `scope`; в строке запроса не принимается; через час (подменённое время) — 401.
- AC8 (FR-9). Refresh даёт новую пару; повтор старого — `invalid_grant` и отзыв всей цепочки, новый токен тоже 401.
- AC9 (FR-10). Отзыв в панели гасит токен и его refresh; после перезапуска клиенты и refresh на месте.
- AC10 (FR-11). Аудит и журнал после всех сценариев без кодов, токенов и `code_verifier`; заголовки `no-store` и `no-referrer` на месте.
- AC11 (FR-12). Владелец вручную подключает MCP Inspector и один настоящий клиент (Claude Desktop или Cursor) через карточку согласия.

<a id="s015o-design"></a>
## Устройство

- `crates/server/src/oauth.rs`: клиенты, коды, refresh, маршруты axum; токены доступа выдаёт `access.rs`. Адреса OAuth проходят проверку `Host` и `Origin`, но не ключа.
- Согласие идёт тем же путём, что одобрения SPEC-013: `consent:*` по каналу, карточка в `bridge.js`; сообщения записываются в `contracts/control.md`.

<a id="s015o-risks"></a>
## Риски и откат

- Подмена адреса возврата и открытый переход: точное сравнение, без шаблонов; карточка показывает адрес возврата.
- DCR открыт без ключа: пределы и аудит; без согласия владельца доступа нет.
- Откат: `git revert`; с `OAUTH=off` сервер как до среза.
