import { describe, expect, it } from "vitest";
import { formatCommand, parseCommand } from "./command";

describe("parseCommand", () => {
  it.each([
    ["aws  rds token\t--port 5432 ", ["aws", "rds", "token", "--port", "5432"]],
    [`cli "a b" 'c "d"' e\\ f ''`, ["cli", "a b", 'c "d"', "e f", ""]],
    [`--x="a \\"b\\" \\d" '\\'`, ['--x=a "b" \\d', "\\"]],
    ["echo $HOME | cat", ["echo", "$HOME", "|", "cat"]],
    ["cli a$'\\r'b", ["cli", "a\rb"]],
    [`cli \\$'a' "$'b'"`, ["cli", "$a", "$'b'"]],
    ["  ", []],
  ])("splits %s", (line, words) => {
    expect(parseCommand(line)).toEqual(words);
  });

  it.each(["cli 'open", 'cli "open', "cli \\", "cli a$'\\r\\n'b", "cli $'\\n'", "cli $'a'"])(
    "rejects %s",
    (line) => {
      expect(parseCommand(line)).toBeNull();
    },
  );
});

describe("formatCommand", () => {
  it.each([
    [["aws", "--port=5432", "~/x"], "aws --port=5432 ~/x"],
    [["cli", "\r", "\r\n", "a'\rb", "$'\\r'", "\\r"], undefined],
    [["cli", "a b", "", "it's", 'say "hi"', "back\\slash"], undefined],
  ])("gives a line that splits into the same words", (command, line) => {
    const formatted = formatCommand(command);
    expect(formatted).not.toContain("\r");
    expect(parseCommand(formatted)).toEqual(command);
    if (line) {
      expect(formatted).toBe(line);
    }
  });
});
