use super::session_goal::SqliteSessionGoalStorage;
use super::SqliteStorage;
use crate::storage::{ChatSessionRecord, StorageLifecycle};
use anyhow::Result;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, OptionalExtension};
use std::collections::HashMap;

pub(super) trait SqliteChatSessionStorage {
    fn get_chat_session_owner_impl(&self, session_id: &str) -> Result<Option<String>>;
    fn list_chat_session_titles_impl(
        &self,
        session_owners: &[(String, String)],
    ) -> Result<HashMap<String, String>>;
    fn list_active_chat_session_ids_impl(
        &self,
        user_id: &str,
        session_ids: &[String],
    ) -> Result<Vec<String>>;
    fn upsert_chat_session_impl(&self, record: &ChatSessionRecord) -> Result<()>;
    fn insert_chat_session_if_absent_impl(&self, record: &ChatSessionRecord) -> Result<bool>;
    fn get_chat_session_impl(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<Option<ChatSessionRecord>>;
    fn list_chat_sessions_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)>;
    fn count_child_chat_sessions_impl(
        &self,
        user_id: &str,
        parent_session_ids: &[String],
    ) -> Result<Vec<(String, i64)>>;
    fn list_chat_sessions_by_status_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)>;
    fn list_child_chat_sessions_page_impl(
        &self,
        user_id: &str,
        parent_session_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>>;
    /// The one query both the counted listing and the page-only catalogue use.
    /// `include_total` decides whether the catalog-wide count is asked for; the
    /// rows, filters, visibility and order are identical either way.
    #[allow(clippy::too_many_arguments)]
    fn list_chat_sessions_filtered_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
        work_catalog: bool,
        include_total: bool,
    ) -> Result<(Vec<ChatSessionRecord>, Option<i64>)>;
    fn list_work_chat_sessions_page_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>>;
    fn list_chat_session_agent_ids_impl(&self, user_id: &str) -> Result<Vec<String>>;
    fn chat_thread_activity_impl(
        &self,
        user_id: &str,
        since: f64,
    ) -> Result<crate::storage::ChatThreadActivity>;
    fn update_chat_session_title_impl(
        &self,
        user_id: &str,
        session_id: &str,
        title: &str,
        updated_at: f64,
    ) -> Result<()>;
    fn touch_chat_session_impl(
        &self,
        user_id: &str,
        session_id: &str,
        updated_at: f64,
        last_message_at: f64,
    ) -> Result<()>;
    fn list_chat_sessions_by_workspace_impl(
        &self,
        user_id: &str,
        workspace_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
        include_total: bool,
    ) -> Result<(Vec<ChatSessionRecord>, Option<i64>)>;
    fn list_chat_sessions_by_workspace_page_impl(
        &self,
        user_id: &str,
        workspace_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>>;
    fn count_chat_sessions_by_workspace_impl(&self, user_id: &str) -> Result<Vec<(String, i64)>>;
    fn count_chat_sessions_by_day_impl(
        &self,
        user_id: &str,
        since_at: f64,
    ) -> Result<Vec<(String, i64)>>;
    fn reassign_chat_sessions_workspace_impl(
        &self,
        user_id: &str,
        from_workspace: &str,
        to_workspace: &str,
        updated_at: f64,
    ) -> Result<u64>;
    fn delete_chat_session_impl(&self, user_id: &str, session_id: &str) -> Result<i64>;
}

impl SqliteChatSessionStorage for SqliteStorage {
    fn list_chat_session_titles_impl(
        &self,
        session_owners: &[(String, String)],
    ) -> Result<HashMap<String, String>> {
        if session_owners.is_empty() {
            return Ok(HashMap::new());
        }
        self.ensure_initialized()?;
        let connection = self.read_connection()?;
        let mut result = HashMap::new();
        for chunk in session_owners.chunks(100) {
            let values = vec!["(?,?)"; chunk.len()].join(",");
            let sql = format!("SELECT session_id,title FROM chat_sessions WHERE (user_id,session_id) IN (VALUES {values})");
            let mut statement = connection.prepare(&sql)?;
            let parameters = chunk
                .iter()
                .flat_map(|(user, session)| [user.as_str(), session.as_str()]);
            let rows = statement.query_map(params_from_iter(parameters), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (session, title) = row?;
                result.insert(session, title);
            }
        }
        Ok(result)
    }

