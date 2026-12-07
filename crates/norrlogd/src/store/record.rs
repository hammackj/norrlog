//! The record: skills, forage, coin and the rest the engine settles, and the
//! reports built from it.

use super::*;
use crate::record::{
    Adjustment, ConsiderRow, FactionHit, FactionTurnIn, ForageZoneRow, ForagedItem, LevelSeen,
    MarkerRow, PlayerRow, SkillRow, SpotRow, ZoneRow,
};

impl Store {
    /// Write the record — considers, faction, players, skills, markers and
    /// spots — for one log.
    ///
    /// Every row carries `source`, so this replaces this log's own rows and
    /// leaves every other log's alone. Safe to call as often as the history
    /// flush likes.
    pub fn put_record(
        &mut self,
        game: Game,
        source: &str,
        r: &crate::record::Settled,
    ) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tag = crate::record::tag(game);
        let tx = self.conn.transaction()?;
        let mut n = 0usize;
        {
            // Considers. A creature with no levels at all still gets a row,
            // at level -1 and with `times` 0, so its rare and raid marks
            // survive. See the schema for why -1 rather than 0, and for why
            // this path does not fire against today's grammar. `times` is
            // zero because the collector's own count is the sum over levels,
            // so a placeholder carrying a count would inflate every total.
            tx.execute(
                "DELETE FROM considers WHERE game=?1 AND character=?2 AND server=?3 AND source=?4",
                params![tag, c, sv, source],
            )?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO considers
                 (game, character, server, source, creature, level, times, rare, raid)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            for con in r.consider.seen().values() {
                if con.levels.is_empty() {
                    if con.rare || con.raid {
                        stmt.execute(params![
                            tag,
                            c,
                            sv,
                            source,
                            con.name,
                            -1i64,
                            0i64,
                            con.rare as i64,
                            con.raid as i64
                        ])?;
                        n += 1;
                    }
                    continue;
                }
                for (level, times) in &con.levels {
                    stmt.execute(params![
                        tag,
                        c,
                        sv,
                        source,
                        con.name,
                        *level as i64,
                        *times as i64,
                        con.rare as i64,
                        con.raid as i64
                    ])?;
                    n += 1;
                }
            }
        }
        {
            // Coin.
            tx.execute(
                "DELETE FROM coin WHERE game=?1 AND character=?2 AND server=?3 AND source=?4",
                params![tag, c, sv, source],
            )?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO coin
                 (game, character, server, source, day, zone, kind, copper, times,
                  first_seen, last_seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            )?;
            for ((day, zone, kind), t) in r.coin.totals() {
                stmt.execute(params![
                    tag,
                    c,
                    sv,
                    source,
                    day,
                    zone,
                    kind.as_str(),
                    t.copper as i64,
                    t.times as i64,
                    t.first,
                    t.last
                ])?;
                n += 1;
            }
        }
        {
            // Forage. The empty-item row carries the failures — see the
            // schema. Written even when a zone yielded nothing at all, which
            // is the only way "foraged here, got nothing" is recorded.
            tx.execute(
                "DELETE FROM forage WHERE game=?1 AND character=?2 AND server=?3 AND source=?4",
                params![tag, c, sv, source],
            )?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO forage
                 (game, character, server, source, zone, item, times, first_seen, last_seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            for (zone, z) in r.forage.zones() {
                for (item, times) in &z.found {
                    stmt.execute(params![
                        tag,
                        c,
                        sv,
                        source,
                        zone,
                        item,
                        *times as i64,
                        z.first,
                        z.last
                    ])?;
                    n += 1;
                }
                if z.empty > 0 {
                    stmt.execute(params![
                        tag,
                        c,
                        sv,
                        source,
                        zone,
                        "",
                        z.empty as i64,
                        z.first,
                        z.last
                    ])?;
                    n += 1;
                }
            }
        }
        {
            // Faction. Three tables; see the schema for why the offer counts
            // are not columns on the adjustments.
            for t in [
                "faction_hits",
                "faction_turnins",
                "faction_offers",
                "faction_bursts",
            ] {
                tx.execute(
                    &format!(
                        "DELETE FROM {t} WHERE game=?1 AND character=?2 AND server=?3 AND source=?4"
                    ),
                    params![tag, c, sv, source],
                )?;
            }
            let f = &r.faction;
            let mut hit = tx.prepare(
                "INSERT OR REPLACE INTO faction_hits
                 (game, character, server, source, creature, zone, faction, amount, times)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            let mut turn = tx.prepare(
                "INSERT OR REPLACE INTO faction_turnins
                 (game, character, server, source, npc, item, faction, amount, times)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            for ((cause, faction), moves) in f.moves() {
                for (amount, times) in &moves.amounts {
                    match cause {
                        norrlog_core::collect::FactionCause::Kill { creature, zone } => {
                            hit.execute(params![
                                tag,
                                c,
                                sv,
                                source,
                                f.creature_display(creature).unwrap_or(creature),
                                f.zone_display(zone).unwrap_or(zone),
                                faction,
                                *amount,
                                *times as i64
                            ])?;
                        }
                        norrlog_core::collect::FactionCause::TurnIn { npc, item } => {
                            turn.execute(params![
                                tag,
                                c,
                                sv,
                                source,
                                npc,
                                item,
                                faction,
                                *amount,
                                *times as i64
                            ])?;
                        }
                    }
                    n += 1;
                }
            }
            let mut offer = tx.prepare(
                "INSERT OR REPLACE INTO faction_offers
                 (game, character, server, source, npc, item, offered, handins)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            )?;
            let mut pairs: std::collections::BTreeSet<(String, String)> =
                f.offered.keys().cloned().collect();
            pairs.extend(f.handins.keys().cloned());
            for (npc, item) in pairs {
                offer.execute(params![
                    tag,
                    c,
                    sv,
                    source,
                    npc,
                    item,
                    f.offered
                        .get(&(npc.clone(), item.clone()))
                        .copied()
                        .unwrap_or(0) as i64,
                    f.handins
                        .get(&(npc.clone(), item.clone()))
                        .copied()
                        .unwrap_or(0) as i64
                ])?;
                n += 1;
            }
            tx.execute(
                "INSERT OR REPLACE INTO faction_bursts
                 (game, character, server, source, seen, attributed, to_turnins)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    tag,
                    c,
                    sv,
                    source,
                    f.bursts as i64,
                    f.to_kill as i64,
                    f.to_turnin as i64
                ],
            )?;
        }
        {
            tx.execute(
                "DELETE FROM players WHERE game=?1 AND character=?2 AND server=?3 AND source=?4",
                params![tag, c, sv, source],
            )?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO players
                 (game, character, server, source, name, level, classes, race)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            )?;
            for p in r.players.seen().values() {
                stmt.execute(params![
                    tag,
                    c,
                    sv,
                    source,
                    p.name,
                    p.level as i64,
                    p.classes.join("|"),
                    p.race
                ])?;
                n += 1;
            }
        }
        {
            // MAX, not REPLACE: a skill only goes up, so a lower reading is an
            // older one. This is also why there is no DELETE above it -- a
            // ceiling is not a per-log running total.
            let mut stmt = tx.prepare(
                "INSERT INTO skills (game, character, server, skill, at_least)
                 VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT (game, character, server, skill)
                 DO UPDATE SET at_least = MAX(at_least, excluded.at_least)",
            )?;
            for (skill, at_least) in r.skills.best() {
                stmt.execute(params![tag, c, sv, skill, *at_least as i64])?;
                n += 1;
            }
        }
        {
            tx.execute(
                "DELETE FROM markers WHERE game=?1 AND character=?2 AND server=?3 AND source=?4",
                params![tag, c, sv, source],
            )?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO markers
                 (game, character, server, source, name, kind, role, zone, zone_short,
                  x, y, z, level)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            )?;
            for m in r.markers.spawn_points(crate::record::SPAWN_RADIUS) {
                stmt.execute(params![
                    tag,
                    c,
                    sv,
                    source,
                    m.name,
                    crate::record::marker_kind(m.kind),
                    m.role,
                    m.zone,
                    m.zone_short,
                    m.x,
                    m.y,
                    m.z,
                    m.level.map(|l| l as i64)
                ])?;
                n += 1;
            }
            let mut zone = tx.prepare(
                "INSERT OR REPLACE INTO map_zones (game, zone, zone_short) VALUES (?1,?2,?3)",
            )?;
            for (z, short) in r.markers.zones() {
                zone.execute(params![tag, z, short])?;
                n += 1;
            }
        }
        {
            tx.execute(
                "DELETE FROM spots WHERE game=?1 AND character=?2 AND server=?3 AND source=?4",
                params![tag, c, sv, source],
            )?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO spots
                 (game, character, server, source, name, zone, zone_short, x, y, z, at, gap)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            )?;
            for sp in r.spots.spots() {
                stmt.execute(params![
                    tag,
                    c,
                    sv,
                    source,
                    sp.name,
                    sp.zone,
                    sp.zone_short,
                    sp.x,
                    sp.y,
                    sp.z,
                    sp.at,
                    sp.gap
                ])?;
                n += 1;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// The whole record on file, merged across every log and character.
    ///
    /// This is what a bundle is built from. The per-log reports the engine
    /// serves are one log's reading; this is the accumulation, which is the
    /// only thing that can honestly be sent — the daemon follows one log at a
    /// time and the site is owed everything ever seen.
    ///
    /// `source` on each report reads `history` rather than a log's stem, for
    /// the same reason: there is no one log this came from.
    /// This character's coin rows from every log but `except` (the one being
    /// followed, whose live count is fresher than its last flush).
    pub fn coin_rows(&self, game: Game, except: &str) -> Result<Vec<CoinRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT day, zone, kind, copper, times, first_seen, last_seen FROM coin
             WHERE game=?1 AND character=?2 AND server=?3 AND source<>?4",
        )?;
        let rows = stmt
            .query_map(
                params![
                    crate::record::tag(game),
                    self.character,
                    self.server,
                    except
                ],
                |r| {
                    Ok(CoinRow {
                        day: r.get(0)?,
                        zone: r.get(1)?,
                        kind: r.get(2)?,
                        copper: r.get::<_, i64>(3)? as u64,
                        times: r.get::<_, i64>(4)? as u64,
                        first: r.get(5)?,
                        last: r.get(6)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn record_reports(&self, game: Game) -> Result<crate::record::Reports> {
        let tag = crate::record::tag(game);
        use crate::record::*;
        const SOURCE: &str = "history";

        let forage_zones = self.read_forage(tag)?;
        let considers = self.read_considers(tag)?;
        let hits = self.read_faction_hits(tag)?;
        let turnins = self.read_faction_turnins(tag)?;
        let (bursts_seen, bursts_attributed, bursts_to_turnins) = self.read_faction_bursts(tag)?;
        let players = self.read_players(tag)?;
        let skills = self.read_skills(tag)?;
        let markers = self.read_markers(tag)?;
        let zones = self.read_map_zones(tag)?;
        let spots = self.read_spots(tag)?;

        Ok(Reports {
            players: PlayersReport {
                note: PLAYERS_NOTE,
                source: SOURCE.to_string(),
                game: tag,
                players,
            },
            forage: ForageReport {
                note: FORAGE_NOTE.into(),
                source: SOURCE.to_string(),
                zones: forage_zones,
                // The history has no record of an attempt it could not place,
                // because an unplaced one was never written: there is no zone
                // to key it on.
                unplaced: 0,
            },
            consider: ConsiderReport {
                note: CONSIDER_NOTE,
                source: SOURCE.to_string(),
                considers,
            },
            faction: FactionReport {
                note: FACTION_NOTE,
                source: SOURCE.to_string(),
                bursts_seen: bursts_seen as u64,
                bursts_attributed: bursts_attributed as u64,
                bursts_to_turnins: bursts_to_turnins as u64,
                hits,
                turnins,
            },
            spots: SpotsReport {
                note: SPOTS_NOTE,
                source: SOURCE.to_string(),
                spots,
            },
            carto: CartoReport {
                note: CARTO_NOTE,
                source: SOURCE.to_string(),
                zones,
                markers,
            },
            skills: SkillsReport {
                note: SKILLS_NOTE,
                source: "logs",
                game: tag,
                skills,
            },
        })
    }

    /// Forage, pooled across every log, a row per zone.
    fn read_forage(&self, tag: &'static str) -> Result<Vec<ForageZoneRow>> {
        // Forage, pooled across every log. The empty-item row is the
        // failures; see the schema.
        let mut forage_zones: Vec<ForageZoneRow> = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT zone, item, SUM(times), MIN(NULLIF(first_seen,0)), MAX(last_seen)
             FROM forage WHERE game = ?1
             GROUP BY zone, item ORDER BY zone, item",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (zone, item, times, first, last) in rows {
            let row = match forage_zones.last_mut() {
                Some(r) if r.zone == zone => r,
                _ => {
                    forage_zones.push(ForageZoneRow {
                        zone: zone.clone(),
                        game: tag.into(),
                        attempts: 0,
                        hits: 0,
                        empty: 0,
                        first_seen: first,
                        last_seen: last,
                        items: Vec::new(),
                    });
                    forage_zones.last_mut().expect("just pushed")
                }
            };
            if item.is_empty() {
                row.empty += times as u64;
            } else {
                row.hits += times as u64;
                row.items.push(ForagedItem {
                    item,
                    times: times as u64,
                });
            }
            row.attempts = row.hits + row.empty;
            if first != 0 && (row.first_seen == 0 || first < row.first_seen) {
                row.first_seen = first;
            }
            row.last_seen = row.last_seen.max(last);
        }
        Ok(forage_zones)
    }

    /// Considers, a row per creature with the levels it was seen at.
    fn read_considers(&self, tag: &'static str) -> Result<Vec<ConsiderRow>> {
        let mut considers: Vec<ConsiderRow> = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT creature, level, SUM(times), MAX(rare), MAX(raid)
             FROM considers WHERE game = ?1
             GROUP BY creature, level ORDER BY creature, level",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, i64>(4)? != 0,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (creature, level, times, rare, raid) in rows {
            let row = match considers.last_mut() {
                Some(r) if r.creature == creature => r,
                _ => {
                    considers.push(ConsiderRow {
                        creature,
                        game: tag,
                        levels: Vec::new(),
                        rare: false,
                        raid: false,
                        considers: 0,
                    });
                    considers.last_mut().expect("just pushed")
                }
            };
            row.rare |= rare;
            row.raid |= raid;
            // Minus one is the placeholder for a creature with no levels
            // at all; it carries the marks above and nothing else. Every
            // value the column can actually hold is a real level. See
            // `put_record`.
            if level >= 0 {
                row.levels.push(LevelSeen {
                    level: level as u32,
                    times: times as u64,
                });
                row.considers += times as u64;
            }
        }
        Ok(considers)
    }

    /// Faction hits from kills, a row per creature, zone and faction.
    fn read_faction_hits(&self, tag: &'static str) -> Result<Vec<FactionHit>> {
        let mut hits: Vec<FactionHit> = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT creature, zone, faction, amount, SUM(times)
             FROM faction_hits WHERE game = ?1
             GROUP BY creature, zone, faction, amount
             ORDER BY creature, zone, faction, amount",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (creature, zone, faction, amount, times) in rows {
            let row = match hits.last_mut() {
                Some(h) if h.creature == creature && h.zone == zone && h.faction == faction => h,
                _ => {
                    hits.push(FactionHit {
                        creature,
                        zone,
                        faction,
                        adjustments: Vec::new(),
                        kills: 0,
                        game: tag,
                    });
                    hits.last_mut().expect("just pushed")
                }
            };
            row.adjustments.push(Adjustment {
                amount,
                times: times as u64,
            });
            row.kills += times as u64;
        }
        Ok(hits)
    }

    /// Faction from turn-ins, with how often each was offered and handed in.
    fn read_faction_turnins(&self, tag: &'static str) -> Result<Vec<FactionTurnIn>> {
        let mut turnins: Vec<FactionTurnIn> = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT npc, item, faction, amount, SUM(times)
             FROM faction_turnins WHERE game = ?1
             GROUP BY npc, item, faction, amount
             ORDER BY npc, item, faction, amount",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (npc, item, faction, amount, times) in rows {
            let row = match turnins.last_mut() {
                Some(t) if t.npc == npc && t.item == item && t.faction == faction => t,
                _ => {
                    turnins.push(FactionTurnIn {
                        npc,
                        item,
                        faction,
                        adjustments: Vec::new(),
                        offered: 0,
                        handins: 0,
                        game: tag,
                    });
                    turnins.last_mut().expect("just pushed")
                }
            };
            row.adjustments.push(Adjustment {
                amount,
                times: times as u64,
            });
        }
        let mut stmt = self.conn.prepare(
            "SELECT npc, item, SUM(offered), SUM(handins)
             FROM faction_offers WHERE game = ?1 GROUP BY npc, item",
        )?;
        let counts = stmt
            .query_map(params![tag], |r| {
                Ok((
                    (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                    (r.get::<_, i64>(2)?, r.get::<_, i64>(3)?),
                ))
            })?
            .collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()?;
        for t in &mut turnins {
            if let Some((offered, handins)) = counts.get(&(t.npc.clone(), t.item.clone())) {
                t.offered = *offered as u64;
                t.handins = *handins as u64;
            }
        }
        Ok(turnins)
    }

    /// Faction bursts: seen, attributed to a kill, and to turn-ins.
    fn read_faction_bursts(&self, tag: &'static str) -> Result<(i64, i64, i64)> {
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(seen),0), COALESCE(SUM(attributed),0),
                    COALESCE(SUM(to_turnins),0) FROM faction_bursts WHERE game = ?1",
                params![tag],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .map_err(Into::into)
    }

