-- The history database schema, run on every open. Every statement is
-- idempotent (IF NOT EXISTS); columns added later are added in schema.rs.

CREATE TABLE IF NOT EXISTS boss_kills (
    timestamp   INTEGER NOT NULL,
    boss        TEXT    NOT NULL,
    difficulty  INTEGER NOT NULL,
    zone        TEXT    NOT NULL DEFAULT '',
    solo        INTEGER NOT NULL DEFAULT 0,
    build       TEXT    NOT NULL DEFAULT '',
    duration    INTEGER NOT NULL DEFAULT 0,
    your_damage INTEGER NOT NULL DEFAULT 0,
    your_dps    REAL    NOT NULL DEFAULT 0,
    PRIMARY KEY (timestamp, boss)
);
CREATE INDEX IF NOT EXISTS boss_kills_boss ON boss_kills(boss);
CREATE INDEX IF NOT EXISTS boss_kills_build ON boss_kills(build);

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

CREATE TABLE IF NOT EXISTS levels (
    level   INTEGER NOT NULL,
    started INTEGER NOT NULL,
    ended   INTEGER NOT NULL DEFAULT 0,
    seconds INTEGER NOT NULL DEFAULT 0,
    kills   INTEGER NOT NULL DEFAULT 0,
    percent REAL    NOT NULL DEFAULT 0,
    build   TEXT    NOT NULL DEFAULT '',
    zones   TEXT    NOT NULL DEFAULT '[]',
    PRIMARY KEY (level, started)
);

CREATE TABLE IF NOT EXISTS aa_purchases (
    ability TEXT    NOT NULL,
    rank    INTEGER NOT NULL,
    spent   INTEGER NOT NULL DEFAULT 0,
    at      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (ability, rank)
);

-- Sky quest turn-ins. Keyed by quest and time so re-parsing a log
-- is idempotent, and so the count survives the log rotating away.
-- Spells the game handed over. Keyed by spell and time so that
-- re-parsing a log is idempotent and so the record survives the
-- log rotating away -- the same reason sky_turnins is keyed that
-- way. The same spell can be granted twice: once on levelling and
-- again after a change of invocation.
CREATE TABLE IF NOT EXISTS spell_grants (
    character TEXT NOT NULL,
    server TEXT NOT NULL,
    spell TEXT NOT NULL,
    level INTEGER NOT NULL DEFAULT 0,
    at INTEGER NOT NULL DEFAULT 0,
    build TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (character, server, spell, at)
);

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
-- Figures the player read off their own character sheet: the
-- experience bar (xp_bar_*), in thousandths of a percent.
CREATE TABLE IF NOT EXISTS stated_values (
    character TEXT NOT NULL,
    server TEXT NOT NULL,
    key TEXT NOT NULL,
    value INTEGER NOT NULL,
    at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (character, server, key)
);
CREATE TABLE IF NOT EXISTS sky_turnins (
    quest TEXT    NOT NULL,
    at    INTEGER NOT NULL,
    PRIMARY KEY (quest, at)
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

-- What was seen dropping from what, and the kills behind it.
--
-- Keyed by the log it came from as well as the character, because
-- these are running totals rather than events: a re-parse of one
-- log REPLACEs that log's rows, while a second log adds its own.
-- Summing across the rows is therefore correct however many times
-- anything is re-read, which a single per-character total would
-- not be.
--
-- `game` is part of the key, not a detail hung off it. The same
-- creature in EverQuest and EverQuest Legends may not drop the
-- same things, and data that cannot say which game it describes
-- cannot be corrected later.
CREATE TABLE IF NOT EXISTS item_drops (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    item      TEXT NOT NULL,
    npc       TEXT NOT NULL,
    zones     TEXT NOT NULL DEFAULT '',
    looted    INTEGER NOT NULL,
    -- Times seen on the corpse and left there. Same evidence
    -- about the creature, a different fact about you, so it is
    -- its own column rather than folded into `looted`.
    left_behind INTEGER NOT NULL DEFAULT 0,
    quantity  INTEGER NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, item, npc)
);

