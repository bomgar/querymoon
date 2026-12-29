import styles from "./ProblemsBanner.module.css";
/** Announces problems outside the application panes. */
export function ProblemsBanner({ problems }: { problems: string[] }) {
  if (problems.length === 0) {
    return null;
  }
  return (
    <div className={styles.banner} role="alert">
      <ul>
        {problems.map((problem) => (
          <li key={problem}>{problem}</li>
        ))}
      </ul>
    </div>
  );
}
