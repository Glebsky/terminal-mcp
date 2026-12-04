// Объявленное деление шага 0.3: какие разделы исходного файла в какой части лежат и какие строки-заголовки добавлены.
// Исходный текст берётся из коммита BASE. Раздел начинается со своей строки start и идёт до следующей.
// Оба коммита закреплены: BASE хранит текст до деления, SPLIT сам коммит деления. Проверка читает только их.
export const BASE = '6e691bce5fd8151c05924279fdc485241219de35';
export const SPLIT = '1164abd12b919fe89e229ac10ffa52ad99deaf5c';
export const LIMIT = 18000;
export const DIR = 'docs/spec/';
const d = DIR;

// Файлы набора, которые не делятся.
export const unsplit = ['README.md', 'PLAN.md', 'DECISIONS.md', 'ROADMAP.md', 'SPEC-016-tools-parity.md', 'SPEC-018-public-launch.md', 'SPEC-021-agent-swarm.md'].map((f) => d + f);

// Документы, где кроме адресов ссылок есть объявленные правки руками (карта файлов, состояние, задачи).
export const handEdited = [d + 'README.md', d + 'PLAN.md', 'AGENTS.md'];

export const HEADER_OPEN = '<!-- part-header -->';
export const HEADER_CLOSE = '<!-- /part-header -->';

