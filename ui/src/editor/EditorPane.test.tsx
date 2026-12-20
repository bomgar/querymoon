import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { fakeSessionBackend } from "../test/sessionBackend";
import { EditorPane } from "./EditorPane";

describe("EditorPane", () => {
  it("shows that Neovim is starting", () => {
    render(<EditorPane status={{ state: "starting" }} />);
    expect(screen.getByText("Starting Neovim…")).toBeInTheDocument();
  });

  it("shows the grid while Neovim waits at a prompt during startup", () => {
    const backend = {
      attach: () => new Promise<void>(() => {}),
      input: () => Promise.resolve(),
      resize: () => Promise.resolve(),
      mouse: () => Promise.resolve(),
      paste: () => Promise.resolve(),
      fontFallbacks: () => Promise.resolve([]),
    };
    render(
      <EditorPane
        backend={backend}
        status={{ state: "prompt" }}
        active={{ path: "/w/connections/pg/sql/a.sql", connectionId: "pg" }}
        sessionBackend={fakeSessionBackend().backend}
      />,
    );
    expect(screen.getByText("Neovim is waiting at a prompt while starting")).toBeInTheDocument();
    expect(screen.getByLabelText("Editor input")).toBeInTheDocument();
    expect(screen.queryByText("Starting Neovim…")).not.toBeInTheDocument();
    expect(screen.queryByTitle("Connection pg")).not.toBeInTheDocument();
  });

  it("shows why Neovim failed", () => {
    render(<EditorPane status={{ state: "failed", message: "nvim not found" }} />);
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("Neovim could not be started");
    expect(alert).toHaveTextContent("nvim not found");
  });

  it("shows the grid and Neovim details when ready", () => {
    const backend = {
      attach: () => new Promise<void>(() => {}),
      input: () => Promise.resolve(),
      resize: () => Promise.resolve(),
      mouse: () => Promise.resolve(),
      paste: () => Promise.resolve(),
      fontFallbacks: () => Promise.resolve([]),
    };
    render(
      <EditorPane
        backend={backend}
        status={{
          state: "ready",
          version: "0.13.0",
          nvimPath: "/usr/bin/nvim",
          cwd: "~/w",
          querymoonFlag: true,
        }}
      />,
    );
    expect(
      screen.getByText("Neovim 0.13.0 · /usr/bin/nvim · g:querymoon = true"),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Editor input")).toBeInTheDocument();
  });

  it("shows the connection header above the grid for a buffer with a connection", async () => {
    const backend = {
      attach: () => new Promise<void>(() => {}),
      input: () => Promise.resolve(),
      resize: () => Promise.resolve(),
      mouse: () => Promise.resolve(),
      paste: () => Promise.resolve(),
      fontFallbacks: () => Promise.resolve([]),
    };
    render(
      <EditorPane
        backend={backend}
        sessionBackend={fakeSessionBackend().backend}
        active={{ path: "/w/connections/pg/sql/a.sql", connectionId: "pg" }}
        status={{ state: "ready", version: "0.13.0", nvimPath: "n", cwd: "c", querymoonFlag: true }}
      />,
    );
    const header = await screen.findByRole("toolbar", { name: "Connection" });
    expect(header).toHaveTextContent("Local PG");
    expect(screen.getByLabelText("Editor input")).toBeInTheDocument();
  });

  it("explains an unknown flag", () => {
    const backend = {
      attach: () => new Promise<void>(() => {}),
      input: () => Promise.resolve(),
      resize: () => Promise.resolve(),
      mouse: () => Promise.resolve(),
      paste: () => Promise.resolve(),
      fontFallbacks: () => Promise.resolve([]),
    };
    render(
      <EditorPane
        backend={backend}
        status={{ state: "ready", version: "0.13.0", nvimPath: "n", cwd: "c", querymoonFlag: null }}
      />,
    );
    expect(screen.getByText("Neovim 0.13.0 · n · g:querymoon unknown")).toBeInTheDocument();
  });

  it("offers a restart after Neovim was closed", async () => {
    const onRestart = vi.fn().mockResolvedValue(undefined);
    render(
      <EditorPane
        status={{ state: "exited", message: "Neovim exited normally.", crashed: false }}
        onRestart={onRestart}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("Neovim was closed");
    const button = screen.getByRole("button", { name: "Restart Neovim" });
    fireEvent.click(button);
    expect(button).toBeDisabled();
    await waitFor(() => expect(button).toBeEnabled());
    expect(onRestart).toHaveBeenCalledTimes(1);
  });

  it("alerts on a crash and shows restart errors", async () => {
    const onRestart = vi.fn().mockRejectedValue("neovim is already starting");
    render(
      <EditorPane
        status={{ state: "exited", message: "Neovim was killed by signal 9.", crashed: true }}
        onRestart={onRestart}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Neovim crashed");
    fireEvent.click(screen.getByRole("button", { name: "Restart Neovim" }));
    expect(await screen.findByText("neovim is already starting")).toBeInTheDocument();
  });

  it("offers to try again after a failed start", () => {
    const onRestart = vi.fn().mockResolvedValue(undefined);
    render(
      <EditorPane status={{ state: "failed", message: "nvim not found" }} onRestart={onRestart} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(onRestart).toHaveBeenCalled();
  });

  it("shows the active buffer's connection in the header", () => {
    const backend = {
      attach: () => new Promise<void>(() => {}),
      input: () => Promise.resolve(),
      resize: () => Promise.resolve(),
      mouse: () => Promise.resolve(),
      paste: () => Promise.resolve(),
      fontFallbacks: () => Promise.resolve([]),
    };
    const status = {
      state: "ready",
      version: "0.13.0",
      nvimPath: "n",
      cwd: "c",
      querymoonFlag: true,
    } as const;
    const { rerender } = render(
      <EditorPane
        backend={backend}
        status={status}
        active={{ path: "/w/a.sql", connectionId: "local" }}
      />,
    );
    expect(screen.getByText(/^connection: local · Neovim 0.13.0/)).toBeInTheDocument();
    rerender(
      <EditorPane
        backend={backend}
        status={status}
        active={{ path: "/tmp/x.sql", connectionId: null }}
      />,
    );
    expect(screen.getByText(/^no connection · Neovim/)).toBeInTheDocument();
    rerender(
      <EditorPane backend={backend} status={status} active={{ path: null, connectionId: null }} />,
    );
    expect(screen.getByText(/^Neovim 0.13.0/)).toBeInTheDocument();
  });
});
