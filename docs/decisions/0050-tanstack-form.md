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

- `useDialogForm` in `dialogForm.tsx` provides the form, the app's fields and the
  submission state with its error. Dialogs use it instead of `useForm`.
- `SelectField` takes its field as a prop instead of from the context, so that
  its options are checked against the type of the field.
- The rules stay plain functions (`form.ts`), registered as validators.
  `revalidateLogic` shows errors from the first attempt and then follows edits.
- Test connection is a submit action (`onSubmitMeta`), so it validates and locks
  like saving. Cancelling a password request is not: it has to work while an
  answer is on its way, and overlapping submissions share one `isSubmitting`.
- A test result is kept with the values it is about and shown only while the
  form still holds them.
- Backend errors stay outside the form. As form errors they would mark values
  invalid that may be fine to submit again.
- An error stays until the next valid submission. A connection test keeps it.
- The hook reads the submission state with `useStore`, not `form.Subscribe`.
  `Modal` restores focus when it renders (ADR 0042), so it has to render when
  a button is disabled or enabled.

Rejected: calling the validation helper by hand and keeping an "attempted" flag
per dialog. It avoids asynchronous validation but repeats what the library does.

## Consequences

Validation on submit is asynchronous, so tests wait for its errors. Test
connection and the connection fields are locked while saving. The error for an empty file name now goes
away while typing.

In development, StrictMode remounts new fields and TanStack Form then resets their
errors: after a rejected attempt, a field that appears with another engine shows
its error only after the next edit or attempt. Production builds are unaffected.

The production bundle gains about 17 kB of gzipped JavaScript. All new
packages are MIT licensed.

TanStack Form includes a client for its devtools that offers form state,
including typed passwords, to listeners in the same page. Production builds
replace it with a no-op. Development builds keep it, but we do not install the
devtools; it stops connecting after a few seconds and drops what it queued.
