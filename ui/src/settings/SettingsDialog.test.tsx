import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { LoadedSettings, SaveOutcome, SettingChange, SettingName } from "../backend";
import { loadSettings, onOpenSettings } from "../backend";
import { FOCUS_EDITOR_EVENT } from "../editor/focus";
import { SettingsButton } from "./SettingsButton";
import { SettingsDialog } from "./SettingsDialog";

vi.mock("../backend", () => ({
  loadSettings: vi.fn(),
  saveSettings: vi.fn(),
  openSettingsFile: vi.fn(),
  onOpenSettings: vi.fn(),
}));

const defaults: Record<SettingName, number | boolean | string> = {
  fontSize: 11,
  cursorAnimation: "smear",
  bracketedPaste: true,
  pageSize: 500,
  idleCloseSecs: 60,
  historyEnabled: true,
  historyMaxEntries: 10000,
};

function ready(set: Partial<typeof defaults> = {}, text: string | null = "text"): LoadedSettings {
  return {
    state: "ready",
    file: "~/config.toml",
    text,
    settings: (Object.keys(defaults) as SettingName[]).map((name) => ({
      name,
      value: set[name] ?? defaults[name],
      default: defaults[name],
      configured: name in set,
    })),
  };
}

function show(loaded: LoadedSettings, outcome: SaveOutcome = { outcome: "saved" }) {
  const load = vi.fn(() => Promise.resolve(loaded));
  const save = vi.fn<(loaded: string | null, changes: SettingChange[]) => Promise<SaveOutcome>>();
  save.mockResolvedValue(outcome);
  const openFile = vi.fn(() => Promise.resolve());
  const onClose = vi.fn();
  render(<SettingsDialog backend={{ load, save, openFile }} onClose={onClose} />);
  return { user: userEvent.setup(), load, save, openFile, onClose };
}

const size = () => screen.findByRole("textbox", { name: /Text size/ });

