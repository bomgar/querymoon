import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { Pane } from "./Pane";

describe("Pane", () => {
  it("is a region named by its title", () => {
    render(<Pane title="Results">content</Pane>);
    const region = screen.getByRole("region", { name: "Results" });
    expect(region).toHaveTextContent("Results");
    expect(region).toHaveTextContent("content");
  });

  it("shows the detail and the actions in its header", () => {
    render(<Pane title="Tree" detail="local" actions={<button type="button">Add</button>} />);
    const header = screen.getByText("Tree").closest("header");
    expect(header).toContainElement(screen.getByRole("button", { name: "Add" }));
    // Not inside the detail: its overflow would clip the focus outline.
    expect(screen.getByText("local")).not.toContainElement(screen.getByRole("button"));
  });

  it("renders without children", () => {
    render(<Pane title="Empty" />);
    expect(screen.getByRole("region", { name: "Empty" })).toBeInTheDocument();
  });
});
