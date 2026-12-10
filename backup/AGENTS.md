# Agent instructions

Before you answer a question, propose a plan, or write code, read all of
these documents in full. Do not guess the stack or a design decision; the
documents already define them.

- `ABOUT.md`: product goals, principles, stack, clients, rendering, sync,
  server, auth, deployment, decks, and UI.
- `DECK_DESIGN.md`: the deck authoring format.
- `SYNC_DESIGN.md`: the sync protocol, storage, and its tests.
- `system-design.html`: the system diagram and the decisions for each part.
- `design-system/`: the UI design system (`index.html`, `tokens.css`,
  `components.css`). `design-system/alternatives/` holds rejected options.

`PROGRESS.md` holds the current state, how to run each component's checks,
and the open items. Keep it current; it is not a log.

If a document and your plan disagree, the document wins. Ask the user before
you change a decision in a document.

`anki/` is a git submodule of upstream Anki. It is a reference for behaviour
only. Do not copy its code (AGPL).

## Machine limits

Builds, simulators and emulators can overload the machine.

- `CARGO_BUILD_JOBS=4`; tests with `--test-threads=4` or fewer, server tests
  with 2. Playwright with `--workers=1`. Gradle with `--max-workers=4`.
- One simulator or emulator at a time. Run xcodebuild under `nice -n 10`
  with `-jobs 4 -parallel-testing-enabled NO`.
- Name each Docker stack and stop it with `down -v`.
- Do not use `git stash`: all worktrees share it. Do not use `pkill` or
  `killall`; stop only the PIDs you started.
