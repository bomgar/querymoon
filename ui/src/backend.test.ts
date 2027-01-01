import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it } from "vitest";
import {
  abortEdits,
  answerPassword,
  approvePasswordCommand,
  attachEditor,
  cancelPasswordCommand,
  cancelQuery,
  connectConnection,
  connectionChildren,
  connectionDetails,
  deleteConnection,
  deleteSqlFile,
  disconnectConnection,
  duplicateSqlFile,
  type EditorStatus,
  endTransaction,
  fetchResultPage,
  type GridFrame,
  getActiveBuffer,
  getEditorStatus,
  getFontFallbacks,
  getSessionState,
  getTheme,
  getWorkspaceInfo,
  listConnections,
  logToBackend,
  newSqlFile,
  onActiveBuffer,
  onConnectionsChanged,
  onEditorStatus,
  onPasswordCommand,
  onPasswordRequest,
  onQueryEvent,
  onQuitWithTransactions,
  onSessionState,
  onTheme,
  onTreeReveal,
  openFile,
  type PasswordCommandEvent,
  type PasswordRequest,
  pendingPasswordRequests,
  prepareEdits,
  type QueryEvent,
  quitApp,
  type RevealTarget,
  refreshCatalog,
  reloadConnectionChildren,
  renameSqlFile,
  resizeEditor,
  restartEditor,
  resultEditability,
  runningPasswordCommands,
  type SessionState,
  saveConnection,
  sendEditorInput,
  sendEditorMouse,
  setAutoCommit,
  showEdits,
  sqlFileModified,
  switchDatabase,
  type Theme,
  testConnection,
} from "./backend";
import { workspaceInfo } from "./test/fixtures";
import { textFrame } from "./test/frames";

afterEach(() => {
  clearMocks();
});

