# 0050. TanStack Form for dialogs with form state

- Status: Accepted
- Date: 2026-12-26

## Context

The connection, password and SQL file name dialogs each kept field values,
busy flags and submission errors in their own `useState` calls (#254).

## Decision

Use `@tanstack/react-form` in dialogs that manage field values, validation or
asynchronous submission. We already use TanStack Virtual (ADR 0041).
Confirmations, the transaction prompt and informational dialogs have no fields
and keep their local state.

- The form holds the values and the submission state. `form.ts` keeps
  validation, engine defaults, password handling and wire conversion as plain
  functions.
- Dialogs call the validation helper themselves instead of registering it as a
  form validator. Errors appear in the same render as the attempt, and Test
  connection needs them without submitting. TanStack Form validates
  asynchronously on submit, and its synchronous entry point is private.
- Backend errors stay outside the form: they do not make its values invalid.
- Connection tests and the queue of password requests stay outside the form.
  Every edit clears the test result, and drops one that is still on its way.
- Dialogs read the submission state with `useStore`, not `form.Subscribe`.
  `Modal` restores focus when it renders (ADR 0042), so it has to render when
  a button is disabled or enabled.

## Consequences

The production bundle gains about 15 kB of gzipped JavaScript. All new
packages are MIT licensed.

TanStack Form includes a client for its devtools that offers form state,
including typed passwords, to listeners in the same page. Production builds
replace it with a no-op. Development builds keep it, but we do not install the
devtools; it stops connecting after a few seconds and drops what it queued.
