use super::*;
use rusqlite::params;

impl Store {
    pub(crate) async fn monitors(&self) -> AppResult<Vec<ReleaseMonitor>> {
        self.call(|db| {
            query_all(&db.conn, "SELECT data FROM release_monitors ORDER BY rowid", [], |row| {
                Ok(serde_json::from_str(&row.get::<_, String>(0)?)?)
            })
        })
        .await
    }

    pub(crate) async fn insert_monitor(&self, monitor: ReleaseMonitor) -> AppResult<()> {
        self.call(move |db| {
            let m = &monitor.media;
            db.conn.execute(
                "INSERT INTO release_monitors (id,source,media_type,media_id,season,data) VALUES (?,?,?,?,?,?)",
                params![
                    monitor.id,
                    m.source,
                    m.media_type.as_str(),
                    m.id,
                    monitor.season.unwrap_or(-1),
                    serde_json::to_string(&monitor)?
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn update_monitor(&self, monitor: ReleaseMonitor) -> AppResult<()> {
        self.call(move |db| {
            db.conn.execute(
                "UPDATE release_monitors SET data=? WHERE id=?",
                params![serde_json::to_string(&monitor)?, monitor.id],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn delete_monitor(&self, id: String) -> AppResult<()> {
        self.call(move |db| {
            db.conn.execute("DELETE FROM release_monitors WHERE id=?", [id])?;
            Ok(())
        })
        .await
    }
}

impl Store {
    pub(crate) async fn upgrade_candidates(&self, monitor: String) -> AppResult<Vec<RequestScope>> {
        self.call(move |db| {
            query_all(
                &db.conn,
                "SELECT r.scope_kind, r.season, r.episode
                 FROM media_requests r JOIN release_candidates c ON c.id = r.selected_release_id
                 WHERE r.correlation_id = ? AND r.requested_by = 'system:release-monitor'
                   AND r.status = 'available' AND r.quality_profile = '1080p'
                   AND json_extract(c.parsed, '$.Resolution') IN ('720p','1080i')
                   AND NOT EXISTS (
                     SELECT 1 FROM media_requests other WHERE other.id != r.id
                     AND other.media_source = r.media_source AND other.media_id = r.media_id
                     AND other.media_type = r.media_type AND other.season IS r.season AND other.episode IS r.episode
                     AND (other.status NOT IN ('failed','cancelled') OR other.correlation_id = r.correlation_id)
                   ) ORDER BY r.created_at",
                [monitor],
                |row| {
                    Ok(RequestScope {
                        kind: ScopeKind::parse(&row.get::<_, String>(0)?)?,
                        season: row.get(1)?,
                        episode: row.get(2)?,
                    })
                },
            )
        })
        .await
    }
}
