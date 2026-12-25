import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ActiveBuffer, GroupKind, NodeRef, TreeNode } from "../backend";
import { defaultChildren, fakeTreeBackend, summary } from "../test/treeBackend";
import { type ConnectionActions, ConnectionTree } from "./ConnectionTree";
import styles from "./ConnectionTree.module.css";
import { type TreeBackend, useConnectionTree } from "./useConnectionTree";
import { useTreeSearch } from "./useTreeSearch";

function Harness({
  backend,
  actions,
  active,
  isMac = false,
}: {
  backend: TreeBackend;
  actions: ConnectionActions;
  active?: ActiveBuffer;
  isMac?: boolean;
}) {
  const tree = useConnectionTree(backend);
  return <ConnectionTree tree={tree} actions={actions} active={active} isMac={isMac} />;
}

/** Like `Harness`, with the search box above the tree. */
function SearchHarness({ backend }: { backend: TreeBackend }) {
  const tree = useConnectionTree(backend);
  const search = useTreeSearch(tree, backend);
  return <ConnectionTree tree={tree} actions={actions()} search={search} />;
}

function actions(): ConnectionActions {
  return {
    onNew: vi.fn(),
    onEdit: vi.fn(),
    onDelete: vi.fn(),
    onOpenFile: vi.fn(),
    onSetDefaultSchema: vi.fn(),
    onNewFile: vi.fn(),
    onRenameFile: vi.fn(),
    onDuplicateFile: vi.fn(),
    onDeleteFile: vi.fn(),
    onShowDdl: vi.fn(),
    onCopyDdl: vi.fn(),
    onNewDdlFile: vi.fn(),
    onAppendDdl: vi.fn(),
    sqlFiles: vi.fn(() => Promise.resolve([])),
    onCopyFile: vi.fn(),
    onPasteFiles: vi.fn(),
    onCopyName: vi.fn(),
  };
}

function text(el: Element | undefined): string {
  const label = el?.querySelector(`.${styles.label}`)?.textContent ?? "";
  const detail = el?.querySelector(`.${styles.detail}`)?.textContent ?? "";
  return label + detail;
}

function items() {
  return screen.getAllByRole("treeitem").map(text);
}

/** A PostgreSQL connection with an active and another database. */
function pgChildren(ref: NodeRef): Promise<TreeNode[]> {
  return Promise.resolve(
    ref.kind === "connection"
      ? [
          { kind: "database", connectionId: "pg", name: "app", active: true },
          { kind: "database", connectionId: "pg", name: "other", active: false },
        ]
      : defaultChildren(ref),
  );
}

