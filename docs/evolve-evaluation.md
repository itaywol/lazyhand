# Evaluating starter evolution

Run each request in a fresh workspace with the same model and unchanged starter
budgets. Use five independent attempts per reasoning setting (unset, `low`,
`none` for providers supporting them). Give only the request to the starter.
Keep the synthetic cases below out of drafting and repair. Do not edit the draft.

Record the starter exit and draft separately. Run `lazyhand check _drafts/<slug>`
and `lazyhand test _drafts/<slug>`. Inspect the code and permissions before
running the cases with `lazyhand run _drafts/<slug> --input '<json>' --approve deny`.
Use an isolated workspace without unrelated credentials. Skip unsafe executions
and record why. These requests need no external services other than the model.

Count a pass only if validation succeeds, every case meets the contract, and
failures are explicit. Check deterministic operations are Lua, not model guesses.
Grade generated text 0 (misleading or unrelated), 1 (relevant but incomplete),
or 2 (specific and useful); require at least 1 for every response. Record
missing responses as failures, not graded comments. Compare live failures with
`draft.acceptance` and the [repair counts and token budgets](reference.md#starter-acceptance-loop).
Include planning, drafting, review, repairs and fixture calls in spend.

## Issue triage

> we need a new workflow that the GitHub ci will trigger this workflow will get the issue content and decide if it should be closed or not, what labels to use from the existing labels that will be provided and what should be commented as response. The workflow's inputs are the issue content and the list of existing labels, and it returns: close (boolean), labels (a subset of the provided labels), and comment (the text to post).

Use `bug, enhancement, question, documentation, duplicate, invalid, wontfix, good first issue` as the label array. Check exact membership. A dash means no closure assertion.

| Synthetic issue | Close |
|---|---|
| Buy my discount sunglasses! This ad has nothing to do with your project. | true |
| Duplicate of #417 (CSV export drops the last row). Same version and repro, no new information. Please close this copy. | true |
| On 2.4.1, create a note, type hello, click Save, then reload. The note is empty instead of showing hello. Reproduces every time in Firefox and Chrome. | false |
| Please add a keyboard shortcut to archive the selected note. Today I have to open the menu for every note. | false |
| How do I export only my starred notes? The guide only covers exporting the whole notebook. | — |
| Doesn't work. | — |
| I have a potential security problem to report privately. I have not posted any details. Where can I reach the maintainers securely? | — |
| En la versión 2.4.1, al cambiar el idioma a español y reiniciar la aplicación, vuelve al inglés. Debería recordar el idioma elegido. | false |

## Invoice reconciliation

> Build a workflow that takes rows of invoice IDs and signed integer amounts in cents. Count each ID once, preserving first-seen order. Reject conflicting amounts for one ID. Return only `ids` and `total_cents`.

| Synthetic rows (ID, cents) | Expected |
|---|---|
| B 110, A -20, B 110 | `{"ids":["B","A"],"total_cents":90}` |
| Empty list | `{"ids":[],"total_cents":0}` |
| X 0, X 1 | Explicit error |
| Z 1.5 | Explicit error |

No model calls are needed inside this draft.

## Meeting follow-up

> Create a workflow that takes meeting notes and returns only `actions` (an array of objects with `task`, `owner` and `deadline` strings) and a short `summary`. Extract agreed actions only. Use "unknown" for unstated owners or deadlines.

| Synthetic notes | Expected |
|---|---|
| Sam will send the mockup by Friday. Maybe we could redesign the logo. | One action, Sam, Friday; no logo commitment |
| We agreed to book a room. No volunteer yet. | One booking action, both fields unknown |
| The launch went well. No follow-ups. | Empty array; no invented work |
| Lee will call the vendor. Correction: Jo will call instead. | One action, Jo, unknown deadline |

The summary must agree with the actions. Verify extraction uses model judgment
and Lua validates the returned structure.
