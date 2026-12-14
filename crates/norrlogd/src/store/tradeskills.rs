//! Tradeskill reports, one per log.

use super::*;

impl Store {
    /// Record this log's tradeskill report. Only called with the whole log
    /// read, so it replaces what was stored for the log; a report with no
    /// combines removes it.
    pub fn put_tradeskills(
        &mut self,
        game: &str,
        source: &str,
        report: &norrlog_core::tradeskill::TradeskillReport,
    ) -> Result<()> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let attempts = report.total_successes as i64 + report.total_failures as i64;
        if attempts == 0 {
            self.conn.execute(
                "DELETE FROM tradeskill_reports
                 WHERE game = ?1 AND character = ?2 AND server = ?3 AND source = ?4",
                params![game, c, sv, source],
            )?;
            return Ok(());
        }
        let json = serde_json::to_string(report)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO tradeskill_reports
             (game, character, server, source, attempts, report)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![game, c, sv, source, attempts, json],
        )?;
        Ok(())
    }
}
