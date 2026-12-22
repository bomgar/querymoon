import { fireEvent, render, screen } from "@testing-library/react";
import { StrictMode, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { Modal } from "./Modal";

function tab(shift = false) {
  fireEvent.keyDown(document.activeElement ?? document, { key: "Tab", shiftKey: shift });
}

/** A button that opens a modal; its content is "loading" until `loaded`. */
function Harness({ loaded = false }: { loaded?: boolean }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" onClick={() => setOpen(true)}>
        Open
      </button>
      {open && (
        <Modal title="Dialog" onClose={() => setOpen(false)}>
          {loaded ? (
            <>
              <input aria-label="First" />
              <input aria-label="Disabled" disabled />
              <button type="button">Last</button>
            </>
          ) : (
            <p>Loading…</p>
          )}
        </Modal>
      )}
    </>
  );
}

describe("Modal", () => {
  it("focuses the first control once the content is shown", () => {
    const { rerender } = render(<Harness />);
    const opener = screen.getByRole("button", { name: "Open" });
    opener.focus();
    fireEvent.click(opener);
    expect(screen.getByText("Loading…")).toBeInTheDocument();
    // Nothing to reach yet: Tab stays put.
    const blocked = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    screen.getByRole("dialog").dispatchEvent(blocked);
    expect(blocked.defaultPrevented).toBe(true);
    rerender(<Harness loaded />);
    expect(screen.getByLabelText("First")).toHaveFocus();
    // Later renders do not take focus back.
    screen.getByRole("button", { name: "Last" }).focus();
    rerender(<Harness loaded />);
    expect(screen.getByRole("button", { name: "Last" })).toHaveFocus();
  });

  it("keeps Tab inside and restores focus on close", () => {
    render(
      <StrictMode>
        <Harness loaded />
      </StrictMode>,
    );
    const opener = screen.getByRole("button", { name: "Open" });
    opener.focus();
    fireEvent.click(opener);
    const first = screen.getByLabelText("First");
    const last = screen.getByRole("button", { name: "Last" });
    expect(first).toHaveFocus();

    tab(true);
    expect(last).toHaveFocus();
    tab();
    expect(first).toHaveFocus();
    // Within the dialog, the browser moves focus.
    const inside = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    first.dispatchEvent(inside);
    expect(inside.defaultPrevented).toBe(false);
    // Even programmatic focus outside is pulled back in immediately.
    opener.focus();
    expect(first).toHaveFocus();
    opener.focus();
    tab(true);
    expect(last).toHaveFocus();
    // Other keys are left alone.
    fireEvent.keyDown(document, { key: "a" });
    expect(last).toHaveFocus();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(opener).toHaveFocus();
  });

  it("does not take focus back from where it was moved on purpose", async () => {
    const before = document.createElement("button");
    const after = document.createElement("button");
    document.body.append(before, after);
    before.focus();
    const { unmount } = render(
      <Modal title="Dialog" onClose={vi.fn()}>
        <input aria-label="Field" />
      </Modal>,
    );
    unmount();
    after.focus();
    // Radix runs close autofocus in a timer.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(after).toHaveFocus();
    before.remove();
    after.remove();
  });

  it("does not restore focus to an element that is gone", () => {
    const outside = document.createElement("button");
    document.body.append(outside);
    outside.focus();
    const { unmount } = render(
      <Modal title="Dialog" onClose={vi.fn()}>
        <input aria-label="Field" />
      </Modal>,
    );
    expect(screen.getByLabelText("Field")).toHaveFocus();
    outside.remove();
    unmount();
    expect(document.activeElement).toBe(document.body);
  });

  it("lets only the topmost of stacked modals handle keys", () => {
    const outer = vi.fn();
    const inner = vi.fn();
    const { rerender } = render(
      <>
        <Modal title="Outer" onClose={outer}>
          <input aria-label="Outer field" />
        </Modal>
        <Modal title="Inner" onClose={inner}>
          <input aria-label="Inner field" />
        </Modal>
      </>,
    );
    // Re-rendering the outer one (new callback) does not move it on top.
    const outerAgain = vi.fn();
    rerender(
      <>
        <Modal title="Outer" onClose={outerAgain}>
          <input aria-label="Outer field" />
        </Modal>
        <Modal title="Inner" onClose={inner}>
          <input aria-label="Inner field" />
        </Modal>
      </>,
    );
    fireEvent.keyDown(document, { key: "Escape" });
    expect(inner).toHaveBeenCalledTimes(1);
    expect(outer).not.toHaveBeenCalled();
    expect(outerAgain).not.toHaveBeenCalled();
    rerender(
      <Modal title="Outer" onClose={outerAgain}>
        <input aria-label="Outer field" />
      </Modal>,
    );
    fireEvent.keyDown(document, { key: "Escape" });
    expect(outerAgain).toHaveBeenCalledTimes(1);
  });
});
