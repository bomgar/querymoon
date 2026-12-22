import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ContextMenu, type MenuItem } from "./ContextMenu";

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
      <ContextMenu x={0} y={0} groups={[[{ label: "Open", onSelect }]]} onClose={onClose} />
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

describe("ContextMenu submenus", () => {
  function renderSubmenu(load: () => Promise<MenuItem[]>) {
    const onClose = vi.fn();
    const other = vi.fn();
    render(
      <ContextMenu
        x={0}
        y={0}
        groups={[
          [
            { label: "Other", onSelect: other },
            { label: "Append to", submenu: load },
          ],
        ]}
        onClose={onClose}
      />,
    );
    return { onClose, other, parent: screen.getByRole("menuitem", { name: "Append to" }) };
  }

  it("opens on hover, closes on another item, and chooses an item", async () => {
    const chosen = vi.fn();
    const { onClose, parent } = renderSubmenu(() =>
      Promise.resolve([{ label: "a.sql", onSelect: chosen }]),
    );
    expect(parent).toHaveAttribute("aria-haspopup", "menu");
    fireEvent.mouseEnter(parent);
    expect(parent).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("menu", { name: "Append to" })).toHaveTextContent("Loading…");
    const item = await screen.findByRole("menuitem", { name: "a.sql" });
    // Hovering opened it: focus stays where it was.
    expect(item).not.toHaveFocus();
    fireEvent.mouseEnter(screen.getByRole("menuitem", { name: "Other" }));
    expect(screen.queryByRole("menu", { name: "Append to" })).toBeNull();
    fireEvent.click(parent);
    fireEvent.click(await screen.findByRole("menuitem", { name: "a.sql" }));
    expect(chosen).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("is reached and left with the arrow keys", async () => {
    const { parent } = renderSubmenu(() =>
      Promise.resolve([
        { label: "none here", disabled: true },
        { label: "b.sql", onSelect: vi.fn() },
      ]),
    );
    parent.focus();
    fireEvent.keyDown(parent, { key: "ArrowRight" });
    const item = await screen.findByRole("menuitem", { name: "b.sql" });
    await waitFor(() => expect(item).toHaveFocus());
    expect(screen.getByRole("menuitem", { name: "none here" })).toBeDisabled();
    fireEvent.keyDown(item, { key: "ArrowLeft" });
    expect(parent).toHaveFocus();
    expect(screen.queryByRole("menu", { name: "Append to" })).toBeNull();
  });

  it("moves focus in when hovered first, then clicked", async () => {
    const { parent } = renderSubmenu(() => Promise.resolve([{ label: "c.sql" }]));
    fireEvent.mouseEnter(parent);
    const item = await screen.findByRole("menuitem", { name: "c.sql" });
    fireEvent.click(parent);
    await waitFor(() => expect(item).toHaveFocus());
  });

  it("shows why its items could not be loaded", async () => {
    const { parent } = renderSubmenu(() => Promise.reject("no connection"));
    fireEvent.click(parent);
    expect(await screen.findByRole("menuitem", { name: "no connection" })).toBeDisabled();
  });
});

describe("ContextMenu groups", () => {
  it("draws a line between groups, leaving out empty ones", () => {
    render(
      <ContextMenu
        x={0}
        y={0}
        groups={[
          [
            { label: "Show", onSelect: vi.fn() },
            { label: "Copy", onSelect: vi.fn() },
          ],
          [],
          [{ label: "Refresh", onSelect: vi.fn() }],
        ]}
        onClose={vi.fn()}
      />,
    );
    const separators = screen.getAllByRole("separator");
    expect(separators).toHaveLength(1);
    expect(separators[0]?.previousElementSibling).toBe(
      screen.getByRole("menuitem", { name: "Copy" }),
    );
    expect(separators[0]?.nextElementSibling).toBe(
      screen.getByRole("menuitem", { name: "Refresh" }),
    );
  });
});
