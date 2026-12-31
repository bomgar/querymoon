import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ActiveBuffer } from "../backend";
import { Pane } from "../layout/Pane";
import { useShortcutHelp } from "../ShortcutHelp";
import {
  bufferKey,
  changedCells,
  type DatabaseMessage,
  editBlocker,
  editedRow,
  formatDuration,
  isSaving,
  nextSort,
  type RunState,
  type StatementState,
  summarize,
  tabLabel,
} from "./model";
import { PlanView } from "./PlanView";
import { type GridEditing, ResultGrid } from "./ResultGrid";
import styles from "./ResultsPane.module.css";
import { ResultToolbar } from "./ResultToolbar";
import { RowDetail } from "./RowDetail";
import { type CopyPayload, NO_SELECTION, type Selection } from "./selection";
import type { QueryResults } from "./useQueryResults";

export type ResultsPaneProps = {
  results: QueryResults;
  /** The buffer shown in Neovim; the panel shows its results. */
  active: ActiveBuffer;
};

/** A running statement: elapsed time since it started and a prominent way to stop it. */
function RunningView({
  run,
  startedAt,
  results,
}: {
  run: RunState;
  /** When the statement started; the time counts from there, not from when this is shown. */
  startedAt: number | null;
  results: QueryResults;
}) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  const elapsed = Math.max(0, now - (startedAt ?? now));
  return (
    <div className={styles.running}>
      <span>Running… {formatDuration(elapsed)}</span>
      <button
        type="button"
        className={styles.cancel}
        onClick={() => results.cancel(run.connectionId)}
      >
        Cancel query
      </button>
    </div>
  );
}

/** How long the notice that a run did not start stays. */
export const REJECTION_NOTICE_MS = 8000;

/** Why a run did not start while the shown one goes on; goes away by itself. */
function RejectionNotice({
  message,
  path,
  results,
}: {
  message: string;
  path: string | null;
  results: QueryResults;
}) {
  const { dismissRejection } = results;
  useEffect(() => {
    const timer = setTimeout(() => dismissRejection(path), REJECTION_NOTICE_MS);
    return () => clearTimeout(timer);
  }, [dismissRejection, path]);
  return (
    <div className={styles.notice} role="status">
      <span>{message}</span>
      <button type="button" className="toolbar-button" onClick={() => dismissRejection(path)}>
        Dismiss
      </button>
    </div>
  );
}

