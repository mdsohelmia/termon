-- The main window's tabs and splits, restored (not connected) at launch.
-- One row: host ids, split directions and sizes only; never secrets.
CREATE TABLE workspace_layouts (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    layout     TEXT NOT NULL CHECK (length(layout) BETWEEN 2 AND 65536),
    updated_at TEXT NOT NULL
) STRICT;