export const families = [
  {
    orig: d + 'BASELINE.md',
    main: d + 'BASELINE-001-004.md',
    segments: [
      { start: null, part: d + 'BASELINE-001-004.md' },
      { start: '<a id="spec-005"></a>', part: d + 'BASELINE-005-006.md' },
      { start: '<a id="spec-007"></a>', part: d + 'BASELINE-007-009.md' },
      { start: '<a id="spec-010"></a>', part: d + 'BASELINE-010.md' },
    ],
    headers: {
      [d + 'BASELINE-001-004.md']: { afterTitle: true, text: 'Часть 1 из 4. Прежний `BASELINE.md` разделён 03.12.2026, чтобы каждый файл читался целиком; текст не менялся. Здесь правила чтения, оглавление и SPEC-001…004. Дальше: [SPEC-005 и 006](BASELINE-005-006.md), [SPEC-007…009](BASELINE-007-009.md), [SPEC-010](BASELINE-010.md).' },
      [d + 'BASELINE-005-006.md']: { text: '# Что уже сделано: SPEC-005 и SPEC-006\n\nЧасть 2 из 4. Текст перенесён из прежнего `BASELINE.md` 03.12.2026 без правки. Как читать и оглавление: [часть 1](BASELINE-001-004.md). Другие части: [SPEC-007…009](BASELINE-007-009.md), [SPEC-010](BASELINE-010.md).' },
      [d + 'BASELINE-007-009.md']: { text: '# Что уже сделано: SPEC-007, SPEC-008 и SPEC-009\n\nЧасть 3 из 4. Текст перенесён из прежнего `BASELINE.md` 03.12.2026 без правки. Как читать и оглавление: [часть 1](BASELINE-001-004.md). Другие части: [SPEC-005 и 006](BASELINE-005-006.md), [SPEC-010](BASELINE-010.md).' },
      [d + 'BASELINE-010.md']: { text: '# Что уже сделано: SPEC-010\n\nЧасть 4 из 4. Текст перенесён из прежнего `BASELINE.md` 03.12.2026 без правки. Как читать и оглавление: [часть 1](BASELINE-001-004.md). Другие части: [SPEC-005 и 006](BASELINE-005-006.md), [SPEC-007…009](BASELINE-007-009.md).' },
    },
  },
  {
    orig: d + 'SPEC-011-rust-core-parity.md',
    main: d + 'SPEC-011-rust-core-parity.md',
    segments: [
      { start: null, part: d + 'SPEC-011-rust-core-parity.md' },
      { start: '<a id="r1"></a>', part: d + 'SPEC-011-R1-R2.md' },
      { start: '<a id="r3a-read"></a>', part: d + 'SPEC-011-R3.md' },
      { start: '<a id="next-steps"></a>', part: d + 'SPEC-011-rust-core-parity.md' },
      { start: '<a id="differences"></a>', part: d + 'SPEC-011-differences.md' },
      { start: '<a id="how-to-run"></a>', part: d + 'SPEC-011-rust-core-parity.md' },
    ],
    headers: {
      [d + 'SPEC-011-rust-core-parity.md']: { afterTitle: true, text: 'Часть 1 из 4. Спека разделена 03.12.2026, чтобы каждый файл читался целиком; текст не менялся. Здесь цель, правила переноса, таблица этапов, следующие шаги и сборка. Разделы шагов: [R1, R2a, R2b и R2c](SPEC-011-R1-R2.md), [R3a](SPEC-011-R3.md). Отдельно: [отличия от TS, границы и отложенные проверки](SPEC-011-differences.md).' },
      [d + 'SPEC-011-R1-R2.md']: { text: '# SPEC-011 · Шаги R1, R2a, R2b и R2c\n\nЧасть 2 из 4 спеки [SPEC-011](SPEC-011-rust-core-parity.md). Текст перенесён из неё 03.12.2026 без правки; там он стоял в разделе «[Этапы и шаги](SPEC-011-rust-core-parity.md#execution-plan)» после таблицы. Следующая часть: [R3a](SPEC-011-R3.md).' },
      [d + 'SPEC-011-R3.md']: { text: '# SPEC-011 · Шаг R3a\n\nЧасть 3 из 4 спеки [SPEC-011](SPEC-011-rust-core-parity.md): чтение, рабочая папка, поиск и проверка по открытому файлу. Текст перенесён из неё 03.12.2026 без правки; там он стоял в разделе «[Этапы и шаги](SPEC-011-rust-core-parity.md#execution-plan)» после [R1 и R2](SPEC-011-R1-R2.md). Что известно о следующих шагах: [там же](SPEC-011-rust-core-parity.md#next-steps).' },
      [d + 'SPEC-011-differences.md']: { text: '# SPEC-011 · Отличия от TS, границы и отложенные проверки\n\nЧасть 4 из 4 спеки [SPEC-011](SPEC-011-rust-core-parity.md). Текст перенесён из неё 03.12.2026 без правки. Разделы шагов: [R1 и R2](SPEC-011-R1-R2.md), [R3a](SPEC-011-R3.md).' },
    },
  },
  {
    orig: d + 'LOG-011.md',
    main: d + 'LOG-011.md',
    segments: [
      { start: null, part: d + 'LOG-011.md' },
      { start: '<a id="r3a-read"></a>', part: d + 'LOG-011-R3a.md' },
    ],
    headers: {
      [d + 'LOG-011.md']: { afterTitle: true, text: 'Часть 1 из 2. Журнал разделён 03.12.2026, чтобы каждый файл читался целиком; записи не менялись. Здесь правила чтения, сводка по всем шагам и записи R1, R2a и R2b. Записи R3a: [LOG-011-R3a](LOG-011-R3a.md).' },
      [d + 'LOG-011-R3a.md']: { text: '# LOG-011 · Журнал шага R3a\n\nЧасть 2 из 2 журнала [LOG-011](LOG-011.md). Записи перенесены из него 03.12.2026 без правки. Как читать журнал и сводка по всем шагам: [там](LOG-011.md#summary).' },
    },
  },
  {
    orig: d + 'SPEC-017-setup-wizard.md',
    main: d + 'SPEC-017-setup-wizard.md',
    segments: [
      { start: null, part: d + 'SPEC-017-setup-wizard.md' },
      { start: '### Выбор и смена подключения: возможности приложения и мастера', part: d + 'SPEC-017-setup-wizard-2.md' },
      { start: '## Пользовательские истории и границы реализации', part: d + 'SPEC-017-setup-wizard.md' },
      { start: '## Приложение A. Черновик `AGENT_INSTALL.md`', part: d + 'SPEC-017-agent-install.md' },
    ],
    headers: {
      [d + 'SPEC-017-setup-wizard.md']: { afterTitle: true, text: 'Часть 1 из 3. Спека разделена 03.12.2026, чтобы каждый файл читался целиком; текст не менялся. Здесь проблема, решение, истории, приёмка и источники. Третий подраздел «Решения», «Выбор и смена подключения», вынесен в [часть 2](SPEC-017-setup-wizard-2.md). Приложения A и B: [часть 3](SPEC-017-agent-install.md).' },
      [d + 'SPEC-017-setup-wizard-2.md']: { text: '# SPEC-017 · Выбор и смена подключения\n\nЧасть 2 из 3 спеки [SPEC-017](SPEC-017-setup-wizard.md). Текст перенесён из неё 03.12.2026 без правки; там он был третьим подразделом раздела «Решение», после «Общих этапов обоих способов». Приложения A и B: [часть 3](SPEC-017-agent-install.md).' },
      [d + 'SPEC-017-agent-install.md']: { text: '# SPEC-017 · Приложения A и B\n\nЧасть 3 из 3 спеки [SPEC-017](SPEC-017-setup-wizard.md): черновик `AGENT_INSTALL.md` и заметки о мастере из плана от 29.11.2026. Текст перенесён из неё 03.12.2026 без правки; там он стоял после раздела «Источники».' },
    },
  },
];

export const partsOf = (fam) => [...new Set(fam.segments.map((s) => s.part))];
export const expectedFiles = () => [...unsplit, ...families.flatMap(partsOf)].sort();
export const familyOfFile = (file) => families.find((f) => f.orig === file || f.segments.some((s) => s.part === file));
