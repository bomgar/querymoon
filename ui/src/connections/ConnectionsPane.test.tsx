import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { FOCUS_EDITOR_EVENT } from "../editor/focus";
import { TransactionGuardProvider } from "../session/TransactionGuard";
import { fakeConnectionBackend, pgDetails } from "../test/connectionBackend";
import { fakeSessionBackend, sessionState } from "../test/sessionBackend";
import { fakeTreeBackend, summary } from "../test/treeBackend";
import { ConnectionsPane, NOT_DONE } from "./ConnectionsPane";

describe("ConnectionsPane", () => {
  it("opens the create dialog from the header and closes it after saving", async () => {
    const conn = fakeConnectionBackend();
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([]).backend}
        connectionBackend={conn.backend}
      />,
    );
    fireEvent.click(screen.getAllByRole("button", { name: "New connection" })[0] as HTMLElement);
    expect(screen.getByRole("dialog", { name: "New connection" })).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText(/Id/), { target: { value: "f" } });
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "sqlite" } });
    fireEvent.change(screen.getByLabelText("Database file"), { target: { value: "a.db" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("edits and deletes from the context menu", async () => {
    const conn = fakeConnectionBackend(pgDetails);
    const remove = vi.fn().mockResolvedValue(undefined);
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={conn.backend}
        remove={remove}
      />,
    );
    const row = await screen.findByRole("treeitem", { name: /local/ });
    screen.getByRole("tree").focus();
    fireEvent.contextMenu(row);
    fireEvent.click(screen.getByRole("menuitem", { name: "Edit…" }));
    expect(
      await screen.findByRole("dialog", { name: "Edit connection local" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect((screen.getByLabelText("Host") as HTMLInputElement).value).toBe("db"),
    );
    // Focused in an effect that may run after the commit that filled the form.
    await waitFor(() => expect(screen.getByLabelText("Display name")).toHaveFocus());
    // Closing returns focus to the tree the dialog was opened from.
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("tree")).toHaveFocus();
    fireEvent.contextMenu(row);
    fireEvent.click(screen.getByRole("menuitem", { name: "Edit…" }));
    await waitFor(() =>
      expect((screen.getByLabelText("Host") as HTMLInputElement).value).toBe("db"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    fireEvent.contextMenu(row);
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.contextMenu(row);
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith("local"));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("settles an open transaction before disconnecting, saving or deleting", async () => {
    const conn = fakeConnectionBackend(pgDetails);
    const tree = fakeTreeBackend([summary("local", { status: { state: "connected" } })]);
    const remove = vi.fn().mockResolvedValue(undefined);
    const sessions = fakeSessionBackend([
      sessionState({ connectionId: "local", label: "local", transaction: "active" }),
    ]);
    render(
      <TransactionGuardProvider backend={sessions.backend}>
        <ConnectionsPane
          treeBackend={tree.backend}
          connectionBackend={conn.backend}
          remove={remove}
        />
      </TransactionGuardProvider>,
    );
    const row = await screen.findByRole("treeitem", { name: /local/ });
    const menu = (item: string) => {
      fireEvent.contextMenu(row);
      fireEvent.click(screen.getByRole("menuitem", { name: item }));
    };

    // Disconnect: cancelled keeps the session, rollback lets it go.
    menu("Disconnect");
    const ask = await screen.findByRole("dialog", { name: "Open transaction on local" });
    expect(ask).toHaveTextContent("Before disconnecting");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(tree.disconnected).toEqual([]);
    menu("Disconnect");
    fireEvent.click(await screen.findByRole("button", { name: "Rollback" }));
    await waitFor(() => expect(tree.disconnected).toEqual(["local"]));
    expect(sessions.calls).toEqual(["rollback local"]);

    // Delete: asked after confirming; cancelling it says why nothing happened.
    sessions.push("local", { transaction: "active" });
    menu("Delete…");
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    const question = await screen.findByRole("dialog", { name: "Open transaction on local" });
    // Its keys are handled once its effects ran (it took focus then).
    await waitFor(() => expect(question).toContainElement(document.activeElement as HTMLElement));
    fireEvent.keyDown(document, { key: "Escape" });
    expect(await screen.findByRole("alert")).toHaveTextContent(NOT_DONE);
    expect(remove).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    fireEvent.click(await screen.findByRole("button", { name: "Commit" }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith("local"));

    // Save of an edited connection.
    sessions.push("local", { transaction: "active" });
    menu("Edit…");
    await waitFor(() =>
      expect((screen.getByLabelText("Host") as HTMLInputElement).value).toBe("db"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByRole("dialog", { name: "Open transaction on local" });
    fireEvent.click(screen.getByRole("button", { name: "Commit" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(sessions.calls).toEqual(["rollback local", "commit local", "commit local"]);
  });

  it("opens files, focuses the editor and shows open errors", async () => {
    const open = vi
      .fn()
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce("outside the working directory");
    const focused = vi.fn();
    window.addEventListener(FOCUS_EDITOR_EVENT, focused);
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={{ open, create: vi.fn() }}
      />,
    );
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /SQL files/ }));
    const file = await screen.findByRole("treeitem", { name: /report\.sql/ });
    fireEvent.doubleClick(file);
    await waitFor(() => expect(focused).toHaveBeenCalled());
    fireEvent.doubleClick(file);
    expect(await screen.findByRole("alert")).toHaveTextContent("outside the working directory");
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("alert")).toBeNull();
    window.removeEventListener(FOCUS_EDITOR_EVENT, focused);
  });

  it("creates a new SQL file and opens it", async () => {
    const open = vi.fn().mockResolvedValue(undefined);
    const create = vi.fn().mockResolvedValue("/w/connections/local/sql/new.sql");
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={{ open, create }}
      />,
    );
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "New SQL file…" }));
    fireEvent.change(screen.getByLabelText(/File name/), { target: { value: "new" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(open).toHaveBeenCalledWith("/w/connections/local/sql/new.sql"));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("settles an open transaction before switching the database and shows failures", async () => {
    const tree = fakeTreeBackend([summary("pg", { engine: "postgres" })], (ref) =>
      Promise.resolve(
        ref.kind === "connection"
          ? [
              { kind: "database", connectionId: "pg", name: "app", active: true },
              { kind: "database", connectionId: "pg", name: "other", active: false },
            ]
          : [],
      ),
    );
    const sessions = fakeSessionBackend([
      sessionState({ connectionId: "pg", label: "pg", transaction: "active" }),
    ]);
    render(
      <TransactionGuardProvider backend={sessions.backend}>
        <ConnectionsPane treeBackend={tree.backend} />
      </TransactionGuardProvider>,
    );
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /pg/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^other/ }));
    const ask = await screen.findByRole("dialog", { name: "Open transaction on pg" });
    expect(ask).toHaveTextContent("Before switching the database");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(tree.switched).toEqual([]);
    fireEvent.doubleClick(screen.getByRole("treeitem", { name: /^other/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Rollback" }));
    await waitFor(() => expect(tree.switched).toEqual(["pg other"]));
    // Without a transaction it switches at once; a failure is shown.
    tree.failSwitch("database is gone");
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^other/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent("database is gone");
  });

  it("sets the default schema, refreshes the tree and shows failures", async () => {
    const fake = fakeTreeBackend([summary("pg", { engine: "postgres" })]);
    const change = vi
      .fn()
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce("the server refused");
    render(<ConnectionsPane treeBackend={fake.backend} changeDefaultSchema={change} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /pg/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Use as default schema" }));
    await waitFor(() => expect(change).toHaveBeenCalledWith("pg", "main"));
    // The tree reloads (refresh asks the backend to drop cached metadata).
    await waitFor(() => expect(fake.refreshed).toEqual(["pg"]));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Use as default schema" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("the server refused");
  });
});
