# ORDER · Порядок работ и блок проверок

Состояние каждого шага — только в [PLAN](PLAN.md); здесь порядок, по которому идёт работа, и то, что нужно, чтобы вернуться к ней с любого ПК. Порядок принят владельцем 14.12 ([решение](DECISIONS.md#d-2026-12-14)).

<a id="order"></a>
## Порядок

1. Чистка PLAN.
2. 3.3 SPEC-020, первый срез ([SPEC-020](SPEC-020-releases.md)).
3. O6, затем 4.1 SPEC-021, первый срез ([SPEC-021](SPEC-021-rooms.md)).
4. Вторые срезы, по одному, каждый: разбор Программиста и Тестера, решение владельца в DECISIONS, спека, код, журнал, spec-check, отправка после кнопки владельца:
   - 017: Claude Code, VS Code, Codex CLI ([SPEC-017](SPEC-017-clients.md));
   - 016: фоновые задачи и `read_image` ([SPEC-016-jobs](SPEC-016-jobs.md));
   - 013: риск команд по разбору PowerShell, diff на карточке ([SPEC-013-risk](SPEC-013-risk.md));
   - 014: чекпоинты команд, построчное сравнение ([SPEC-014-commands](SPEC-014-commands.md));
   - 015: CIMD и DPAPI ([SPEC-015-cimd](SPEC-015-cimd.md));
   - 017: Claude Desktop через туннель ([SPEC-017](SPEC-017-clients.md), FR-13…FR-17);
   - 020: winget и MCP Registry ([SPEC-020](SPEC-020-releases.md), FR-9…FR-15);
   - панель комнат: передача, отмена, отзыв ([LOG-021](LOG-021.md)).
5. Блок проверок (ниже).
6. 018 и 019 — после решения O1 ([открытые вопросы](DECISIONS.md#open)).

<a id="checks"></a>
## Блок проверок

Идёт по шагам; каждый следующий — когда предыдущий зелёный или его отказ записан.

1. **CI до зелёного.** Четыре workflow на ветке `spec-021-agent-swarm`: «Spec set check», «Windows conformance», «Rust core bootstrap», «Tauri shell». Найденное 15.12:
   - устаревшие тесты: мост оболочки не знал своих панелей, R3b ждал 11 инструментов вместо полного каталога;
   - R4a, отмена: rmcp без сессий выбрасывает `notifications/cancelled`; отмена читается до rmcp ([LOG-011-R4a](LOG-011-R4a.md)); AC10 изменён ([15.12](DECISIONS.md#d-2026-12-15));
   - R3b, перекрёстные вызовы: файл, который в этот момент заменяется, спрашивается снова, прежде чем считаться вне корня;
   - R4a, папка выполнения: в CI Rust отвечает иначе, чем TS, в вызовах «where it runs», «a relative folder», «an absolute folder»; отчёт показывает место расхождения;
   - оболочка: в CI портативный ZIP не открывает окно, WebView2 не стартует; запуск пишет шаги в `MCP_SHELL_TRACE`, отчёт smoke их показывает.
   Журналы запусков требуют входа в GitHub: причины видны в аннотациях страницы запуска (`::error::`), их читает API без входа (60 запросов в час).
2. **Приёмка по шагам.** По PLAN, начиная с 1.4: каждый AC проверяется тестом или записанной проверкой на принимаемом коммите; где теста нет, он дописывается. Для 1.4 решено записать: AC2 засчитывается по совпадению каталога с TS (инструментов уже 24, не 12); AC14 не нарушают поля `contracts/control.md`, добавленные для оболочки. Затем 1.5, 1.6, 2.1–2.3, 3.1–3.3, 4.1 и вторые срезы.
3. **R5** (шаг 1.7): полное сравнение TS и Rust.
4. **Ручные проверки владельца** — чек-лист: карточка одобрения с разобранными командами и diff; «История…»: откат файла, команды с `CHECKPOINTS=on`, «Изменения»; токены; клиенты (Cursor, Claude Code, VS Code, Codex, Claude Desktop через туннель); «Зашифровать секреты .env» и запуск на втором ПК; панель комнат.
5. **Пилот 1.8** ([условия](ROADMAP.md#after-r5)).

<a id="owner"></a>
## Что делает владелец в GitHub (020)

- Окружение `publish` с обязательным подтверждением.
- Форк `microsoft/winget-pkgs` и секрет `WINGET_TOKEN` (classic PAT, только `public_repo`).
- Первая версия в winget вручную: `scripts/release/render-winget.mjs`, проверка в Windows Sandbox, `komac new`; затем переменная `WINGET_ENABLED=true`.
- Имя в `server.json` (`io.github.Glebsky/terminal-mcp`) сверяется при первой публикации в MCP Registry.

<a id="resume"></a>
## Как вернуться к работе

- Ветка `spec-021-agent-swarm` репозитория `Glebsky/terminal-mcp`; на ПК: `git pull --ff-only`. Два ПК: `DESKTOP-VRHCVBM` и `DESKTOP-QTT6256`; коммиты, не отправленные с одного, на другом не видны.
- Состояние шагов — [PLAN](PLAN.md); решения — [DECISIONS](DECISIONS.md); ход каждого шага — его LOG.
- Проверки локально: `cargo test --workspace --locked`; сравнение с TS: `cargo build -p mcp-terminal-server`, затем `RUST_MCP_BIN=target/debug/mcp-terminal-server.exe` и `node --test tests/rust/<набор>.test.mjs`; оболочка: `node shell/scripts/package.mjs`, затем `node shell/scripts/smoke.mjs --zip auto`.
- После `cargo clean` первая сборка идёт с нуля: сервер — несколько минут, оболочка — 15–20 минут.
