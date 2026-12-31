import { IconAlertTriangle, IconCircleX } from "@tabler/icons-react";
import { useEffect, useState } from "react";
import { getLogCounts, type LogCounts, onLogCounts, openLog } from "../backend";
import { focusEditor } from "../editor/focus";
import { describeError } from "../errorForwarding";
import styles from "./StatusBar.module.css";

function severity(count: number, name: string) {
  return count ? `${count} ${name}${count === 1 ? "" : "s"}` : "";
}

export function LogButton({ report }: { report: (failure: string) => void }) {
  const [{ errors, warnings }, setCounts] = useState<LogCounts>({ errors: 0, warnings: 0 });
  useEffect(() => {
    let active = true;
    let changed = false;
    let stop: (() => void) | undefined;
    async function subscribe() {
      const unlisten = await onLogCounts((counts) => {
        changed = true;
        if (active) setCounts(counts);
      });
      if (!active) return unlisten();
      stop = unlisten;
      const initial = await getLogCounts();
      if (active && !changed) setCounts(initial);
    }
    void subscribe().catch(() => {
      // The backend can be unavailable during startup. Avoid a logging loop.
    });
    return () => {
      active = false;
      stop?.();
    };
  }, []);
  useEffect(() => {
    if (!errors && !warnings) report("");
  }, [errors, warnings, report]);
  if (!errors && !warnings) return null;
  const summary = [severity(errors, "error"), severity(warnings, "warning")]
    .filter(Boolean)
    .join(" and ");
  const label = `${summary} in the log. Open log`;
  function show() {
    report("");
    void openLog().then(focusEditor, (error: unknown) =>
      report(`Cannot open log: ${describeError(error)}`),
    );
  }
  return (
    <button type="button" className={styles.action} aria-label={label} title={label} onClick={show}>
      {errors > 0 && (
        <span className={styles.errors}>
          <IconCircleX size={12} aria-hidden />
          {errors}
        </span>
      )}
      {warnings > 0 && (
        <span className={styles.warnings}>
          <IconAlertTriangle size={12} aria-hidden />
          {warnings}
        </span>
      )}
    </button>
  );
}
