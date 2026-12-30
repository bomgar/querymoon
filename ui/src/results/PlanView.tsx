import { IconChevronDown, IconChevronRight } from "@tabler/icons-react";
import { type KeyboardEvent, useMemo, useRef, useState } from "react";
import { copyText, type ExecutionPlan, type PlanNode } from "../backend";
import { keys, panelKey } from "../panelKeys";
import { useShortcutHelp } from "../ShortcutHelp";
import styles from "./PlanView.module.css";
import results from "./ResultsPane.module.css";

const columns = [
  ["cost", "Cost"],
  ["estimated", "Est. rows"],
  ["actual", "Actual"],
  ["timeMs", "Time (ms)"],
  ["loops", "Loops"],
] as const;

// Compare per-loop row counts. Time is inclusive per loop, so rank by
// estimated self time after subtracting direct children's total work.
function describe(nodes: PlanNode[]) {
  const children = new Set<number>();
  const depth: number[] = [];
  const work = nodes.map((n) => Number(n.timeMs) * Number(n.loops ?? 1));
  const timed = work.some((t) => t > 0);
  const total = timed ? work : nodes.map((n) => Number(n.cost));
  const own = total.slice();
  const covered = total.slice();
  nodes.forEach(({ parent }) => {
    depth.push(parent === null ? 0 : (depth[parent] ?? 0) + 1);
    if (parent !== null) {
      children.add(parent);
    }
  });
  // Pass through unmeasured wrappers such as JSON nested_loop.
  for (let i = nodes.length - 1; i >= 0; i--) {
    const parent = nodes[i]?.parent;
    if (parent == null) continue;
    if (total[parent]) own[parent] = (own[parent] ?? 0) - (covered[i] ?? 0);
    else covered[parent] = (covered[parent] ?? 0) + (covered[i] ?? 0);
  }
  const peak = own.reduce((a, b) => Math.max(a, b), 0);
  return nodes.map((node, i) => {
    const a = Number(node.actual),
      e = Number(node.estimated);
    const skew =
      node.actual !== null &&
      node.estimated !== null &&
      node.loops !== "0" &&
      // Keep the ten-row threshold for zero, where a ratio is undefined.
      Math.max(a, e) >= 10 * (Math.min(a, e) || 1);
    return {
      node,
      i,
      depth: depth[i] ?? 0,
      branch: children.has(i),
      skew,
      hot: peak > 0 && own[i] === peak && nodes.length > 1 ? (timed ? "timeMs" : "cost") : null,
    };
  });
}

function details(node: PlanNode) {
  return [node.operation, node.details].filter(Boolean).join("\n");
}