-- Where those loots happened, split out of the row above.
--
-- `item_drops.zones` is the *set* of places a pairing was seen in
-- and `looted` is one count across all of them, which is not an
-- attribution: a black wolf dropped 832 Chunk of Meat over three
-- zones as a single number, and nothing on file could say which
-- zone produced how many. The engine has always known -- the
-- sighting carries `places` -- and this table is where that stops
-- being thrown away on the way to disk.
--
-- Mode and difficulty are part of the key rather than columns on
-- a zone, because `solo T1` and `instance T1` in one zone are
-- different fights. `creatures` already keys kills that way and a
-- drop breakdown that did not would not join to it.
--
-- A pairing with no rows here is *unknown*, not open-world at
-- tier 0: rows written before this table existed have none, and
-- the bundle omits an empty breakdown rather than inventing one.
CREATE TABLE IF NOT EXISTS item_drop_places (
    game       TEXT NOT NULL,
    character  TEXT NOT NULL,
    server     TEXT NOT NULL,
    source     TEXT NOT NULL,
    item       TEXT NOT NULL,
    npc        TEXT NOT NULL,
    zone       TEXT NOT NULL,
    mode       TEXT NOT NULL,
    difficulty INTEGER NOT NULL,
    looted     INTEGER NOT NULL,
    quantity   INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, item, npc,
                 zone, mode, difficulty)
);

-- Kills per creature, the denominator behind a sighting count.
-- Separate from item_drops because a creature that dropped
-- nothing still has to be counted: it is evidence about
-- everything it did *not* drop.
CREATE TABLE IF NOT EXISTS npc_kills (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    npc       TEXT NOT NULL,
    kills     INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, npc)
);

-- The bestiary: one row per creature per log.
--
-- Keyed on the zone variant, not just the name, because that is
-- what a creature *is* here — the same name at Awakened and at
-- Refined has different health and different loot, and a table
-- that cannot tell them apart can never be corrected into one
-- that can. (npc_kills above predates this and is still keyed on
-- the bare name; it pools tiers, and should follow.)
--
-- `source` is in the key for the usual reason: these are running
-- totals, so re-parsing a log must replace its own rows while a
-- second log adds to them.
CREATE TABLE IF NOT EXISTS npc_profiles (
    game       TEXT NOT NULL,
    character  TEXT NOT NULL,
    server     TEXT NOT NULL,
    source     TEXT NOT NULL,
    zone       TEXT NOT NULL,
    mode       TEXT NOT NULL,
    difficulty INTEGER NOT NULL,
    npc        TEXT NOT NULL,
    kills        INTEGER NOT NULL,
    deaths_to_it INTEGER NOT NULL,
    max_hit      INTEGER NOT NULL,
    first_seen   INTEGER NOT NULL,
    last_seen    INTEGER NOT NULL,
    -- Body type, where a body-restricted spell has proved one.
    -- Empty for the great majority: it is only ever set by someone
    -- casting such a spell at this creature.
    kind         TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc)
);

-- Melee, split by the pairing that produced it.
--
-- A hit rate is a fact about a creature swinging at one character,
-- at one level, in one stance. Level and stance are in the key so
-- that levelling up or switching stance opens a new row instead of
-- quietly contaminating the old one — the same rule the in-memory
-- bestiary follows, carried into storage.
CREATE TABLE IF NOT EXISTS npc_melee (
    game       TEXT NOT NULL,
    character  TEXT NOT NULL,
    server     TEXT NOT NULL,
    source     TEXT NOT NULL,
    zone       TEXT NOT NULL,
    mode       TEXT NOT NULL,
    difficulty INTEGER NOT NULL,
    npc        TEXT NOT NULL,
    level      INTEGER NOT NULL,
    stance     TEXT NOT NULL,
    swings   INTEGER NOT NULL,
    hits     INTEGER NOT NULL,
    misses   INTEGER NOT NULL,
    avoided  INTEGER NOT NULL,
    damage   INTEGER NOT NULL,
    max_hit  INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc,
                 level, stance)
);

