-- The history database schema, run on every open. Every statement is
-- idempotent (IF NOT EXISTS); columns added later are added in schema.rs.
--
-- Older databases hold more tables than these, from the features Norrlog
-- had before it was a combat parser. Nothing reads or drops them, but
-- sky_turnins is read again, in the shape it last had.

CREATE TABLE IF NOT EXISTS encounters (
    start        INTEGER NOT NULL,
    end          INTEGER NOT NULL,
    title        TEXT    NOT NULL,
    zone         TEXT    NOT NULL DEFAULT '',
    duration     INTEGER NOT NULL DEFAULT 0,
    your_damage  INTEGER NOT NULL DEFAULT 0,
    your_dps     REAL    NOT NULL DEFAULT 0,
    total_damage INTEGER NOT NULL DEFAULT 0,
    kills        INTEGER NOT NULL DEFAULT 0,
    deaths       INTEGER NOT NULL DEFAULT 0,
    build        TEXT    NOT NULL DEFAULT '',
    difficulty   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (start, title)
);
CREATE INDEX IF NOT EXISTS encounters_title ON encounters(title);

-- Levels the player entered by hand. Per character and server from
-- the start: an alt's classes are their own.
CREATE TABLE IF NOT EXISTS class_levels (
    character TEXT NOT NULL,
    server TEXT NOT NULL,
    class TEXT NOT NULL,
    level INTEGER NOT NULL,
    at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (character, server, class)
);

-- Plane of Sky turn-ins, kept so a quest's count outlives the log it
-- was read from. Two turn-ins of one quest in the same second are told
-- apart by `occurrence`, so reading a log again adds nothing.
CREATE TABLE IF NOT EXISTS sky_turnins (
    character  TEXT    NOT NULL,
    server     TEXT    NOT NULL,
    quest      TEXT    NOT NULL,
    at         INTEGER NOT NULL,
    occurrence INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (character, server, quest, at, occurrence)
);

-- What each log saw of loot, coin and the Sky quests, kept so a
-- character's other logs (an alias's, an old one) count beside the one
-- followed. One JSON row per log, replaced on each whole read when its
-- stamp moves: it is only ever read whole.
CREATE TABLE IF NOT EXISTS log_extras (
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    stamp     TEXT NOT NULL,
    data      TEXT NOT NULL,
    PRIMARY KEY (character, server, source)
);

-- Alert rules. JSON rather than columns: the trigger is
-- a tagged union whose arms grow, and columns would have to be
-- migrated every time one is added.
--
-- Deliberately not scoped to a character. An alert is a habit of
-- the person playing — you want to hear about a charm break on
-- every character that can charm, not to rebuild the rule set
-- after each log switch.
CREATE TABLE IF NOT EXISTS alerts (
    id      TEXT PRIMARY KEY,
    data    TEXT NOT NULL,
    updated INTEGER NOT NULL DEFAULT 0
);

-- Which log files have been seen, purely so the UI can say what
-- the history is built from. Never used to decide what to parse:
-- that is what the natural keys are for.
CREATE TABLE IF NOT EXISTS sources (
    path      TEXT PRIMARY KEY,
    last_seen INTEGER NOT NULL,
    bytes     INTEGER NOT NULL DEFAULT 0
);
