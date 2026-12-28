import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import type { EditorStatus } from "../backend";
import { ConnectionsPane } from "../connections/ConnectionsPane";
import { EditorPane } from "../editor/EditorPane";
import { ResultsPane } from "../results/ResultsPane";
import { useQueryResults } from "../results/useQueryResults";
import { workspaceInfo } from "../test/fixtures";
import { fakeResultsSource, NUMBER_COLUMN, numberRows } from "../test/resultsSource";
import { fakeTreeBackend, summary } from "../test/treeBackend";
import { Pane } from "./Pane";
import { PaneNavigation } from "./PaneNavigation";

let mac = false;
vi.mock("../platform", () => ({
  get isMac() {
    return mac;
  },
}));

const exited: EditorStatus = { state: "exited", crashed: false, message: "" };

function TestResults({ fake }: { fake: ReturnType<typeof fakeResultsSource> }) {
  const results = useQueryResults(fake.source);
  return <ResultsPane results={results} active={{ path: null, connectionId: null }} />;
}

async function setup(bindings = workspaceInfo().panes) {
  mac = bindings.left === "Ctrl+Cmd+H";
  const fake = fakeResultsSource();
  const input = vi.fn(async () => {});
  const treeBackend = fakeTreeBackend([summary("alpha"), summary("beta")]).backend;
  const app = (status: EditorStatus) => (
    <PaneNavigation bindings={bindings}>
      <ConnectionsPane treeBackend={treeBackend} />
      <EditorPane
        status={status}
        backend={{
          attach: () => new Promise<void>(() => {}),
          input,
          resize: async () => {},
          mouse: async () => {},
          paste: async () => {},
          fontFallbacks: async () => [],
        }}
      />
      <TestResults fake={fake} />
    </PaneNavigation>
  );
  const { rerender } = render(app({ state: "prompt" }));
  await screen.findByText("beta");
  screen.getByLabelText("Editor input").focus();
  return {
    fake,
    input,
    setEditor: (status: EditorStatus) => rerender(app(status)),
    editor: screen.getByLabelText("Editor input"),
    tree: screen.getByRole("tree"),
    results: screen.getByRole("region", { name: "Results" }),
  };
}

function alt(key: string) {
  fireEvent.keyDown(document.activeElement as HTMLElement, { key, altKey: true });
}

it("returns to the same editor input and tree selection, consumes edges and toggles previous", async () => {
  const { editor, tree, results, input } = await setup();
  expect(editor).toHaveFocus();
  alt("k");
  alt("h");
  expect(tree).toHaveFocus();
  fireEvent.keyDown(tree, { key: "End" });
  const selected = tree.getAttribute("aria-activedescendant");
  expect(selected).toBeTruthy();
  alt("l");
  expect(editor).toHaveFocus();
  alt("j");
  expect(results).toHaveFocus();
  alt("h");
  expect(tree).toHaveFocus();
  expect(tree).toHaveAttribute("aria-activedescendant", selected);
  alt("l");
  expect(results).toHaveFocus();
  alt("k");
  expect(editor).toHaveFocus();
  alt("p");
  expect(results).toHaveFocus();
  alt("p");
  expect(editor).toHaveFocus();
  expect(input).not.toHaveBeenCalled();
  fireEvent.keyDown(editor, { key: "w", ctrlKey: true });
  expect(input).toHaveBeenCalledWith("<C-w>");
});

it.each([true, false])(
  "restores selection and keeps focus in the chosen pane (entered while running: %s)",
  async (entered) => {
    const { editor, fake } = await setup();
    fake.push(
      {
        type: "runStarted",
        runId: 1,
        path: null,
        connectionId: "pg",
        statements: ["select n"],
        readOnly: [true],
      },
      { type: "statementStarted", runId: 1, index: 0 },
    );
    if (entered) alt("j");
    fake.push({
      type: "statementFinished",
      runId: 1,
      index: 0,
      elapsedMs: 1,
      result: {
        type: "ok",
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN],
          page: { rows: numberRows(41, 42), more: false },
        },
        resultId: null,
      },
    });
    const grid = screen.getByRole("table").parentElement;
    if (!entered) {
      expect(editor).toHaveFocus();
      alt("j");
    }
    expect(grid).toHaveFocus();
    const cell = screen.getByText("42");
    fireEvent.click(screen.getByText("41"));
    fireEvent.click(cell, { shiftKey: true });
    alt("h");
    alt("l");
    expect(grid).toHaveFocus();
    expect(cell).toHaveAttribute("data-selected");
    expect(cell).toHaveAttribute("data-cursor");
  },
);