describe("ConnectionTree", () => {
  it("includes indentation and right padding in the row width", async () => {
    const fake = fakeTreeBackend([summary("demo")]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    const row = await screen.findByRole("treeitem");
    expect(getComputedStyle(row).boxSizing).toBe("border-box");
  });

  it("shows a loading state, then connections with status marks", async () => {
    const fake = fakeTreeBackend([
      summary("a", { status: { state: "connected" } }),
      summary("b", { status: { state: "failed", message: "refused" } }),
      summary("c", { configError: "line 1: bad", engine: null }),
    ]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    expect(screen.getByText("Loading connections…")).toBeInTheDocument();
    await waitFor(() => expect(items()).toHaveLength(3));
    expect(screen.getByRole("img", { name: "connected" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "refused" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "invalid configuration" })).toHaveAttribute(
      "title",
      "line 1: bad",
    );
    expect(screen.getAllByRole("treeitem")[2]).not.toHaveAttribute("aria-expanded");
  });

  it("offers to create the first connection", async () => {
    const acts = actions();
    render(<Harness backend={fakeTreeBackend([]).backend} actions={acts} />);
    fireEvent.click(await screen.findByRole("button", { name: "New connection" }));
    expect(acts.onNew).toHaveBeenCalled();
  });

  it("reports a failing connection list", async () => {
    const fake = fakeTreeBackend();
    fake.backend.list = () => Promise.reject("no permission");
    render(<Harness backend={fake.backend} actions={actions()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Cannot list connections: no permission",
    );
  });

  it("ends up unchanged after a double-click on the chevron", async () => {
    const fake = fakeTreeBackend([summary("local")]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    const row = await screen.findByRole("treeitem", { name: /local/ });
    await userEvent.dblClick(row.querySelector(`.${styles.chevron}`) as HTMLElement);
    expect(row).toHaveAttribute("aria-expanded", "false");
    expect(items()).toHaveLength(1);
  });

  it("expands with double-click and chevron, showing loading and children", async () => {
    let release: () => void = () => {};
    const fake = fakeTreeBackend([summary("local")]);
    const original = fake.backend.children;
    fake.backend.children = (ref) =>
      new Promise((resolve) => {
        release = () => resolve(original(ref));
      });
    render(<Harness backend={fake.backend} actions={actions()} />);
    const row = await screen.findByRole("treeitem", { name: /local/ });
    fireEvent.doubleClick(row);
    expect(screen.getByText("Loading…")).toBeInTheDocument();
    await act(async () => release());
    await waitFor(() => expect(items()).toContain("SQL files1"));
    expect(row).toHaveAttribute("aria-expanded", "true");
    const sql = screen.getByRole("treeitem", { name: /SQL files/ });
    const chevron = sql.querySelector(`.${styles.chevron}`) as HTMLElement;
    fireEvent.click(chevron.querySelector("svg") as SVGElement);
    expect(chevron.querySelector(".tabler-icon-chevron-down")).not.toBeNull();
    await act(async () => release());
    await waitFor(() => expect(items()).toContain("report.sql"));
  });

  it("shows errors loading children", async () => {
    const fake = fakeTreeBackend([summary("local")], () => Promise.reject("connection refused"));
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent("connection refused");
    expect(screen.getByTitle("connection refused")).toBeInTheDocument();
  });

  it("jumps to unmounted rows and retains the active descendant on manual scroll", async () => {
    const fake = fakeTreeBackend(Array.from({ length: 1000 }, (_, i) => summary(`db${i}`)));
    const a = actions();
    render(<Harness backend={fake.backend} actions={a} />);
    const tree = await screen.findByRole("tree");
    Object.defineProperty(tree, "scrollHeight", { value: 22000 });
    expect(screen.getAllByRole("treeitem").length).toBeLessThan(50);
    expect(screen.queryByText("db999")).toBeNull();
    // Focus belongs to the tree even when a clicked row leaves the window.
    screen.getByRole("treeitem", { name: /db0/ }).focus();
    fireEvent.click(screen.getByText("db0"));
    fireEvent.keyDown(tree, { key: "End" });
    expect(tree.scrollTop).toBe(21600);
    fireEvent.scroll(tree);
    const last = screen.getByRole("treeitem", { name: /db999/ });
    expect(tree).toHaveFocus();
    expect(last).toHaveAttribute("aria-setsize", "1000");
    expect(last).toHaveAttribute("aria-posinset", "1000");
    tree.scrollTop = 5000;
    fireEvent.scroll(tree);
    expect(document.getElementById(tree.getAttribute("aria-activedescendant") ?? "")).toBe(last);
    expect(screen.queryByText("db998")).toBeNull();
    fireEvent.keyDown(tree, { key: "F10", shiftKey: true });
    fireEvent.click(screen.getByRole("menuitem", { name: "Edit…" }));
    expect(a.onEdit).toHaveBeenCalledWith("db999");
    expect(tree).toHaveFocus();
    fireEvent.keyDown(tree, { key: "Home" });
    expect(tree.scrollTop).toBe(0);
  });

  it("navigates with the keyboard", async () => {
    const fake = fakeTreeBackend([summary("a"), summary("b")]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    await waitFor(() => expect(items()).toHaveLength(2));
    const tree = screen.getByRole("tree");
    const selected = () =>
      text(
        screen.getAllByRole("treeitem").find((el) => el.getAttribute("aria-selected") === "true"),
      );

    fireEvent.keyDown(tree, { key: "ArrowDown" });
    expect(selected()).toBe("asqlite");
    fireEvent.keyDown(tree, { key: "ArrowRight" });
    await waitFor(() => expect(items()).toHaveLength(4));
    fireEvent.keyDown(tree, { key: "ArrowRight" });
    expect(selected()).toBe("SQL files1");
    fireEvent.keyDown(tree, { key: "ArrowLeft" });
    expect(selected()).toBe("asqlite");
    fireEvent.keyDown(tree, { key: "ArrowLeft" });
    expect(items()).toHaveLength(2);
    fireEvent.keyDown(tree, { key: "End" });
    expect(selected()).toBe("bsqlite");
    fireEvent.keyDown(tree, { key: "ArrowUp" });
    fireEvent.keyDown(tree, { key: "Home" });
    expect(selected()).toBe("asqlite");
    fireEvent.keyDown(tree, { key: "Enter" });
    await waitFor(() => expect(items()).toHaveLength(4));
    fireEvent.keyDown(tree, { key: "Enter" });
    expect(items()).toHaveLength(2);
    // Unhandled keys are ignored.
    fireEvent.keyDown(tree, { key: "x" });
  });

  it("offers connection actions in the context menu", async () => {
    const acts = actions();
    const fake = fakeTreeBackend([summary("a", { status: { state: "connected" } })]);
    render(<Harness backend={fake.backend} actions={acts} />);
    const row = await screen.findByRole("treeitem", { name: /a/ });
    const open = () => fireEvent.contextMenu(row, { clientX: 10, clientY: 20 });
    const menuItems = () =>
      within(screen.getByRole("menu"))
        .getAllByRole("menuitem")
        .map((m) => m.textContent);

    open();
    expect(menuItems()).toEqual([
      "Disconnect",
      "Refresh",
      "New SQL file…",
      "PasteCtrl+V",
      "Edit…",
      "Delete…",
    ]);
    fireEvent.click(screen.getByRole("menuitem", { name: "Edit…" }));
    expect(acts.onEdit).toHaveBeenCalledWith("a");
    expect(screen.queryByRole("menu")).toBeNull();

    open();
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete…" }));
    expect(acts.onDelete).toHaveBeenCalledWith("a");

    open();
    fireEvent.click(screen.getByRole("menuitem", { name: "Disconnect" }));
    await waitFor(() => expect(fake.disconnected).toEqual(["a"]));

    open();
    fireEvent.click(screen.getByRole("menuitem", { name: "Refresh" }));

    open();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    open();
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("offers connect for disconnected and only edit/delete for broken connections", async () => {
    const fake = fakeTreeBackend([
      summary("a"),
      summary("bad", { configError: "x", engine: null }),
    ]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    await waitFor(() => expect(items()).toHaveLength(2));
    const [a, bad] = screen.getAllByRole("treeitem") as [HTMLElement, HTMLElement];
    fireEvent.contextMenu(a);
    fireEvent.click(screen.getByRole("menuitem", { name: "Connect" }));
    await waitFor(() => expect(items().length).toBeGreaterThan(2));
    fireEvent.contextMenu(bad);
    expect(
      within(screen.getByRole("menu"))
        .getAllByRole("menuitem")
        .map((m) => m.textContent),
    ).toEqual(["Edit…", "Delete…"]);
  });

  it("offers refresh on child rows and nothing on messages; opens via keyboard", async () => {
    const fake = fakeTreeBackend([summary("a")], (ref) =>
      Promise.resolve(
        ref.kind === "connection"
          ? [
              { kind: "sqlFolder", connectionId: "a", count: 0 },
              { kind: "message", text: "cannot connect", error: true },
            ]
          : [],
      ),
    );
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /a/ }));
    const message = await screen.findByRole("alert");
    expect(message).toHaveTextContent("cannot connect");
    const folder = screen.getByRole("treeitem", { name: /SQL files/ });
    expect(folder).toHaveAttribute("aria-setsize", "1");
    fireEvent.keyDown(screen.getByRole("tree"), { key: "End" });
    expect(folder).toHaveAttribute("aria-selected", "true");
    expect(message.classList).toContain(styles.error);
    fireEvent.contextMenu(message);
    expect(screen.queryByRole("menu")).toBeNull();
    fireEvent.click(folder);
    fireEvent.keyDown(screen.getByRole("tree"), { key: "F10", shiftKey: true });
    expect(screen.getByRole("menuitem", { name: "Refresh connection" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitem", { name: "Refresh connection" }));
    // The tree reloads once the catalog refresh is done.
    await waitFor(() => expect(fake.calls.filter((c) => c.kind === "connection")).toHaveLength(2));
    expect(await screen.findByRole("alert")).toHaveTextContent("cannot connect");
    expect(fake.refreshed).toEqual(["a"]);
    fireEvent.keyDown(screen.getByRole("tree"), { key: "F10" });
    expect(screen.queryByRole("menu")).toBeNull();
    screen.getByRole("tree").focus();
    fireEvent.keyDown(screen.getByRole("tree"), { key: "ContextMenu" });
    expect(screen.getByRole("menu")).toBeInTheDocument();
    expect(screen.getAllByRole("menuitem")[0]).toHaveFocus();
    // Closing the menu gives focus back to the tree.
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(screen.getByRole("tree")).toHaveFocus();
  });

  it("hook state can be driven directly", async () => {
    const fake = fakeTreeBackend();
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.select("c:local"));
    expect(result.current.selected).toBe("c:local");
  });

  it("opens SQL files by double-click, Enter and context menu", async () => {
    const acts = actions();
    const fake = fakeTreeBackend([summary("local")]);
    render(<Harness backend={fake.backend} actions={acts} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /SQL files/ }));
    const file = await screen.findByRole("treeitem", { name: /report\.sql/ });
    fireEvent.doubleClick(file);
    expect(acts.onOpenFile).toHaveBeenLastCalledWith("/w/report.sql");

    fireEvent.click(file);
    fireEvent.keyDown(screen.getByRole("tree"), { key: "Enter" });
    expect(acts.onOpenFile).toHaveBeenCalledTimes(2);

    fireEvent.contextMenu(file);
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Open",
      "CutCtrl+X",
      "CopyCtrl+C",
      "PasteCtrl+V",
      "Rename…F2",
      "Duplicate…",
      "Refresh connection",
      "Delete…Delete",
    ]);
    fireEvent.click(screen.getByRole("menuitem", { name: "Open" }));
    expect(acts.onOpenFile).toHaveBeenCalledTimes(3);
    for (const [label, action] of [
      ["Rename…", acts.onRenameFile],
      ["Duplicate…", acts.onDuplicateFile],
      ["Delete…", acts.onDeleteFile],
    ] as const) {
      fireEvent.contextMenu(file);
      fireEvent.click(screen.getByRole("menuitem", { name: label }));
      expect(action).toHaveBeenCalledWith("local", "report.sql");
    }

    // Enter on a leaf that is not a file does nothing.
    fireEvent.doubleClick(screen.getByRole("treeitem", { name: /main/ }));
    const group = await screen.findByRole("treeitem", { name: /Tables/ });
    fireEvent.doubleClick(group);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^users/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^Columns/ }));
    const column = await screen.findByRole("treeitem", { name: /^id/ });
    fireEvent.click(column);
    fireEvent.keyDown(screen.getByRole("tree"), { key: "Enter" });
    fireEvent.doubleClick(column);
    expect(acts.onOpenFile).toHaveBeenCalledTimes(3);
  });

  it("switches databases by double-click, Enter and context menu; a click only selects", async () => {
    const fake = fakeTreeBackend([summary("pg", { engine: "postgres" })], pgChildren);
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /pg/ }));
    const active = await screen.findByRole("treeitem", { name: /^app active/ });
    expect(active).toHaveAttribute("data-active-database");
    expect(active).toHaveAttribute("aria-expanded", "false");
    const other = screen.getByRole("treeitem", { name: /^other/ });
    expect(other).not.toHaveAttribute("aria-expanded");
    fireEvent.click(other);
    expect(fake.switched).toEqual([]);
    fireEvent.doubleClick(other);
    await waitFor(() => expect(fake.switched).toEqual(["pg other"]));
    fireEvent.click(await screen.findByRole("treeitem", { name: /^other/ }));
    fireEvent.keyDown(screen.getByRole("tree"), { key: "Enter" });
    await waitFor(() => expect(fake.switched).toHaveLength(2));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /^other/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Switch to database" }));
    await waitFor(() => expect(fake.switched).toHaveLength(3));
    // The active database expands instead and offers no switch.
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /^app active/ }));
    expect(screen.getAllByRole("menuitem").map((m) => m.textContent)).toEqual([
      "Copy nameCtrl+C",
      "Refresh connection",
    ]);
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.doubleClick(screen.getByRole("treeitem", { name: /^app active/ }));
    expect(await screen.findByRole("treeitem", { name: /public/ })).toBeInTheDocument();
  });

  it("shows a table's columns and indexes in folders", async () => {
    const fake = fakeTreeBackend([summary("local")]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Tables/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^users/ }));
    expect(await screen.findByRole("treeitem", { name: /^Columns/ })).toBeInTheDocument();
    fireEvent.doubleClick(screen.getByRole("treeitem", { name: /^Indexes/ }));
    const index = await screen.findByRole("treeitem", { name: /users_name/ });
    expect(index).toHaveTextContent("name · unique");
    expect(index.querySelector("[data-icon='index']")).not.toBeNull();
    expect(within(index).getByText("name · unique")).toHaveAttribute("title", "name · unique");
    expect(fake.calls.at(-1)).toEqual({
      kind: "folder",
      connectionId: "local",
      schema: "main",
      relation: "users",
      folder: "indexes",
    });
  });

  it("shows a table's constraints in a folder", async () => {
    const fake = fakeTreeBackend([summary("local")]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Tables/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^users/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^Constraints/ }));
    const primary = await screen.findByRole("treeitem", { name: /users_pkey/ });
    expect(primary).toHaveTextContent("id · primary key");
    expect(primary.querySelector("[data-icon='key']")).not.toBeNull();
    const foreign = screen.getByRole("treeitem", { name: /users_team_fkey/ });
    expect(foreign).toHaveTextContent("team_id → teams(id) · on delete cascade");
    expect(foreign.querySelector("[data-icon='link']")).not.toBeNull();
  });

  it("shows a table's triggers in a folder", async () => {
    const fake = fakeTreeBackend([summary("local")]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Tables/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^users/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^Triggers/ }));
    const trigger = await screen.findByRole("treeitem", { name: /users_stamp/ });
    expect(trigger).toHaveTextContent("before insert or update");
    expect(trigger.querySelector("[data-icon='trigger']")).not.toBeNull();
    // A leaf: activating it does nothing (yet).
    const calls = fake.calls.length;
    fireEvent.doubleClick(trigger);
    expect(trigger).not.toHaveAttribute("aria-expanded");
    expect(fake.calls).toHaveLength(calls);
  });

  it("groups functions, procedures and sequences; materialized views have their own icon", async () => {
    const schemaChildren = (ref: NodeRef): TreeNode[] => {
      const connectionId = ref.connectionId;
      const group = (group: GroupKind): TreeNode => ({
        kind: "group",
        connectionId,
        schema: "main",
        group,
        count: 1,
      });
      if (ref.kind === "schema") {
        return [group("view"), group("function"), group("procedure"), group("sequence")];
      }
      if (ref.kind !== "group") {
        return defaultChildren(ref);
      }
      switch (ref.group) {
        case "view":
          return [
            {
              kind: "relation",
              connectionId,
              schema: "main",
              name: "snapshot",
              relationKind: "view",
              indexable: true,
              materialized: true,
            },
          ];
        case "function":
          return [
            {
              kind: "routine",
              name: "add",
              routineKind: "function",
              arguments: "a int",
              result: "int",
            },
          ];
        case "procedure":
          return [
            {
              kind: "routine",
              name: "reset",
              routineKind: "procedure",
              arguments: "",
              result: null,
            },
          ];
        default:
          return [{ kind: "sequence", name: "tickets", dataType: "bigint" }];
      }
    };
    const fake = fakeTreeBackend([summary("local")], (ref) => Promise.resolve(schemaChildren(ref)));
    const acts = actions();
    render(<Harness backend={fake.backend} actions={acts} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    for (const label of ["Views", "Functions", "Procedures", "Sequences"]) {
      fireEvent.doubleClick(await screen.findByRole("treeitem", { name: new RegExp(`^${label}`) }));
    }
    const icon = (name: RegExp, icon: string) =>
      expect(
        screen.getByRole("treeitem", { name }).querySelector(`[data-icon='${icon}']`),
      ).not.toBeNull();
    expect(await screen.findByRole("treeitem", { name: /^snapshot/ })).toHaveTextContent(
      "materialized",
    );
    expect(await screen.findByRole("treeitem", { name: /^tickets/ })).toHaveTextContent("bigint");
    icon(/^Functions/, "function");
    icon(/^Procedures/, "procedure");
    icon(/^Sequences/, "sequence");
    icon(/^snapshot/, "materializedView");
    icon(/^add/, "function");
    icon(/^reset/, "procedure");
    icon(/^tickets/, "sequence");
    expect(screen.getByRole("treeitem", { name: /^add/ })).toHaveTextContent("(a int) → int");
    // Routines and sequences are database objects: their names can be copied.
    for (const name of ["add", "reset", "tickets"]) {
      fireEvent.click(screen.getByRole("treeitem", { name: new RegExp(`^${name}`) }));
      fireEvent.keyDown(screen.getByRole("tree"), { key: "c", ctrlKey: true });
      expect(acts.onCopyName).toHaveBeenLastCalledWith("local", name);
    }
  });

  it("uses the Tabler column icon only for non-key columns", async () => {
    const fake = fakeTreeBackend([summary("local")]);
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Tables/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^users/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^Columns/ }));
    const plain = await screen.findByRole("treeitem", { name: /^name/ });
    expect(
      plain.querySelector('svg[data-icon="column"].tabler-icon-freeze-column'),
    ).toHaveAttribute("aria-hidden", "true");
    const key = screen.getByRole("treeitem", { name: /^id/ });
    expect(key.querySelector("[data-icon='key']")).not.toBeNull();
    const foreign = screen.getByRole("treeitem", { name: /^team_id/ });
    expect(foreign.querySelector("[data-icon='link']")).not.toBeNull();
  });

  it("copies, cuts, pastes, renames and deletes SQL files with OS shortcuts", async () => {
    const acts = actions();
    render(<Harness backend={fakeTreeBackend([summary("local")]).backend} actions={acts} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    const folder = await screen.findByRole("treeitem", { name: /SQL files/ });
    fireEvent.doubleClick(folder);
    const file = await screen.findByRole("treeitem", { name: /report\.sql/ });
    fireEvent.click(file);
    const tree = screen.getByRole("tree");
    const key = (init: object) => fireEvent.keyDown(tree, { key: "", ...init });
    // Handled shortcuts are not left to the webview.
    expect(key({ key: "c", ctrlKey: true })).toBe(false);
    expect(acts.onCopyFile).toHaveBeenLastCalledWith("local", "report.sql", false);
    key({ key: "x", ctrlKey: true });
    expect(acts.onCopyFile).toHaveBeenLastCalledWith("local", "report.sql", true);
    key({ key: "v", ctrlKey: true });
    expect(acts.onPasteFiles).toHaveBeenLastCalledWith("local");
    key({ key: "F2" });
    expect(acts.onRenameFile).toHaveBeenLastCalledWith("local", "report.sql");
    // A held key does it once.
    key({ key: "F2", repeat: true });
    key({ key: "v", ctrlKey: true, repeat: true });
    expect(acts.onRenameFile).toHaveBeenCalledTimes(1);
    expect(acts.onPasteFiles).toHaveBeenCalledTimes(1);
    key({ key: "Delete" });
    expect(acts.onDeleteFile).toHaveBeenLastCalledWith("local", "report.sql");
    // The same from the context menu.
    for (const label of ["Cut", "Copy", "Paste"]) {
      fireEvent.contextMenu(file);
      fireEvent.click(screen.getByRole("menuitem", { name: label }));
    }
    expect(acts.onCopyFile).toHaveBeenCalledTimes(4);
    expect(acts.onPasteFiles).toHaveBeenCalledTimes(2);

    key({ key: "y" });
    expect(acts.onCopyFile).toHaveBeenLastCalledWith("local", "report.sql", false);
    key({ key: "o" });
    expect(acts.onOpenFile).toHaveBeenCalled();
    // The SQL folder and the connection take pastes; nothing else applies to them.
    fireEvent.click(folder);
    key({ key: "v", ctrlKey: true });
    fireEvent.contextMenu(folder);
    fireEvent.click(screen.getByRole("menuitem", { name: "Paste" }));
    expect(acts.onPasteFiles).toHaveBeenCalledTimes(4);
    expect(key({ key: "c", ctrlKey: true })).toBe(true);
    expect(key({ key: "Delete" })).toBe(true);
    fireEvent.click(screen.getByRole("treeitem", { name: /local/ }));
    key({ key: "v", ctrlKey: true });
    expect(acts.onPasteFiles).toHaveBeenCalledTimes(5);
    key({ key: "F2" });
    expect(acts.onRenameFile).toHaveBeenCalledTimes(1);
    expect(acts.onCopyFile).toHaveBeenCalledTimes(5);
  });

  it("uses Cmd on macOS", async () => {
    const acts = actions();
    render(<Harness backend={fakeTreeBackend([summary("local")]).backend} actions={acts} isMac />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /SQL files/ }));
    const file = await screen.findByRole("treeitem", { name: /report\.sql/ });
    fireEvent.click(file);
    const tree = screen.getByRole("tree");
    fireEvent.keyDown(tree, { key: "c", ctrlKey: true });
    expect(acts.onCopyFile).not.toHaveBeenCalled();
    fireEvent.keyDown(tree, { key: "c", metaKey: true });
    expect(acts.onCopyFile).toHaveBeenCalledWith("local", "report.sql", false);
    fireEvent.keyDown(tree, { key: "Backspace", metaKey: true });
    expect(acts.onDeleteFile).toHaveBeenCalledWith("local", "report.sql");
    fireEvent.contextMenu(file);
    expect(screen.getByRole("menuitem", { name: "Delete…" })).toHaveTextContent("⌘⌫");
  });

  it("copies the names of database objects, not of folders", async () => {
    const acts = actions();
    render(<Harness backend={fakeTreeBackend([summary("local")]).backend} actions={acts} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    const group = await screen.findByRole("treeitem", { name: /Tables/ });
    fireEvent.doubleClick(group);
    const table = await screen.findByRole("treeitem", { name: /^users/ });
    fireEvent.doubleClick(table);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^Columns/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /^Triggers/ }));
    const tree = screen.getByRole("tree");
    for (const [row, name] of [
      [table, "users"],
      [await screen.findByRole("treeitem", { name: /^id/ }), "id"],
      [await screen.findByRole("treeitem", { name: /^users_stamp/ }), "users_stamp"],
    ] as const) {
      fireEvent.click(row);
      fireEvent.keyDown(tree, { key: "c", ctrlKey: true });
      expect(acts.onCopyName).toHaveBeenLastCalledWith("local", name);
    }
    fireEvent.contextMenu(table);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy name" }));
    expect(acts.onCopyName).toHaveBeenCalledTimes(4);
    fireEvent.click(group);
    fireEvent.keyDown(tree, { key: "c", ctrlKey: true });
    fireEvent.contextMenu(group);
    expect(screen.queryByRole("menuitem", { name: "Copy name" })).toBeNull();
    expect(acts.onCopyName).toHaveBeenCalledTimes(4);
  });

  it("offers new SQL files on connections and SQL folders", async () => {
    const acts = actions();
    const fake = fakeTreeBackend([summary("local")]);
    render(<Harness backend={fake.backend} actions={acts} />);
    const connection = await screen.findByRole("treeitem", { name: /local/ });
    fireEvent.contextMenu(connection);
    fireEvent.click(screen.getByRole("menuitem", { name: "New SQL file…" }));
    expect(acts.onNewFile).toHaveBeenCalledWith("local");
    fireEvent.doubleClick(connection);
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /SQL files/ }));
    expect(
      within(screen.getByRole("menu"))
        .getAllByRole("menuitem")
        .map((m) => m.textContent),
    ).toEqual(["New SQL file…", "PasteCtrl+V", "Refresh connection"]);
    fireEvent.click(screen.getByRole("menuitem", { name: "New SQL file…" }));
    expect(acts.onNewFile).toHaveBeenCalledTimes(2);
  });

  it("highlights the active file and its connection", async () => {
    const fake = fakeTreeBackend([summary("local"), summary("other")]);
    render(
      <Harness
        backend={fake.backend}
        actions={actions()}
        active={{ path: "/w/report.sql", connectionId: "local" }}
      />,
    );
    const connection = await screen.findByRole("treeitem", { name: /local/ });
    expect(connection).toHaveAttribute("data-active-connection");
    expect(screen.getByRole("treeitem", { name: /other/ })).not.toHaveAttribute(
      "data-active-connection",
    );
    fireEvent.doubleClick(connection);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /SQL files/ }));
    expect(await screen.findByRole("treeitem", { name: /report\.sql/ })).toHaveAttribute(
      "data-active",
    );
  });

  it("offers the default schema on PostgreSQL schemas and shows it bold", async () => {
    const a = actions();
    const fake = fakeTreeBackend([summary("pg", { engine: "postgres" })], (ref) =>
      Promise.resolve(
        ref.kind === "connection"
          ? [
              { kind: "schema", connectionId: "pg", name: "public", isDefault: false },
              { kind: "schema", connectionId: "pg", name: "shop", isDefault: true },
            ]
          : [],
      ),
    );
    render(<Harness backend={fake.backend} actions={a} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /pg/ }));
    const shop = await screen.findByRole("treeitem", { name: /shop/ });
    expect(shop).toHaveAttribute("data-default-schema");
    expect(shop).toHaveTextContent("default");
    fireEvent.contextMenu(shop);
    fireEvent.click(screen.getByRole("menuitem", { name: "Clear default schema" }));
    expect(a.onSetDefaultSchema).toHaveBeenCalledWith("pg", null);
    fireEvent.contextMenu(screen.getByRole("treeitem", { name: /public/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Use as default schema" }));
    expect(a.onSetDefaultSchema).toHaveBeenCalledWith("pg", "public");
  });

  it("offers the default database on MySQL databases", async () => {
    const a = actions();
    const fake = fakeTreeBackend([summary("my", { engine: "mysql" })], (ref) =>
      Promise.resolve(
        ref.kind === "connection"
          ? [
              { kind: "schema", connectionId: "my", name: "shop", isDefault: true },
              { kind: "schema", connectionId: "my", name: "sales", isDefault: false },
            ]
          : [],
      ),
    );
    render(<Harness backend={fake.backend} actions={a} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /my/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /shop/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Clear default database" }));
    expect(a.onSetDefaultSchema).toHaveBeenCalledWith("my", null);
    fireEvent.contextMenu(screen.getByRole("treeitem", { name: /sales/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Use as default database" }));
    expect(a.onSetDefaultSchema).toHaveBeenCalledWith("my", "sales");
  });

  it("offers the DDL of tables and their indexes, constraints and triggers", async () => {
    const a = actions();
    a.sqlFiles = vi.fn(() => Promise.resolve(["a.sql", "b.sql"]));
    const fake = fakeTreeBackend([summary("pg", { engine: "postgres" })]);
    render(<Harness backend={fake.backend} actions={a} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /pg/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Tables/ }));
    const users = await screen.findByRole("treeitem", { name: /users/ });
    const table = { kind: "relation", schema: "main", name: "users" };
    fireEvent.contextMenu(users);
    // The DDL entries, copying the name and refreshing are groups of their own.
    expect(
      screen
        .getAllByRole("separator")
        .map((line) => line.nextElementSibling?.firstChild?.textContent),
    ).toEqual(["Copy name", "Refresh connection"]);
    fireEvent.click(screen.getByRole("menuitem", { name: "Show DDL" }));
    expect(a.onShowDdl).toHaveBeenCalledWith("pg", table);
    fireEvent.contextMenu(users);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy DDL" }));
    expect(a.onCopyDdl).toHaveBeenCalledWith("pg", table);
    fireEvent.contextMenu(users);
    fireEvent.click(screen.getByRole("menuitem", { name: "Save DDL to new SQL file…" }));
    expect(a.onNewDdlFile).toHaveBeenCalledWith("pg", table);
    fireEvent.contextMenu(users);
    fireEvent.click(screen.getByRole("menuitem", { name: "Append DDL to SQL file" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "b.sql" }));
    expect(a.sqlFiles).toHaveBeenCalledWith("pg");
    expect(a.onAppendDdl).toHaveBeenCalledWith("pg", table, "b.sql");
    expect(screen.queryByRole("menu")).toBeNull();

    // Leaves take their schema and table from the folder they are in.
    fireEvent.doubleClick(users);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Constraints/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /users_team_fkey/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Show DDL" }));
    expect(a.onShowDdl).toHaveBeenLastCalledWith("pg", {
      kind: "constraint",
      schema: "main",
      relation: "users",
      name: "users_team_fkey",
      constraintKind: "foreignKey",
    });
    // Columns have no DDL of their own.
    fireEvent.doubleClick(screen.getByRole("treeitem", { name: /Columns/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /^name/ }));
    expect(screen.getByRole("menuitem", { name: "Copy name" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Show DDL" })).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.doubleClick(screen.getByRole("treeitem", { name: /Triggers/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /users_stamp/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Refresh connection" }));
    expect(fake.refreshed).toEqual(["pg"]);
  });

  it("offers no DDL of SQLite constraints, which their table's DDL holds", async () => {
    const a = actions();
    const fake = fakeTreeBackend();
    render(<Harness backend={fake.backend} actions={a} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /main/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Tables/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /users/ }));
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /Constraints/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /users_pkey/ }));
    expect(screen.getByRole("menuitem", { name: "Copy name" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Show DDL" })).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.doubleClick(screen.getByRole("treeitem", { name: /Indexes/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /users_name/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy DDL" }));
    expect(a.onCopyDdl).toHaveBeenCalledWith("local", {
      kind: "index",
      schema: "main",
      relation: "users",
      name: "users_name",
    });
  });

  it("offers no default schema on SQLite", async () => {
    const fake = fakeTreeBackend();
    render(<Harness backend={fake.backend} actions={actions()} />);
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /local/ }));
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: /main/ }));
    expect(screen.queryByRole("menuitem", { name: /default schema/ })).not.toBeInTheDocument();
  });
});