-- What a creature cast, per spell: announced casts, direct hits
-- and damage-over-time ticks, each counted apart. They are
-- different events and are never summed (see NpcCast).
CREATE TABLE IF NOT EXISTS npc_casts (
    game         TEXT NOT NULL,
    character    TEXT NOT NULL,
    server       TEXT NOT NULL,
    source       TEXT NOT NULL,
    zone         TEXT NOT NULL,
    mode         TEXT NOT NULL,
    difficulty   INTEGER NOT NULL,
    npc          TEXT NOT NULL,
    spell        TEXT NOT NULL,
    casts        INTEGER NOT NULL,
    hits         INTEGER NOT NULL,
    damage_total INTEGER NOT NULL,
    damage_min   INTEGER NOT NULL,
    damage_max   INTEGER NOT NULL,
    element      TEXT NOT NULL DEFAULT '',
    ticks        INTEGER NOT NULL,
    tick_damage  INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc,
                 spell)
);

-- One row per death that measured anything.
--
-- The summary is deliberately *not* stored. A median cannot be
-- merged with another log's median, so keeping min/median/max per
-- log would make the combined figure unrecoverable; keeping the
-- samples makes it exact. `at` is the kill's own timestamp, which
-- both keys the row and lets any figure be traced back to the
-- kills behind it. Two of a name dying in the same second having
-- absorbed exactly the same damage would key alike and count
-- once; a lost sample is the right way to lose that argument,
-- since the alternative is a synthetic id that stops a re-parse
-- from replacing its own rows.
CREATE TABLE IF NOT EXISTS npc_health_samples (
    game       TEXT NOT NULL,
    character  TEXT NOT NULL,
    server     TEXT NOT NULL,
    source     TEXT NOT NULL,
    zone       TEXT NOT NULL,
    mode       TEXT NOT NULL,
    difficulty INTEGER NOT NULL,
    npc        TEXT NOT NULL,
    at         INTEGER NOT NULL,
    hp         INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc,
                 at, hp)
);

-- What a merchant charged, and where they stand. The buying half
-- of where an item comes from; item_drops is the killing half.
--
-- Per merchant, never blended: the same reagent costs different
-- amounts from different vendors and at different factions, and
-- an average would destroy the one fact worth keeping — which
-- vendor is cheapest, and in which zone.
--
-- Keyed by log for the same reason as item_drops: these are
-- running totals, so a re-parse must replace its own rows while a
-- second log adds to them.
CREATE TABLE IF NOT EXISTS item_vendors (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    item      TEXT NOT NULL,
    merchant  TEXT NOT NULL,
    zone      TEXT NOT NULL DEFAULT '',
    unit_copper INTEGER NOT NULL,
    bought      INTEGER NOT NULL,
    -- Times the merchant quoted the price without a sale. A
    -- price can be known from clicking an item in the shop
    -- window, which costs nothing; `bought` and `quoted` are the
    -- two ways the same number gets established.
    quoted      INTEGER NOT NULL DEFAULT 0,
    last_bought INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, item, merchant)
);

-- Which log files have been seen, purely so the UI can say what
-- the history is built from. Never used to decide what to parse:
-- that is what the natural keys are for.
CREATE TABLE IF NOT EXISTS sources (
    path      TEXT PRIMARY KEY,
    last_seen INTEGER NOT NULL,
    bytes     INTEGER NOT NULL DEFAULT 0
);

-- ---- the record ------------------------------------------------
--
-- Six tables for what `crate::record` collects. They follow the
-- same rule as `item_drops` above and for the same reason:
-- `source` is in every key, so re-reading a log replaces that
-- log's own rows while a second log adds to them. Summing across
-- rows is therefore correct however many times anything is
-- re-read, which a single running total would not be.

