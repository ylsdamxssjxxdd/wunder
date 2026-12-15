use super::PostgresStorage;
use crate::storage::{ChatSessionRecord, StorageLifecycle};
use anyhow::Result;
use std::collections::HashMap;
use tokio_postgres::types::ToSql;

pub(super) trait PostgresChatSessionStorage {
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

impl PostgresChatSessionStorage for PostgresStorage {
    fn list_chat_session_titles_impl(
        &self,
        session_owners: &[(String, String)],
    ) -> Result<HashMap<String, String>> {
        if session_owners.is_empty() {
            return Ok(HashMap::new());
        }
        self.ensure_initialized()?;
        let mut connection = self.conn()?;
        let mut result = HashMap::new();
        for chunk in session_owners.chunks(256) {
            let users = chunk
                .iter()
                .map(|(user, _)| user.as_str())
                .collect::<Vec<_>>();
            let sessions = chunk
                .iter()
                .map(|(_, session)| session.as_str())
                .collect::<Vec<_>>();
            for row in connection.query(
                "SELECT catalog.session_id,catalog.title FROM chat_sessions catalog \
                 JOIN unnest($1::text[],$2::text[]) requested(user_id,session_id) \
                 ON catalog.user_id=requested.user_id AND catalog.session_id=requested.session_id",
                &[&users, &sessions],
            )? {
                result.insert(row.get(0), row.get(1));
            }
        }
        Ok(result)
    }

    fn get_chat_session_owner_impl(&self, session_id: &str) -> Result<Option<String>> {
        self.ensure_initialized()?;
        Ok(self
            .conn()?
            .query_opt(
                "SELECT user_id FROM chat_sessions WHERE session_id = $1",
                &[&session_id.trim()],
            )?
            .map(|row| row.get(0)))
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
        let mut conn = self.conn()?;
        let mut result = Vec::new();
        for chunk in session_ids.chunks(100) {
            let rows = conn.query(
                "SELECT session_id FROM chat_sessions WHERE user_id = $1 AND session_id = ANY($2) AND (status IS NULL OR status = '' OR status = 'active')",
                &[&user_id, &chunk],
            )?;
            result.extend(rows.iter().map(|row| row.get::<_, String>(0)));
        }
        Ok(result)
    }

    fn upsert_chat_session_impl(&self, record: &ChatSessionRecord) -> Result<()> {
        self.ensure_initialized()?;
        let mut conn = self.conn()?;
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
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             ON CONFLICT(session_id) DO UPDATE SET user_id = EXCLUDED.user_id, title = EXCLUDED.title, status = EXCLUDED.status, \
             created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at, last_message_at = EXCLUDED.last_message_at, \
             agent_id = EXCLUDED.agent_id, workspace_id = EXCLUDED.workspace_id, tool_overrides = EXCLUDED.tool_overrides, parent_session_id = EXCLUDED.parent_session_id, \
             parent_message_id = EXCLUDED.parent_message_id, spawn_label = EXCLUDED.spawn_label, spawned_by = EXCLUDED.spawned_by",
            &[
                &record.session_id,
                &record.user_id,
                &record.title,
                &status,
                &record.created_at,
                &record.updated_at,
                &record.last_message_at,
                &record.agent_id,
                &record.workspace_id,
                &tool_overrides,
                &record.parent_session_id,
                &record.parent_message_id,
                &record.spawn_label,
                &record.spawned_by,
            ],
        )?;
        Ok(())
    }

