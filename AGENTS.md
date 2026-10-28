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

If a document and your plan disagree, the document wins. Ask the user before
you change a decision in a document.

`anki/` is a git submodule of upstream Anki. It is a reference for behaviour
only. Do not copy its code (AGPL).
