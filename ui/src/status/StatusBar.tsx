import { useState } from "react";
import type { WorkingDirSource } from "../backend";
import { SettingsButton } from "../settings/SettingsButton";
import type { WorkspaceState } from "../workspace/useWorkspace";
import { LogButton } from "./LogButton";
import { ProblemsBanner } from "./ProblemsBanner";
import styles from "./StatusBar.module.css";

const sourceLabels: Record<WorkingDirSource, string> = {
  default: "default",
  config: "from config",
  env: "from QUERYMOON_WORKING_DIR",
  disposable: "temporary — deleted on exit",
};

/** Bottom bar with the working directory and where it came from. */
export function StatusBar({ workspace }: { workspace: WorkspaceState }) {
  const [failure, report] = useState("");
  return (
    <>
      {failure && <ProblemsBanner problems={[failure]} />}
      <footer className={styles.bar}>
        {workspace.status === "loading" && <span>Loading workspace…</span>}
        {workspace.status === "error" && <span>Workspace unavailable</span>}
        {workspace.status === "ready" && (
          <>
            <span title={workspace.info.workingDirPath}>{workspace.info.workingDir}</span>
            <span className={styles.muted}>{sourceLabels[workspace.info.workingDirSource]}</span>
          </>
        )}
        <div className={styles.actions}>
          <LogButton report={report} />
          <SettingsButton />
        </div>
      </footer>
    </>
  );
}