/** A result set: the grid, a selected row and its detail view. */
function RowsView({
  run,
  statement,
  index,
  results,
  name,
}: {
  run: RunState;
  statement: StatementState;
  index: number;
  results: QueryResults;
  /** Base name for exported files. */
  name: string;
}) {
  const [selected, setSelected] = useState<number | null>(null);
  const [detail, setDetail] = useState(false);
  const rowsRef = useRef<HTMLDivElement>(null);
  // Back to the grid: the detail view takes a focused close button with it.
  const closeDetail = () => {
    setDetail(false);
    rowsRef.current
      ?.querySelector<HTMLElement>("[data-pane-target]")
      ?.focus({ preventScroll: true });
  };
  const [selection, setSelection] = useState<Selection>(NO_SELECTION);
  const columns = statement.columns ?? [];
  const [order, setOrder] = useState<number[]>(() => columns.map((_, i) => i));
  const { loadEditability, editCell, revertCell } = results;
  const { editability, changes, phase, failedRow, message } = statement.edit;
  // A notice (copied, why a cell is locked) holds for the state it was given in:
  // once that moves on, it must not hide how saving went.
  const [given, setGiven] = useState<{ text: string; during: unknown[] } | null>(null);
  const during = [editability, phase, message, statement.sorting];
  const notice = given?.during.every((value, i) => value === during[i]) ? given.text : null;
  const setNotice = (text: string | null) => setGiven(text === null ? null : { text, during });
  const loaded = selected === null ? undefined : statement.rows[selected];
  // The detail view shows what the grid shows: edited values where cells changed.
  const row = loaded && selected !== null ? editedRow(loaded, changes[selected]) : undefined;
  useEffect(() => {
    if (editability === null) {
      loadEditability(run.runId, index);
    }
  }, [editability, loadEditability, run.runId, index]);
  const editing: GridEditing | undefined =
    editability === null
      ? undefined
      : {
          editable: editability.type === "editable",
          changes,
          blocker: (row, column) => editBlocker(statement, row, column),
          onEdit: (row, column, value) => editCell(run.runId, index, row, column, value),
          onRevert: (row, column) => revertCell(run.runId, index, row, column),
          onRefused: setNotice,
          failedRow,
        };
  const help = useShortcutHelp("Result grid", { editable: !!editing?.editable });
  const pending = changedCells(statement.edit) > 0 || isSaving(statement.edit);
  const copy = (payload: CopyPayload) => {
    results.copy(payload).then(
      () => setNotice("Copied"),
      (err: unknown) => setNotice(`Copy failed: ${String(err)}`),
    );
  };
  return (
    <div className={styles.set}>
      <ResultToolbar
        help={help.button}
        run={run}
        statement={statement}
        index={index}
        results={results}
        name={name}
        selection={selection}
        order={order}
        notice={notice}
        onNotice={setNotice}
        onCopy={copy}
      />
      {/* biome-ignore lint/a11y/noStaticElementInteractions: Escape closes the detail view from anywhere inside. */}
      <div
        ref={rowsRef}
        className={styles.rows}
        onKeyDown={(e) => {
          if (e.key === "Escape" && !e.defaultPrevented && detail) {
            closeDetail();
          }
        }}
      >
        <ResultGrid
          onHelp={help.show}
          columns={columns}
          rows={statement.rows}
          more={statement.more}
          loadingMore={statement.loadingMore}
          selected={selected}
          onSelect={setSelected}
          onOpen={(i) => {
            setSelected(i);
            setDetail(true);
          }}
          sort={statement.sort}
          // Sorting runs the statement again: only for statements that only read,
          // and not while changes wait to be saved.
          onSort={
            statement.readOnly && !pending
              ? (column) => {
                  if (!statement.sorting) {
                    results.sort(run.runId, index, nextSort(statement.sort, column));
                  }
                }
              : undefined
          }
          onLoadMore={() => {
            if (statement.resultId !== null) {
              results.loadMore(run.runId, index, run.connectionId, statement.resultId);
            }
          }}
          order={order}
          onOrder={setOrder}
          selection={selection}
          onSelection={(next) => {
            setSelection(next);
            setNotice(null);
            results.clearExport(run.runId, index);
          }}
          onCopy={copy}
          editing={editing}
        />
        {detail && row && selected !== null && (
          <RowDetail columns={columns} row={row} index={selected} onClose={closeDetail} />
        )}
      </div>
    </div>
  );
}

/** The file name stem for exports: the SQL file's name without extension. */
export function exportName(path: string | null): string {
  const file = path?.split(/[\\/]/).pop() ?? "";
  return file.replace(/\.sql$/i, "") || "result";
}

function StatementView({
  run,
  statement,
  index,
  results,
  name,
}: {
  run: RunState;
  statement: StatementState;
  index: number;
  results: QueryResults;
  name: string;
}) {
  switch (statement.status) {
    case "pending":
      return <p className="placeholder">{summarize(statement)}</p>;
    case "running":
      return (
        <RunningView
          key={`${run.runId}-${index}`}
          run={run}
          startedAt={statement.startedAt}
          results={results}
        />
      );
    case "cancelled":
      return <p className="placeholder">Cancelled</p>;
    case "error":
      return (
        <div className={styles.error} role="alert">
          {statement.message}
        </div>
      );
    case "done":
      if (statement.plan) return <PlanView key={run.runId} plan={statement.plan} />;
      if (statement.columns === null) {
        return <p className="placeholder">{summarize(statement)}</p>;
      }
      // A new result starts with fitted columns and no selection.
      return (
        <RowsView
          key={`${run.runId}-${index}`}
          run={run}
          statement={statement}
          index={index}
          results={results}
          name={name}
        />
      );
  }
}

const MessageRow = memo(function MessageRow({ message }: { message: DatabaseMessage }) {
  return (
    <div>
      <strong>{message.severity}</strong> {message.text}
    </div>
  );
});