describe("backend", () => {
  it("fetches workspace info via the workspace_info command", async () => {
    const calls: string[] = [];
    mockIPC((cmd) => {
      calls.push(cmd);
      return workspaceInfo({ workingDir: "~/dbs" });
    });
    await expect(getWorkspaceInfo()).resolves.toMatchObject({ workingDir: "~/dbs" });
    expect(calls).toEqual(["workspace_info"]);
  });

  it("sends log messages with level and message", async () => {
    const payloads: unknown[] = [];
    mockIPC((cmd, payload) => {
      payloads.push({ cmd, payload });
    });
    await logToBackend("warn", "careful");
    expect(payloads).toEqual([
      { cmd: "log_frontend", payload: { level: "warn", message: "careful" } },
    ]);
  });

  it("fetches the editor status via the editor_status command", async () => {
    mockIPC((cmd) => (cmd === "editor_status" ? { state: "starting" } : undefined));
    await expect(getEditorStatus()).resolves.toEqual({ state: "starting" });
  });

  it("delivers editor-status events to subscribers until unsubscribed", async () => {
    mockIPC(() => undefined, { shouldMockEvents: true });
    const seen: EditorStatus[] = [];
    const unlisten = await onEditorStatus((status) => seen.push(status));
    await emit("editor-status", { state: "failed", message: "x" });
    unlisten();
    await emit("editor-status", { state: "starting" });
    expect(seen).toEqual([{ state: "failed", message: "x" }]);
  });

  it("attaches the editor with a channel that delivers frames", async () => {
    let channel: { onmessage: (f: GridFrame) => void } | undefined;
    mockIPC((cmd, payload) => {
      if (cmd === "editor_attach") {
        channel = (payload as { onFrame: typeof channel }).onFrame;
      }
    });
    const frames: GridFrame[] = [];
    await attachEditor((f) => frames.push(f));
    channel?.onmessage(textFrame(["x"]));
    expect(frames).toEqual([textFrame(["x"])]);
  });

  it("sends editor input", async () => {
    const payloads: unknown[] = [];
    mockIPC((cmd, payload) => {
      payloads.push({ cmd, payload });
    });
    await sendEditorInput("<Esc>");
    expect(payloads).toEqual([{ cmd: "editor_input", payload: { keys: "<Esc>" } }]);
  });

  it("sends resize and mouse requests", async () => {
    const payloads: unknown[] = [];
    mockIPC((cmd, payload) => {
      payloads.push({ cmd, payload });
    });
    await resizeEditor(100, 30);
    const event = { button: "left", action: "press", modifier: "", row: 1, col: 2 } as const;
    await sendEditorMouse(event);
    expect(payloads).toEqual([
      { cmd: "editor_resize", payload: { width: 100, height: 30 } },
      { cmd: "editor_mouse", payload: { event } },
    ]);
  });

  it("fetches icon font fallbacks", async () => {
    mockIPC((cmd) => (cmd === "editor_font_fallbacks" ? ["Symbols Nerd Font Mono"] : undefined));
    await expect(getFontFallbacks()).resolves.toEqual(["Symbols Nerd Font Mono"]);
  });

  it("restarts the editor", async () => {
    const calls: string[] = [];
    mockIPC((cmd) => {
      calls.push(cmd);
    });
    await restartEditor();
    expect(calls).toEqual(["editor_restart"]);
  });

  it("calls the connection commands with their arguments", async () => {
    const calls: unknown[] = [];
    mockIPC((cmd, payload) => {
      calls.push({ cmd, payload });
      return cmd === "connection_test" ? "SQLite 3" : [];
    });
    const config = {
      name: null,
      unfilteredWrites: "ask",
      engine: { engine: "sqlite", path: "a.db" },
    } as const;
    const node = { kind: "sqlFolder", connectionId: "a" } as const;
    await listConnections();
    await connectionChildren(node);
    await reloadConnectionChildren("a");
    await connectConnection("a");
    await disconnectConnection("a");
    await connectionDetails("a");
    await saveConnection("a", true, config, { action: "keep" });
    await deleteConnection("a");
    await expect(testConnection("a", config, null)).resolves.toBe("SQLite 3");
    expect(calls).toEqual([
      { cmd: "connections_list", payload: {} },
      { cmd: "connection_children", payload: { node } },
      { cmd: "connection_reload_children", payload: { id: "a" } },
      { cmd: "connection_connect", payload: { id: "a" } },
      { cmd: "connection_disconnect", payload: { id: "a" } },
      { cmd: "connection_details", payload: { id: "a" } },
      {
        cmd: "connection_save",
        payload: { id: "a", create: true, config, password: { action: "keep" } },
      },
      { cmd: "connection_delete", payload: { id: "a" } },
      { cmd: "connection_test", payload: { id: "a", config, password: null } },
    ]);
  });

  it("delivers connection change events", async () => {
    mockIPC(() => undefined, { shouldMockEvents: true });
    let changes = 0;
    const unlisten = await onConnectionsChanged(() => {
      changes += 1;
    });
    await emit("connections-changed", null);
    unlisten();
    await emit("connections-changed", null);
    expect(changes).toBe(1);
  });

  it("calls the file and active buffer commands", async () => {
    const calls: unknown[] = [];
    mockIPC((cmd, payload) => {
      calls.push({ cmd, payload });
      if (cmd === "editor_active_buffer") {
        return { path: null, connectionId: null };
      }
      if (cmd === "sql_file_modified") {
        return true;
      }
      return ["connection_new_sql_file", "sql_file_rename", "sql_file_duplicate"].includes(cmd)
        ? "/w/x.sql"
        : undefined;
    });
    await expect(getActiveBuffer()).resolves.toEqual({ path: null, connectionId: null });
    await openFile("/w/x.sql");
    await expect(newSqlFile("a", "x")).resolves.toBe("/w/x.sql");
    await expect(renameSqlFile("a", "y.sql", "x")).resolves.toBe("/w/x.sql");
    await expect(duplicateSqlFile("a", "y.sql", "x")).resolves.toBe("/w/x.sql");
    await expect(sqlFileModified("a", "x.sql")).resolves.toBe(true);
    await deleteSqlFile("a", "x.sql");
    expect(calls).toEqual([
      { cmd: "editor_active_buffer", payload: {} },
      { cmd: "editor_open_file", payload: { path: "/w/x.sql" } },
      { cmd: "connection_new_sql_file", payload: { id: "a", name: "x" } },
      { cmd: "sql_file_rename", payload: { id: "a", name: "y.sql", newName: "x" } },
      { cmd: "sql_file_duplicate", payload: { id: "a", name: "y.sql", newName: "x" } },
      { cmd: "sql_file_modified", payload: { id: "a", name: "x.sql" } },
      { cmd: "sql_file_delete", payload: { id: "a", name: "x.sql" } },
    ]);
  });

  it("delivers active buffer events", async () => {
    mockIPC(() => undefined, { shouldMockEvents: true });
    const seen: unknown[] = [];
    const unlisten = await onActiveBuffer((b) => seen.push(b));
    await emit("editor-active-buffer", { path: "/w/a.sql", connectionId: "a" });
    unlisten();
    expect(seen).toEqual([{ path: "/w/a.sql", connectionId: "a" }]);
  });

  it("delivers query events and wraps paging and cancelling", async () => {
    const calls: unknown[] = [];
    mockIPC(
      (cmd, payload) => {
        calls.push({ cmd, payload });
        return cmd === "result_fetch" ? { rows: [["1"]], more: false } : undefined;
      },
      { shouldMockEvents: true },
    );
    const seen: QueryEvent[] = [];
    const unlisten = await onQueryEvent((event) => seen.push(event));
    await emit("query-event", { type: "runFinished", runId: 1, status: "completed" });
    unlisten();
    expect(seen).toEqual([{ type: "runFinished", runId: 1, status: "completed" }]);
    await expect(fetchResultPage("pg", 7)).resolves.toEqual({ rows: [["1"]], more: false });
    await cancelQuery("pg");
    expect(calls).toEqual([
      { cmd: "result_fetch", payload: { connectionId: "pg", resultId: 7 } },
      { cmd: "query_cancel", payload: { connectionId: "pg" } },
    ]);
  });

  it("asks about editing results and previews edits", async () => {
    const calls: unknown[] = [];
    mockIPC((cmd, payload) => {
      calls.push({ cmd, payload });
      if (cmd === "result_prepare_edits") return 7;
      return cmd === "result_editability" ? { type: "readOnly", reason: "no" } : undefined;
    });
    await expect(resultEditability(3, 1)).resolves.toEqual({ type: "readOnly", reason: "no" });
    const edits = [{ row: 0, original: ["1", "a"], changes: [{ column: 1, value: null }] }];
    await expect(prepareEdits(3, 1, edits)).resolves.toBe(7);
    await showEdits(7);
    await abortEdits(7);
    expect(calls).toEqual([
      { cmd: "result_editability", payload: { runId: 3, index: 1 } },
      { cmd: "result_prepare_edits", payload: { runId: 3, index: 1, edits } },
      { cmd: "result_show_edits", payload: { id: 7 } },
      { cmd: "result_abort_edits", payload: { id: 7 } },
    ]);
  });

  it("refreshes catalogs and delivers reveal requests", async () => {
    const calls: unknown[] = [];
    mockIPC(
      (cmd, payload) => {
        calls.push({ cmd, payload });
      },
      { shouldMockEvents: true },
    );
    await refreshCatalog("pg");
    expect(calls).toEqual([{ cmd: "catalog_refresh", payload: { connectionId: "pg" } }]);
    const seen: RevealTarget[] = [];
    const unlisten = await onTreeReveal((t) => seen.push(t));
    const target = { connectionId: "pg", schema: "shop", relation: "orders", kind: "table" };
    await emit("tree-reveal", target);
    unlisten();
    expect(seen).toEqual([target]);
  });

  it("fetches and follows the theme", async () => {
    const theme = { scheme: "dark", tokens: { fg: "#ffffff" } };
    mockIPC((cmd) => (cmd === "theme_current" ? theme : undefined), { shouldMockEvents: true });
    await expect(getTheme()).resolves.toEqual(theme);
    const seen: Theme[] = [];
    const unlisten = await onTheme((t) => seen.push(t));
    await emit("theme", theme);
    unlisten();
    expect(seen).toEqual([theme]);
  });

  it("reads and changes session states, follows them and quit requests", async () => {
    const state: SessionState = {
      connectionId: "pg",
      label: "Local",
      database: "shop",
      autoCommit: false,
      transaction: "active",
    };
    const calls: unknown[] = [];
    mockIPC(
      (cmd, payload) => {
        calls.push({ cmd, payload });
        return cmd === "app_quit" ? undefined : state;
      },
      { shouldMockEvents: true },
    );
    await expect(getSessionState("pg")).resolves.toEqual(state);
    await setAutoCommit("pg", false);
    await endTransaction("pg", "rollback");
    await quitApp();
    await switchDatabase("pg", "other");
    expect(calls).toEqual([
      { cmd: "session_state", payload: { connectionId: "pg" } },
      { cmd: "session_set_auto_commit", payload: { connectionId: "pg", enabled: false } },
      { cmd: "transaction_end", payload: { connectionId: "pg", end: "rollback" } },
      { cmd: "app_quit", payload: {} },
      { cmd: "connection_switch_database", payload: { id: "pg", database: "other" } },
    ]);
    const seen: unknown[] = [];
    const unlistenState = await onSessionState((s) => seen.push(s));
    const unlistenQuit = await onQuitWithTransactions((s) => seen.push(s));
    await emit("session-state", state);
    await emit("quit-open-transactions", [state]);
    unlistenState();
    unlistenQuit();
    expect(seen).toEqual([state, [state]]);
  });

  it("lists, follows and answers password requests", async () => {
    const request: PasswordRequest = {
      requestId: 3,
      connectionId: "pg",
      label: "Local",
      target: "me@h:5432/d",
      wrong: false,
      canSave: true,
      save: false,
    };
    const calls: unknown[] = [];
    mockIPC(
      (cmd, payload) => {
        calls.push({ cmd, payload });
        return cmd === "password_requests" ? [request] : undefined;
      },
      { shouldMockEvents: true },
    );
    await expect(pendingPasswordRequests()).resolves.toEqual([request]);
    await answerPassword(3, { password: "pw", save: true });
    await answerPassword(4, null);
    expect(calls).toEqual([
      { cmd: "password_requests", payload: {} },
      { cmd: "password_answer", payload: { requestId: 3, answer: { password: "pw", save: true } } },
      { cmd: "password_answer", payload: { requestId: 4, answer: null } },
    ]);
    const seen: unknown[] = [];
    const unlisten = await onPasswordRequest((r) => seen.push(r));
    await emit("password-request", request);
    unlisten();
    expect(seen).toEqual([request]);
  });

  it("lists, follows and cancels password commands", async () => {
    const run = { runId: 3, label: "Local", command: ["your-cli", "token"] };
    const calls: unknown[] = [];
    mockIPC(
      (cmd, payload) => {
        calls.push({ cmd, payload });
        return cmd === "password_commands" ? [run] : undefined;
      },
      { shouldMockEvents: true },
    );
    await expect(runningPasswordCommands()).resolves.toEqual([run]);
    await approvePasswordCommand(3);
    await cancelPasswordCommand(3);
    expect(calls).toEqual([
      { cmd: "password_commands", payload: {} },
      { cmd: "password_command_approve", payload: { runId: 3 } },
      { cmd: "password_command_cancel", payload: { runId: 3 } },
    ]);
    const seen: PasswordCommandEvent[] = [];
    const unlisten = await onPasswordCommand((event) => seen.push(event));
    await emit("password-command", { state: "finished", runId: 3 });
    unlisten();
    expect(seen).toEqual([{ state: "finished", runId: 3 }]);
  });
});