    fn get_chat_session_owner_impl(&self, session_id: &str) -> Result<Option<String>> {
        self.ensure_initialized()?;
        Ok(self
            .open()?
            .query_row(
                "SELECT user_id FROM chat_sessions WHERE session_id = ?",
                params![session_id.trim()],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn list_active_chat_session_ids_impl(
        &self,
        user_id: &str,
        session_ids: &[String],
    ) -> Result<Vec<String>> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_initialized()?;
        let conn = self.read_connection()?;
        let mut result = Vec::new();
        // Chunk bind parameters to stay within SQLite limits on every distribution.
        for chunk in session_ids.chunks(100) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT session_id FROM chat_sessions WHERE user_id = ? AND session_id IN ({placeholders}) AND (status IS NULL OR status = '' OR status = 'active')");
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(
                params_from_iter(std::iter::once(user_id).chain(chunk.iter().map(String::as_str))),
                |row| row.get::<_, String>(0),
            )?;
            result.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        Ok(result)
    }

    fn upsert_chat_session_impl(&self, record: &ChatSessionRecord) -> Result<()> {
        self.ensure_initialized()?;
        let conn = self.open()?;
        let tool_overrides = if record.tool_overrides.is_empty() {
            None
        } else {
            Some(Self::string_list_to_json(&record.tool_overrides))
        };
        let status = {
            let cleaned = record.status.trim().to_lowercase();
            if cleaned.is_empty() {
                "active".to_string()
            } else {
                cleaned
            }
        };
        conn.execute(
            "INSERT INTO chat_sessions (session_id, user_id, title, status, created_at, updated_at, last_message_at, agent_id, workspace_id, tool_overrides, \
             parent_session_id, parent_message_id, spawn_label, spawned_by) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(session_id) DO UPDATE SET user_id = excluded.user_id, title = excluded.title, \
             status = excluded.status, created_at = excluded.created_at, updated_at = excluded.updated_at, \
             last_message_at = excluded.last_message_at, agent_id = excluded.agent_id, \
             workspace_id = excluded.workspace_id, \
             tool_overrides = excluded.tool_overrides, parent_session_id = excluded.parent_session_id, \
             parent_message_id = excluded.parent_message_id, spawn_label = excluded.spawn_label, \
             spawned_by = excluded.spawned_by",
            params![
                record.session_id,
                record.user_id,
                record.title,
                status,
                record.created_at,
                record.updated_at,
                record.last_message_at,
                record.agent_id,
                record.workspace_id,
                tool_overrides,
                record.parent_session_id,
                record.parent_message_id,
                record.spawn_label,
                record.spawned_by
            ],
        )?;
        Ok(())
    }

    fn insert_chat_session_if_absent_impl(&self, record: &ChatSessionRecord) -> Result<bool> {
        self.ensure_initialized()?;
        let conn = self.open()?;
        let tool_overrides = if record.tool_overrides.is_empty() {
            None
        } else {
            Some(Self::string_list_to_json(&record.tool_overrides))
        };
        let status = {
            let cleaned = record.status.trim().to_lowercase();
            if cleaned.is_empty() {
                "active".to_string()
            } else {
                cleaned
            }
        };
        let inserted = conn.execute(
            "INSERT INTO chat_sessions (session_id, user_id, title, status, created_at, updated_at, last_message_at, agent_id, workspace_id, tool_overrides, \
             parent_session_id, parent_message_id, spawn_label, spawned_by) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(session_id) DO NOTHING",
            params![
                record.session_id,
                record.user_id,
                record.title,
                status,
                record.created_at,
                record.updated_at,
                record.last_message_at,
                record.agent_id,
                record.workspace_id,
                tool_overrides,
                record.parent_session_id,
                record.parent_message_id,
                record.spawn_label,
                record.spawned_by
            ],
        )?;
        Ok(inserted > 0)
    }

    fn get_chat_session_impl(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<Option<ChatSessionRecord>> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return Ok(None);
        }
        let conn = self.read_connection()?;
        let row = conn
            .query_row(
                &format!(
                    "{} WHERE user_id = ? AND session_id = ?",
                    chat_session_select_sql()
                ),
                params![cleaned_user, cleaned_session],
                map_chat_session_row,
            )
            .optional()?;
        Ok(row)
    }

    fn list_chat_sessions_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)> {
        self.list_chat_sessions_by_status_impl(
            user_id,
            agent_id,
            parent_session_id,
            Some("active"),
            offset,
            limit,
        )
    }

