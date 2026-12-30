import { act, render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { App } from "./App";
import { fakeEditorSource } from "./test/editorSource";
import { workspaceInfo } from "./test/fixtures";
import { fakeTreeBackend, summary } from "./test/treeBackend";

const noConnections = () => fakeTreeBackend([]).backend;

const never = () => new Promise<never>(() => {});

describe("App", () => {
  it.each(["Connections", "Editor", "Results"])("shows the %s pane", (name) => {
    render(
      <App
        loadWorkspace={never}
        editorStatus={fakeEditorSource().source}
        treeBackend={noConnections()}
      />,
    );
    expect(screen.getByRole("region", { name })).toBeInTheDocument();
  });

  it("shows the working directory once loaded", async () => {
    const load = () => Promise.resolve(workspaceInfo({ workingDir: "~/dbs" }));
    render(
      <App
        loadWorkspace={load}
        editorStatus={fakeEditorSource().source}
        treeBackend={noConnections()}
      />,
    );
    expect(await screen.findByText("~/dbs")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("shows startup problems", async () => {
    const load = () => Promise.resolve(workspaceInfo({ problems: ["config file is invalid"] }));
    render(
      <App
        loadWorkspace={load}
        editorStatus={fakeEditorSource().source}
        treeBackend={noConnections()}
      />,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent("config file is invalid");
  });

  it("applies the configured font size to rows that are already shown", async () => {
    let resolve: (info: ReturnType<typeof workspaceInfo>) => void = () => {};
    const load = () =>
      new Promise<ReturnType<typeof workspaceInfo>>((r) => {
        resolve = r;
      });
    render(
      <App
        loadWorkspace={load}
        editorStatus={fakeEditorSource().source}
        treeBackend={fakeTreeBackend([summary("first"), summary("second")]).backend}
      />,
    );
    const second = await screen.findByRole("treeitem", { name: /second/ });
    const root = document.documentElement.style;
    expect(second.style.top).toBe("22px");
    expect(root.getPropertyValue("--row-height")).toBe("22px");
    await act(async () => resolve(workspaceInfo({ ui: { fontSize: 20 } })));
    expect(second.style.top).toBe("34px");
    expect(root.getPropertyValue("--row-height")).toBe("34px");
    expect(Number(root.getPropertyValue("--ui-scale"))).toBeCloseTo(20 / 13);
  });

  it("shows when the workspace cannot be loaded", async () => {
    const load = () => Promise.reject("backend gone");
    render(
      <App
        loadWorkspace={load}
        editorStatus={fakeEditorSource().source}
        treeBackend={noConnections()}
      />,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Cannot load workspace: backend gone",
    );
    expect(screen.getByText("Workspace unavailable")).toBeInTheDocument();
  });

  it("ignores results arriving after unmount", async () => {
    let resolve: (info: ReturnType<typeof workspaceInfo>) => void = () => {};
    const load = () =>
      new Promise<ReturnType<typeof workspaceInfo>>((r) => {
        resolve = r;
      });
    const { unmount } = render(
      <App
        loadWorkspace={load}
        editorStatus={fakeEditorSource().source}
        treeBackend={noConnections()}
      />,
    );
    unmount();
    resolve(workspaceInfo());
    await Promise.resolve();
  });

  it("shows the editor status in the editor pane", async () => {
    const fake = fakeEditorSource({ state: "failed", message: "nvim not found" });
    render(<App loadWorkspace={never} editorStatus={fake.source} treeBackend={noConnections()} />);
    const editor = screen.getByRole("region", { name: "Editor" });
    expect(await within(editor).findByText("nvim not found")).toBeInTheDocument();
  });
});