    /// Players seen, each at the highest level read.
    fn read_players(&self, tag: &'static str) -> Result<Vec<PlayerRow>> {
        // The highest reading of each player wins. A groupmate seen at 51
        // in one log and 52 in another is one person who levelled, and the
        // later reading is the true one; [ANONYMOUS] reads as 0 and so
        // never displaces a stated level.
        let mut stmt = self.conn.prepare(
            "SELECT name, level, classes, race FROM players WHERE game = ?1
             ORDER BY name, level",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok(PlayerRow {
                    name: r.get(0)?,
                    level: r.get::<_, i64>(1)? as u32,
                    classes: split_packed(&r.get::<_, String>(2)?),
                    race: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut best: std::collections::BTreeMap<String, PlayerRow> =
            std::collections::BTreeMap::new();
        for row in rows {
            match best.get_mut(&row.name) {
                Some(prev) => {
                    if row.level >= prev.level {
                        *prev = row;
                    }
                }
                None => {
                    best.insert(row.name.clone(), row);
                }
            }
        }
        Ok(best.into_values().collect())
    }

    /// Skills, each at the highest value read.
    fn read_skills(&self, tag: &'static str) -> Result<Vec<SkillRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT skill, MAX(at_least) FROM skills WHERE game = ?1
             GROUP BY skill ORDER BY skill",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok(SkillRow {
                    skill: r.get(0)?,
                    at_least: r.get::<_, i64>(1)? as u32,
                    game: tag,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Map markers.
    fn read_markers(&self, tag: &'static str) -> Result<Vec<MarkerRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT name, kind, role, zone, zone_short, x, y, z, level
             FROM markers WHERE game = ?1 ORDER BY zone, name, x, y",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok(MarkerRow {
                    name: r.get(0)?,
                    kind: crate::record::kind_of(&r.get::<_, String>(1)?),
                    role: r.get(2)?,
                    zone: r.get(3)?,
                    zone_short: r.get(4)?,
                    x: r.get(5)?,
                    y: r.get(6)?,
                    z: r.get(7)?,
                    level: r.get::<_, Option<i64>>(8)?.map(|l| l as u32),
                    game: tag,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Zones with a map name.
    fn read_map_zones(&self, tag: &'static str) -> Result<Vec<ZoneRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT zone, zone_short FROM map_zones WHERE game = ?1 ORDER BY zone")?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok(ZoneRow {
                    zone: r.get(0)?,
                    zone_short: r.get(1)?,
                    game: tag,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Where named creatures were seen standing.
    fn read_spots(&self, tag: &'static str) -> Result<Vec<SpotRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT name, zone, zone_short, x, y, z, at, gap FROM spots
             WHERE game = ?1 ORDER BY name, at",
        )?;
        let rows = stmt
            .query_map(params![tag], |r| {
                Ok(SpotRow {
                    name: r.get(0)?,
                    zone: r.get(1)?,
                    zone_short: r.get(2)?,
                    x: r.get(3)?,
                    y: r.get(4)?,
                    z: r.get(5)?,
                    at: r.get(6)?,
                    gap: r.get(7)?,
                    game: tag,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