    fn list_chat_sessions_by_status_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)> {
        let (rows, total) = self.list_chat_sessions_filtered_impl(
            user_id,
            agent_id,
            parent_session_id,
            status,
            offset,
            limit,
            false,
            true,
        )?;
        Ok((rows, total.unwrap_or_default()))
    }

    fn list_child_chat_sessions_page_impl(
        &self,
        user_id: &str,
        parent_session_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let cleaned_parent = parent_session_id.trim();
        if cleaned_user.is_empty() || cleaned_parent.is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }
        let normalized_status = status
            .map(str::trim)
            .map(str::to_lowercase)
            .unwrap_or_default();
        let (status_clause, status_params) =
            if normalized_status.is_empty() || normalized_status == "all" {
                ("".to_string(), Vec::new())
            } else if normalized_status == "archived" {
                (
                    " AND status = ?".to_string(),
                    vec![SqlValue::from("archived".to_string())],
                )
            } else {
                (
                    " AND (status IS NULL OR status = '' OR status = ?)".to_string(),
                    vec![SqlValue::from("active".to_string())],
                )
            };
        // The subagent dock never shows threads created through thread control.
        // Filtering here, before LIMIT, keeps a page from coming back empty (and
        // `more` from turning false) while matching rows still exist. The
        // predicate mirrors `should_include_parent_subagent_runtime_item`:
        // NULL/empty/case/whitespace-tolerant, and cron traces stay out too.
        let sql = format!(
            "{} WHERE user_id = ? AND parent_session_id = ? \
             AND LOWER(TRIM(COALESCE(spawned_by, ''))) <> 'thread_control' \
             AND COALESCE(spawned_by, '') <> 'cron'{status_clause} \
             ORDER BY created_at DESC, session_id DESC LIMIT ? OFFSET ?",
            chat_session_select_sql()
        );
        let conn = self.read_connection()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut params_vec: Vec<SqlValue> = vec![
            SqlValue::from(cleaned_user.to_string()),
            SqlValue::from(cleaned_parent.to_string()),
        ];
        params_vec.extend(status_params);
        params_vec.push(SqlValue::from(limit));
        params_vec.push(SqlValue::from(offset.max(0)));
        let rows = stmt
            .query_map(params_from_iter(params_vec.iter()), map_chat_session_row)?
            .collect::<std::result::Result<Vec<ChatSessionRecord>, _>>()?;
        Ok(rows)
    }

    fn count_child_chat_sessions_impl(
        &self,
        user_id: &str,
        parent_session_ids: &[String],
    ) -> Result<Vec<(String, i64)>> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let parents: Vec<String> = parent_session_ids
            .iter()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .collect();
        if cleaned_user.is_empty() || parents.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.read_connection()?;
        let placeholders = parents
            .iter()
            .map(|_| "?".to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT parent_session_id, COUNT(*) FROM chat_sessions \
             WHERE user_id = ? AND parent_session_id IN ({placeholders}) \
             AND COALESCE(spawned_by, '') <> 'cron' \
             GROUP BY parent_session_id"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut params_vec: Vec<SqlValue> = Vec::with_capacity(parents.len() + 1);
        params_vec.push(SqlValue::from(cleaned_user.to_string()));
        for parent in &parents {
            params_vec.push(SqlValue::from(parent.clone()));
        }
        let rows = stmt
            .query_map(params_from_iter(params_vec.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<std::result::Result<Vec<(String, i64)>, _>>()?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    fn list_chat_sessions_filtered_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
        work_catalog: bool,
        include_total: bool,
    ) -> Result<(Vec<ChatSessionRecord>, Option<i64>)> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() {
            return Ok((Vec::new(), include_total.then_some(0)));
        }
        let conn = self.read_connection()?;
        let agent_id = agent_id.map(|value| value.trim());
        let (agent_clause, agent_params) = match agent_id {
            None => ("".to_string(), Vec::new()),
            Some("") => (
                " AND (agent_id IS NULL OR agent_id = '')".to_string(),
                Vec::new(),
            ),
            Some(value) => (
                " AND agent_id = ?".to_string(),
                vec![SqlValue::from(value.to_string())],
            ),
        };
        let (mut parent_clause, parent_params) = match parent_session_id {
            None => ("".to_string(), Vec::new()),
            Some(value) if value.trim().is_empty() => (
                " AND (parent_session_id IS NULL OR parent_session_id = '')".to_string(),
                Vec::new(),
            ),
            Some(value) => (
                " AND parent_session_id = ?".to_string(),
                vec![SqlValue::from(value.trim().to_string())],
            ),
        };
        let normalized_status = status
            .map(str::trim)
            .map(str::to_lowercase)
            .unwrap_or_default();
        if work_catalog {
            // The catalogue lists only threads the user opened: channel
            // conversations, model/subagent children and cron traces stay out.
            // The workspace badge counts with the very same predicate, so the
            // number next to a workspace always matches its tree.
            parent_clause.push_str(" AND ");
            parent_clause.push_str(crate::storage::chat_visibility::WORK_THREAD_VISIBLE_SQL);
        } else {
            // Scheduled runs execute in a private thread that carries their
            // trace. It is not a thread the user opened, so no list surface
            // shows it.
            parent_clause.push_str(" AND COALESCE(spawned_by, '') <> 'cron'");
        }
        let (status_clause, status_params) =
            if normalized_status.is_empty() || normalized_status == "all" {
                ("".to_string(), Vec::new())
            } else if normalized_status == "archived" {
                (
                    " AND status = ?".to_string(),
                    vec![SqlValue::from("archived".to_string())],
                )
            } else {
                (
                    " AND (status IS NULL OR status = '' OR status = ?)".to_string(),
                    vec![SqlValue::from("active".to_string())],
                )
            };
        // The archive list is a history surface: the thread the user archived
        // last belongs on top, and archiving stamps `updated_at`. Every other
        // listing stays in creation order, which the thread tree depends on.
        let order = if normalized_status == "archived" {
            " ORDER BY updated_at DESC, created_at DESC, session_id DESC"
        } else {
            " ORDER BY created_at DESC, session_id DESC"
        };
        let mut sql = format!(
            "{} WHERE user_id = ?{agent_clause}{parent_clause}{status_clause}{order}",
            chat_session_select_sql()
        );
        let mut params_list: Vec<SqlValue> = vec![SqlValue::from(cleaned_user.to_string())];
        params_list.extend(agent_params);
        params_list.extend(parent_params);
        params_list.extend(status_params);
        // A page-only read (thread list) skips this entirely; every caller that
        // shows a total keeps the same predicate and therefore the same number.
        let total = if include_total {
            let total_sql = format!(
                "SELECT COUNT(*) FROM chat_sessions WHERE user_id = ?{agent_clause}{parent_clause}{status_clause}"
            );
            Some(
                conn.query_row(&total_sql, params_from_iter(params_list.iter()), |row| {
                    row.get(0)
                })?,
            )
        } else {
            None
        };
        if limit > 0 {
            sql.push_str(" LIMIT ? OFFSET ?");
            params_list.push(SqlValue::from(limit));
            params_list.push(SqlValue::from(offset.max(0)));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(params_list.iter()), map_chat_session_row)?
            .collect::<std::result::Result<Vec<ChatSessionRecord>, _>>()?;
        Ok((rows, total))
    }

    fn list_work_chat_sessions_page_impl(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>> {
        self.list_chat_sessions_filtered_impl(
            user_id, agent_id, None, status, offset, limit, true, false,
        )
        .map(|(rows, _)| rows)
    }

    fn list_chat_sessions_by_workspace_impl(
        &self,
        user_id: &str,
        workspace_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
        include_total: bool,
    ) -> Result<(Vec<ChatSessionRecord>, Option<i64>)> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let cleaned_workspace = workspace_id.trim();
        if cleaned_user.is_empty() {
            return Ok((Vec::new(), include_total.then_some(0)));
        }
        let conn = self.read_connection()?;
        let normalized_status = status
            .map(str::trim)
            .map(str::to_lowercase)
            .unwrap_or_default();
        let (status_clause, status_param) =
            if normalized_status.is_empty() || normalized_status == "all" {
                ("".to_string(), None)
            } else if normalized_status == "archived" {
                (" AND status = ?".to_string(), Some("archived".to_string()))
            } else {
                (
                    " AND (status IS NULL OR status = '' OR status = ?)".to_string(),
                    Some("active".to_string()),
                )
            };
        let workspace_clause = if cleaned_workspace.is_empty() {
            "(workspace_id IS NULL OR workspace_id = '')"
        } else {
            "workspace_id = ?"
        };
        // Scheduled run threads are execution traces, never user threads.
        let workspace_clause = format!("{workspace_clause} AND COALESCE(spawned_by, '') <> 'cron'");
        let mut sql = format!(
            "{} WHERE user_id = ? AND {workspace_clause}{status_clause} ORDER BY last_message_at DESC, session_id DESC",
            chat_session_select_sql()
        );
        let mut params_list: Vec<SqlValue> = Vec::with_capacity(4);
        params_list.push(SqlValue::from(cleaned_user.to_string()));
        if !cleaned_workspace.is_empty() {
            params_list.push(SqlValue::from(cleaned_workspace.to_string()));
        }
        if let Some(status) = &status_param {
            params_list.push(SqlValue::from(status.clone()));
        }
        // A page-only read (desktop workspace tree) skips the count; the
        // counted listing shares this predicate and therefore this number.
        let total = if include_total {
            let count_sql = format!(
                "SELECT COUNT(*) FROM chat_sessions WHERE user_id = ? AND {workspace_clause}{status_clause}"
            );
            Some(
                conn.query_row(&count_sql, params_from_iter(params_list.iter()), |row| {
                    row.get(0)
                })?,
            )
        } else {
            None
        };
        if limit > 0 {
            sql.push_str(" LIMIT ? OFFSET ?");
            params_list.push(SqlValue::from(limit));
            params_list.push(SqlValue::from(offset.max(0)));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(params_list.iter()), map_chat_session_row)?
            .collect::<std::result::Result<Vec<ChatSessionRecord>, _>>()?;
        Ok((rows, total))
    }

    fn list_chat_sessions_by_workspace_page_impl(
        &self,
        user_id: &str,
        workspace_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>> {
        self.list_chat_sessions_by_workspace_impl(
            user_id,
            workspace_id,
            status,
            offset,
            limit,
            false,
        )
        .map(|(rows, _)| rows)
    }

    fn count_chat_sessions_by_workspace_impl(&self, user_id: &str) -> Result<Vec<(String, i64)>> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.read_connection()?;
        // Same visibility predicate as the work catalogue: a workspace badge
        // must never count a child thread, cron trace or channel conversation
        // that the tree cannot show.
        let sql = format!(
            "SELECT workspace_id, COUNT(*) FROM chat_sessions \
             WHERE user_id = ? AND (status IS NULL OR status = '' OR status = 'active') \
             AND workspace_id IS NOT NULL AND workspace_id != '' \
             AND {} \
             GROUP BY workspace_id",
            crate::storage::chat_visibility::WORK_THREAD_VISIBLE_SQL
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([cleaned_user], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut result = Vec::new();
        for row in rows {
            result.push(row?);
        }
        Ok(result)
    }

    fn count_chat_sessions_by_day_impl(
        &self,
        user_id: &str,
        since_at: f64,
    ) -> Result<Vec<(String, i64)>> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() || !since_at.is_finite() || since_at <= 0.0 {
            return Ok(Vec::new());
        }
        let conn = self.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT strftime('%Y-%m-%d', created_at, 'unixepoch', 'localtime'), COUNT(*) \
             FROM chat_sessions \
             WHERE user_id = ? AND created_at >= ? \
             AND (parent_session_id IS NULL OR trim(parent_session_id) = '') \
             GROUP BY 1 ORDER BY 1",
        )?;
        let rows = stmt.query_map(params![cleaned_user, since_at], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut days = Vec::new();
        for row in rows {
            let (day, count) = row?;
            if !day.is_empty() {
                days.push((day, count));
            }
        }
        Ok(days)
    }

    fn reassign_chat_sessions_workspace_impl(
        &self,
        user_id: &str,
        from_workspace: &str,
        to_workspace: &str,
        updated_at: f64,
    ) -> Result<u64> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let cleaned_from = from_workspace.trim();
        let cleaned_to = to_workspace.trim();
        if cleaned_user.is_empty() || cleaned_from.is_empty() || cleaned_to.is_empty() {
            return Ok(0);
        }
        let conn = self.open()?;
        let affected = conn.execute(
            "UPDATE chat_sessions SET workspace_id = ?, updated_at = ? \
             WHERE user_id = ? AND workspace_id = ?",
            params![cleaned_to, updated_at, cleaned_user, cleaned_from],
        )?;
        Ok(affected as u64)
    }

    fn list_chat_session_agent_ids_impl(&self, user_id: &str) -> Result<Vec<String>> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.read_connection()?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT agent_id FROM chat_sessions \
                 WHERE user_id = ? AND (status IS NULL OR status = '' OR status = 'active')",
        )?;
        let rows = stmt.query_map([cleaned_user], |row| row.get::<_, Option<String>>(0))?;
        let mut agent_ids = Vec::new();
        for row in rows {
            let agent_id = row?.unwrap_or_default();
            agent_ids.push(agent_id);
        }
        Ok(agent_ids)
    }

    fn chat_thread_activity_impl(
        &self,
        user_id: &str,
        since: f64,
    ) -> Result<crate::storage::ChatThreadActivity> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() {
            return Ok(Default::default());
        }
        let conn = self.read_connection()?;
        // `max(a,b,c)` with several arguments is SQLite's scalar form, so it
        // stays valid inside the aggregate and reproduces the per-row
        // expression the caller used to evaluate over the whole result set.
        let (total, recent, last_active_at): (i64, i64, f64) = conn.query_row(
            "SELECT COUNT(*), \
                    COALESCE(SUM(CASE WHEN MAX(last_message_at, updated_at, created_at) >= ?2 THEN 1 ELSE 0 END), 0), \
                    COALESCE(MAX(CASE WHEN last_message_at > updated_at THEN last_message_at ELSE updated_at END), 0) \
             FROM chat_sessions \
             WHERE user_id = ?1 AND (status IS NULL OR status = '' OR status = 'active')",
            params![cleaned_user, since],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok(crate::storage::ChatThreadActivity {
            total,
            recent,
            last_active_at,
        })
    }

    fn update_chat_session_title_impl(
        &self,
        user_id: &str,
        session_id: &str,
        title: &str,
        updated_at: f64,
    ) -> Result<()> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return Ok(());
        }
        let conn = self.open()?;
        conn.execute(
            "UPDATE chat_sessions SET title = ?, updated_at = ? WHERE user_id = ? AND session_id = ?",
            params![title, updated_at, cleaned_user, cleaned_session],
        )?;
        Ok(())
    }

    fn touch_chat_session_impl(
        &self,
        user_id: &str,
        session_id: &str,
        updated_at: f64,
        last_message_at: f64,
    ) -> Result<()> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return Ok(());
        }
        let conn = self.open()?;
        conn.execute(
            "UPDATE chat_sessions SET updated_at = ?, last_message_at = ? WHERE user_id = ? AND session_id = ?",
            params![updated_at, last_message_at, cleaned_user, cleaned_session],
        )?;
        Ok(())
    }

    fn delete_chat_session_impl(&self, user_id: &str, session_id: &str) -> Result<i64> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return Ok(0);
        }
        // State and goals have independent durability boundaries. Delete the
        // goal first; a repeated deletion is idempotent if the process stops
        // between the two short transactions.
        self.delete_session_goal_impl(cleaned_user, cleaned_session)?;
        let mut conn = self.open()?;
        let tx = conn.transaction()?;
        let affected = tx.execute(
            "DELETE FROM chat_sessions WHERE user_id = ? AND session_id = ?",
            params![cleaned_user, cleaned_session],
        )?;
        tx.execute(
            "DELETE FROM channel_sessions WHERE user_id = ? AND session_id = ?",
            params![cleaned_user, cleaned_session],
        )?;
        tx.commit()?;
        Ok(affected as i64)
    }
}

