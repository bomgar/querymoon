# 0042. Radix Dialog for modal prompts

- Status: Accepted
- Date: 2026-12-22

## Context

Connection and file dialogs can open from a menu that disappears. Password
requests and transaction prompts can appear on top of another dialog. Our
shared modal maintained a stack, listened for keys on the document and
calculated Tab order from a selector. Programmatic focus could still escape
into the editor while a prompt was open.

## Decision

Use `@radix-ui/react-dialog` behind `Modal`. Radix handles focus containment,
Tab order, accessibility of background content and Escape on the top dialog.
Callers still control when a dialog closes. The portal inherits the theme
from the document root.

Keep the app's backdrop. Clicking it dismisses the prompt, and the page
already disables scrolling. Radix's optional overlay would inject scroll-lock
styles that conflict with our content security policy (ADR 0025).

Use the same focus restoration hook as the context menu because these dialogs
have no persistent trigger. Hand focus to forms that finish loading while the
dialog container has focus. Close file dialogs before requesting editor focus.

## Consequences

The production bundle gains about 11 kB of gzipped JavaScript. Radix Dialog
is MIT licensed. Its dependency tree includes Microsoft's `tslib`, whose
0BSD license is added to the allowlist in `about.toml`.
