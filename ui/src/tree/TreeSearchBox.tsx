import type { KeyboardEvent, Ref } from "react";
import styles from "./TreeSearchBox.module.css";
import type { TreeSearchState } from "./useTreeSearch";

/** What the search status line says, e.g. `2 / 5` or `no matches`. */
export function searchStatus(search: TreeSearchState): string {
  if (search.query.trim() === "") {
    return "";
  }
  const total = search.matches.length;
  const parts = [
    total === 0
      ? search.loading
        ? "searching…"
        : "no matches"
      : `${search.current ?? "–"} / ${total}`,
  ];
  if (search.notSearched > 0) {
    parts.push(`${search.notSearched} not connected`);
  }
  return parts.join(" · ");
}

/** Cycle matches in place. Escape clears search and ArrowDown leaves it intact. */
export function TreeSearchBox({
  search,
  inputRef,
  onLeave,
}: {
  search: TreeSearchState;
  inputRef: Ref<HTMLInputElement>;
  onLeave: () => void;
}) {
  const status = searchStatus(search);
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
      const key = event.key.toLowerCase();
      if (key === "n" || key === "p") {
        event.preventDefault();
        if (key === "n") search.next();
        else search.previous();
        return;
      }
    }
    switch (event.key) {
      case "Enter":
      case "F3":
        if (event.shiftKey) {
          search.previous();
        } else {
          search.next();
        }
        break;
      case "Escape":
        search.setQuery("");
        onLeave();
        break;
      case "ArrowDown":
        onLeave();
        break;
      default:
        return;
    }
    event.preventDefault();
  };
  return (
    <div className={styles.search}>
      <input
        ref={inputRef}
        type="search"
        className={styles.input}
        placeholder="Search"
        aria-label="Search connections"
        title="Connections, and in connected ones: SQL files, schemas, tables, views (/ in the tree)"
        spellCheck={false}
        autoComplete="off"
        value={search.query}
        onChange={(event) => search.setQuery(event.target.value)}
        onKeyDown={onKeyDown}
      />
      {status !== "" && (
        <output
          className={styles.status}
          title={
            search.notSearched > 0
              ? "Connections that are not connected are not searched (beyond their names)"
              : undefined
          }
        >
          {status}
        </output>
      )}
    </div>
  );
}