fn chat_session_select_sql() -> &'static str {
    "SELECT session_id, user_id, title, status, created_at, updated_at, last_message_at, agent_id, tool_overrides, \
     parent_session_id, parent_message_id, spawn_label, spawned_by, workspace_id FROM chat_sessions"
}

fn map_chat_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatSessionRecord> {
    let tool_overrides: Option<String> = row.get(8)?;
    let status = row
        .get::<_, Option<String>>(3)?
        .unwrap_or_else(|| "active".to_string());
    Ok(ChatSessionRecord {
        session_id: row.get(0)?,
        user_id: row.get(1)?,
        title: row.get(2)?,
        status: if status.trim().is_empty() {
            "active".to_string()
        } else {
            status
        },
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
        last_message_at: row.get(6)?,
        agent_id: row.get(7)?,
        tool_overrides: SqliteStorage::parse_string_list(tool_overrides),
        parent_session_id: row.get(9)?,
        parent_message_id: row.get(10)?,
        spawn_label: row.get(11)?,
        spawned_by: row.get(12)?,
        workspace_id: row.get(13)?,
    })
}

#[cfg(test)]
mod child_directory_tests {
    use crate::storage::sqlite::SqliteStorage;
    use crate::storage::*;
    use chrono::{Local, TimeZone};
    use tempfile::tempdir;