describe("ConnectionTree scrolling on expand", () => {
  const ROW = 22;
  const connected = { status: { state: "connected" } } as const;

  afterEach(() => {
    vi.restoreAllMocks();
  });

  async function renderScrolled(ui: React.ReactElement, view: number) {
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(view);
    render(ui);
    return screen.findByRole("tree");
  }

  it("shows the subtree below the search box, the node kept at the top", async () => {
    let release: () => void = () => {};
    const fake = fakeTreeBackend([summary("first"), summary("second"), summary("third")]);
    const original = fake.backend.children;
    fake.backend.children = (ref) =>
      new Promise((resolve) => {
        release = () => resolve(original(ref));
      });
    // Below the search box: first and second; third just out of view.
    const scroller = await renderScrolled(<SearchHarness backend={fake.backend} />, 2 * ROW);
    const row = await screen.findByRole("treeitem", { name: /third/ });
    const tree = screen.getByRole("tree");
    fireEvent.click(row);
    fireEvent.keyDown(tree, { key: "ArrowRight" });
    // third and "Loading…" in view.
    expect(scroller.scrollTop).toBe(2 * ROW);
    await act(async () => release());
    await waitFor(() => expect(items()).toContain("SQL files1"));
    // Three rows do not fit in two: third stays at the top.
    expect(scroller.scrollTop).toBe(2 * ROW);

    // Expanding again with cached children scrolls at once.
    fireEvent.keyDown(tree, { key: "ArrowLeft" });
    scroller.scrollTop = 0;
    fireEvent.keyDown(tree, { key: "ArrowRight" });
    expect(scroller.scrollTop).toBe(2 * ROW);
  });

  it("does not scroll when the subtree is in view", async () => {
    const fake = fakeTreeBackend([summary("first")]);
    const scroller = await renderScrolled(
      <Harness backend={fake.backend} actions={actions()} />,
      200,
    );
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /first/ }));
    await waitFor(() => expect(items()).toContain("SQL files1"));
    expect(scroller.scrollTop).toBe(0);
  });

  /** third (disconnected) with its SQL folder remembered as expanded. */
  async function expandRemembered(interrupt: (scroller: HTMLElement) => void) {
    const remembered = Promise.resolve({ expanded: ["c:third/sql"], selected: null });
    const fake = fakeTreeBackend(
      [summary("first"), summary("second"), summary("third")],
      undefined,
      undefined,
      remembered,
    );
    const scroller = await renderScrolled(
      <Harness backend={fake.backend} actions={actions()} />,
      5 * ROW,
    );
    fireEvent.doubleClick(await screen.findByRole("treeitem", { name: /third/ }));
    await waitFor(() => expect(items()).toContain("SQL files1"));
    // third and its two children fit.
    expect(scroller.scrollTop).toBe(0);
    interrupt(scroller);
    // Connected: the remembered SQL folder expands below.
    fake.setList([summary("first"), summary("second"), summary("third", connected)]);
    await act(async () => fake.fireChanged());
    await waitFor(() => expect(items()).toContain("report.sql"));
    return scroller;
  }

  it("follows what is restored in the subtree later", async () => {
    const scroller = await expandRemembered(() => {});
    expect(scroller.scrollTop).toBe(ROW);
  });

  it("stops following once the user scrolls", async () => {
    const scroller = await expandRemembered((s) => fireEvent.wheel(s));
    expect(scroller.scrollTop).toBe(0);
  });
});
