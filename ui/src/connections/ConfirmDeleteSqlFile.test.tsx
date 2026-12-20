import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ConfirmDeleteSqlFile, MODIFIED_CHECK_MS } from "./ConfirmDeleteSqlFile";

function renderDialog(isModified: () => Promise<boolean>, checkTimeoutMs?: number) {
  const remove = vi.fn().mockResolvedValue(undefined);
  render(
    <ConfirmDeleteSqlFile
      connectionId="local"
      name="report.sql"
      isModified={isModified}
      remove={remove}
      onClose={vi.fn()}
      onDeleted={vi.fn()}
      checkTimeoutMs={checkTimeoutMs}
    />,
  );
  return remove;
}

describe("ConfirmDeleteSqlFile", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("waits for the unsaved-changes check before Delete can be pressed", async () => {
    let answer: (modified: boolean) => void = () => undefined;
    const remove = renderDialog(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const del = screen.getByRole("button", { name: "Delete" });
    expect(del).toBeDisabled();
    fireEvent.click(del);
    expect(remove).not.toHaveBeenCalled();
    await act(async () => answer(true));
    expect(del).toBeEnabled();
    expect(screen.getByText(/has unsaved changes/)).toBeInTheDocument();
  });

  it("allows deleting with a note when the editor does not answer or fails", async () => {
    vi.useFakeTimers();
    renderDialog(() => new Promise(() => undefined));
    expect(screen.getByRole("button", { name: "Delete" })).toBeDisabled();
    await act(async () => {
      vi.advanceTimersByTime(MODIFIED_CHECK_MS);
    });
    expect(screen.getByRole("button", { name: "Delete" })).toBeEnabled();
    expect(screen.getByText(/did not say whether report.sql/)).toBeInTheDocument();
  });

  it("treats a failed check like no answer", async () => {
    renderDialog(() => Promise.reject(new Error("rpc")), 60_000);
    expect(await screen.findByText(/did not say whether/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Delete" })).toBeEnabled();
  });
});