    fn build_storage() -> SqliteStorage {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("chat-session-directory.db");
        let storage = SqliteStorage::new(db_path.to_string_lossy().to_string());
        storage.ensure_initialized().expect("initialize sqlite");
        // Keep the tempdir alive for the whole test by leaking it; the path is
        // already embedded in the storage handle.
        std::mem::forget(dir);
        storage
    }

    fn session(user: &str, id: &str, parent: Option<&str>, updated_at: f64) -> ChatSessionRecord {
        ChatSessionRecord {
            session_id: id.to_string(),
            user_id: user.to_string(),
            title: format!("thread {id}"),
            status: "active".to_string(),
            created_at: updated_at,
            updated_at,
            last_message_at: updated_at,
            agent_id: None,
            workspace_id: None,
            tool_overrides: Vec::new(),
            parent_session_id: parent.map(str::to_string),
            parent_message_id: None,
            spawn_label: parent.map(|_| "subagent".to_string()),
            spawned_by: None,
        }
    }

    #[test]
    fn deleting_channel_thread_removes_only_its_owned_route() {
        let storage = build_storage();
        let user = "fixture-owner";
        for id in ["fixture-deleted", "fixture-retained"] {
            storage
                .upsert_chat_session(&session(user, id, None, 1.0))
                .unwrap();
            storage
                .upsert_channel_session(&ChannelSessionRecord {
                    channel: "fixture-channel".into(),
                    account_id: "fixture-account".into(),
                    peer_kind: "direct".into(),
                    peer_id: id.into(),
                    thread_id: None,
                    session_id: id.into(),
                    agent_id: None,
                    user_id: user.into(),
                    tts_enabled: None,
                    tts_voice: None,
                    metadata: None,
                    last_message_at: 1.0,
                    created_at: 1.0,
                    updated_at: 1.0,
                })
                .unwrap();
        }
        storage
            .delete_chat_session("fixture-other", "fixture-deleted")
            .unwrap();
        assert!(storage
            .get_channel_session(
                "fixture-channel",
                "fixture-account",
                "direct",
                "fixture-deleted",
                None
            )
            .unwrap()
            .is_some());
        storage
            .delete_chat_session(user, "fixture-deleted")
            .unwrap();
        assert!(storage
            .get_channel_session(
                "fixture-channel",
                "fixture-account",
                "direct",
                "fixture-deleted",
                None
            )
            .unwrap()
            .is_none());
        assert!(storage
            .get_channel_session(
                "fixture-channel",
                "fixture-account",
                "direct",
                "fixture-retained",
                None
            )
            .unwrap()
            .is_some());
    }

