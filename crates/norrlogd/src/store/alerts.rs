//! Alert rules, per character.

use super::*;

impl Store {
    /// Write an alert rule, replacing any existing rule of the same id.
    pub fn put_alert(&mut self, rule: &norrlog_core::alert::AlertRule, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO alerts (id, data, updated) VALUES (?1,?2,?3)",
            params![rule.id, serde_json::to_string(rule)?, now],
        )?;
        Ok(())
    }

    /// Every alert rule, oldest first so the list keeps the order they were
    /// written in rather than reshuffling on each load.
    pub fn alerts(&self) -> Result<Vec<norrlog_core::alert::AlertRule>> {
        let mut stmt = self
            .conn
            .prepare("SELECT data FROM alerts ORDER BY updated ASC, id ASC")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .iter()
            .filter_map(|d| serde_json::from_str(d).ok())
            .collect())
    }

    pub fn delete_alert(&mut self, id: &str) -> Result<bool> {
        let n = self
            .conn
            .execute("DELETE FROM alerts WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }
}
