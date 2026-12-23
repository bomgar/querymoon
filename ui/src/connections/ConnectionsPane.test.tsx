import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { FOCUS_EDITOR_EVENT } from "../editor/focus";
import { TransactionGuardProvider } from "../session/TransactionGuard";
import { fakeConnectionBackend, pgDetails } from "../test/connectionBackend";
import { fakeSessionBackend, sessionState } from "../test/sessionBackend";
import { defaultChildren, fakeTreeBackend, summary } from "../test/treeBackend";
import { ConnectionsPane, type DdlBackend, type FileBackend, NOT_DONE } from "./ConnectionsPane";

function fileBackend(overrides: Partial<FileBackend> = {}): FileBackend {
  return {
    open: vi.fn().mockResolvedValue(undefined),
    create: vi.fn(),
    rename: vi.fn(),
    duplicate: vi.fn(),
    isModified: vi.fn().mockResolvedValue(false),
    remove: vi.fn(),
    copy: vi.fn().mockResolvedValue(undefined),
    pastePlan: vi.fn().mockResolvedValue({ files: [], skipped: [] }),
    paste: vi.fn(),
    ...overrides,
  };
}

function ddlBackend(overrides: Partial<DdlBackend> = {}): DdlBackend {
  return {
    show: vi.fn().mockResolvedValue(undefined),
    copy: vi.fn().mockResolvedValue(undefined),
    newFile: vi.fn(),
    append: vi.fn(),
    ...overrides,
  };
}

/** Opens the context menu of table `users` of connection `local`. */
async function tableMenu() {
  fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
  fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
  fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Tables/ }));
  fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /users/ }));
}

const USERS = { kind: "relation", schema: "main", name: "users" };

/** Opens the context menu of `report.sql` in connection `local`'s SQL files. */
async function fileMenu() {
  fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
  fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /SQL files/ }));
  fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /report\.sql/ }));
}