    /// The workspace badge and the sidebar tree must agree. A subagent child,
    /// a scheduled trace and a channel conversation all keep ordinary active
    /// rows in `chat_sessions`; counting them made a workspace with one visible
    /// thread show "3" next to its name.
    #[test]
    fn workspace_badge_counts_only_threads_the_tree_can_show() {
        let storage = build_storage();
        let user = "badge-user";
        let workspace = Some("ws-fixture".to_string());

        let mut root = session(user, "root-visible", None, 3_000.0);
        root.workspace_id = workspace.clone();
        storage.upsert_chat_session(&root).expect("upsert root");

        let mut child = session(user, "child-model", Some("root-visible"), 3_100.0);
        child.workspace_id = workspace.clone();
        child.spawned_by = Some("model".to_string());
        storage.upsert_chat_session(&child).expect("upsert child");

        let mut cron = session(user, "cron-trace", None, 3_200.0);
        cron.workspace_id = workspace.clone();
        cron.spawned_by = Some("cron".to_string());
        storage
            .upsert_chat_session(&cron)
            .expect("upsert cron trace");

        let mut channel = session(user, "channel-thread", None, 3_300.0);
        channel.workspace_id = workspace.clone();
        storage
            .upsert_chat_session(&channel)
            .expect("upsert channel row");
        storage
            .upsert_channel_session(&ChannelSessionRecord {
                channel: "fixture-channel".into(),
                account_id: "fixture-account".into(),
                peer_kind: "direct".into(),
                peer_id: "fixture-peer".into(),
                thread_id: None,
                session_id: "channel-thread".into(),
                agent_id: None,
                user_id: user.into(),
                tts_enabled: None,
                tts_voice: None,
                metadata: None,
                last_message_at: 3_300.0,
                created_at: 3_300.0,
                updated_at: 3_300.0,
            })
            .expect("upsert channel binding");

        let (listed, total) = storage
            .list_work_chat_sessions(user, None, Some("active"), 0, 100)
            .expect("work catalogue");
        assert_eq!(listed.len(), 1, "the tree lists the user's own thread");
        assert_eq!(total, 1);

        let counts: std::collections::HashMap<String, i64> = storage
            .count_chat_sessions_by_workspace(user)
            .expect("workspace counts")
            .into_iter()
            .collect();
        assert_eq!(
            counts.get("ws-fixture").copied(),
            Some(1),
            "the badge must count exactly what the tree shows"
        );
    }