    fn insert_chat_session_if_absent_impl(&self, record: &ChatSessionRecord) -> Result<bool> {
        self.ensure_initialized()?;
        let mut conn = self.conn()?;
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
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             ON CONFLICT(session_id) DO NOTHING",
            &[
                &record.session_id,
                &record.user_id,
                &record.title,
                &status,
                &record.created_at,
                &record.updated_at,
                &record.last_message_at,
                &record.agent_id,
                &record.workspace_id,
                &tool_overrides,
                &record.parent_session_id,
                &record.parent_message_id,
                &record.spawn_label,
                &record.spawned_by,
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
        let mut conn = self.conn()?;
        let row = conn.query_opt(
            &format!(
                "{} WHERE user_id = $1 AND session_id = $2",
                chat_session_select_sql()
            ),
            &[&cleaned_user, &cleaned_session],
        )?;
        Ok(row.map(|row| map_chat_session_row(&row)))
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
        let mut conn = self.conn()?;
        let mut conditions: Vec<String> = Vec::new();
        let mut params: Vec<Box<dyn ToSql + Sync>> = Vec::new();
        params.push(Box::new(cleaned_user.to_string()));
        conditions.push(format!("user_id = ${}", params.len()));
        params.push(Box::new(cleaned_parent.to_string()));
        conditions.push(format!("parent_session_id = ${}", params.len()));
        // The subagent dock never shows threads created through thread control.
        // Filtering here, before LIMIT, keeps a page from coming back empty (and
        // `more` from turning false) while matching rows still exist. The
        // predicate mirrors `should_include_parent_subagent_runtime_item`:
        // NULL/empty/case/whitespace-tolerant, and cron traces stay out too.
        conditions.push("LOWER(TRIM(COALESCE(spawned_by, ''))) <> 'thread_control'".to_string());
        conditions.push("COALESCE(spawned_by, '') <> 'cron'".to_string());
        let normalized_status = status
            .map(str::trim)
            .map(str::to_lowercase)
            .unwrap_or_default();
        if normalized_status == "archived" {
            params.push(Box::new("archived".to_string()));
            conditions.push(format!("status = ${}", params.len()));
        } else if !(normalized_status.is_empty() || normalized_status == "all") {
            params.push(Box::new("active".to_string()));
            conditions.push(format!(
                "(status IS NULL OR status = '' OR status = ${})",
                params.len()
            ));
        }
        params.push(Box::new(limit));
        let limit_index = params.len();
        params.push(Box::new(offset.max(0)));
        let offset_index = params.len();
        let sql = format!(
            "{} WHERE {} ORDER BY created_at DESC, session_id DESC LIMIT ${limit_index} OFFSET ${offset_index}",
            chat_session_select_sql(),
            conditions.join(" AND ")
        );
        let params_ref: Vec<&(dyn ToSql + Sync)> =
            params.iter().map(|value| value.as_ref()).collect();
        let rows = conn.query(&sql, &params_ref)?;
        Ok(rows.iter().map(map_chat_session_row).collect())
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
        let mut conn = self.conn()?;
        let mut params: Vec<Box<dyn ToSql + Sync>> = Vec::with_capacity(parents.len() + 1);
        params.push(Box::new(cleaned_user.to_string()));
        let mut placeholders = Vec::with_capacity(parents.len());
        for parent in &parents {
            params.push(Box::new(parent.clone()));
            placeholders.push(format!("${}", params.len()));
        }
        let sql = format!(
            "SELECT parent_session_id, COUNT(*) FROM chat_sessions \
             WHERE user_id = $1 AND parent_session_id IN ({}) AND COALESCE(spawned_by, '') <> 'cron' GROUP BY parent_session_id",
            placeholders.join(", ")
        );
        let params_ref: Vec<&(dyn ToSql + Sync)> =
            params.iter().map(|value| value.as_ref()).collect();
        let rows = conn.query(&sql, &params_ref)?;
        Ok(rows
            .iter()
            .map(|row| (row.get::<_, String>(0), row.get::<_, i64>(1)))
            .collect())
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
        let mut conn = self.conn()?;
        let mut conditions = Vec::new();
        let mut params: Vec<Box<dyn ToSql + Sync>> = Vec::new();
        params.push(Box::new(cleaned_user.to_string()));
        conditions.push(format!("user_id = ${}", params.len()));

        let agent_id = agent_id.map(|value| value.trim());
        match agent_id {
            None => {}
            Some("") => {
                conditions.push("(agent_id IS NULL OR agent_id = '')".to_string());
            }
            Some(value) => {
                params.push(Box::new(value.to_string()));
                conditions.push(format!("agent_id = ${}", params.len()));
            }
        }

        match parent_session_id {
            None => {}
            Some(value) if value.trim().is_empty() => {
                conditions
                    .push("(parent_session_id IS NULL OR parent_session_id = '')".to_string());
            }
            Some(value) => {
                params.push(Box::new(value.trim().to_string()));
                conditions.push(format!("parent_session_id = ${}", params.len()));
            }
        }

        let normalized_status = status
            .map(str::trim)
            .map(str::to_lowercase)
            .unwrap_or_default();
        if !(normalized_status.is_empty() || normalized_status == "all") {
            if normalized_status == "archived" {
                params.push(Box::new("archived".to_string()));
                conditions.push(format!("status = ${}", params.len()));
            } else {
                params.push(Box::new("active".to_string()));
                conditions.push(format!(
                    "(status IS NULL OR status = '' OR status = ${})",
                    params.len()
                ));
            }
        }

        if work_catalog {
            // The catalogue lists only threads the user opened: channel
            // conversations, model/subagent children and cron traces stay out.
            // The workspace badge counts with the very same predicate, so the
            // number next to a workspace always matches its tree.
            conditions.push(crate::storage::chat_visibility::WORK_THREAD_VISIBLE_SQL.to_string());
        } else {
            // Scheduled run threads are execution traces, never user threads.
            conditions.push("COALESCE(spawned_by, '') <> 'cron'".to_string());
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        // A page-only read (thread list) skips this entirely; every caller that
        // shows a total keeps the same predicate and therefore the same number.
        let total = if include_total {
            let count_sql = format!("SELECT COUNT(*) FROM chat_sessions{where_clause}");
            let params_ref: Vec<&(dyn ToSql + Sync)> =
                params.iter().map(|value| value.as_ref()).collect();
            Some(conn.query_one(&count_sql, &params_ref)?.get(0))
        } else {
            None
        };

        // The archive list is a history surface: the thread the user archived
        // last belongs on top, and archiving stamps `updated_at`. Every other
        // listing stays in creation order, which the thread tree depends on.
        let order = if normalized_status == "archived" {
            " ORDER BY updated_at DESC, created_at DESC, session_id DESC"
        } else {
            " ORDER BY created_at DESC, session_id DESC"
        };
        let mut sql = format!("{}{where_clause}{order}", chat_session_select_sql());
        let mut list_params: Vec<Box<dyn ToSql + Sync>> = params;
        if limit > 0 {
            list_params.push(Box::new(limit));
            list_params.push(Box::new(offset.max(0)));
            sql.push_str(&format!(
                " LIMIT ${} OFFSET ${}",
                list_params.len() - 1,
                list_params.len()
            ));
        }
        let list_ref: Vec<&(dyn ToSql + Sync)> =
            list_params.iter().map(|value| value.as_ref()).collect();
        let rows = conn.query(&sql, &list_ref)?;
        let mut output = Vec::new();
        for row in rows {
            output.push(map_chat_session_row(&row));
        }
        Ok((output, total))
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
        let mut conn = self.conn()?;
        let mut params: Vec<Box<dyn ToSql + Sync>> = Vec::new();
        params.push(Box::new(cleaned_user.to_string()));
        let mut conditions = vec!["user_id = $1".to_string()];
        if cleaned_workspace.is_empty() {
            conditions.push("(workspace_id IS NULL OR workspace_id = '')".to_string());
        } else {
            params.push(Box::new(cleaned_workspace.to_string()));
            conditions.push(format!("workspace_id = ${}", params.len()));
        }
        let normalized_status = status
            .map(str::trim)
            .map(str::to_lowercase)
            .unwrap_or_default();
        if !(normalized_status.is_empty() || normalized_status == "all") {
            if normalized_status == "archived" {
                params.push(Box::new("archived".to_string()));
            } else {
                params.push(Box::new("active".to_string()));
            }
            let index = params.len();
            if normalized_status == "archived" {
                conditions.push(format!("status = ${index}"));
            } else {
                conditions.push(format!(
                    "(status IS NULL OR status = '' OR status = ${index})"
                ));
            }
        }
        let where_clause = format!(
            " WHERE {} AND COALESCE(spawned_by, '') <> 'cron'",
            conditions.join(" AND ")
        );
        // A page-only read (desktop workspace tree) skips the count; the
        // counted listing shares this predicate and therefore this number.
        let total = if include_total {
            let count_sql = format!("SELECT COUNT(*) FROM chat_sessions{where_clause}");
            let params_ref: Vec<&(dyn ToSql + Sync)> =
                params.iter().map(|value| value.as_ref()).collect();
            Some(conn.query_one(&count_sql, &params_ref)?.get(0))
        } else {
            None
        };
        let mut sql = format!(
            "{}{where_clause} ORDER BY last_message_at DESC, session_id DESC",
            chat_session_select_sql()
        );
        let mut list_params = params;
        if limit > 0 {
            list_params.push(Box::new(limit));
            list_params.push(Box::new(offset.max(0)));
            sql.push_str(&format!(
                " LIMIT ${} OFFSET ${}",
                list_params.len() - 1,
                list_params.len()
            ));
        }
        let list_ref: Vec<&(dyn ToSql + Sync)> =
            list_params.iter().map(|value| value.as_ref()).collect();
        let rows = conn.query(&sql, &list_ref)?;
        let output = rows.iter().map(map_chat_session_row).collect();
        Ok((output, total))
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
        let mut conn = self.conn()?;
        // Same visibility predicate as the work catalogue: a workspace badge
        // must never count a child thread, cron trace or channel conversation
        // that the tree cannot show.
        let sql = format!(
            "SELECT workspace_id, COUNT(*) FROM chat_sessions \
             WHERE user_id = $1 AND (status IS NULL OR status = '' OR status = 'active') \
             AND workspace_id IS NOT NULL AND workspace_id != '' \
             AND {} \
             GROUP BY workspace_id",
            crate::storage::chat_visibility::WORK_THREAD_VISIBLE_SQL
        );
        let rows = conn.query(&sql, &[&cleaned_user])?;
        Ok(rows
            .iter()
            .map(|row| (row.get::<_, String>(0), row.get::<_, i64>(1)))
            .collect())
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
        let calendar = super::activity::ActivityCalendar::new(since_at)?;
        if calendar.starts.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.conn()?;
        let rows = conn.query(
            "SELECT width_bucket(created_at::float8, $3::float8[]), COUNT(*) FROM chat_sessions \
             WHERE user_id = $1 AND created_at >= $2 AND created_at < $4 \
             AND TRIM(COALESCE(parent_session_id, '')) = '' \
             GROUP BY 1 ORDER BY 1",
            &[&cleaned_user, &since_at, &calendar.starts, &calendar.end],
        )?;
        Ok(rows
            .iter()
            .filter_map(|row| Some((calendar.label(row.get(0))?, row.get::<_, i64>(1))))
            .collect())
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
        let mut conn = self.conn()?;
        let affected = conn.execute(
            "UPDATE chat_sessions SET workspace_id = $1, updated_at = $2 \
             WHERE user_id = $3 AND workspace_id = $4",
            &[&cleaned_to, &updated_at, &cleaned_user, &cleaned_from],
        )?;
        Ok(affected)
    }

    fn list_chat_session_agent_ids_impl(&self, user_id: &str) -> Result<Vec<String>> {
        self.ensure_initialized()?;
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.conn()?;
        let rows = conn.query(
            "SELECT DISTINCT agent_id FROM chat_sessions \
             WHERE user_id = $1 AND (status IS NULL OR status = '' OR status = 'active')",
            &[&cleaned_user],
        )?;
        let mut agent_ids = Vec::new();
        for row in rows {
            let agent_id: Option<String> = row.get(0);
            agent_ids.push(agent_id.unwrap_or_default());
        }
        Ok(agent_ids)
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
        let mut conn = self.conn()?;
        conn.execute(
            "UPDATE chat_sessions SET title = $1, updated_at = $2 WHERE user_id = $3 AND session_id = $4",
            &[&title, &updated_at, &cleaned_user, &cleaned_session],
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
        let mut conn = self.conn()?;
        conn.execute(
            "UPDATE chat_sessions SET updated_at = $1, last_message_at = $2 WHERE user_id = $3 AND session_id = $4",
            &[&updated_at, &last_message_at, &cleaned_user, &cleaned_session],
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
        let mut conn = self.conn()?;
        let mut tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM session_goals WHERE user_id = $1 AND session_id = $2",
            &[&cleaned_user, &cleaned_session],
        )?;
        let affected = tx.execute(
            "DELETE FROM chat_sessions WHERE user_id = $1 AND session_id = $2",
            &[&cleaned_user, &cleaned_session],
        )?;
        tx.execute(
            "DELETE FROM channel_sessions WHERE user_id = $1 AND session_id = $2",
            &[&cleaned_user, &cleaned_session],
        )?;
        tx.commit()?;
        Ok(affected as i64)
    }
}

fn chat_session_select_sql() -> &'static str {
    "SELECT session_id, user_id, title, status, created_at, updated_at, last_message_at, agent_id, tool_overrides, \
     parent_session_id, parent_message_id, spawn_label, spawned_by, workspace_id FROM chat_sessions"
}

fn map_chat_session_row(row: &tokio_postgres::Row) -> ChatSessionRecord {
    ChatSessionRecord {
        session_id: row.get(0),
        user_id: row.get(1),
        title: row.get(2),
        status: {
            let status: Option<String> = row.get(3);
            let normalized = status.unwrap_or_else(|| "active".to_string());
            if normalized.trim().is_empty() {
                "active".to_string()
            } else {
                normalized
            }
        },
        created_at: row.get(4),
        updated_at: row.get(5),
        last_message_at: row.get(6),
        agent_id: row.get(7),
        tool_overrides: PostgresStorage::parse_string_list(row.get(8)),
        parent_session_id: row.get(9),
        parent_message_id: row.get(10),
        spawn_label: row.get(11),
        spawned_by: row.get(12),
        workspace_id: row.get(13),
    }
}