function MessageLog({ messages, dropped }: { messages: DatabaseMessage[]; dropped: number }) {
  const log = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  // A shorter list can clamp the live scrollTop before the layout effect runs.
  const scrollTop = useRef(0);
  // When older rows expire, use the previous last row as a stable reference
  // for the height removed, including wrapped and multiline notices.
  const anchor = useRef<{ row: HTMLElement; top: number; dropped: number } | null>(null);
  useLayoutEffect(() => {
    const node = log.current;
    const last = node?.children.item(messages.length - 1);
    if (!node || !(last instanceof HTMLElement)) return;
    const previous = anchor.current;
    if (following.current) node.scrollTop = node.scrollHeight;
    else if (previous && previous.dropped !== dropped) {
      node.scrollTop = previous.row.isConnected
        ? Math.max(0, scrollTop.current + previous.row.offsetTop - previous.top)
        : 0;
    }
    scrollTop.current = node.scrollTop;
    anchor.current = { row: last, top: last.offsetTop, dropped };
  }, [messages.length, dropped]);
  return (
    <>
      {dropped > 0 && (
        <div className={styles.status}>
          {dropped} older {dropped === 1 ? "message" : "messages"} omitted
        </div>
      )}
      <div
        ref={log}
        className={styles.messages}
        role="log"
        aria-label="Database messages"
        data-pane-target=""
        // biome-ignore lint/a11y/noNoninteractiveTabindex: focus the scrollable log for keyboard navigation.
        tabIndex={0}
        onScroll={({ currentTarget: node }) => {
          scrollTop.current = node.scrollTop;
          following.current = node.scrollHeight - node.clientHeight - node.scrollTop <= 1;
        }}
      >
        {messages.map((message, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: the absolute sequence stays stable as older messages expire.
          <MessageRow key={dropped + index} message={message} />
        ))}
      </div>
    </>
  );
}

function RunView({
  run,
  path,
  results,
}: {
  run: RunState;
  path: string | null;
  results: QueryResults;
}) {
  const statement = run.showingMessages
    ? (run.statements.find((s) => s.status === "running") ?? run.statements[run.selected])
    : run.statements[run.selected];
  return (
    <div className={styles.results}>
      {run.rejection && (
        <RejectionNotice
          key={run.rejection}
          message={run.rejection}
          path={path}
          results={results}
        />
      )}
      {(run.statements.length > 1 || statement?.plan || run.messages.length > 0) && (
        <div className={styles.tabs} role="tablist" aria-label="Statements">
          {run.statements.map((s, i) => (
            <button
              // biome-ignore lint/suspicious/noArrayIndexKey: statements are positional.
              key={i}
              type="button"
              role="tab"
              aria-selected={!run.showingMessages && i === run.selected}
              className={styles.tab}
              data-state={s.status}
              title={s.sql}
              onClick={() => results.select(path, i)}
            >
              {s.plan ? "Execution Plan" : tabLabel(s.sql, i)}
            </button>
          ))}
          {run.messages.length > 0 && (
            <button
              type="button"
              role="tab"
              className={styles.tab}
              aria-selected={!!run.showingMessages}
              onClick={() => results.select(path, "messages")}
            >
              Messages
            </button>
          )}
        </div>
      )}
      <div className={styles.body} role="tabpanel">
        {run.showingMessages ? (
          <>
            {statement?.status === "running" && (
              <RunningView
                key={statement.startedAt}
                run={run}
                startedAt={statement.startedAt}
                results={results}
              />
            )}
            <MessageLog key={run.runId} messages={run.messages} dropped={run.droppedMessages} />
          </>
        ) : (
          statement && (
            <StatementView
              run={run}
              statement={statement}
              index={run.selected}
              results={results}
              name={exportName(path)}
            />
          )
        )}
      </div>
      {statement && (
        <div className={styles.status}>
          <span>{summarize(statement)}</span>
          {statement.loadingMore && <span>Loading more…</span>}
          {statement.sorting && (
            <span>{statement.edit.phase.type === "refreshing" ? "Reloading…" : "Sorting…"}</span>
          )}
          {statement.status === "done" && statement.message && (
            <span className={styles.statusError}>{statement.message}</span>
          )}
        </div>
      )}
    </div>
  );
}

/** The result panel: results of the active buffer's last run. */
export function ResultsPane({ results, active }: ResultsPaneProps) {
  const shown = results.state.buffers[bufferKey(active.path)];
  const detail = shown?.kind === "run" ? shown.run.connectionId : shown?.connectionId;
  return (
    <Pane pane="results" title="Results" detail={detail}>
      {!shown && <p className="placeholder">Run a query to see results</p>}
      {shown?.kind === "rejected" && (
        <div className={styles.error} role="alert">
          {shown.message}
        </div>
      )}
      {shown?.kind === "run" && <RunView run={shown.run} path={active.path} results={results} />}
    </Pane>
  );
}