    /// Directory load gate: a 24-thread catalog pages with correct totals and
    /// child counts stay per-parent.
    #[test]
    fn directory_pages_twenty_four_threads_and_counts_children() {
        let storage = build_storage();
        let user = "catalog-user";
        for index in 0..20 {
            let record = session(
                user,
                &format!("root-{index:02}"),
                None,
                1_000.0 + index as f64,
            );
            storage.upsert_chat_session(&record).expect("upsert root");
        }
        for index in 0..3 {
            let record = session(user, &format!("child-a-{index}"), Some("root-00"), 2_000.0);
            storage
                .upsert_chat_session(&record)
                .expect("upsert child a");
        }
        let record = session(user, "child-b-0", Some("root-01"), 2_100.0);
        storage
            .upsert_chat_session(&record)
            .expect("upsert child b");

        let (page, total) = storage
            .list_chat_sessions(user, None, None, 0, 10)
            .expect("first page");
        assert_eq!(total, 24);
        assert_eq!(page.len(), 10);

        let mut seen = std::collections::HashSet::new();
        let mut offset = 0;
        while let Some((page, _)) = storage
            .list_chat_sessions(user, None, None, offset, 10)
            .ok()
            .filter(|(page, _)| !page.is_empty())
        {
            for record in &page {
                assert!(seen.insert(record.session_id.clone()));
            }
            offset += page.len() as i64;
        }
        assert_eq!(seen.len(), 24);

        let parents: Vec<String> = vec!["root-00".into(), "root-01".into(), "root-02".into()];
        let counts = storage
            .count_child_chat_sessions(user, &parents)
            .expect("child counts");
        let mut counts = counts
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(counts.remove("root-00"), Some(3));
        assert_eq!(counts.remove("root-01"), Some(1));
        // Parents without children simply have no row, per the trait contract.
        assert_eq!(counts.remove("root-02"), None);

        let (children, child_total) = storage
            .list_chat_sessions(user, None, Some("root-00"), 0, 100)
            .expect("children page");
        assert_eq!(child_total, 3);
        assert_eq!(children.len(), 3);

        // Another user's threads never leak across scopes.
        let (other, other_total) = storage
            .list_chat_sessions("someone-else", None, None, 0, 100)
            .expect("other user page");
        assert_eq!(other_total, 0);
        assert!(other.is_empty());
    }

    #[test]
    fn thread_starts_bucket_by_local_calendar_day() {
        let storage = build_storage();
        let day = |offset: i64| -> (f64, String) {
            let naive = (Local::now().date_naive() - chrono::Duration::days(offset))
                .and_hms_opt(9, 0, 0)
                .expect("local day");
            let at = Local
                .from_local_datetime(&naive)
                .single()
                .expect("unambiguous local day");
            (at.timestamp() as f64, naive.format("%Y-%m-%d").to_string())
        };
        let (today_at, today_key) = day(0);
        let (yesterday_at, yesterday_key) = day(1);
        let (long_ago_at, _) = day(400);

        for (id, parent, created_at) in [
            ("root-today-1", None, today_at),
            ("root-today-2", None, today_at),
            ("child-today", Some("root-today-1"), today_at),
            ("root-yesterday", None, yesterday_at),
            ("root-long-ago", None, long_ago_at),
        ] {
            storage
                .upsert_chat_session(&session("u-activity", id, parent, created_at))
                .expect("upsert session");
        }
        storage
            .upsert_chat_session(&session("u-other", "other-today", None, today_at))
            .expect("upsert other user");

        let (since_at, _) = day(30);
        assert_eq!(
            storage
                .count_chat_sessions_by_day("u-activity", since_at)
                .expect("daily buckets"),
            vec![(yesterday_key, 1_i64), (today_key, 2_i64)]
        );

        // A blank scope or an unset window never scans the table.
        assert!(storage
            .count_chat_sessions_by_day("  ", since_at)
            .expect("blank user")
            .is_empty());
        assert!(storage
            .count_chat_sessions_by_day("u-activity", 0.0)
            .expect("unset window")
            .is_empty());
    }

    #[test]
    fn archived_listing_orders_by_archive_time() {
        let storage = build_storage();
        let user = "u-archive-order";
        // Older thread archived last: it belongs on top of the archive list.
        let mut archived_late = session(user, "archived-late", None, 10.0);
        archived_late.status = "archived".to_string();
        archived_late.updated_at = 900.0;
        storage.upsert_chat_session(&archived_late).expect("late");
        // Newer thread archived first.
        let mut archived_early = session(user, "archived-early", None, 800.0);
        archived_early.status = "archived".to_string();
        archived_early.updated_at = 100.0;
        storage.upsert_chat_session(&archived_early).expect("early");
        // Active threads never mix into the archive listing and keep the
        // creation order the tree relies on.
        storage
            .upsert_chat_session(&session(user, "active-new", None, 700.0))
            .expect("active");

        let (rows, total) = storage
            .list_chat_sessions_by_status(user, None, None, Some("archived"), 0, 10)
            .expect("archived page");
        assert_eq!(total, 2);
        let ids: Vec<&str> = rows.iter().map(|row| row.session_id.as_str()).collect();
        assert_eq!(ids, vec!["archived-late", "archived-early"]);

        let (active, _) = storage
            .list_chat_sessions_by_status(user, None, None, Some("active"), 0, 10)
            .expect("active page");
        assert_eq!(active[0].session_id, "active-new");
    }

