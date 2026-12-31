import { useState } from "react";
import styles from "./App.module.css";
import { getWorkspaceInfo, type WorkspaceInfo } from "./backend";
import type { ConnectionBackend } from "./connections/ConnectionDialog";
import { ConnectionsPane, type FileBackend } from "./connections/ConnectionsPane";
import { type CommandSource, PasswordCommands } from "./connections/PasswordCommands";
import { PasswordPrompts, type PromptSource } from "./connections/PasswordPrompt";
import { EditorPane } from "./editor/EditorPane";
import { type ActiveBufferSource, useActiveBuffer } from "./editor/useActiveBuffer";
import { type EditorStatusSource, useEditorStatus } from "./editor/useEditorStatus";
import { AppLayout } from "./layout/AppLayout";
import { PaneNavigation } from "./layout/PaneNavigation";
import { ResultsPane } from "./results/ResultsPane";
import { type ResultsSource, useQueryResults } from "./results/useQueryResults";
import { TransactionGuardProvider, useTransactionGuard } from "./session/TransactionGuard";
import { type QuitSource, useQuitGuard } from "./session/useQuitGuard";
import type { SessionBackend } from "./session/useSessionState";
import { ProblemsBanner } from "./status/ProblemsBanner";
import { StatusBar } from "./status/StatusBar";
import { type ThemeSource, useTheme } from "./theme/useTheme";
import type { TreeBackend } from "./tree/useConnectionTree";
import { UiSizesContext, useUiSizes } from "./uiSizes";
import { useWorkspace, type WorkspaceState } from "./workspace/useWorkspace";

export type AppProps = {
  loadWorkspace?: () => Promise<WorkspaceInfo>;
  editorStatus?: EditorStatusSource;
  treeBackend?: TreeBackend;
  connectionBackend?: ConnectionBackend;
  fileBackend?: FileBackend;
  activeBuffer?: ActiveBufferSource;
  resultsSource?: ResultsSource;
  themeSource?: ThemeSource;
  sessionBackend?: SessionBackend;
  quitSource?: QuitSource;
  passwordSource?: PromptSource;
  passwordCommandSource?: CommandSource;
};

/** Asks about open transactions when the app is asked to quit. */
function QuitGuard({ source }: { source?: QuitSource }) {
  useQuitGuard(useTransactionGuard(), source);
  return null;
}

function problemsOf(workspace: WorkspaceState): string[] {
  switch (workspace.status) {
    case "ready":
      return workspace.info.problems;
    case "error":
      return [`Cannot load workspace: ${workspace.message}`];
    case "loading":
      return [];
  }
}

export function App({
  loadWorkspace = getWorkspaceInfo,
  editorStatus,
  treeBackend,
  connectionBackend,
  fileBackend,
  activeBuffer,
  resultsSource,
  themeSource,
  sessionBackend,
  quitSource,
  passwordSource,
  passwordCommandSource,
}: AppProps) {
  useTheme(themeSource);
  const workspace = useWorkspace(loadWorkspace);
  const [editorFontSize, setEditorFontSize] = useState<number>();
  const sizes = useUiSizes(
    workspace.status === "ready" ? workspace.info.ui.fontSize : undefined,
    editorFontSize,
  );
  const editor = useEditorStatus(editorStatus);
  const active = useActiveBuffer(activeBuffer);
  const results = useQueryResults(resultsSource);
  return (
    <TransactionGuardProvider backend={sessionBackend}>
      <QuitGuard source={quitSource} />
      <PasswordPrompts source={passwordSource} />
      <PasswordCommands source={passwordCommandSource} />
      <div className={styles.app}>
        <ProblemsBanner problems={problemsOf(workspace)} />
        <PaneNavigation
          className={styles.main}
          bindings={workspace.status === "ready" ? workspace.info.panes : undefined}
        >
          <UiSizesContext value={sizes}>
            <AppLayout
              tree={
                <ConnectionsPane
                  treeBackend={treeBackend}
                  connectionBackend={connectionBackend}
                  fileBackend={fileBackend}
                  active={active}
                />
              }
              editor={
                <EditorPane
                  status={editor}
                  active={active}
                  sessionBackend={sessionBackend}
                  onFontSize={setEditorFontSize}
                />
              }
              results={<ResultsPane results={results} active={active} />}
            />
          </UiSizesContext>
        </PaneNavigation>
        <StatusBar workspace={workspace} />
      </div>
    </TransactionGuardProvider>
  );
}
