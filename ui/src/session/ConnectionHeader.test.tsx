import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { fakeSessionBackend, sessionState } from "../test/sessionBackend";
import { ConnectionHeader, FAILED_HINT, LOST_HINT } from "./ConnectionHeader";
import styles from "./ConnectionHeader.module.css";
import type { SessionBackend } from "./useSessionState";

const toolbar = () => screen.findByRole("toolbar", { name: "Connection" });

describe("ConnectionHeader", () => {
  it("keeps its strip for a buffer without a connection", () => {
    const fake = fakeSessionBackend();
    render(<ConnectionHeader connectionId={null} backend={fake.backend} />);
    expect(screen.getByText("No connection").classList).toContain(styles.header);
    expect(screen.queryByRole("toolbar")).toBeNull();
  });

  it("keeps its strip while the session state of a connection loads", async () => {
    const fake = fakeSessionBackend();
    const { container } = render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    const strip = container.querySelector(`.${styles.header}`);
    expect(strip).toBeEmptyDOMElement();
    expect(screen.queryByText("No connection")).toBeNull();
    await toolbar();
  });

  it("shows the connection with auto-commit on and nothing to end", async () => {
    const fake = fakeSessionBackend();
    render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    await toolbar();
    expect(screen.getByText("Local PG")).toHaveAttribute("title", "Connection pg");
    expect(screen.getByText("shop").classList).toContain(styles.database);
    expect(screen.getByRole("checkbox", { name: "Auto-commit" })).toBeChecked();
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByRole("button", { name: "Commit" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Rollback" })).toBeDisabled();
  });

  it("follows the active database; none for SQLite", async () => {
    const fake = fakeSessionBackend();
    const { container } = render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    await toolbar();
    act(() => fake.push("pg", { database: "archive" }));
    expect(screen.getByText("archive")).toBeInTheDocument();
    act(() => fake.push("pg", { database: null }));
    expect(container.querySelector(`.${styles.database}`)).toBeNull();
  });

  it("switches auto-commit and follows the transaction state", async () => {
    const fake = fakeSessionBackend();
    render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    await toolbar();
    fireEvent.click(screen.getByRole("checkbox", { name: "Auto-commit" }));
    await waitFor(() =>
      expect(screen.getByRole("checkbox", { name: "Auto-commit" })).not.toBeChecked(),
    );
    expect(fake.calls).toEqual(["autoCommit pg false"]);

    act(() => fake.push("pg", { transaction: "active" }));
    expect(screen.getByRole("status")).toHaveTextContent("Transaction open");
    // Events of other connections are not this header's business.
    act(() => fake.push("other", { transaction: "failed" }));
    expect(screen.getByRole("status")).toHaveTextContent("Transaction open");

    fireEvent.click(screen.getByRole("button", { name: "Commit" }));
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
    expect(fake.calls).toEqual(["autoCommit pg false", "commit pg"]);
  });

  it("offers only rollback for a failed transaction", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "failed" })]);
    render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    await toolbar();
    expect(screen.getByRole("status")).toHaveTextContent("Transaction failed");
    const commit = screen.getByRole("button", { name: "Commit" });
    expect(commit).toBeDisabled();
    expect(commit).toHaveAttribute("title", FAILED_HINT);
    fireEvent.click(screen.getByRole("button", { name: "Rollback" }));
    await waitFor(() => expect(fake.calls).toEqual(["rollback pg"]));
  });

  it("offers only rollback for a lost transaction", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "lost" })]);
    render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    await toolbar();
    expect(screen.getByRole("status")).toHaveTextContent("Transaction lost");
    expect(screen.getByRole("status")).toHaveAttribute("title", LOST_HINT);
    const commit = screen.getByRole("button", { name: "Commit" });
    expect(commit).toBeDisabled();
    expect(commit).toHaveAttribute("title", LOST_HINT);
    fireEvent.click(screen.getByRole("button", { name: "Rollback" }));
    await waitFor(() => expect(fake.calls).toEqual(["rollback pg"]));
  });

  it("shows why ending the transaction failed", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "active" })]);
    fake.failEnd("database is locked");
    render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    await toolbar();
    fireEvent.click(screen.getByRole("button", { name: "Commit" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("database is locked");
    expect(screen.getByRole("status")).toHaveTextContent("Transaction open");
  });

  it("follows the current buffer's connection and unsubscribes", async () => {
    const fake = fakeSessionBackend([
      sessionState(),
      sessionState({ connectionId: "lite", label: "Lite" }),
    ]);
    const { rerender, unmount } = render(
      <ConnectionHeader connectionId="pg" backend={fake.backend} />,
    );
    await screen.findByText("Local PG");
    rerender(<ConnectionHeader connectionId="lite" backend={fake.backend} />);
    expect(await screen.findByText("Lite")).toBeInTheDocument();
    expect(fake.subscribers()).toBe(1);
    unmount();
    expect(fake.subscribers()).toBe(0);
  });

  it("does not carry an error over to another connection", async () => {
    const fake = fakeSessionBackend([
      sessionState({ transaction: "active" }),
      sessionState({ connectionId: "lite", label: "Lite" }),
    ]);
    fake.failEnd("commit failed");
    const { rerender } = render(<ConnectionHeader connectionId="pg" backend={fake.backend} />);
    await toolbar();
    fireEvent.click(screen.getByRole("button", { name: "Commit" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("commit failed");
    rerender(<ConnectionHeader connectionId="lite" backend={fake.backend} />);
    expect(await screen.findByText("Lite")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("keeps another connection usable while an action runs, and drops its late failure", async () => {
    const fake = fakeSessionBackend([
      sessionState({ transaction: "active" }),
      sessionState({ connectionId: "lite", label: "Lite", transaction: "active" }),
    ]);
    let failPg: (reason: unknown) => void = () => {};
    const backend: SessionBackend = {
      ...fake.backend,
      end: (id, how) =>
        id === "pg"
          ? new Promise((_, reject) => {
              failPg = reject;
            })
          : fake.backend.end(id, how),
    };
    const { rerender } = render(<ConnectionHeader connectionId="pg" backend={backend} />);
    await toolbar();
    fireEvent.click(screen.getByRole("button", { name: "Commit" }));
    expect(screen.getByRole("button", { name: "Rollback" })).toBeDisabled();

    rerender(<ConnectionHeader connectionId="lite" backend={backend} />);
    await screen.findByText("Lite");
    expect(screen.getByRole("checkbox", { name: "Auto-commit" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Commit" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Rollback" })).toBeEnabled();

    await act(async () => failPg("commit failed on pg"));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("button", { name: "Rollback" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Rollback" }));
    await waitFor(() => expect(fake.calls).toEqual(["rollback lite"]));
  });

  it("shows a connection's running action and its failure again when switching back", async () => {
    const fake = fakeSessionBackend([
      sessionState({ transaction: "active" }),
      sessionState({ connectionId: "lite", label: "Lite" }),
    ]);
    let failPg: (reason: unknown) => void = () => {};
    const backend: SessionBackend = {
      ...fake.backend,
      end: () =>
        new Promise((_, reject) => {
          failPg = reject;
        }),
    };
    const { rerender } = render(<ConnectionHeader connectionId="pg" backend={backend} />);
    await toolbar();
    fireEvent.click(screen.getByRole("button", { name: "Commit" }));

    rerender(<ConnectionHeader connectionId="lite" backend={backend} />);
    await screen.findByText("Lite");
    rerender(<ConnectionHeader connectionId="pg" backend={backend} />);
    await screen.findByText("Local PG");
    // Still committing: not offered again.
    expect(screen.getByRole("button", { name: "Commit" })).toBeDisabled();
    expect(screen.getByRole("checkbox", { name: "Auto-commit" })).toBeDisabled();

    rerender(<ConnectionHeader connectionId="lite" backend={backend} />);
    await screen.findByText("Lite");
    await act(async () => failPg("commit failed on pg"));
    expect(screen.queryByRole("alert")).toBeNull();
    rerender(<ConnectionHeader connectionId="pg" backend={backend} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("commit failed on pg");
    expect(screen.getByRole("button", { name: "Commit" })).toBeEnabled();
  });

  it("prefers an event that arrives before the fetched state", async () => {
    let publish: (state: ReturnType<typeof sessionState>) => void = () => {};
    const backend: SessionBackend = {
      ...fakeSessionBackend().backend,
      subscribe: (handler) => {
        publish = handler;
        return Promise.resolve(() => {});
      },
      get: () =>
        new Promise((resolve) => {
          publish(sessionState({ transaction: "active" }));
          resolve(sessionState());
        }),
    };
    render(<ConnectionHeader connectionId="pg" backend={backend} />);
    expect(await screen.findByRole("status")).toHaveTextContent("Transaction open");
  });

  it("ignores a subscription that completes after unmount", async () => {
    let finish: (unlisten: () => void) => void = () => {};
    let unsubscribed = false;
    const backend: SessionBackend = {
      ...fakeSessionBackend().backend,
      subscribe: () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    };
    const { unmount } = render(<ConnectionHeader connectionId="pg" backend={backend} />);
    unmount();
    finish(() => {
      unsubscribed = true;
    });
    await waitFor(() => expect(unsubscribed).toBe(true));
  });
});
