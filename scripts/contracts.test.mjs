import assert from "node:assert/strict";
import { existsSync, globSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import test from "node:test";

const read = (file) => readFileSync(file, "utf8");
// `cargo metadata` of the workspace.
const metadata = JSON.parse(read(0));

test("ADR 0023: each decision has a unique number, sections and a matching index entry", () => {
  const dir = "docs/decisions";
  const rows = [];
  for (const file of globSync("*.md", { cwd: dir }).sort()) {
    if (file === "README.md" || file === "template.md") continue;
    const id = String(rows.length + 1).padStart(4, "0");
    assert.ok(file.startsWith(`${id}-`), `Expected ${id}, found ${file}`);
    const body = read(`${dir}/${file}`);
    assert.ok(body.startsWith(`# ${id}. `), file);
    for (const heading of ["Context", "Decision", "Consequences"]) {
      assert.ok(body.includes(`\n## ${heading}\n`), `${file} needs ${heading}`);
    }
    const status = body.match(/^- Status: (.+)$/m)?.[1];
    assert.match(status, /^(Proposed|Accepted|Superseded by \d{4})$/, file);
    rows.push([id, file, status]);
  }
  for (const [id, file, status] of rows) {
    if (status.startsWith("Superseded")) {
      const replacement = status.slice(-4);
      assert.ok(replacement > id && rows.some(([n]) => n === replacement), file);
    }
  }
  const index = read(`${dir}/README.md`);
  const links = [...index.matchAll(/^\| (\d{4}) \| .*\]\(([^)]+)\) \| (.+) \|$/gm)];
  assert.deepEqual(
    links.map(([, ...row]) => row),
    rows,
  );
});

test("ADR 0045: component styles use CSS Modules", () => {
  assert.deepEqual(
    globSync("ui/src/**/*.css")
      .filter((file) => !file.endsWith(".module.css"))
      .sort(),
    ["ui/src/fonts.css", "ui/src/styles.css"],
  );
});

test("ADR 0025: production webview loads local assets and connects only to IPC", () => {
  const { csp } = JSON.parse(read("crates/app/tauri.conf.json")).app.security;
  // The whole policy: an added directive such as script-src-elem overrides these.
  assert.deepEqual(csp, {
    "default-src": "'self'",
    "script-src": "'self'",
    "style-src": "'self'",
    "img-src": "'self'",
    "font-src": "'self'",
    "connect-src": "ipc: http://ipc.localhost",
    "object-src": "'none'",
    "base-uri": "'none'",
    "form-action": "'none'",
  });
});

test("database, editor and language server stay independent of the Tauri shell", () => {
  for (const name of ["querymoon-db", "querymoon-nvim", "querymoon-lsp"]) {
    const { dependencies } = metadata.packages.find((pkg) => pkg.name === name);
    for (const dep of dependencies.filter((dep) => dep.kind === null)) {
      if (name === "querymoon-lsp" && dep.name === "querymoon-db") continue;
      assert.doesNotMatch(
        dep.name,
        /^(tauri(-|$)|querymoon(-db|-nvim|-lsp)?$)/,
        `${name} depends on ${dep.name}`,
      );
    }
  }
});

test("ADR 0049: the test databases are only a dev-dependency", () => {
  for (const { name, dependencies } of metadata.packages) {
    for (const dep of dependencies.filter((dep) => dep.name === "querymoon-testdb")) {
      assert.equal(dep.kind, "dev", `${name} ships ${dep.name}`);
    }
  }
});

test("links to querymoon help topics resolve in the bundled index", () => {
  const dir = "crates/nvim/runtime/doc";
  const tags = new Set(
    read(`${dir}/tags`)
      .split("\n")
      .map((line) => line.split("\t")[0]),
  );
  const manual = read(`${dir}/querymoon.txt`);
  for (const [, topic] of manual.matchAll(/\|((?:querymoon|:Querymoon)[^\s|]*)\|/g)) {
    assert.ok(tags.has(topic), `Missing help topic ${topic}`);
  }
});

test("local links in the product and architecture guides point to existing files", () => {
  for (const file of ["docs/product.md", "docs/architecture.md"]) {
    for (const [, path] of read(file).matchAll(/\]\(([^:)#\s]+)[)#]/g)) {
      assert.ok(existsSync(resolve(dirname(file), path)), `${file} links to missing ${path}`);
    }
  }
});