-- Levels a creature has been seen conning at.
--
-- One row per level rather than a packed map, so a merge across
-- logs is a SUM rather than a parse. `rare` and `raid` are facts
-- about the creature and so repeat across its level rows; merge
-- them with MAX.
--
-- A creature with no levels at all is written at level **-1**,
-- with a count of zero, purely so its rare and raid marks
-- survive. Minus one rather than zero because zero is a
-- *representable* level -- `Event::Consider` carries a `u32` and
-- the collector files whatever it is given -- and a sentinel that
-- collides with a value the column can hold is a count silently
-- dropped the first time the grammar changes. Today's grammar
-- requires `(Lvl: N)`, so the placeholder is defensive and the
-- rows it guards do not yet occur.
-- What forage yielded, per zone, per log.
--
-- One row per (zone, item), plus one with an empty `item` for the
-- attempts that yielded nothing. That row is not a placeholder to
-- be skipped: it is the denominator, and a zone whose only row is
-- the empty one is a zone somebody foraged in and got nothing
-- from, which is a fact about the zone.
CREATE TABLE IF NOT EXISTS forage (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    zone      TEXT NOT NULL,
    item      TEXT NOT NULL,
    times     INTEGER NOT NULL,
    first_seen INTEGER NOT NULL DEFAULT 0,
    last_seen  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (game, character, server, source, zone, item)
);

-- Coin in and out, per log, per day, zone and kind (corpse,
-- autosold, merchant, spent). `day` is days since 1970 of the
-- log's own clock, which is the player's local date. Rewritten
-- whole for a log at each flush, like the rest of the record, so
-- reading a log again cannot count its coin twice.
CREATE TABLE IF NOT EXISTS coin (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    day       INTEGER NOT NULL,
    zone      TEXT NOT NULL,
    kind      TEXT NOT NULL,
    copper    INTEGER NOT NULL,
    times     INTEGER NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, day, zone, kind)
);

CREATE TABLE IF NOT EXISTS considers (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    creature  TEXT NOT NULL,
    level     INTEGER NOT NULL,
    times     INTEGER NOT NULL,
    rare      INTEGER NOT NULL DEFAULT 0,
    raid      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (game, character, server, source, creature, level)
);

-- Faction moved by killing something, one row per distinct
-- adjustment. Not an average: a creature whose hit varies keeps
-- both readings. The kill count is the sum of `times`, so it is
-- not stored.
CREATE TABLE IF NOT EXISTS faction_hits (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    creature  TEXT NOT NULL,
    zone      TEXT NOT NULL,
    faction   TEXT NOT NULL,
    amount    INTEGER NOT NULL,
    times     INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, creature, zone, faction, amount)
);

-- The same, for handing an item to somebody.
CREATE TABLE IF NOT EXISTS faction_turnins (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    npc       TEXT NOT NULL,
    item      TEXT NOT NULL,
    faction   TEXT NOT NULL,
    amount    INTEGER NOT NULL,
    times     INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, npc, item, faction, amount)
);

-- How many of an item were offered and how many went across.
--
-- Its own table rather than columns on `faction_turnins`: those
-- rows are per adjustment, and a count repeated across four
-- adjustment rows would be quadrupled by the first SUM anyone
-- writes. A hand-in that moved no faction at all is a row here
-- and nowhere else, which is also the point.
CREATE TABLE IF NOT EXISTS faction_offers (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    npc       TEXT NOT NULL,
    item      TEXT NOT NULL,
    offered   INTEGER NOT NULL,
    handins   INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, npc, item)
);

-- How well the attribution did, per log. Kept because it is the
-- only measure of whether the faction reading is worth trusting:
-- bursts seen against bursts anything explained.
CREATE TABLE IF NOT EXISTS faction_bursts (
    game        TEXT NOT NULL,
    character   TEXT NOT NULL,
    server      TEXT NOT NULL,
    source      TEXT NOT NULL,
    seen        INTEGER NOT NULL,
    attributed  INTEGER NOT NULL,
    to_turnins  INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source)
);

