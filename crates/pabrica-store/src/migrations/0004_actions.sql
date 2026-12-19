-- The action log: every command, navigation, UI action, tool call and host event, for later
-- analysis. Append-only and kept forever; `data` is the whole record as JSON.
CREATE TABLE actions (
    id     INTEGER PRIMARY KEY,
    at     INTEGER NOT NULL,
    actor  TEXT NOT NULL,
    kind   TEXT NOT NULL,
    name   TEXT NOT NULL,
    data   TEXT NOT NULL
);
CREATE INDEX actions_at ON actions(at);
CREATE INDEX actions_kind ON actions(kind, at);
CREATE INDEX actions_actor ON actions(actor, at);
