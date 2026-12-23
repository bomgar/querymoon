import styles from "./ProblemsBanner.module.css";
/** Lists startup problems (e.g. an invalid config file) above the layout. */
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
