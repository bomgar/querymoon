"""Generate a SQLite schema for connection tree benchmarks."""

import sqlite3
import sys
from pathlib import Path

WORDS = ("account", "customer", "invoice", "order", "payment", "product", "region", "supplier")


def generate(count):
    path = Path(__file__).with_name(f"large-{count}.sqlite")
    if path.exists():
        print(f"Using existing {path}")
        return
    temp = path.with_suffix(".tmp.sqlite")
    temp.unlink(missing_ok=True)
    db = sqlite3.connect(temp)
    try:
        db.execute("PRAGMA page_size = 1024")
        db.execute("BEGIN")
        for i in range(1, count + 1):
            name = f"{WORDS[(i - 1) % len(WORDS)]}_{i}"
            db.execute(f"""CREATE TABLE {name} (
                id INTEGER PRIMARY KEY, name TEXT, description TEXT, quantity INTEGER,
                price REAL, active INTEGER, created_at TEXT, updated_at TEXT)""")
            db.execute(f"CREATE INDEX idx_{name} ON {name}(name)")
            if i % 10 == 0:
                db.execute(f"CREATE VIEW view_{name} AS SELECT * FROM {name}")
        db.commit()
    finally:
        db.close()
    temp.replace(path)


if __name__ == "__main__":
    generate(int(sys.argv[1]))
