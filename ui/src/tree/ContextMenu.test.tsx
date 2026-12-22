import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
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
  it.each(["Enter", " "])("wraps, skips disabled items and selects with %s", async (key) => {
    const select = vi.fn();
    const close = vi.fn();
    render(
      <ContextMenu
        x={10}
        y={20}
        groups={[
          [
            { label: "Disabled", disabled: true },
            { label: "Copy", shortcut: "Ctrl+C" },
          ],
          [
            { label: "Unavailable", disabled: true },
            { label: "Edit", onSelect: select },
            { label: "Refresh" },
          ],
        ]}
        onClose={close}
      />,
    );
    const copy = screen.getByRole("menuitem", { name: "Copy" });
    const edit = screen.getByRole("menuitem", { name: "Edit" });
    const refresh = screen.getByRole("menuitem", { name: "Refresh" });
    expect(copy).toHaveFocus();
    const move = async (key: string, target: HTMLElement) => {
      fireEvent.keyDown(document.activeElement as HTMLElement, { key });
      await waitFor(() => expect(target).toHaveFocus());
    };
    await move("ArrowUp", refresh);
    await move("ArrowDown", copy);
    await move("End", refresh);
    await move("Home", copy);
    await move("ArrowDown", edit);
    fireEvent.keyDown(edit, { key });
    expect(select).toHaveBeenCalledTimes(1);
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("keeps a space in a multi-word search from selecting the current action", async () => {
    const user = userEvent.setup();
    const select = vi.fn();
    const close = vi.fn();
    render(
      <ContextMenu
        x={0}
        y={0}
        groups={[[{ label: "Edit cell" }, { label: "Set NULL", onSelect: select }]]}
        onClose={close}
      />,
    );
    await user.keyboard("set");
    await waitFor(() => expect(screen.getByRole("menuitem", { name: "Set NULL" })).toHaveFocus());
    await user.keyboard(" ");
    expect(select).not.toHaveBeenCalled();
    expect(close).not.toHaveBeenCalled();
  });

  it("finds enabled actions by typing their label", async () => {
    render(
      <ContextMenu
        x={0}
        y={0}
        groups={[[{ label: "Copy" }, { label: "Save", disabled: true }, { label: "Show DDL" }]]}
        onClose={vi.fn()}
      />,
    );
    fireEvent.keyDown(screen.getByRole("menuitem", { name: "Copy" }), { key: "s" });
    await waitFor(() => expect(screen.getByRole("menuitem", { name: "Show DDL" })).toHaveFocus());
  });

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
    fireEvent.pointerMove(parent, { pointerType: "mouse" });
    await waitFor(() => expect(parent).toHaveAttribute("aria-expanded", "true"));

    const item = await screen.findByRole("menuitem", { name: "a.sql" });
    // Hovering opened it: focus stays where it was.
    expect(item).not.toHaveFocus();
    fireEvent.pointerMove(screen.getByRole("menuitem", { name: "Other" }), {
      pointerType: "mouse",
    });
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
    expect(screen.getByRole("menuitem", { name: "none here" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    fireEvent.keyDown(item, { key: "ArrowLeft" });
    expect(parent).toHaveFocus();
    expect(screen.queryByRole("menu", { name: "Append to" })).toBeNull();
  });

  it("moves focus in when hovered first, then clicked", async () => {
    const { parent } = renderSubmenu(() => Promise.resolve([{ label: "c.sql" }]));
    fireEvent.pointerMove(parent, { pointerType: "mouse" });
    const item = await screen.findByRole("menuitem", { name: "c.sql" });
    fireEvent.click(parent);
    await waitFor(() => expect(item).toHaveFocus());
  });

  it("ignores an earlier request after leaving and reopening a loading submenu", async () => {
    let finish!: (items: MenuItem[]) => void;
    const pending = new Promise<MenuItem[]>((resolve) => {
      finish = resolve;
    });
    const load = vi
      .fn()
      .mockReturnValueOnce(pending)
      .mockResolvedValue([{ label: "current.sql" }]);
    const { parent } = renderSubmenu(load);
    fireEvent.keyDown(parent, { key: "ArrowRight" });
    const loading = screen.getByRole("menu", { name: "Append to" });
    expect(loading).toHaveTextContent("Loading…");
    expect(loading).toHaveFocus();
    fireEvent.keyDown(loading, { key: "ArrowLeft" });
    expect(parent).toHaveFocus();
    fireEvent.keyDown(parent, { key: "ArrowRight" });
    const current = await screen.findByRole("menuitem", { name: "current.sql" });
    await act(async () => finish([{ label: "old.sql" }]));
    expect(current).toHaveFocus();
    expect(screen.queryByText("old.sql")).toBeNull();
  });

  it("shows why its items could not be loaded", async () => {
    const { parent } = renderSubmenu(() => Promise.reject("no connection"));
    fireEvent.click(parent);
    expect(await screen.findByRole("menuitem", { name: "no connection" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });
});

describe("ContextMenu groups", () => {
  it("clears the highlight when the pointer moves onto a divider", async () => {
    const user = userEvent.setup();
    render(
      <ContextMenu
        x={0}
        y={0}
        groups={[[{ label: "Show" }, { label: "Copy" }], [{ label: "Refresh" }]]}
        onClose={vi.fn()}
      />,
    );
    const first = screen.getByRole("menuitem", { name: "Show" });
    const copy = screen.getByRole("menuitem", { name: "Copy" });
    expect(first).toHaveFocus();
    await user.hover(copy);
    expect(copy).toHaveAttribute("data-highlighted");
    await user.hover(screen.getByRole("separator"));
    expect(screen.getByRole("menu")).toHaveFocus();
    expect(first).not.toHaveAttribute("data-highlighted");
    expect(copy).not.toHaveAttribute("data-highlighted");
    await user.keyboard("{ArrowDown}");
    expect(first).toHaveFocus();
  });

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
