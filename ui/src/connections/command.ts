/**
 * Splits a command line into the program and its arguments, as a shell would
 * for plain words: spaces separate, single and double quotes group, a
 * backslash escapes (not in single quotes). Nothing is expanded. `null` when a
 * quote is not closed or nothing follows a backslash.
 */
export function parseCommand(line: string): string[] | null {
  const words: string[] = [];
  let word: string | null = null;
  let quote: string | null = null;
  for (let i = 0; i < line.length; i++) {
    const char = line[i] as string;
    if (char === "\\" && quote !== "'") {
      i++;
      const next = line[i];
      if (next === undefined) {
        return null;
      }
      // In double quotes a backslash only escapes these.
      word = (word ?? "") + (quote && !'"\\$`'.includes(next) ? `\\${next}` : next);
    } else if (quote) {
      if (char === quote) {
        quote = null;
      } else {
        word += char;
      }
    } else if (char === "'" || char === '"') {
      quote = char;
      word ??= "";
    } else if (/\s/.test(char)) {
      if (word !== null) {
        words.push(word);
        word = null;
      }
    } else {
      word = (word ?? "") + char;
    }
  }
  if (quote) {
    return null;
  }
  return word === null ? words : [...words, word];
}

/** The command line that `parseCommand` splits into `command`. */
export function formatCommand(command: string[]): string {
  return command
    .map((word) =>
      word !== "" && !/[\s'"\\]/.test(word) ? word : `'${word.replaceAll("'", "'\\''")}'`,
    )
    .join(" ");
}
