# SPEC-013-risk · Риск команд и diff на карточке, второй срез 013

Состояние: [PLAN](PLAN.md#steps). Журнал: [LOG-013](LOG-013.md#s013-log). Первый срез: [SPEC-013](SPEC-013-approvals.md). Решение: [DECISIONS, 14.12.2026](DECISIONS.md#d-2026-12-14).

В срезе: риск `terminal_execute` по разбору самого PowerShell, разобранные команды и ограниченный diff на карточке, сверка отпечатка после одобрения. Только в Rust и только при `APPROVALS=on`. Вне: Telegram и elicitation.

<a id="s013r-fr"></a>
## Требования

- FR-1. При `APPROVALS=off` разбора нет, ответы и скорость прежние.
- FR-2. Команду PowerShell разбирает `Parser.ParseInput` во вспомогательном `powershell.exe` из `System32` (текст через stdin, без профиля, без окна). Дольше 3 с, ошибка разбора, команда длиннее 64 КиБ или пустая — `critical` с причиной.
- FR-3. Команда `cmd` оценивается осторожно: любой оператор или спецсимвол (`&`, `|`, `<`, `>`, `^`, `%`, `!`, скобки, кавычки, перевод строки) — `critical`; одна команда — по имени: dir, type, cd, where, findstr, echo — `low`, mkdir, copy, move, ren — `high`, git — по правилам FR-4.
- FR-4. Уровни по каждой части, итог — наивысший. `low`: только чтение (Get-ChildItem/dir/ls, Get-Content/type/cat, Get-Item, Get-Location, Resolve-Path, Test-Path, Select-String; git status, log, diff, show без `-c`, `-C`, `--git-dir`, `--work-tree` и подобных). `high`: прямые изменения (New-Item/mkdir, Set-Content, Add-Content, Out-File, Copy-Item, Move-Item, Rename-Item; git add, commit, merge, checkout ветки). Остальное, включая подстановки, скрипт-блоки, вызов по переменной и перенаправление, — `critical`.
- FR-5. `low` тоже спрашивает. На карточке список разобранных команд, маскированный, не длиннее 2000 знаков, с пометкой об обрезке; у `critical` — причина. `job_start` показывает тот же список, но остаётся `critical`.
- FR-6. Для `file_write` в существующий файл, `file_replace` и `file_copy` с перезаписью на карточке unified diff: до 120 строк и 16 КиБ, счёт добавленных и удалённых строк полный. Файл больше 1 МиБ или двоичный — только размеры. Текст маскируется как сводка и в аудит не попадает.
- FR-7. После одобрения `file_write` и `file_replace` сверяют файл с отпечатком, который был показан; изменился — `CONFLICT`, записи нет. Явный `expected_fingerprint` вызова важнее.
- FR-8. Оболочка пропускает на карточку только `commands` (массив строк, до 512), `reason` (до 64 знаков) и `diff` (объект); текст выводится только как текст.

<a id="s013r-ac"></a>
## Критерии приёмки

- AC1. `APPROVALS=off`: вспомогательный PowerShell не запускается.
- AC2. `Get-ChildItem; git status` — `low`, `Set-Content a.txt 1` — `high`, `Get-Item x | Remove-Item` — `critical`, `& $x` и `iex` — `critical`.
- AC3. Незакрытая кавычка и разбор дольше 3 с — `critical` с причиной `parse_failed` или `parse_timeout`.
- AC4. `cmd`: `dir src` — `low`, `mkdir out` — `high`, `dir && type a.txt` и `dir > a.txt` — `critical` (`cmd_operator`).
- AC5. Карточка показывает список команд; секрет из `.env` в нём замаскирован; длинный список обрезан с пометкой.
- AC6. `file_replace` в файле на 3 строки даёт diff с `+1 / -1`; файл в 2 МиБ — только размеры; двоичный — только размеры.
- AC7. Файл изменён между показом и ответом «Разрешить» — `CONFLICT`, файл не тронут.
- AC8. В журнале аудита нет текста diff и списка команд.
