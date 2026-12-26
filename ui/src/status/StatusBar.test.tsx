import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { workspaceInfo } from "../test/fixtures";
import { StatusBar } from "./StatusBar";

describe("StatusBar", () => {
  it("shows loading state", () => {
    render(<StatusBar workspace={{ status: "loading" }} />);
    expect(screen.getByRole("contentinfo")).toHaveTextContent("Loading");
  });

  it("shows error state", () => {
    render(<StatusBar workspace={{ status: "error", message: "x" }} />);
    expect(screen.getByText("Workspace unavailable")).toBeInTheDocument();
  });

  it.each([
    ["default", "default"],
    ["config", "from config"],
    ["env", "from QUERYMOON_WORKING_DIR"],
    ["disposable", "temporary — deleted on exit"],
  ] as const)("shows working dir and %s source", (source, label) => {
    const info = workspaceInfo({
      workingDir: "~/dbs",
      workingDirPath: "/home/u/dbs",
      workingDirSource: source,
    });
    render(<StatusBar workspace={{ status: "ready", info }} />);
    expect(screen.getByText("~/dbs")).toHaveAttribute("title", "/home/u/dbs");
    expect(screen.getByText(label)).toBeInTheDocument();
  });
});