export function PlanView({ plan }: { plan: ExecutionPlan }) {
  const { nodes } = plan;
  const rows = useMemo(() => describe(nodes), [nodes]);
  const metrics = columns.filter(([key]) => nodes.some((n) => n[key] !== null));
  const hasTree = nodes.length > 0;
  const [raw, setRaw] = useState(!hasTree);
  const help = useShortcutHelp(raw ? "Raw plan" : "Execution plan", { hasTree });
  const [selected, select] = useState(0);
  const [closed, collapse] = useState(new Set<number>());
  const [notice, setNotice] = useState("");
  const prefix = useRef("");
  const tree = useRef<HTMLDivElement>(null);
  const hidden = new Set<number>();
  const visible = rows.filter(({ i, node: { parent } }) => {
    if (parent === null || (!closed.has(parent) && !hidden.has(parent))) return true;
    hidden.add(i);
    return false;
  });
  const active = rows[selected];
  function toggle(i: number) {
    const next = new Set(closed);
    if (!next.delete(i)) next.add(i);
    collapse(next);
  }
  function copy(text: string) {
    copyText(text).then(
      () => setNotice("Copied"),
      (error) => setNotice(String(error)),
    );
  }
  function move(i: number) {
    select(i);
    tree.current?.querySelector(`#plan-${i}`)?.scrollIntoView?.({ block: "nearest" });
  }
  function navigate(event: KeyboardEvent) {
    if (event.key === "Shift") return;
    const key = panelKey(event);
    const chord = prefix.current + key;
    prefix.current = "";
    if (key === keys.help) {
      help.show();
      event.preventDefault();
      return;
    }
    if (key === "r" && hasTree) {
      setRaw(!raw);
      event.preventDefault();
      return;
    }
    if (raw || !active) return;
    const at = visible.indexOf(active);
    const parent = active.node.parent;
    if (chord === keys.Home || key === "Home") move(0);
    else if (key === keys.down || key === keys.up) {
      const height =
        tree.current?.querySelector('[role="treeitem"]')?.getBoundingClientRect().height || 1;
      const half = Math.max(1, Math.floor(event.currentTarget.clientHeight / (2 * height)));
      const target = Math.max(
        0,
        Math.min(visible.length - 1, at + (key === keys.down ? half : -half)),
      );
      move(visible[target]?.i ?? selected);
    } else if (chord === "zM") {
      collapse(new Set(rows.filter((r) => r.branch).map((r) => r.i)));
      let root = selected;
      while (nodes[root]?.parent != null) root = nodes[root]?.parent ?? 0;
      move(root);
    } else if (chord === "zR") collapse(new Set());
    else if (key === "g" || key === "z") prefix.current = key;
    else if (key === "End") move(visible.at(-1)?.i ?? 0);
    else if (key === "ArrowDown") move(visible[at + 1]?.i ?? selected);
    else if (key === "ArrowUp") move(visible[at - 1]?.i ?? selected);
    else if (key === "ArrowLeft") {
      if (active.branch && !closed.has(selected)) toggle(selected);
      else if (parent !== null) move(parent);
    } else if (key === "ArrowRight") {
      if (active.branch) {
        if (closed.has(selected)) toggle(selected);
        else move(selected + 1);
      }
    } else if (key === "Enter") {
      if (active.branch) toggle(selected);
    } else if (key === keys.copy) copy(details(active.node));
    else return;
    event.preventDefault();
  }
  const template = {
    gridTemplateColumns: `minmax(max-content,1fr) repeat(${metrics.length || 1},max-content)`,
  };
  return (
    <div className={results.set}>
      <div className={`${results.toolbar} ${styles.tools}`}>
        {(plan.planningMs !== null || plan.executionMs !== null) && (
          <div className="toolbar-group">
            {plan.planningMs !== null && <span>Planning {plan.planningMs} ms</span>}
            {plan.executionMs !== null && <span>Execution {plan.executionMs} ms</span>}
          </div>
        )}
        <span role="status">{notice}</span>
        {help.button}
        <div className="toolbar-group">
          <div className="button-group">
            <button
              type="button"
              className="toolbar-button"
              disabled={!hasTree}
              aria-pressed={!raw}
              onClick={() => setRaw(false)}
            >
              Tree
            </button>
            <button
              type="button"
              className="toolbar-button"
              aria-pressed={raw}
              onClick={() => setRaw(true)}
            >
              Raw
            </button>
          </div>
        </div>
        <div className="toolbar-group">
          <button type="button" className="toolbar-button" onClick={() => copy(plan.raw)}>
            Copy plan
          </button>
        </div>
      </div>
      {!hasTree && !plan.warning && (
        <p className="placeholder">SQLite reported no query plan operations.</p>
      )}
      {plan.warning && <div className={results.error}>{plan.warning}</div>}
      <div className={styles.content}>
        {/* biome-ignore lint/a11y/noStaticElementInteractions: keyboard focus stays here when switching between tree and raw. */}
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: both dynamic roles accept a label. */}
        <div
          data-pane-target=""
          ref={tree}
          className={styles.scroll}
          role={raw ? "region" : "tree"}
          aria-label="Execution plan"
          tabIndex={0}
          aria-activedescendant={raw ? undefined : `plan-${selected}`}
          onKeyDown={navigate}
          onBlur={() => {
            prefix.current = "";
          }}
        >
          {raw ? (
            <pre>{plan.raw}</pre>
          ) : (
            <div className={styles.table} style={template}>
              <div className={`${styles.line} ${styles.head}`}>
                <span>Operation</span>
                {metrics.map(([key, title]) => (
                  <span key={key}>{title}</span>
                ))}
              </div>
              {visible.map(({ node, i, depth, branch, hot, skew }) => (
                // biome-ignore lint/a11y/useKeyWithClickEvents: the tree handles navigation with aria-activedescendant.
                <div
                  tabIndex={-1}
                  role="treeitem"
                  key={i}
                  id={`plan-${i}`}
                  className={styles.line}
                  aria-level={depth + 1}
                  aria-selected={selected === i}
                  aria-expanded={branch ? !closed.has(i) : undefined}
                  onClick={() => {
                    tree.current?.focus();
                    select(i);
                  }}
                  onDoubleClick={() => {
                    if (branch) toggle(i);
                  }}
                >
                  <span style={{ paddingLeft: 8 + depth * 16 }}>
                    {branch ? (
                      <button
                        type="button"
                        tabIndex={-1}
                        aria-label={closed.has(i) ? "Expand" : "Collapse"}
                        onClick={() => toggle(i)}
                        // Both clicks already toggled; the row would toggle once more.
                        onDoubleClick={(event) => event.stopPropagation()}
                      >
                        {closed.has(i) ? (
                          <IconChevronRight size={12} aria-hidden="true" />
                        ) : (
                          <IconChevronDown size={12} aria-hidden="true" />
                        )}
                      </button>
                    ) : (
                      <span className={styles.leaf} />
                    )}
                    {node.operation}
                  </span>
                  {metrics.map(([key]) => {
                    const hint =
                      hot === key
                        ? "Highest estimated self contribution"
                        : skew && key === "actual"
                          ? "Row estimate off by at least 10×"
                          : undefined;
                    return (
                      <span key={key} className={hint ? styles.highlight : undefined} title={hint}>
                        {node[key] ?? "—"}
                      </span>
                    );
                  })}
                </div>
              ))}
            </div>
          )}
        </div>
        {!raw && active && <pre className={styles.detail}>{details(active.node)}</pre>}
      </div>
    </div>
  );
}
