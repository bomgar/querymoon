import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { NewSqlFileDialog } from "./NewSqlFileDialog";

describe("NewSqlFileDialog", () => {
  it("creates the file and reports its path", async () => {
    const create = vi.fn().mockResolvedValue("/w/connections/local/sql/report.sql");
    const onCreated = vi.fn();
    render(
      <NewSqlFileDialog
        connectionId="local"
        create={create}
        onClose={vi.fn()}
        onCreated={onCreated}
      />,
    );
    expect(screen.getByRole("dialog", { name: "New SQL file in local" })).toBeInTheDocument();
    const input = screen.getByLabelText(/File name/);
    expect(input).toHaveFocus();
    // Empty and without a placeholder: a sample name read like a prefilled value (#166).
    expect(input).toHaveValue("");
    expect(input).not.toHaveAttribute("placeholder");
    fireEvent.change(input, { target: { value: "report" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() =>
      expect(onCreated).toHaveBeenCalledWith("/w/connections/local/sql/report.sql"),
    );
    expect(create).toHaveBeenCalledWith("local", "report");
  });

  it("requires a name and shows backend errors", async () => {
    const create = vi.fn().mockRejectedValue("report.sql already exists");
    render(
      <NewSqlFileDialog
        connectionId="local"
        create={create}
        onClose={vi.fn()}
        onCreated={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("enter a file name");
    const field = screen.getByRole("textbox", { name: "File name (.sql is added)" });
    expect(field).toBeInvalid();
    expect(field).toHaveAccessibleDescription("enter a file name");
    expect(create).not.toHaveBeenCalled();
    fireEvent.change(screen.getByLabelText(/File name/), { target: { value: " " } });
    expect(screen.getByRole("alert")).toHaveTextContent("enter a file name");
    fireEvent.change(screen.getByLabelText(/File name/), { target: { value: "r" } });
    expect(screen.queryByRole("alert")).toBeNull();
    fireEvent.change(screen.getByLabelText(/File name/), { target: { value: "report" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("already exists");
    expect(screen.getByRole("button", { name: "Create" })).toBeEnabled();
  });

  it("submits once and gives focus back when creating fails", async () => {
    let fail: (reason: string) => void = () => {};
    const create = vi
      .fn()
      .mockReturnValueOnce(
        new Promise((_, reject) => {
          fail = reject;
        }),
      )
      .mockResolvedValueOnce("/w/report.sql");
    const onCreated = vi.fn();
    render(
      <NewSqlFileDialog
        connectionId="local"
        create={create}
        onClose={vi.fn()}
        onCreated={onCreated}
      />,
    );
    fireEvent.change(screen.getByLabelText(/File name/), { target: { value: "report" } });
    const button = screen.getByRole("button", { name: "Create" });
    button.focus();
    fireEvent.click(button);
    expect(button).toBeDisabled();
    fireEvent.click(button);
    await waitFor(() => expect(create).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("dialog")).toHaveFocus();
    await act(async () => fail("disk full"));
    expect(screen.getByRole("alert")).toHaveTextContent("disk full");
    expect(button).toHaveFocus();
    expect(create).toHaveBeenCalledTimes(1);

    // Once created, it stays locked until the caller closes it.
    fireEvent.click(button);
    await waitFor(() => expect(onCreated).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("alert")).toBeNull();
    await act(async () => {});
    expect(button).toBeDisabled();
  });

  it("closes on cancel", () => {
    const onClose = vi.fn();
    render(
      <NewSqlFileDialog
        connectionId="local"
        create={vi.fn()}
        onClose={onClose}
        onCreated={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalled();
  });
});
