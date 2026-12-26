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

- `dialogForm.tsx` creates one form hook with the app's text, select and
  checkbox fields. Dialogs use it instead of `useForm`.
- The rules stay plain functions (`form.ts`), registered as validators.
  `revalidateLogic` shows errors from the first attempt and then follows edits.
- Test connection and cancelling a password request are submit actions
  (`onSubmitMeta`), so every action validates, locks and fails the same way.
- A test result is kept with the values it is about and shown only while the
  form still holds them.
- Backend errors stay outside the form. As form errors they would mark values
  invalid that may be fine to submit again.
- Dialogs read the submission state with `useStore`, not `form.Subscribe`.
  `Modal` restores focus when it renders (ADR 0042), so it has to render when
  a button is disabled or enabled.

Rejected: calling the validation helper by hand and keeping an "attempted" flag
per dialog. It avoids asynchronous validation but repeats what the library does.

## Consequences

Validation on submit is asynchronous, so tests wait for its errors. Test
connection is locked while saving. The error for an empty file name now goes
away while typing.

The production bundle gains about 17 kB of gzipped JavaScript. All new
packages are MIT licensed.

TanStack Form includes a client for its devtools that offers form state,
including typed passwords, to listeners in the same page. Production builds
replace it with a no-op. Development builds keep it, but we do not install the
devtools; it stops connecting after a few seconds and drops what it queued.
