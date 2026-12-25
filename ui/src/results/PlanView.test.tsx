import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { copyText, type ExecutionPlan, type PlanNode } from "../backend";
import { PlanView } from "./PlanView";
import styles from "./PlanView.module.css";

vi.mock("../backend", () => ({ copyText: vi.fn(async () => {}) }));
const root: PlanNode = {
  parent: null,
  operation: "Join",
  timeMs: "10",
  cost: null,
  estimated: "1",
  actual: "1",
  loops: "1",
  details: "Join Filter    a.id=b.id",
};
const plan: ExecutionPlan = {
  raw: "original output",
  warning: null,
  planningMs: "0",
  executionMs: "11",
  nodes: [
    root,
    {
      ...root,
      parent: 0,
      operation: "Lookup",
      details: "Index Name    id_idx",
      timeMs: "4",
      loops: "2",
      actual: "100",
    },
    { ...root, parent: 0, operation: "Scan", details: "Filter    ok", timeMs: "0", actual: "0" },
  ],
};
it("navigates captured nodes and compares per-loop rows and exclusive work", async () => {
  render(<PlanView plan={plan} />);
  const tree = screen.getByRole("tree");
  const keys = (...keys: string[]) => {
    for (const key of keys) fireEvent.keyDown(tree, { key });
  };
  expect(screen.queryByText("Cost")).toBeNull();
  expect(screen.getByText("100").classList).toContain(styles.highlight);
  expect(screen.getByText("4").classList).toContain(styles.highlight);
  expect(screen.getByText("10").classList).not.toContain(styles.highlight);
  keys("l", "y");
  expect(copyText).toHaveBeenCalledWith("Lookup\nIndex Name    id_idx");
  expect(await screen.findByText("Copied")).toBeInTheDocument();
  keys("j");
  expect(screen.getByText(/Filter +ok/)).toBeInTheDocument();
  keys("k", "h", "Enter");
  expect(screen.getAllByRole("treeitem")).toHaveLength(1);
  keys("ArrowRight", "G");
  expect(tree).toHaveAttribute("aria-activedescendant", "plan-2");
  keys("z", "Shift", "M");
  expect(screen.getAllByRole("treeitem")).toHaveLength(1);
  keys("z", "Shift", "R");
  expect(screen.getAllByRole("treeitem")).toHaveLength(3);
  keys("ArrowDown", "g", "g");
  expect(tree).toHaveAttribute("aria-activedescendant", "plan-0");
  fireEvent.click(screen.getByText("Lookup"));
  expect(screen.getByText(/id_idx/)).toBeInTheDocument();
  keys("r");
  expect(screen.getByText(plan.raw)).toBeInTheDocument();
  keys("r");
  expect(screen.getAllByRole("treeitem")).toHaveLength(3);
});

it("keeps the selected operation and its details while hovering another node", async () => {
  render(<PlanView plan={plan} />);
  await userEvent.click(screen.getByText("Lookup"));
  await userEvent.hover(screen.getByRole("button", { name: "Collapse" }));
  await userEvent.hover(screen.getByText("10"));
  expect(screen.getByRole("tree")).toHaveFocus();
  expect(screen.getByRole("treeitem", { selected: true })).toHaveTextContent("Lookup");
  expect(screen.getByText(/id_idx/)).toBeInTheDocument();
});

it("ends up unchanged after a double-click on a disclosure button", async () => {
  render(<PlanView plan={plan} />);
  await userEvent.dblClick(screen.getByRole("button", { name: "Collapse" }));
  expect(screen.getAllByRole("treeitem")).toHaveLength(3);
});

it("keeps the complete response on decode failure", async () => {
  const raw = "x".repeat(20000);
  render(<PlanView plan={{ ...plan, raw, nodes: [], warning: "Cannot decode" }} />);
  expect(screen.getByText("Cannot decode")).toBeInTheDocument();
  expect(screen.getByText(raw)).toBeInTheDocument();
  fireEvent.click(screen.getByText("Copy plan"));
  expect(copyText).toHaveBeenCalledWith(raw);
  expect(await screen.findByText("Copied")).toBeInTheDocument();
});

it("highlights the expensive scan when the next join step adds only one cost unit", () => {
  const block = { ...root, operation: "query block", timeMs: null, cost: "101" };
  render(
    <PlanView
      plan={{
        ...plan,
        nodes: [
          block,
          { ...block, parent: 0, operation: "nested loop", cost: null },
          { ...block, parent: 1, operation: "Scan", cost: "100" },
          { ...block, parent: 1, operation: "Lookup", cost: "1.00" },
        ],
      }}
    />,
  );
  expect(screen.getByText("100").classList).toContain(styles.highlight);
  expect(screen.getByText("1.00").classList).not.toContain(styles.highlight);
  expect(screen.getByText("101").classList).not.toContain(styles.highlight);
});

it("compares fractional rows per loop and skips unexecuted nodes", () => {
  render(
    <PlanView
      plan={{
        ...plan,
        nodes: [
          { ...root, actual: "0.01", loops: "1000" },
          { ...root, actual: "0.02", loops: "0" },
          { ...root, actual: "0", estimated: "10" },
          { ...root, actual: "0.5" },
        ],
      }}
    />,
  );
  expect(screen.getByText("0.01").classList).toContain(styles.highlight);
  expect(screen.getByText("0.02").classList).not.toContain(styles.highlight);
  expect(screen.getByText("0.5").classList).not.toContain(styles.highlight);
  expect(screen.getAllByTitle("Row estimate off by at least 10×")).toHaveLength(2);
});

it("explains an empty SQLite plan and keeps the raw result copyable", async () => {
  render(<PlanView plan={{ ...plan, raw: "[]", nodes: [] }} />);
  expect(screen.getByText("SQLite reported no query plan operations.")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Tree" })).toBeDisabled();
  fireEvent.keyDown(screen.getByRole("region"), { key: "r" });
  expect(screen.getByText("[]")).toBeInTheDocument();
  fireEvent.click(screen.getByText("Copy plan"));
  expect(copyText).toHaveBeenCalledWith("[]");
  expect(await screen.findByText("Copied")).toBeInTheDocument();
});

it("pages through visible operations and shows only the active view's bindings", async () => {
  render(<PlanView plan={plan} />);
  const tree = screen.getByRole("tree");
  tree.focus();
  await userEvent.keyboard("o");
  expect(screen.getAllByRole("treeitem")).toHaveLength(1);
  await userEvent.keyboard("o{Control>}d{/Control}");
  expect(tree).toHaveAttribute("aria-activedescendant", "plan-1");
  await userEvent.keyboard("?");
  const dialog = screen.getByRole("dialog", { name: "Execution plan shortcuts" });
  expect(dialog).toHaveTextContent("zM zR");
  expect(dialog).not.toHaveTextContent("Context menu");
  await userEvent.keyboard("{Escape}");
  expect(tree).toHaveFocus();
  expect(tree).toHaveAttribute("aria-activedescendant", "plan-1");
  await userEvent.keyboard("{Control>}u{/Control}");
  expect(tree).toHaveAttribute("aria-activedescendant", "plan-0");
  await userEvent.keyboard("r?");
  expect(screen.getByRole("dialog", { name: "Raw plan shortcuts" })).not.toHaveTextContent("zM");
});
