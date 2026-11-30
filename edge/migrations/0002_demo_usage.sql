-- Daily run counter for the public demo; bounds GPU spend.
CREATE TABLE IF NOT EXISTS demo_usage (
  day TEXT PRIMARY KEY,
  count INTEGER NOT NULL
);
