import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { getLogCounts, onLogCounts, openLog } from "../backend";
import { FOCUS_EDITOR_EVENT } from "../editor/focus";
import { LogButton } from "./LogButton";

vi.mock("../backend", () => ({
  getLogCounts: vi.fn(),
  onLogCounts: vi.fn(),
  openLog: vi.fn(),
}));

it("shows startup counts, opens from the keyboard, and tracks command resets", async () => {
  const user = userEvent.setup();
  const focus = vi.fn();
  window.addEventListener(FOCUS_EDITOR_EVENT, focus, { once: true });
  const stop = vi.fn();
  vi.mocked(onLogCounts).mockResolvedValue(stop);
  vi.mocked(getLogCounts).mockResolvedValue({ errors: 1, warnings: 3 });
  vi.mocked(openLog).mockResolvedValue();
  const view = render(<LogButton />);
  const label = "1 error and 3 warnings in the log. Open log";
  const button = await screen.findByRole("button", { name: label });
  expect(button).toHaveAttribute("title", label);
  await user.tab();
  expect(button).toHaveFocus();
  await user.keyboard("{Enter}");
  expect(openLog).toHaveBeenCalledOnce();
  expect(focus).toHaveBeenCalledOnce();
  const update = vi.mocked(onLogCounts).mock.calls[0]?.[0];
  if (!update) throw new Error("Missing subscription");
  act(() => update({ errors: 0, warnings: 1 }));
  expect(button).toHaveAccessibleName("1 warning in the log. Open log");
  act(() => update({ errors: 0, warnings: 0 }));
  expect(screen.queryByRole("button")).toBeNull();
  view.unmount();
  expect(stop).toHaveBeenCalledOnce();
});

it("keeps a newer event over the initial snapshot", async () => {
  vi.mocked(onLogCounts).mockImplementation(async (handler) => {
    handler({ errors: 2, warnings: 0 });
    return vi.fn<() => void>();
  });
  vi.mocked(getLogCounts).mockResolvedValue({ errors: 0, warnings: 0 });
  render(<LogButton />);
  await waitFor(() =>
    expect(screen.getByRole("button")).toHaveAccessibleName("2 errors in the log. Open log"),
  );
});