describe("ConnectionsPane", () => {
  it("keeps shortcuts in the tree and returns focus to their invoker", async () => {
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
      />,
    );
    const tree = await screen.findByRole("tree");
    tree.focus();
    await userEvent.keyboard("j?");
    const dialog = screen.getByRole("dialog", { name: "Connections shortcuts" });
    expect(dialog).toHaveTextContent("/ · Ctrl+F");
    expect(dialog).toHaveTextContent("Shift+F10");
    await userEvent.keyboard("{Escape}");
    expect(tree).toHaveFocus();
    expect(screen.getByRole("treeitem", { selected: true })).toHaveTextContent("local");
    await userEvent.keyboard("m");
    expect(screen.getByRole("menu")).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    expect(tree).toHaveFocus();
    await userEvent.keyboard("/jk?m");
    expect(screen.getByRole("searchbox")).toHaveValue("jk?m");
    const button = screen.getByRole("button", { name: "Connections shortcuts" });
    await userEvent.click(button);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    expect(button).toHaveFocus();
  });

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
        fileBackend={fileBackend({ open })}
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
    const editor = document.createElement("textarea");
    document.body.append(editor);
    window.addEventListener(FOCUS_EDITOR_EVENT, () => editor.focus(), { once: true });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={fileBackend({ open, create })}
      />,
    );
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "New SQL file…" }));
    fireEvent.change(screen.getByLabelText(/File name/), { target: { value: "new" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(open).toHaveBeenCalledWith("/w/connections/local/sql/new.sql"));
    await waitFor(() => expect(editor).toHaveFocus());
    editor.remove();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("renames a SQL file in a dialog with the name prefilled", async () => {
    const rename = vi
      .fn()
      .mockRejectedValueOnce("other.sql already exists")
      .mockResolvedValueOnce("/w/connections/local/sql/renamed.sql");
    const files = fileBackend({ rename });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={files}
      />,
    );
    await fileMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "Rename…" }));
    expect(screen.getByRole("dialog", { name: "Rename report.sql" })).toBeInTheDocument();
    const input = screen.getByLabelText(/File name/) as HTMLInputElement;
    expect(input).toHaveValue("report.sql");
    // The stem is selected, ready to be typed over.
    expect([input.selectionStart, input.selectionEnd]).toEqual([0, "report".length]);
    fireEvent.change(input, { target: { value: "other" } });
    fireEvent.click(screen.getByRole("button", { name: "Rename" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("already exists");
    fireEvent.change(input, { target: { value: "renamed" } });
    fireEvent.click(screen.getByRole("button", { name: "Rename" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(rename).toHaveBeenLastCalledWith("local", "report.sql", "renamed");
    expect(files.open).not.toHaveBeenCalled();
  });

  it("duplicates a SQL file and opens the copy", async () => {
    const duplicate = vi.fn().mockResolvedValue("/w/connections/local/sql/report-copy.sql");
    const files = fileBackend({ duplicate });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={files}
      />,
    );
    await fileMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "Duplicate…" }));
    expect(screen.getByLabelText(/File name/)).toHaveValue("report-copy.sql");
    fireEvent.click(screen.getByRole("button", { name: "Duplicate" }));
    await waitFor(() =>
      expect(files.open).toHaveBeenCalledWith("/w/connections/local/sql/report-copy.sql"),
    );
    expect(duplicate).toHaveBeenCalledWith("local", "report.sql", "report-copy.sql");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("deletes a SQL file after asking, warning about unsaved changes", async () => {
    const remove = vi.fn().mockRejectedValueOnce("cannot delete").mockResolvedValueOnce(undefined);
    const isModified = vi.fn().mockResolvedValue(true);
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={fileBackend({ remove, isModified })}
      />,
    );
    await fileMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    const dialog = screen.getByRole("dialog", { name: "Delete report.sql?" });
    expect(dialog).toHaveTextContent("connections/local/sql/report.sql permanently");
    expect(await screen.findByText(/has unsaved changes/)).toBeInTheDocument();
    expect(isModified).toHaveBeenCalledWith("local", "report.sql");
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("cannot delete");
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(remove).toHaveBeenCalledWith("local", "report.sql");
  });

  it("asks without a warning when the file is unmodified", async () => {
    const isModified = vi.fn().mockResolvedValue(false);
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={fileBackend({ isModified })}
      />,
    );
    await fileMenu();
    for (let i = 0; i < 2; i++) {
      fireEvent.contextMenu(screen.getByRole("treeitem", { name: /report\.sql/ }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
      await waitFor(() => expect(screen.getByRole("button", { name: "Delete" })).toBeEnabled());
      expect(isModified).toHaveBeenCalledTimes(i + 1);
      expect(screen.queryByText(/unsaved changes/)).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(screen.queryByRole("dialog")).toBeNull();
    }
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

  it("copies and cuts SQL files with the keyboard and shows failures", async () => {
    const copy = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce("no clipboard");
    const files = fileBackend({ copy });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={files}
      />,
    );
    await fileMenu();
    fireEvent.keyDown(document, { key: "Escape" });
    const tree = screen.getByRole("tree");
    fireEvent.keyDown(tree, { key: "c", ctrlKey: true });
    expect(copy).toHaveBeenLastCalledWith("local", "report.sql", false);
    fireEvent.keyDown(tree, { key: "x", ctrlKey: true });
    expect(copy).toHaveBeenLastCalledWith("local", "report.sql", true);
    expect(await screen.findByRole("alert")).toHaveTextContent("no clipboard");
  });

  it("pastes free names at once and asks for taken ones, one after another", async () => {
    const plan = {
      files: [
        { source: "/x/a.sql", name: "a.sql", cut: false, taken: false, suggestion: "a.sql" },
        { source: "/x/b.sql", name: "b.sql", cut: true, taken: true, suggestion: "b-copy.sql" },
        { source: "/x/c.sql", name: "c.sql", cut: false, taken: true, suggestion: "c-copy.sql" },
      ],
      skipped: ["notes.txt"],
    };
    const paste = vi.fn().mockResolvedValue("/w/pasted.sql");
    const files = fileBackend({ pastePlan: vi.fn().mockResolvedValue(plan), paste });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={files}
      />,
    );
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Paste" }));
    // A cut file is moved.
    expect(await screen.findByRole("dialog", { name: "Move b.sql" })).toBeInTheDocument();
    expect(paste).toHaveBeenCalledWith("local", "/x/a.sql", "a.sql");
    expect(screen.getByLabelText(/File name/)).toHaveValue("b-copy.sql");
    fireEvent.click(screen.getByRole("button", { name: "Move" }));
    expect(await screen.findByRole("dialog", { name: "Paste c.sql" })).toBeInTheDocument();
    expect(paste).toHaveBeenLastCalledWith("local", "/x/b.sql", "b-copy.sql");
    // Cancel skips the file.
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.getByRole("alert")).toHaveTextContent("Not pasted (not SQL files): notes.txt");
    expect(paste).toHaveBeenCalledTimes(2);
  });

  it("pastes with the keyboard and shows a failed paste plan", async () => {
    const pastePlan = vi.fn().mockRejectedValue("cannot read the clipboard");
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={fileBackend({ pastePlan })}
      />,
    );
    fireEvent.click(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.keyDown(screen.getByRole("tree"), { key: "v", ctrlKey: true });
    expect(await screen.findByRole("alert")).toHaveTextContent("cannot read the clipboard");
    expect(pastePlan).toHaveBeenCalledWith("local");
  });

  it("pastes once at a time", async () => {
    let planned: (plan: { files: never[]; skipped: string[] }) => void = () => {};
    const pastePlan = vi.fn(
      () =>
        new Promise<{ files: never[]; skipped: string[] }>((resolve) => {
          planned = resolve;
        }),
    );
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={fileBackend({ pastePlan })}
      />,
    );
    fireEvent.click(await screen.findByRole("treeitem", { name: /local/ }));
    const tree = screen.getByRole("tree");
    fireEvent.keyDown(tree, { key: "v", ctrlKey: true });
    fireEvent.keyDown(tree, { key: "v", ctrlKey: true });
    expect(pastePlan).toHaveBeenCalledTimes(1);
    planned({ files: [], skipped: ["n.txt"] });
    expect(await screen.findByRole("alert")).toHaveTextContent("n.txt");
    // Done: the next paste runs.
    fireEvent.keyDown(tree, { key: "v", ctrlKey: true });
    expect(pastePlan).toHaveBeenCalledTimes(2);
  });

  it("copies the names of database objects", async () => {
    const copyName = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce("no clipboard");
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        copyName={copyName}
      />,
    );
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    const schema = await screen.findByRole("treeitem", { name: /main/ });
    fireEvent.click(schema);
    fireEvent.keyDown(screen.getByRole("tree"), { key: "c", ctrlKey: true });
    expect(copyName).toHaveBeenCalledWith("local", "main");
    fireEvent.contextMenu(schema);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy name" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("no clipboard");
  });

  it("shows and copies the DDL of a table, reporting failures", async () => {
    const focused = vi.fn();
    window.addEventListener(FOCUS_EDITOR_EVENT, focused);
    const ddl = ddlBackend({ copy: vi.fn().mockRejectedValue("users no longer exists") });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        ddlBackend={ddl}
      />,
    );
    await tableMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "Show DDL" }));
    await waitFor(() => expect(focused).toHaveBeenCalled());
    expect(ddl.show).toHaveBeenCalledWith("local", USERS);
    fireEvent.contextMenu(screen.getByRole("treeitem", { name: /users/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy DDL" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("users no longer exists");
    expect(ddl.copy).toHaveBeenCalledWith("local", USERS);
    window.removeEventListener(FOCUS_EDITOR_EVENT, focused);
  });

  it("saves the DDL to a new SQL file named after the object and opens it", async () => {
    const files = fileBackend();
    const ddl = ddlBackend({
      newFile: vi.fn().mockResolvedValue("/w/connections/local/sql/users.sql"),
    });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={files}
        ddlBackend={ddl}
      />,
    );
    await tableMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "Save DDL to new SQL file…" }));
    expect(screen.getByRole("dialog", { name: "Save the DDL of users" })).toBeInTheDocument();
    expect(screen.getByLabelText(/File name/)).toHaveValue("users.sql");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(files.open).toHaveBeenCalledWith("/w/connections/local/sql/users.sql"),
    );
    expect(ddl.newFile).toHaveBeenCalledWith("local", USERS, "users.sql");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("appends the DDL to one of the connection's SQL files and opens it", async () => {
    const files = fileBackend();
    const ddl = ddlBackend({
      append: vi
        .fn()
        .mockResolvedValueOnce("/w/connections/local/sql/report.sql")
        .mockRejectedValueOnce("the buffer is not modifiable"),
    });
    render(
      <ConnectionsPane
        treeBackend={fakeTreeBackend([summary("local")]).backend}
        connectionBackend={fakeConnectionBackend().backend}
        fileBackend={files}
        ddlBackend={ddl}
      />,
    );
    await tableMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "Append DDL to SQL file" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "report.sql" }));
    await waitFor(() =>
      expect(files.open).toHaveBeenCalledWith("/w/connections/local/sql/report.sql"),
    );
    expect(ddl.append).toHaveBeenCalledWith("local", USERS, "report.sql");
    fireEvent.contextMenu(screen.getByRole("treeitem", { name: /users/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Append DDL to SQL file" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "report.sql" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("the buffer is not modifiable");
  });

  it("says when there is no SQL file to append to", async () => {
    const tree = fakeTreeBackend([summary("local")], (ref) =>
      Promise.resolve(ref.kind === "sqlFolder" ? [] : defaultChildren(ref)),
    );
    render(
      <ConnectionsPane
        treeBackend={tree.backend}
        connectionBackend={fakeConnectionBackend().backend}
      />,
    );
    await tableMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "Append DDL to SQL file" }));
    expect(await screen.findByRole("menuitem", { name: "No SQL files yet" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });
});