    /// The desktop catalogue renders one bounded page and never a total, so a
    /// page-only read must return exactly the rows its counted sibling returns
    /// for the same scope, filter, offset and limit — in both the whole-catalog
    /// and the per-workspace branches. Every counted caller keeps its accurate
    /// total even when the page is smaller.
    #[test]
    fn page_reads_match_counted_listings_with_and_without_workspace() {
        let storage = build_storage();
        let user = "page-user";
        let workspace_a = "ws-page-a";
        let workspace_b = "ws-page-b";

        let mut records = Vec::new();
        for (id, at) in [
            ("a1", 1_000.0),
            ("a2", 1_100.0),
            ("a3", 1_200.0),
            ("a4", 1_300.0),
            ("a5", 1_400.0),
        ] {
            let mut record = session(user, id, None, at);
            record.workspace_id = Some(workspace_a.to_string());
            records.push(record);
        }
        let mut b1 = session(user, "b1", None, 1_600.0);
        b1.workspace_id = Some(workspace_b.to_string());
        records.push(b1);
        let mut b2 = session(user, "b2-archived", None, 1_650.0);
        b2.status = "archived".to_string();
        b2.workspace_id = Some(workspace_b.to_string());
        records.push(b2);

        // Rows the work catalogue hides but the workspace read still owns:
        // cron traces are excluded from both, while model children and channel
        // conversations keep the existing workspace-listing semantics.
        let mut cron = session(user, "a-cron", None, 1_450.0);
        cron.workspace_id = Some(workspace_a.to_string());
        cron.spawned_by = Some("cron".to_string());
        records.push(cron);
        let mut child = session(user, "a-child", Some("a1"), 1_500.0);
        child.workspace_id = Some(workspace_a.to_string());
        child.spawned_by = Some("model".to_string());
        records.push(child);
        let mut channel = session(user, "a-channel", None, 1_550.0);
        channel.workspace_id = Some(workspace_a.to_string());
        records.push(channel);
        // Another user's thread in the same workspace must never leak.
        let mut foreign = session("other-user", "foreign", None, 1_700.0);
        foreign.workspace_id = Some(workspace_a.to_string());
        records.push(foreign);

        for record in &records {
            storage.upsert_chat_session(record).expect("upsert session");
        }
        storage
            .upsert_channel_session(&ChannelSessionRecord {
                channel: "fixture-channel".into(),
                account_id: "fixture-account".into(),
                peer_kind: "direct".into(),
                peer_id: "fixture-peer".into(),
                thread_id: None,
                session_id: "a-channel".into(),
                agent_id: None,
                user_id: user.into(),
                tts_enabled: None,
                tts_voice: None,
                metadata: None,
                last_message_at: 1_550.0,
                created_at: 1_550.0,
                updated_at: 1_550.0,
            })
            .expect("upsert channel binding");

        let ids = |rows: &[ChatSessionRecord]| -> Vec<String> {
            rows.iter().map(|row| row.session_id.clone()).collect()
        };

        // No workspace: the work catalogue's visibility predicate and creation
        // order, with the page cut applied while the total stays catalogue-wide.
        let (counted, total) = storage
            .list_work_chat_sessions(user, None, Some("active"), 0, 2)
            .expect("counted catalogue");
        let page = storage
            .list_work_chat_sessions_page(user, None, Some("active"), 0, 2)
            .expect("page-only catalogue");
        assert_eq!(total, 6, "the counted catalogue keeps its exact total");
        assert_eq!(page.len(), 2, "the page respects the limit");
        assert_eq!(ids(&page), ids(&counted));
        assert_eq!(ids(&page), vec!["b1", "a5"]);

        let (counted_tail, _) = storage
            .list_work_chat_sessions(user, None, Some("active"), 4, 2)
            .expect("counted tail");
        let page_tail = storage
            .list_work_chat_sessions_page(user, None, Some("active"), 4, 2)
            .expect("page-only tail");
        assert_eq!(ids(&page_tail), ids(&counted_tail));
        assert_eq!(ids(&page_tail), vec!["a2", "a1"]);
        let full_page = storage
            .list_work_chat_sessions_page(user, None, Some("active"), 0, 100)
            .expect("full page-only catalogue");
        assert_eq!(full_page.len(), 6);
        for hidden in ["a-cron", "a-child", "a-channel", "b2-archived", "foreign"] {
            assert!(
                !ids(&full_page).contains(&hidden.to_string()),
                "page-only catalogue leaked {hidden}"
            );
        }

        // One workspace: same rows and order as its counted sibling.
        let (counted_ws, ws_total) = storage
            .list_chat_sessions_by_workspace(user, workspace_a, Some("active"), 0, 100)
            .expect("counted workspace");
        let page_ws = storage
            .list_chat_sessions_by_workspace_page(user, workspace_a, Some("active"), 0, 100)
            .expect("page-only workspace");
        assert_eq!(ws_total as usize, counted_ws.len());
        assert_eq!(ids(&page_ws), ids(&counted_ws));
        assert!(ids(&page_ws).contains(&"a-child".to_string()));
        assert!(!ids(&page_ws).contains(&"a-cron".to_string()));
        assert!(!ids(&page_ws).contains(&"foreign".to_string()));

        let (counted_ws_tail, _) = storage
            .list_chat_sessions_by_workspace(user, workspace_a, Some("active"), 2, 3)
            .expect("counted workspace tail");
        let page_ws_tail = storage
            .list_chat_sessions_by_workspace_page(user, workspace_a, Some("active"), 2, 3)
            .expect("page-only workspace tail");
        assert_eq!(ids(&page_ws_tail), ids(&counted_ws_tail));

        // Status filtering and the counted archive total stay intact.
        let (archived, archived_total) = storage
            .list_chat_sessions_by_workspace(user, workspace_b, Some("archived"), 0, 10)
            .expect("counted archive");
        let archived_page = storage
            .list_chat_sessions_by_workspace_page(user, workspace_b, Some("archived"), 0, 10)
            .expect("page-only archive");
        assert_eq!(archived_total, 1);
        assert_eq!(ids(&archived_page), ids(&archived));
        assert_eq!(ids(&archived_page), vec!["b2-archived"]);
    }
}
