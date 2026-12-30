import type { ReactNode } from "react";
import { Group, Panel, Separator } from "react-resizable-panels";
import styles from "./AppLayout.module.css";

export type AppLayoutProps = {
  tree: ReactNode;
  editor: ReactNode;
  results: ReactNode;
};

/**
 * The main window layout: connection tree on the left, editor above the result
 * panel on the right. Sizes: strings are percentages, numbers are pixels.
 */
export function AppLayout({ tree, editor, results }: AppLayoutProps) {
  return (
    <Group orientation="horizontal" className={styles.layout} id="layout-main">
      <Panel id="tree" defaultSize="22" minSize={160} maxSize="50">
        {tree}
      </Panel>
      <Separator className={`${styles.separator} ${styles.separatorVertical}`} />
      <Panel id="work" minSize={320}>
        <Group orientation="vertical" className={styles.layout} id="layout-work">
          <Panel id="editor" defaultSize="68" minSize={120}>
            {editor}
          </Panel>
          <Separator className={`${styles.separator} ${styles.separatorHorizontal}`} />
          <Panel id="results" defaultSize="32" minSize={80}>
            <div className={styles.snapped}>{results}</div>
          </Panel>
        </Group>
      </Panel>
    </Group>
  );
}
