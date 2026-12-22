import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ContextMenu } from "./ContextMenu";

function renderMenu() {
  const onClose = vi.fn();
  const onSelect = vi.fn();
  const view = render(
    <>
      <div
        data-testid="editor"
        // Like the editor canvas: cancels its pointerdown (no mousedown follows)
        // and keeps the event to itself.
        onPointerDown={(event) => {
          event.preventDefault();
          event.stopPropagation();
        }}
      />
      <ContextMenu x={0} y={0} items={[{ label: "Open", onSelect }]} onClose={onClose} />
    </>,
  );
  return { onClose, onSelect, unmount: view.unmount };
}

describe("ContextMenu", () => {
  it("closes on a pointerdown outside, even one cancelled and stopped there", () => {
    const { onClose } = renderMenu();
    fireEvent.pointerDown(screen.getByTestId("editor"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("stays open on a pointerdown inside and closes when an item is chosen", () => {
    const { onClose, onSelect } = renderMenu();
    const item = screen.getByRole("menuitem", { name: "Open" });
    fireEvent.pointerDown(item);
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(item);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onSelect).toHaveBeenCalledTimes(1);
  });

  it("closes on Escape and stops listening once unmounted", () => {
    const { onClose, unmount } = renderMenu();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();
    fireEvent.pointerDown(document.body);
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
