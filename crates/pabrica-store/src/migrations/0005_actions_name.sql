-- The action log now holds everything that happens (2026-12-20), so filtering by name needs an index.
CREATE INDEX actions_name ON actions(name, at);