-- Player characters named by /who.
--
-- Here to keep people out of the bestiary; see
-- `norrlog_core::collect::PlayerCollector`. `level` 0 means
-- [ANONYMOUS], and `classes` is empty for the same reason -- both
-- are somebody hiding, not somebody absent.
CREATE TABLE IF NOT EXISTS players (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    source    TEXT NOT NULL,
    name      TEXT NOT NULL,
    level     INTEGER NOT NULL,
    classes   TEXT NOT NULL DEFAULT '',
    race      TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (game, character, server, source, name)
);

-- The highest each skill has been seen at.
--
-- No `source` column, unlike everything else here, because a
-- ceiling is not a running total: it is the highest anybody has
-- reached, and a lower reading is simply an older one. Written
-- with MAX rather than REPLACE so re-reading a log that stops
-- earlier cannot lower it.
CREATE TABLE IF NOT EXISTS skills (
    game      TEXT NOT NULL,
    character TEXT NOT NULL,
    server    TEXT NOT NULL,
    skill     TEXT NOT NULL,
    at_least  INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, skill)
);

-- Map markers, from the convention the player types at the spot.
--
-- The position is in the key, which is unusual for a float and is
-- deliberate: two markers of the same name in the same zone are
-- two markers -- a zone with four guildmasters is four rows --
-- and the position is the only thing that distinguishes them.
-- Safe as a key because re-parsing the same line produces the
-- same bits, so a re-read replaces its own row rather than
-- doubling it.
--
-- **Map space, not /loc space.** See `MarkerCollector` for the
-- transform and for why distance-to-nearest-map-line is not a
-- valid test of it.
CREATE TABLE IF NOT EXISTS markers (
    game       TEXT NOT NULL,
    character  TEXT NOT NULL,
    server     TEXT NOT NULL,
    source     TEXT NOT NULL,
    name       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    role       TEXT NOT NULL DEFAULT '',
    zone       TEXT NOT NULL,
    zone_short TEXT NOT NULL DEFAULT '',
    x          REAL NOT NULL,
    y          REAL NOT NULL,
    z          REAL NOT NULL,
    -- From a consider in the same block, when there was one.
    level      INTEGER,
    PRIMARY KEY (game, character, server, source, zone, name, role, x, y)
);

-- Zone name to map shortname, learned from /who.
--
-- Nothing in the client states this pairing, and a shortname is
-- what a map file is called. Not keyed on a log: it is a fact
-- about the world rather than an observation, so a later reading
-- replaces an earlier one.
CREATE TABLE IF NOT EXISTS map_zones (
    game       TEXT NOT NULL,
    zone       TEXT NOT NULL,
    zone_short TEXT NOT NULL,
    PRIMARY KEY (game, zone)
);

-- Where a creature stood when it died, from a /loc taken over the
-- corpse. Keyed on the death time, which is what makes it one
-- observation. `gap` is the seconds between the death and the
-- reading and is the whole reliability of the row -- carried
-- rather than thresholded, so the reader decides.
CREATE TABLE IF NOT EXISTS spots (
    game       TEXT NOT NULL,
    character  TEXT NOT NULL,
    server     TEXT NOT NULL,
    source     TEXT NOT NULL,
    name       TEXT NOT NULL,
    zone       TEXT NOT NULL,
    zone_short TEXT NOT NULL DEFAULT '',
    x          REAL NOT NULL,
    y          REAL NOT NULL,
    z          REAL NOT NULL,
    at         INTEGER NOT NULL,
    gap        INTEGER NOT NULL,
    PRIMARY KEY (game, character, server, source, name, at)
);

-- One log's tradeskill report, whole, as the engine gave it after reading
-- the log from its first byte. Kept whole rather than in rows: a bundle
-- takes one character's report (the costs are that character's averages,
-- and do not sum), and the report's own JSON is what eqldb reads too.
-- `attempts` is successes plus failures, for picking the fullest.
CREATE TABLE IF NOT EXISTS tradeskill_reports (
    game       TEXT NOT NULL,
    character  TEXT NOT NULL,
    server     TEXT NOT NULL,
    source     TEXT NOT NULL,
    attempts   INTEGER NOT NULL,
    report     TEXT NOT NULL,
    PRIMARY KEY (game, character, server, source)
);
