import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { ConnectionsPane } from "../connections/ConnectionsPane";
import { EditorPane } from "../editor/EditorPane";
import { ResultsPane } from "../results/ResultsPane";
import { useQueryResults } from "../results/useQueryResults";
import { workspaceInfo } from "../test/fixtures";
import { fakeResultsSource, NUMBER_COLUMN, numberRows } from "../test/resultsSource";
import { fakeTreeBackend, summary } from "../test/treeBackend";
import { PaneNavigation } from "./PaneNavigation";

let mac = false;
vi.mock("../platform", () => ({
  get isMac() {
    return mac;
  },
}));

function TestResults({ fake }: { fake: ReturnType<typeof fakeResultsSource> }) {
  const results = useQueryResults(fake.source);
  return <ResultsPane results={results} active={{ path: null, connectionId: null }} />;
}

async function setup(bindings = workspaceInfo().panes) {
  mac = bindings.left === "Ctrl+Cmd+H";
  const fake = fakeResultsSource();
  const input = vi.fn(async () => {});
  const treeBackend = fakeTreeBackend([summary("alpha"), summary("beta")]).backend;
  render(
    <PaneNavigation bindings={bindings}>
      <ConnectionsPane treeBackend={treeBackend} />
      <EditorPane
        status={{ state: "prompt" }}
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
    </PaneNavigation>,
  );
  await screen.findByText("beta");
  screen.getByLabelText("Editor input").focus();
  return {
    fake,
    input,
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
