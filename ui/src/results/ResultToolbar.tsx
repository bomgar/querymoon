import type { ExportFormat } from "../backend";
import { FormSelect } from "../connections/Field";
import { changedCells, editedRows, isSaving, type RunState, type StatementState } from "./model";
import styles from "./ResultsPane.module.css";
import { type CopyPayload, copyPayload, describeSelection, type Selection } from "./selection";
import { exportKey, type QueryResults } from "./useQueryResults";

const FORMATS: { value: ExportFormat; label: string }[] = [
  { value: "tsv", label: "TSV" },
  { value: "csv", label: "CSV" },
  { value: "json", label: "JSON" },
];

/** Why a statement that changes data offers no export. */
export const NOT_EXPORTED =
  "Export runs the statement again; this one changes data, so it is not exported (copy the loaded rows instead)";

export type ResultToolbarProps = {
  help?: React.ReactNode;
  run: RunState;
  statement: StatementState;
  /** The statement's position in the run. */
  index: number;
  results: QueryResults;
  /** Base name for exported files. */
  name: string;
  selection: Selection;
  /** The grid's display order (column indices left to right). */
  order: number[];
  notice: string | null;
  onNotice: (notice: string | null) => void;
  onCopy: (payload: CopyPayload) => void;
};

/** Key help for editable results. */
export const EDIT_HELP =
  "i or double-click edits a cell (Enter or Tab keeps it, Esc cancels), x sets NULL, u reverts";

/** Saving or discarding changed cells, or whether the result can be edited. */
function EditControls({
  run,
  statement,
  index,
  results,
}: {
  run: RunState;
  statement: StatementState;
  index: number;
  results: QueryResults;
}) {
  const { editability, phase } = statement.edit;
  const saving = isSaving(statement.edit);
  const applying = phase.type === "applying";
  if (editability === null) {
    return null;
  }
  if (editability.type === "readOnly") {
    return (
      <div className="toolbar-group">
        <span className={styles.editState} title={editability.reason}>
          Read-only
        </span>
      </div>
    );
  }
  const changed = changedCells(statement.edit);
  if (changed === 0 && !saving) {
    return (
      <div className="toolbar-group">
        <span className={styles.editState} title={`${editability.table}: ${EDIT_HELP}`}>
          Editable
        </span>
      </div>
    );
  }
  return (
    <div className="toolbar-group">
      <span className={`${styles.editState} ${styles.editStateChanged}`}>
        {applying
          ? "Saving the changes…"
          : saving
            ? "Review the changes in the editor"
            : `${changed} changed cell${changed === 1 ? "" : "s"}`}
      </span>
      <button
        type="button"
        className="toolbar-button"
        disabled={saving}
        title={`Show the statements that save the changes to ${editability.table} in the editor, to apply or abort them there`}
        onClick={() => results.saveEdits(run.runId, index)}
      >
        Save
      </button>
      <button
        type="button"
        className="toolbar-button"
        disabled={applying}
        title={
          saving ? "Undo all changes and close their preview in the editor" : "Undo all changes"
        }
        onClick={() => results.discardEdits(run.runId, index)}
      >
        Cancel
      </button>
    </div>
  );
}

/** Actions above a result set: copy (format, header), export, cancel, editing. */
export function ResultToolbar({
  help,
  run,
  statement,
  index,
  results,
  name,
  selection,
  order,
  notice,
  onNotice,
  onCopy,
}: ResultToolbarProps) {
  const exported = results.exports[exportKey(run.runId, index)];
  const exporting = exported?.status === "running" ? exported : null;
  const columns = statement.columns ?? [];
  // Build the clipboard data on demand, not on every drag over a cell.
  const copy = () => {
    const payload = copyPayload(
      selection,
      columns,
      editedRows(statement.rows, statement.edit.changes),
      order,
    );
    if (payload) onCopy(payload);
  };
  const { settings } = results;

  const startExport = (format: ExportFormat) => {
    onNotice(null);
    results.exportStatement({ runId: run.runId, index, format, name });
  };
  const info =
    notice ??
    statement.edit.message ??
    (exported?.status === "finished" ? exported.message : describeSelection(selection));

  return (
    <div className={styles.toolbar} role="toolbar" aria-label="Result actions">
      {help}
      <div className="toolbar-group">
        <div className="button-group">
          <button
            type="button"
            className="toolbar-button"
            disabled={selection.type === "none"}
            title="Copy the selection (y or Ctrl+C in the grid)"
            onClick={copy}
          >
            Copy
          </button>
          <FormSelect
            aria-label="Copy format"
            value={settings.copyFormat}
            onChange={(e) => results.changeSettings({ copyFormat: e.target.value as ExportFormat })}
          >
            {FORMATS.map((f) => (
              <option key={f.value} value={f.value}>
                {f.label}
              </option>
            ))}
          </FormSelect>
        </div>
        <label>
          <input
            type="checkbox"
            checked={settings.header}
            onChange={(e) => results.changeSettings({ header: e.target.checked })}
          />{" "}
          Header row
        </label>
      </div>
      <div className="toolbar-group">
        <span>Export</span>
        <div className="button-group">
          {FORMATS.map((f) => (
            <button
              key={f.value}
              type="button"
              className="toolbar-button"
              disabled={exporting !== null || !statement.readOnly}
              title={
                statement.readOnly
                  ? `Run the statement again${statement.sort ? " (sorted)" : ""} and save all rows as ${f.label}`
                  : NOT_EXPORTED
              }
              onClick={() => startExport(f.value)}
            >
              {f.label}
            </button>
          ))}
        </div>
        {exporting && (
          <>
            <span>Exporting… {exporting.rows.toLocaleString("en-US")} rows</span>
            <button
              type="button"
              className="toolbar-button"
              onClick={() => results.cancelExport(run.runId, index)}
            >
              Cancel export
            </button>
          </>
        )}
      </div>
      <EditControls run={run} statement={statement} index={index} results={results} />
      {run.status === "running" && (
        <button
          type="button"
          className={styles.cancel}
          onClick={() => results.cancel(run.connectionId)}
        >
          Cancel query
        </button>
      )}
      <span className={styles.toolbarInfo} title={info || undefined}>
        {info}
      </span>
    </div>
  );
}
