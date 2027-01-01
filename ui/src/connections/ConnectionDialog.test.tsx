import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { fakeConnectionBackend, pgDetails } from "../test/connectionBackend";
import { ConnectionDialog } from "./ConnectionDialog";

function input(label: string | RegExp) {
  return screen.getByLabelText(label) as HTMLInputElement;
}

function type(label: string | RegExp, value: string) {
  fireEvent.change(input(label), { target: { value } });
}

describe("ConnectionDialog", () => {
  it("keeps the themed dropdowns labelled and their arrows decorative", () => {
    const { backend } = fakeConnectionBackend();
    render(<ConnectionDialog backend={backend} onClose={vi.fn()} onSaved={vi.fn()} />);
    for (const name of ["Engine", "TLS", "Password source", "UPDATE or DELETE without WHERE"]) {
      const select = screen.getByRole("combobox", { name });
      expect(select).toBeInstanceOf(HTMLSelectElement);
      expect(select.nextElementSibling).toHaveAttribute("aria-hidden", "true");
    }
  });

  it("creates a postgres connection with a keychain password", async () => {
    const fake = fakeConnectionBackend();
    const onSaved = vi.fn();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={onSaved} />);
    expect(screen.getByRole("dialog", { name: "New connection" })).toBeInTheDocument();
    expect(input(/Id/)).toHaveFocus();
    type(/Id/, "local");
    type("User", "me");
    type("Password", "s3cret");
    expect(screen.getByText("Saved to connections/local/connection.toml")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onSaved).toHaveBeenCalledWith("local"));
    expect(fake.save).toHaveBeenCalledWith(
      "local",
      true,
      expect.objectContaining({
        engine: expect.objectContaining({ engine: "postgres", user: "me", database: "me" }),
      }),
      { action: "set", value: "s3cret" },
    );
  });

  it("creates a MySQL connection with its port and an optional default database", async () => {
    const fake = fakeConnectionBackend();
    const onSaved = vi.fn();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={onSaved} />);
    type(/Id/, "shop");
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "mysql" } });
    expect(input("Port").value).toBe("3306");
    expect(input("Default database").placeholder).toBe("optional");
    expect(screen.getByRole("option", { name: "MySQL / MariaDB" })).toBeInTheDocument();
    type("User", "me");
    fireEvent.change(screen.getByLabelText("Password source"), { target: { value: "env" } });
    expect(input("Environment variable").placeholder).toBe("MYSQL_PWD");
    type("Environment variable", "SHOP_PW");
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onSaved).toHaveBeenCalledWith("shop"));
    expect(fake.save.mock.calls[0]?.[2]).toEqual({
      name: null,
      unfilteredWrites: "ask",
      engine: {
        engine: "mysql",
        host: "localhost",
        port: 3306,
        database: null,
        user: "me",
        sslMode: "prefer",
        password: { kind: "env", var: "SHOP_PW" },
      },
    });
  });

  it("fills the sqlite file from the file picker", async () => {
    const fake = fakeConnectionBackend();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "sqlite" } });
    type("Database file", "old.db");
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));
    await waitFor(() => expect(input("Database file").value).toBe("~/data/app.db"));
    // Cancelling keeps what was there; a failing dialog is reported.
    fake.pickFile.mockResolvedValueOnce(null);
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));
    await waitFor(() => expect(fake.pickFile).toHaveBeenCalledTimes(2));
    expect(input("Database file").value).toBe("~/data/app.db");
    fake.pickFile.mockRejectedValueOnce("no portal");
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("no portal");
  });

  it("shows validation errors only after an attempt", async () => {
    const fake = fakeConnectionBackend();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={vi.fn()} />);
    expect(screen.queryByText("required")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findAllByText("required")).toHaveLength(2);
    // The error describes the field and leaves its name alone.
    const user = screen.getByRole("textbox", { name: "User" });
    expect(user).toBeInvalid();
    expect(user).toHaveAccessibleDescription("required");
    expect(input("Host")).toBeValid();
    // The rejected attempt leaves the focus and the buttons as they were.
    const testButton = screen.getByRole("button", { name: "Test connection" });
    testButton.focus();
    await act(async () => fireEvent.click(testButton));
    expect(testButton).toBeEnabled();
    expect(testButton).toHaveFocus();
    // So does submitting from a field: a rejected attempt never locks it.
    input("Display name").focus();
    await act(async () => fireEvent.submit(input("Display name")));
    expect(input("Display name")).toBeEnabled();
    expect(input("Display name")).toHaveFocus();
    expect(fake.save).not.toHaveBeenCalled();
    expect(fake.test).not.toHaveBeenCalled();
  });

  it("switches to sqlite and to other password sources", async () => {
    const fake = fakeConnectionBackend();
    const onSaved = vi.fn();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={onSaved} />);
    type(/Id/, "pg");
    type("User", "me");
    fireEvent.change(screen.getByLabelText("Password source"), { target: { value: "env" } });
    type("Environment variable", "PGPASS");
    fireEvent.change(screen.getByLabelText("TLS"), { target: { value: "require" } });
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "sqlite" } });
    type("Database file", "app.db");
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onSaved).toHaveBeenCalled());
    expect(fake.save.mock.calls[0]?.[2]).toEqual({
      name: null,
      unfilteredWrites: "ask",
      engine: { engine: "sqlite", path: "app.db" },
    });
  });

  it("takes a password command and tests with it", async () => {
    const config = structuredClone(pgDetails.config);
    if (config.engine.engine !== "sqlite") {
      config.engine.password = { kind: "command", var: ["your-cli", "a b"] };
    }
    const fake = fakeConnectionBackend({ ...pgDetails, hasStoredPassword: false, config });
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={vi.fn()}
      />,
    );
    await screen.findByLabelText("Command");
    expect(
      screen.getByRole("option", { name: "From command output", selected: true }),
    ).toBeVisible();
    expect(input("Command").value).toBe("your-cli 'a b'");
    type("Command", "your-cli 'open");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    expect(input("Command")).toHaveAccessibleDescription(/quote is not closed/);
    expect(fake.test).not.toHaveBeenCalled();
    type("Command", "your-cli token");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await screen.findByText(/Connected/);
    expect(fake.test.mock.calls[0]?.[1].engine).toMatchObject({
      password: { kind: "command", var: ["your-cli", "token"] },
    });
    expect(fake.test.mock.calls[0]?.[2]).toBeNull();
  });

  it("keeps line breaks in the arguments of a password command", async () => {
    const script = "cd /x\nget-token\r\nnext\r";
    const config = structuredClone(pgDetails.config);
    if (config.engine.engine !== "sqlite") {
      config.engine.password = { kind: "command", var: ["sh", "-c", script] };
    }
    const fake = fakeConnectionBackend({ ...pgDetails, hasStoredPassword: false, config });
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={vi.fn()}
      />,
    );
    await screen.findByLabelText("Command");
    type("Command", `${input("Command").value} more`);
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await screen.findByText(/Connected/);
    const password = { kind: "command", var: ["sh", "-c", script, "more"] };
    expect(fake.test.mock.calls[0]?.[1].engine).toMatchObject({ password });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(fake.save.mock.calls[0]?.[2].engine).toMatchObject({ password }));
  });

  it("offers a password that is asked for and kept until restart", async () => {
    const fake = fakeConnectionBackend();
    const onSaved = vi.fn();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={onSaved} />);
    type(/Id/, "pg");
    type("User", "me");
    fireEvent.change(screen.getByLabelText("Password source"), { target: { value: "prompt" } });
    expect(screen.getByRole("option", { name: "Ask (keep until restart)" })).toBeInTheDocument();
    expect(screen.getByText(/Kept in memory until querymoon quits/)).toBeInTheDocument();
    // The password can be given right away: Test connection uses it ...
    type("Password", "temp");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    expect(await screen.findByText("Connected: PostgreSQL 17.2")).toBeInTheDocument();
    expect(fake.test).toHaveBeenCalledWith("pg", expect.anything(), "temp");
    // ... and saving keeps it in memory (never stored).
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onSaved).toHaveBeenCalled());
    expect(fake.save.mock.calls[0]?.[2]).toMatchObject({
      engine: { password: { kind: "prompt" } },
    });
    expect(fake.save.mock.calls[0]?.[3]).toEqual({ action: "remember", value: "temp" });
  });

  it("asks for the password later when none was given", async () => {
    const fake = fakeConnectionBackend();
    const onSaved = vi.fn();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={onSaved} />);
    type(/Id/, "pg");
    type("User", "me");
    fireEvent.change(screen.getByLabelText("Password source"), { target: { value: "prompt" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onSaved).toHaveBeenCalled());
    expect(fake.save.mock.calls[0]?.[3]).toEqual({ action: "keep" });
  });

  it("tests a connection and shows the result", async () => {
    const fake = fakeConnectionBackend();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={vi.fn()} />);
    type(/Id/, "pg");
    type("User", "me");
    type("Password", "pw");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    expect(await screen.findByText("Connected: PostgreSQL 17.2")).toBeInTheDocument();
    expect(fake.test).toHaveBeenCalledWith("pg", expect.anything(), "pw");
    // Editing clears the result.
    type("Host", "other");
    expect(screen.queryByText(/Connected:/)).toBeNull();

    fake.test.mockRejectedValueOnce("password authentication failed");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("password authentication failed");
  });

  it("locks the form while a test runs, so the result belongs to the form as shown", async () => {
    const fake = fakeConnectionBackend(pgDetails);
    let settle: (version: string) => void = () => {};
    fake.test.mockReturnValueOnce(
      new Promise((resolve) => {
        settle = resolve;
      }),
    );
    const onClose = vi.fn();
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={onClose}
        onSaved={vi.fn()}
      />,
    );
    await waitFor(() => expect(input("Host").value).toBe("db"));
    const locked = () => [
      input("Display name"),
      input("Host"),
      input("Port"),
      input("Database"),
      input("User"),
      input(/New password/),
      input("Remove the stored password"),
      screen.getByLabelText("Engine"),
      screen.getByLabelText("TLS"),
      screen.getByLabelText("Password source"),
      screen.getByRole("button", { name: "Test connection" }),
      screen.getByRole("button", { name: "Save" }),
    ];
    // The modal focuses its first control in an effect, which may run after
    // the form shows (slow CI): wait for it, or it takes the focus later.
    await waitFor(() => expect(input("Display name")).toHaveFocus());
    const testButton = screen.getByRole("button", { name: "Test connection" });
    testButton.focus();
    fireEvent.click(testButton);
    expect(screen.getByRole("status")).toHaveTextContent("Testing…");
    for (const control of locked()) {
      expect(control).toBeDisabled();
    }
    expect(screen.getByRole("button", { name: "Cancel" })).toBeEnabled();
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveFocus();
    const background = document.createElement("button");
    document.body.append(background);
    background.focus();
    expect(dialog).toHaveFocus();
    background.remove();

    await act(async () => settle("PostgreSQL 17.2"));
    expect(screen.getByRole("status")).toHaveTextContent("Connected: PostgreSQL 17.2");
    for (const control of locked()) {
      expect(control).toBeEnabled();
    }
    expect(testButton).toHaveFocus();
    expect(fake.test).toHaveBeenCalledTimes(1);
    expect(fake.test.mock.calls[0]?.[1]).toMatchObject({ engine: { host: "db" } });

    // A user who tabbed to Cancel keeps focus there when the test finishes.
    fake.test.mockReturnValueOnce(
      new Promise((resolve) => {
        settle = resolve;
      }),
    );
    await act(async () => fireEvent.click(testButton));
    const cancel = screen.getByRole("button", { name: "Cancel" });
    cancel.focus();
    await act(async () => settle("PostgreSQL 17.2"));
    expect(cancel).toHaveFocus();

    // Cancel works while a test runs.
    fake.test.mockReturnValueOnce(new Promise(() => {}));
    fireEvent.click(testButton);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("edits an existing connection, keeping or clearing the stored password", async () => {
    const fake = fakeConnectionBackend(pgDetails);
    const onSaved = vi.fn();
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={onSaved}
      />,
    );
    expect(screen.getByText("Loading…")).toBeInTheDocument();
    await waitFor(() => expect(input("Host").value).toBe("db"));
    expect(input(/Id/)).toBeDisabled();
    // The first enabled field gets focus once the form is shown. The modal
    // focuses it in an effect, which React may run after the commit that
    // filled in the form: wait for it rather than assume it already ran.
    await waitFor(() => expect(input("Display name")).toHaveFocus());
    expect(screen.getByLabelText(/New password/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onSaved).toHaveBeenCalledTimes(1));
    expect(fake.save.mock.calls[0]?.[1]).toBe(false);
    expect(fake.save.mock.calls[0]?.[3]).toEqual({ action: "keep" });

    fireEvent.click(screen.getByLabelText("Remove the stored password"));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onSaved).toHaveBeenCalledTimes(2));
    expect(fake.save.mock.calls[1]?.[3]).toEqual({ action: "clear" });
  });

  it("sets what happens with writes without WHERE", async () => {
    const fake = fakeConnectionBackend(pgDetails);
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={vi.fn()}
      />,
    );
    const select = await screen.findByRole("combobox", { name: "UPDATE or DELETE without WHERE" });
    expect(select).toHaveValue("ask");
    fireEvent.change(select, { target: { value: "refuse" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(fake.save).toHaveBeenCalled());
    expect(fake.save.mock.calls[0]?.[2]).toMatchObject({ unfilteredWrites: "refuse" });
  });

  it("shows load and save errors", async () => {
    const missing = fakeConnectionBackend();
    const onClose = vi.fn();
    const { unmount } = render(
      <ConnectionDialog
        editId="gone"
        backend={missing.backend}
        onClose={onClose}
        onSaved={vi.fn()}
      />,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent("no connection gone");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalled();
    unmount();

    const fake = fakeConnectionBackend(pgDetails);
    fake.save.mockRejectedValueOnce("connection local already exists");
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={vi.fn()}
      />,
    );
    await waitFor(() => expect(input("Host").value).toBe("db"));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("already exists");
  });

  it("keeps a save error through testing until a valid save retry", async () => {
    const fake = fakeConnectionBackend(pgDetails);
    fake.save.mockRejectedValueOnce("disk full");
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={vi.fn()}
      />,
    );
    const save = await screen.findByRole("button", { name: "Save" });
    fireEvent.click(save);
    expect(await screen.findByText("disk full")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await screen.findByText(/Connected:/);
    expect(screen.getByText("disk full")).toBeInTheDocument();

    type(/^Host/, "");
    await act(async () => fireEvent.click(save));
    expect(screen.getByText("disk full")).toBeInTheDocument();
    expect(fake.save).toHaveBeenCalledTimes(1);

    type(/^Host/, "db");
    fireEvent.click(save);
    await waitFor(() => expect(fake.save).toHaveBeenCalledTimes(2));
    expect(screen.queryByText("disk full")).toBeNull();
  });

  it("updates the errors while typing once an attempt was made", async () => {
    const fake = fakeConnectionBackend();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={vi.fn()} />);
    type(/^Port/, "0");
    expect(screen.queryByText("1–65535")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    expect(await screen.findByText("1–65535")).toBeInTheDocument();
    type(/^Port/, "5433");
    expect(screen.queryByText("1–65535")).toBeNull();
    type(/^Host/, " ");
    expect(screen.getAllByText("required")).toHaveLength(3);
    // Fields of another engine keep their values but do not count.
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "sqlite" } });
    expect(screen.getAllByText("required")).toHaveLength(2);
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "mysql" } });
    expect(screen.getAllByText("required")).toHaveLength(3);
    expect(input(/^Port/).value).toBe("5433");
  });

  it("clears the test result on any edit", async () => {
    const fake = fakeConnectionBackend(pgDetails);
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={vi.fn()}
      />,
    );
    await waitFor(() => expect(input("Host").value).toBe("db"));
    const edits = [
      () => type(/New password/, "other"),
      () => fireEvent.click(screen.getByLabelText("Remove the stored password")),
      () => fireEvent.change(screen.getByLabelText("TLS"), { target: { value: "disable" } }),
      () =>
        fireEvent.change(screen.getByLabelText("Password source"), { target: { value: "none" } }),
      () => fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "mysql" } }),
    ];
    for (const edit of edits) {
      fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
      expect(await screen.findByText(/Connected:/)).toBeInTheDocument();
      edit();
      expect(screen.queryByText(/Connected:/)).toBeNull();
    }
  });

  it("is locked while a file is being chosen", async () => {
    const fake = fakeConnectionBackend();
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={vi.fn()} />);
    type(/Id/, "lite");
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "sqlite" } });
    type("Database file", "old.db");
    const choose = screen.getByRole("button", { name: "Choose…" });
    const outcomes: [() => Promise<string | null>, string][] = [
      [() => Promise.resolve(null), "old.db"],
      [() => Promise.reject("no portal"), "old.db"],
      [() => Promise.resolve("new.db"), "new.db"],
    ];
    for (const [outcome, path] of outcomes) {
      let settle: (result: Promise<string | null>) => void = () => {};
      fake.pickFile.mockReturnValueOnce(
        new Promise((resolve) => {
          settle = resolve;
        }),
      );
      choose.focus();
      fireEvent.click(choose);
      expect(input("Database file")).toBeDisabled();
      expect(screen.getByRole("button", { name: "Test connection" })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Create" })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Cancel" })).toBeEnabled();
      await act(async () => settle(outcome()));
      expect(input("Database file").value).toBe(path);
      expect(screen.getByRole("button", { name: "Create" })).toBeEnabled();
      expect(choose).toHaveFocus();
    }
  });

  it("clears a file picker error on the next pick, but keeps a save error", async () => {
    const fake = fakeConnectionBackend();
    fake.save.mockRejectedValueOnce("disk full");
    fake.pickFile.mockRejectedValueOnce("no portal");
    render(<ConnectionDialog backend={fake.backend} onClose={vi.fn()} onSaved={vi.fn()} />);
    type(/Id/, "lite");
    fireEvent.change(screen.getByLabelText("Engine"), { target: { value: "sqlite" } });
    type("Database file", "old.db");
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByText("disk full")).toBeInTheDocument();
    const choose = screen.getByRole("button", { name: "Choose…" });
    await act(async () => fireEvent.click(choose));
    expect(screen.getByText("no portal")).toBeInTheDocument();
    await act(async () => fireEvent.click(choose));
    expect(input("Database file").value).toBe("~/data/app.db");
    expect(screen.queryByText("no portal")).toBeNull();
    expect(screen.getByText("disk full")).toBeInTheDocument();
  });

  it("saves once and gives focus back when saving fails", async () => {
    const fake = fakeConnectionBackend(pgDetails);
    let fail: (reason: string) => void = () => {};
    fake.save.mockReturnValueOnce(
      new Promise((_, reject) => {
        fail = reject;
      }),
    );
    const onSaved = vi.fn();
    render(
      <ConnectionDialog
        editId="local"
        backend={fake.backend}
        onClose={vi.fn()}
        onSaved={onSaved}
      />,
    );
    await waitFor(() => expect(input("Display name")).toHaveFocus());
    const save = screen.getByRole("button", { name: "Save" });
    save.focus();
    fireEvent.click(save);
    expect(save).toBeDisabled();
    fireEvent.click(save);
    await waitFor(() => expect(fake.save).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("dialog")).toHaveFocus();
    // An edit made now would be lost when the dialog closes.
    expect(input("Host")).toBeDisabled();
    expect(screen.getByLabelText("Engine")).toBeDisabled();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeEnabled();
    await act(async () => fail("disk full"));
    expect(input("Host")).toBeEnabled();
    expect(screen.getByRole("alert")).toHaveTextContent("disk full");
    expect(save).toBeEnabled();
    expect(save).toHaveFocus();
    expect(onSaved).not.toHaveBeenCalled();
    expect(fake.save).toHaveBeenCalledTimes(1);
  });

  it("closes on cancel, Escape and backdrop click", () => {
    const onClose = vi.fn();
    render(
      <ConnectionDialog
        backend={fakeConnectionBackend().backend}
        onClose={onClose}
        onSaved={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.click(screen.getByTestId("modal-backdrop"));
    fireEvent.click(screen.getByRole("dialog"));
    expect(onClose).toHaveBeenCalledTimes(3);
  });
});