describe("SettingsDialog", () => {
  it("saves only what was changed, with the keyboard", async () => {
    const { user, save, onClose } = show(ready({ pageSize: 100 }));
    const input = await size();
    expect(input).toHaveValue("11");
    expect(input).toHaveAccessibleName(/default: 11/);
    await waitFor(() => expect(input).toHaveFocus());
    await user.clear(input);
    await user.keyboard("12.5");
    // Reset, cursor animation, bracketed paste (its reset is disabled).
    await user.tab();
    await user.tab();
    await user.tab();
    expect(screen.getByRole("checkbox", { name: /Paste like/ })).toHaveFocus();
    await user.keyboard(" ");
    await user.selectOptions(screen.getByRole("combobox"), "None");
    await user.type(screen.getByRole("textbox", { name: /Rows fetched/ }), "{Enter}");
    expect(save).toHaveBeenCalledExactlyOnceWith("text", [
      { name: "fontSize", value: 12.5 },
      { name: "cursorAnimation", value: "none" },
      { name: "bracketedPaste", value: false },
    ]);
    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
  });

  it("focuses the first setting after a slow load", async () => {
    let finish: (loaded: LoadedSettings) => void = () => {};
    const load = () =>
      new Promise<LoadedSettings>((resolve) => {
        finish = resolve;
      });
    render(
      <SettingsDialog backend={{ load, save: vi.fn(), openFile: vi.fn() }} onClose={vi.fn()} />,
    );
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    await act(async () => finish(ready()));
    expect(await size()).toHaveFocus();
  });

  it("resets a setting to its default and keeps the focus on it", async () => {
    const { user, save } = show(ready({ fontSize: 14 }));
    const input = await size();
    const reset = screen.getByRole("button", { name: /Reset Text size/ });
    expect(screen.getByRole("button", { name: /Reset Rows/ })).toBeDisabled();
    await user.click(reset);
    expect(input).toHaveValue("11");
    expect(input).toHaveFocus();
    expect(reset).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(save).toHaveBeenCalledWith("text", [{ name: "fontSize", value: null }]);
  });

  it("writes a typed default but not an unchanged or undone value", async () => {
    const { user, save } = show(ready({ fontSize: 14 }, null));
    const input = await size();
    await user.clear(input);
    await user.type(input, "14.0");
    const rows = screen.getByRole("textbox", { name: /Rows fetched/ });
    await user.clear(rows);
    await user.type(rows, "500");
    const idle = screen.getByRole("textbox", { name: /Idle result/ });
    await user.type(idle, "1");
    await user.click(screen.getByRole("button", { name: /Reset Idle/ }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(save).toHaveBeenCalledWith(null, [{ name: "pageSize", value: 500 }]);
  });

  it("closes without writing when nothing changed", async () => {
    const { user, save, onClose } = show(ready());
    await size();
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(save).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("shows errors at the field", async () => {
    const { user, save, onClose } = show(ready(), {
      outcome: "rejected",
      errors: [{ name: "fontSize", message: "expected 7.5 to 18" }],
    });
    const input = await size();
    const submit = screen.getByRole("button", { name: "Save" });
    for (const text of ["", "big", "1e999"]) {
      await user.clear(input);
      if (text) await user.type(input, text);
      await user.click(submit);
      expect(input).toHaveAccessibleDescription("enter a number");
    }
    expect(save).not.toHaveBeenCalled();
    await user.clear(input);
    await user.type(input, "99");
    expect(input).not.toHaveAttribute("aria-invalid");
    await user.click(submit);
    await waitFor(() => expect(input).toHaveAccessibleDescription("expected 7.5 to 18"));
    expect(input).toHaveValue("99");
    expect(onClose).not.toHaveBeenCalled();
  });

  it("keeps the input when the file changed until it is reloaded", async () => {
    const { user, load, onClose } = show(ready(), { outcome: "fileChanged" });
    const input = await size();
    await user.type(input, "5");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("~/config.toml has changed");
    expect(input).toHaveValue("115");
    load.mockResolvedValue(ready({ fontSize: 9 }, "new"));
    await user.click(screen.getByRole("button", { name: "Reload" }));
    await waitFor(() => expect(input).toHaveValue("9"));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("keeps the input when writing fails", async () => {
    const { user, save, onClose } = show(ready());
    save.mockRejectedValue("cannot write ~/config.toml: Permission denied");
    const input = await size();
    await user.type(input, "5");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Permission denied");
    expect(input).toHaveValue("115");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("offers to open an invalid file", async () => {
    const { user, openFile, onClose } = show({
      state: "invalid",
      file: "~/config.toml",
      problem: "bad key",
    });
    openFile.mockRejectedValueOnce("neovim is not running. File: ~/config.toml");
    const focus = vi.fn();
    window.addEventListener(FOCUS_EDITOR_EVENT, focus, { once: true });
    expect(await screen.findByRole("alert")).toHaveTextContent("bad key");
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    const open = screen.getByRole("button", { name: "Open file" });
    await user.click(open);
    expect(await screen.findByText(/neovim is not running. File: ~/)).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    await user.click(open);
    await waitFor(() => expect(focus).toHaveBeenCalledOnce());
    expect(onClose).toHaveBeenCalledOnce();
  });
});

describe("SettingsButton", () => {
  it("opens the current settings from the button and the Neovim command", async () => {
    const stop = vi.fn();
    vi.mocked(onOpenSettings).mockResolvedValue(stop);
    vi.mocked(loadSettings).mockResolvedValue(ready());
    const user = userEvent.setup();
    const view = render(<SettingsButton />);
    const button = screen.getByRole("button", { name: "querymoon settings" });
    await user.click(button);
    expect(await size()).toHaveValue("11");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(button).toHaveFocus();

    vi.mocked(loadSettings).mockResolvedValue(ready({ fontSize: 14 }));
    act(() => vi.mocked(onOpenSettings).mock.calls[0]?.[0]());
    expect(await size()).toHaveValue("14");
    view.unmount();
    expect(stop).toHaveBeenCalledOnce();
  });
});
