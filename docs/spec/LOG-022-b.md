# LOG-022-b · Проверка долгов по SPEC-022

Продолжение [LOG-022](LOG-022.md#s022-log). Состояние шагов только в [PLAN](PLAN.md#steps).

<a id="s022-debts"></a>
## Долги, найденные при проверке локальных коммитов, 29.12.2026

- One full run of the suite, right after the mutant runs of S13b, ended with exit code 101 though no test was shown as failed; the rerun was green; the cause is not found (a test that depends on time or on the Credential Manager is suspected).
- Closed 29.12.2026: the button of the owner and the setting Off have the same time of a stop as agent_work; a worker that does not hear them is stopped for the room (2 tests, 3 mutants).
- Closed 29.12.2026: the panel has the field of the limit of answers an hour (provider:limits) and fills the form of a provider from its line (2 tests, 6 mutants). The grant of his own for the owner is not a duty of the spec: a grant comes from a proposal of the coordinator that the owner confirms.
- PROVIDER_CALL does not tell the refused calls (429, key) and the calls of the advisor.
- The workers are kept in workers.json, not in the file of the room: deleting a room drops its records only at the next start. The number of a new worker is the highest in the table plus one; if workers.json is lost the ledger may refuse an old number (no test).
- Bookings: the wiring of write_blocked through Workers is tested (a booked path is refused, another is written); bookings after a fallback to another model are not proved, but the name of the worker does not change with the model.
- Closed 29.12.2026: the two mutants of S10 (limit shown as done, a forced stop shown as done) are killed by two tests in workers_tests.rs; the time of a stop can be set in tests (with_stop_within). The mutant of S13c (the hook of the switch not called) is killed too.
- By hand, not done: the window with the cards of providers, grants, advisor and workers; real providers; a separate Tester at an exact commit; three CI runs.
- Fixed in this check: two allow(dead_code) in worker_browser.rs and worker_shell.rs that hid dead code.
- Found 29.12.2026: the runs of the panel mutants from a background process read the result of node wrong (the encoding of the console) and said killed for each; they were done again with an ASCII check: one survivor (the kinds of a model in small letters), now killed by a test.
- Closed 29.12.2026: the folders a worker is refused (system, user, server data) are refused to a member in room_assign too (FR-17 of rooms-2, task 7 of step 4.2); the test servers now run with an empty home of their own, the test of the browser keeps the real one.