it("respects Mac character input, composition, disabled keys, search and help", async () => {
  const { editor, tree, input } = await setup({
    left: "Ctrl+Cmd+H",
    right: "Ctrl+Cmd+L",
    up: "Ctrl+Cmd+K",
    down: "",
    previous: "Ctrl+Shift+B",
  });
  const left = { key: "h", code: "KeyH", ctrlKey: true, metaKey: true };
  fireEvent.keyDown(editor, { key: "˙", code: "KeyH", altKey: true });
  expect(input).toHaveBeenCalledWith("˙");
  fireEvent.keyDown(editor, { ...left, isComposing: true });
  fireEvent.keyDown(editor, { ...left, key: "j", code: "KeyJ" });
  expect(editor).toHaveFocus();
  fireEvent.keyDown(editor, { ...left, key: "\b" });
  expect(tree).toHaveFocus();
  fireEvent.keyDown(tree, { key: "/", code: "Slash" });
  const search = document.activeElement as HTMLElement;
  expect(search.tagName).toBe("INPUT");
  fireEvent.keyDown(search, { ...left, key: "l", code: "KeyL" });
  expect(search).toHaveFocus();
  tree.focus();
  fireEvent.keyDown(tree, { key: "B", ctrlKey: true, shiftKey: true });
  expect(editor).toHaveFocus();
  fireEvent.keyDown(editor, left);
  fireEvent.keyDown(tree, { key: "?" });
  expect(screen.getByText("Ctrl+Shift+B")).toBeInTheDocument();
  expect(screen.getByText("Disabled")).toBeInTheDocument();
  fireEvent.keyDown(screen.getByRole("button", { name: "Close" }), {
    ...left,
    key: "l",
    code: "KeyL",
  });
  expect(editor).not.toHaveFocus();
});

it("leaves context menus and AltGr alone", async () => {
  const { tree, editor } = await setup();
  fireEvent.keyDown(editor, { key: "h", altKey: true, modifierAltGraph: true });
  expect(editor).toHaveFocus();
  alt("h");
  fireEvent.keyDown(tree, { key: "End" });
  fireEvent.keyDown(tree, { key: "m" });
  const menu = await screen.findByRole("menu");
  fireEvent.keyDown(menu, { key: "l", altKey: true });
  expect(editor).not.toHaveFocus();
  expect(menu).toBeInTheDocument();
});

it("keeps focus in results while a run moves from one statement to the next", async () => {
  const { fake, editor, results } = await setup();
  const finish = (index: number, value: number) =>
    fake.push({
      type: "statementFinished",
      runId: 1,
      index,
      elapsedMs: 1,
      result: {
        type: "ok",
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN],
          page: { rows: numberRows(value, value), more: false },
        },
        resultId: null,
      },
    });
  fake.push(
    {
      type: "runStarted",
      runId: 1,
      path: null,
      connectionId: "pg",
      statements: ["select 1", "select 2"],
      readOnly: [true, true],
    },
    { type: "statementStarted", runId: 1, index: 0 },
  );
  alt("j");
  finish(0, 41);
  expect(screen.getByRole("table").parentElement).toHaveFocus();
  fake.push({ type: "statementStarted", runId: 1, index: 1 });
  expect(results).toHaveFocus();
  finish(1, 42);
  expect(screen.getByRole("table").parentElement).toHaveFocus();
  alt("k");
  expect(editor).toHaveFocus();
});

it("navigates after Neovim exits", async () => {
  const { setEditor, tree } = await setup();
  setEditor(exited);
  expect(screen.getByRole("region", { name: "Editor" })).toHaveFocus();
  alt("h");
  expect(tree).toHaveFocus();
});

it("navigates from the last pane when nothing has focus", async () => {
  const { editor, tree, results } = await setup();
  editor.blur();
  expect(document.body).toHaveFocus();
  alt("j");
  expect(results).toHaveFocus();
  results.blur();
  alt("h");
  expect(tree).toHaveFocus();
});

it("returns to the editor when the first navigation started without focus", () => {
  render(
    <PaneNavigation bindings={workspaceInfo().panes}>
      <Pane pane="editor" title="Editor" />
      <Pane pane="results" title="Results" />
    </PaneNavigation>,
  );
  expect(document.body).toHaveFocus();
  alt("j");
  expect(screen.getByRole("region", { name: "Results" })).toHaveFocus();
  alt("p");
  expect(screen.getByRole("region", { name: "Editor" })).toHaveFocus();
});

it("leaves punctuation on a letter's physical key to Neovim", async () => {
  const { editor, results, input } = await setup();
  alt("j");
  alt("k");
  fireEvent.keyDown(editor, { key: ";", code: "KeyP", altKey: true });
  expect(editor).toHaveFocus();
  expect(input).toHaveBeenCalledWith("<M-;>");
  // A Cyrillic layout has no Latin letters: the physical key counts.
  fireEvent.keyDown(editor, { key: "з", code: "KeyP", altKey: true });
  expect(results).toHaveFocus();
});

it.each(["Dead", "@"])("accepts Option shortcuts typed as %s on macOS", async (key) => {
  const { editor, tree } = await setup({
    left: "Alt+N",
    right: "Ctrl+Cmd+L",
    up: "Ctrl+Cmd+K",
    down: "Ctrl+Cmd+J",
    previous: "Ctrl+Cmd+P",
  });
  mac = true;
  fireEvent.keyDown(editor, { key, code: "KeyN", altKey: true });
  expect(tree).toHaveFocus();
});
