//! Synchronous application facade over the canonical rollout projection.
//!
//! The application APIs keep their transport DTOs, but never own a second
//! history database. Reads are bounded SQLite snapshots; mutations enter the
//! same ThreadStore writer used by the executor.
use super::thread_history_body::{ItemBodyReader, ItemBodyRef, ITEM_BODY_COLUMNS};
use super::{
    thread_history::*, thread_store::LocalThreadStore, MetaStore, ThreadLogStore, ThreadTurnTail,
};
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{collections::HashMap, future::Future, time::Duration};
use wunder_core::{storage_backend::ThreadSnapshotWindow, thread_store::*, thread_view::*};

pub(crate) const VISIBLE: &str = "visible=1";

/// Extract the bounded question text from a stored user_message preview.
fn first_user_question_text(raw: &str) -> Option<String> {
    let item: Value = serde_json::from_str(raw).ok()?;
    let wrapped = item.get("item_id").is_some() && item.get("payload").is_some();
    let body = item.get("payload").filter(|_| wrapped).unwrap_or(&item);
    let text = wunder_core::thread_view::message_content_text(&body["content"])?;
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(2048).collect())
}

pub(crate) struct CanonicalThreadLog<'a> {
    threads: &'a LocalThreadStore,
    metadata: &'a dyn MetaStore,
}

/// One consistent read snapshot over the projection. The connection already
/// carries its lineage temporary views, and the lineage bounds are kept here
/// so a bounded read can continue into the canonical rollout when the active
/// window was trimmed.
pub(crate) struct HistorySnapshot {
    conn: Connection,
    root: std::path::PathBuf,
    rollout: Option<String>,
    segments: Vec<HistorySegment>,
}

impl std::ops::Deref for HistorySnapshot {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.conn
    }
}

/// A bounded item page plus the durable "more remains" signal, so callers no
/// longer infer continuation from a second index query.
#[derive(Debug, Default)]
struct ItemPage {
    items: Vec<Value>,
    more: bool,
}

pub(crate) fn wait<T: Send>(future: impl Future<Output = T> + Send) -> Result<T> {
    let runtime = super::runtime::runtime()?;
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            Ok(tokio::task::block_in_place(|| runtime.block_on(future)))
        }
        Ok(_) => std::thread::scope(|scope| {
            scope
                .spawn(|| runtime.block_on(future))
                .join()
                .map_err(|_| anyhow!("canonical storage worker failed"))
        }),
        Err(_) => Ok(runtime.block_on(future)),
    }
}

impl<'a> CanonicalThreadLog<'a> {
    pub(crate) fn new(threads: &'a LocalThreadStore, metadata: &'a dyn MetaStore) -> Self {
        Self { threads, metadata }
    }
    fn admissions(&self) -> Result<super::thread_admission::TurnAdmissions> {
        self.threads.admission_store()
    }
    fn execution_head(
        conn: &Connection,
        session: &str,
        seq: i64,
    ) -> Result<Option<ThreadExecutionHead>> {
        let active: Option<String> = conn.query_row(
            "SELECT turn_id FROM queue.canonical_turn_admissions WHERE thread_id=?1 AND status IN ('running','waiting_input','waiting_approval') ORDER BY user_round DESC,created_at_ms DESC LIMIT 1",
            [session], |row| row.get(0),
        ).optional()?;
        let turn = if let Some(id) = active {
            Self::turn(conn, session, &id)?
        } else {
            Self::turns(conn, session, None, None, 1)?.pop()
        };
        let Some(turn) = turn else { return Ok(None) };
        let root = turn["root_turn_id"]
            .as_str()
            .or_else(|| turn["turn_id"].as_str())
            .unwrap_or("");
        let id: String = conn.query_row(
            "SELECT turn_id FROM queue.canonical_turn_admissions WHERE thread_id=?1 AND root_turn_id=?2 ORDER BY created_at_ms DESC,rowid DESC LIMIT 1",
            params![session, root], |row| row.get(0),
        )?;
        let current = Self::turn(conn, session, &id)?.unwrap_or(turn);
        let status = current["status"].as_str().unwrap_or("").to_owned();
        Ok(Some(ThreadExecutionHead {
            active_turn_id: if super::thread_view_projection::is_running(&status) != 0 {
                id.clone()
            } else {
                String::new()
            },
            status_turn_id: id,
            runtime_status: status,
            epoch: 1,
            view_seq: seq,
        }))
    }
    fn check(&self, user: &str, session: &str) -> Result<()> {
        self.admissions()?.check_owner(user, session)
    }
    fn connection(&self, session: Option<&str>) -> Result<HistorySnapshot> {
        self.connection_for(session, None)
    }
    fn connection_for(&self, session: Option<&str>, user: Option<&str>) -> Result<HistorySnapshot> {
        let root = self.threads.root();
        let conn = Connection::open_with_flags(
            root.join("thread_history_1.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(2))?;
        super::thread_history::prepare_item_view(&conn)?;
        conn.execute(
            "ATTACH DATABASE ?1 AS state",
            [root.join("state_1.sqlite").to_string_lossy().as_ref()],
        )?;
        conn.execute(
            "ATTACH DATABASE ?1 AS queue",
            [root.join("queue_1.sqlite").to_string_lossy().as_ref()],
        )?;
        if let (Some(session), Some(user)) = (session, user) {
            let owner: Option<String> = conn
                .query_row(
                    "SELECT user_id FROM queue.canonical_thread_owners WHERE thread_id=?1",
                    [session],
                    |row| row.get(0),
                )
                .optional()?;
            if user.trim().is_empty()
                || session.trim().is_empty()
                || owner.as_deref().is_some_and(|owner| owner != user)
                || (owner.is_none() && Self::rollout(&conn, session)?.is_some())
            {
                bail!("thread owner mismatch or missing");
            }
        }
        let mut prepared_segments = None;
        if let Some(session) = session {
            if Self::rollout(&conn, session)?.is_some() {
                let deleting: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM state.canonical_thread_deletions WHERE thread_id=?1)",
                    [session], |row| row.get(0),
                )?;
                if deleting {
                    bail!("thread deletion is pending; retry deletion to finish reclamation");
                }
                let thread = ThreadId::new(session)?;
                let pending: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM state.canonical_pending_queue_reverts WHERE thread_id=?1)
                     OR EXISTS(SELECT 1 FROM queue.canonical_thread_owners WHERE thread_id=?1 AND mutation_pending IS NOT NULL)",
                    [session], |row| row.get(0),
                )?;
                if pending {
                    wait(self.threads.ensure_history(&thread))??;
                    prepared_segments =
                        Some(super::thread_store::resolve_lineage(&conn, root, &thread)?);
                } else {
                    let segments = super::thread_store::resolve_lineage(&conn, root, &thread)?;
                    wait(
                        self.threads
                            .ensure_history_segments(&thread, segments.clone()),
                    )??;
                    prepared_segments = Some(segments);
                }
            }
        }
        conn.execute_batch("BEGIN")?;
        let mut pinned = None;
        let mut scoped = Vec::new();
        if let Some(session) = session {
            if let Some(current) = Self::rollout(&conn, session)? {
                let segments = prepared_segments
                    .ok_or_else(|| anyhow!("history_changed: retry this history snapshot"))?;
                if segments.last().map(|s| s.rollout_id.as_str()) != Some(current.as_str()) {
                    bail!("history_changed: retry this history snapshot");
                }
                let segments = segments
                    .into_iter()
                    .map(|s| HistorySegment {
                        rollout_id: s.rollout_id.to_string(),
                        start_ordinal: s.start_ordinal,
                        end_ordinal: s.end.map(|e| e.end_ordinal_exclusive),
                    })
                    .collect::<Vec<_>>();
                ThreadHistoryStore::apply_scope(&conn, &current, &segments)?;
                scoped = segments;
                pinned = Some(current);
            }
        }
        Ok(HistorySnapshot {
            conn,
            root: root.to_path_buf(),
            rollout: pinned,
            segments: scoped,
        })
    }
    fn rollout(conn: &Connection, session: &str) -> Result<Option<String>> {
        Ok(conn
            .query_row(
                "SELECT rollout_id FROM state.canonical_threads WHERE thread_id=?1",
                [session],
                |r| r.get(0),
            )
            .optional()?)
    }
    fn position(conn: &Connection, rollout: Option<&str>) -> Result<i64> {
        Ok(conn.query_row("SELECT next_rollout_ordinal FROM thread_history_projection_state WHERE rollout_id=?1", [rollout], |r| r.get(0)).optional()?.unwrap_or(0))
    }
    fn item(raw: String, ordinal: i64, session: &str, internal: bool) -> Result<Value> {
        let item: CanonicalItem = serde_json::from_str(&raw)?;
        let wrapped = item
            .payload
            .get("item_id")
            .and_then(Value::as_str)
            .is_some()
            && item.payload.get("payload").is_some();
        let mut payload = item
            .payload
            .get("payload")
            .filter(|v| wrapped && v.is_object())
            .cloned()
            .unwrap_or(item.payload.clone());
        if !payload.is_object() {
            payload = json!({"content":payload});
        }
        let kind = item
            .payload
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(
                serde_json::to_value(item.kind)?
                    .as_str()
                    .unwrap_or("configuration")
                    .to_owned(),
            );
        let visibility = item
            .payload
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or("user");
        if !internal {
            if let Some(map) = payload.as_object_mut() {
                map.remove("model_content");
                map.remove("config_overrides");
            }
        }
        if let Some(output) = item.display_output {
            payload["display_output"] = json!(output);
        }
        if item.display_output_truncated {
            payload["display_output_truncated"] = json!(true);
        }
        let status = item
            .payload
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("completed");
        Ok(
            json!({"session_id":session,"turn_id":item.turn_id,"root_turn_id":item.root_turn_id.as_ref().unwrap_or(&item.turn_id),
            "item_id":item.item_id,"item_index":ordinal,"created_seq":ordinal+1,"revision":1,"kind":kind,
            "status":status,"visibility":visibility,"payload":payload,"created_time":item.created_at_ms as f64/1000.0,
            "updated_time":item.created_at_ms as f64/1000.0}),
        )
    }
    fn items(
        snapshot: &HistorySnapshot,
        session: &str,
        turn: Option<&str>,
        before: Option<i64>,
        after: Option<i64>,
        limit: i64,
        internal: bool,
        messages: bool,
    ) -> Result<Vec<Value>> {
        Ok(Self::item_page(
            snapshot, session, turn, before, after, limit, internal, messages, false,
        )?
        .items)
    }
    /// Ordinal bounds of every turn sharing a root. The bounds keep a bounded
    /// re-read inside the owned turn instead of walking the rollout.
    fn turn_ordinal_range(conn: &Connection, rollout: &str, root: &str) -> Result<(i64, i64)> {
        Ok(conn.query_row(
            "SELECT COALESCE(MIN(COALESCE(start_ordinal,end_ordinal,0)),0),
                    COALESCE(MAX(COALESCE(end_ordinal,updated_at_ordinal)),0)
             FROM thread_turns
             WHERE rollout_id=?1 AND COALESCE(root_turn_id,turn_id)=?2",
            params![rollout, root],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }
    /// The active window only keeps its newest rows; anything below this
    /// ordinal must be re-read from the canonical rollout.
    fn window_floor(conn: &Connection, rollout: &str) -> Result<i64> {
        Ok(conn.query_row(
            "SELECT COALESCE(MIN(rollout_ordinal),0) FROM thread_items WHERE rollout_id=?1",
            [rollout],
            |row| row.get(0),
        )?)
    }
    /// Fetch a referenced item from the active window with its verified body
    /// locator, hydrating the bounded full body and falling back to the stored
    /// card-grade preview when the source is unreadable or unusually large.
    fn window_item(
        snapshot: &HistorySnapshot,
        rollout: &str,
        id: &str,
    ) -> Result<Option<(String, i64, ItemBodyRef)>> {
        Ok(snapshot
            .query_row(
                &format!(
                    "SELECT preview_json,rollout_ordinal,{ITEM_BODY_COLUMNS}
                     FROM thread_items WHERE rollout_id=?1 AND item_id=?2"
                ),
                params![rollout, id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        ItemBodyRef::from_row(row, 2)?,
                    ))
                },
            )
            .optional()?)
    }
    fn hydrate(
        bodies: &mut ItemBodyReader,
        reference: &ItemBodyRef,
        ordinal: i64,
        id: &str,
        preview: String,
    ) -> Result<String> {
        if reference.item_bytes <= 4 * 1024 * 1024 {
            match bodies.read(reference, u64::try_from(ordinal)?, id) {
                Ok(raw) => Ok(serde_json::to_string(&raw)?),
                Err(_) => Ok(preview),
            }
        } else {
            Ok(preview)
        }
    }
    fn cache_scanned(
        loaded: &mut HashMap<String, (String, i64)>,
        items: Vec<ThreadHistoryItem>,
    ) -> Result<()> {
        for item in items {
            let ordinal = i64::try_from(item.rollout_ordinal)?;
            let raw = serde_json::to_string(&item.item_json)?;
            // Chat cards display bounded bodies; keep an oversized canonical
            // item at its card-grade preview like the window path does.
            let raw = if raw.len() > 4 * 1024 * 1024 {
                serde_json::to_string(&item_preview(&item.item_json))?
            } else {
                raw
            };
            loaded.entry(item.item_id).or_insert((raw, ordinal));
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn item_page(
        snapshot: &HistorySnapshot,
        session: &str,
        turn: Option<&str>,
        before: Option<i64>,
        after: Option<i64>,
        limit: i64,
        internal: bool,
        messages: bool,
        summary: bool,
    ) -> Result<ItemPage> {
        let Some(rollout) = snapshot.rollout.as_deref() else {
            return Ok(ItemPage::default());
        };
        let limit = usize::try_from(limit.clamp(1, 20_001))?;
        let (low, high) = match turn {
            Some(root) => Self::turn_ordinal_range(snapshot, rollout, root)?,
            None => (0, i64::MAX),
        };
        let floor = Self::window_floor(snapshot, rollout)?;
        // A trimmed turn is re-read from its own projected start record, an
        // exact line boundary that always sits at the top of the requested
        // range. Sparse anchors can be thousands of records away, which made
        // ranges between two anchors unreachable within one bounded scan.
        let start_hint = match turn {
            Some(root) => turn_scan_hint(snapshot, rollout, root)?,
            None => None,
        };
        let accept = |item: &ThreadHistoryItem| -> bool {
            turn.map_or(true, |root| {
                item.root_turn_id.as_deref().or(item.turn_id.as_deref()) == Some(root)
            }) && (internal || item_is_visible(&item.item_json))
                && (!messages
                    || if internal {
                        message_context(&item.item_json, &item.item_type)
                    } else {
                        matches!(
                            item.item_type.as_str(),
                            "user_message" | "assistant_message" | "agent_message"
                        )
                    })
        };
        let desc = after.is_none();
        let mut output = ItemPage::default();
        let window_before = before;
        let mut window_after = after;
        // Ascending paging starting below the trimmed window: the canonical
        // rollout owns that range until the window begins, and mixing it into
        // the window query would silently skip every earlier item.
        if let (false, Some(after)) = (desc, after) {
            if after < floor {
                let ceiling = floor.min(high.saturating_add(1));
                let scanned = scan_lineage(
                    &snapshot.root,
                    snapshot,
                    &snapshot.segments,
                    rollout,
                    ScanDirection::Newer,
                    Some(after),
                    Some(low),
                    Some(ceiling),
                    limit,
                    start_hint,
                    &accept,
                )?;
                output.items = Self::project_scanned(scanned.items, session, internal, summary)?;
                output.more = scanned.more;
                window_after = Some(ceiling.saturating_sub(1));
                if output.items.len() >= limit {
                    // The page is filled entirely from the canonical range;
                    // newer window items, if any, belong to the next page.
                    output.more = true;
                    return Ok(output);
                }
            }
        }
        let order = if desc { "DESC" } else { "ASC" };
        let root = if turn.is_some() {
            "AND COALESCE(root_turn_id,turn_id)=?2"
        } else {
            "AND ?2 IS NULL"
        };
        let message_filter = if !messages {
            String::new()
        } else if internal {
            "AND message_context=1".to_owned()
        } else {
            "AND item_type IN ('user_message','assistant_message','agent_message')".to_owned()
        };
        let sql=format!("SELECT preview_json,rollout_ordinal,item_id,{ITEM_BODY_COLUMNS} FROM thread_items WHERE rollout_id=?1 {root} AND (?3 IS NULL OR rollout_ordinal<?3) AND (?4 IS NULL OR rollout_ordinal>?4) {} {message_filter} ORDER BY rollout_ordinal {order} LIMIT ?5",
            if internal {String::new()}else{format!("AND {VISIBLE}")});
        let mut bodies = ItemBodyReader::for_connection(snapshot)?;
        {
            let mut stmt = snapshot.prepare(&sql)?;
            let rows = stmt.query_map(
                params![
                    rollout,
                    turn,
                    window_before,
                    window_after,
                    i64::try_from(limit + 1)?
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        ItemBodyRef::from_row(row, 3)?,
                    ))
                },
            )?;
            let mut bytes = 0usize;
            for row in rows {
                let (preview, ordinal, id, reference) = row?;
                let size = if summary {
                    preview.len()
                } else {
                    reference.item_bytes
                };
                if bytes.saturating_add(size) > 16 * 1024 * 1024 && !output.items.is_empty() {
                    output.more = true;
                    break;
                }
                bytes += size;
                let raw = if summary {
                    preview
                } else {
                    Self::hydrate(&mut bodies, &reference, ordinal, &id, preview)?
                };
                output
                    .items
                    .push(Self::item(raw, ordinal, session, internal)?);
            }
        }
        if output.items.len() > limit {
            output.items.truncate(limit);
            output.more = true;
        }
        // Newest-first paging that ran out inside the window must continue
        // below its trimmed floor, where only the canonical rollout remains.
        // The re-read starts at the owned turn's own upper bound, not the
        // window floor: a turn that sits entirely below the window would
        // otherwise walk every newer turn's records before reaching itself.
        if desc && !output.more && output.items.len() < limit {
            let edge = before
                .map_or(floor, |before| before.min(floor))
                .min(high.saturating_add(1));
            if edge > low {
                let missing = limit - output.items.len();
                let scanned = scan_lineage(
                    &snapshot.root,
                    snapshot,
                    &snapshot.segments,
                    rollout,
                    ScanDirection::Older,
                    Some(edge),
                    Some(low),
                    None,
                    missing,
                    start_hint,
                    &accept,
                )?;
                output.more = scanned.more;
                // The re-read slice is already newest-first, matching this
                // page order, so it appends without another reversal.
                output.items.extend(Self::project_scanned(
                    scanned.items,
                    session,
                    internal,
                    summary,
                )?);
            }
        }
        Ok(output)
    }
    /// Whether one accepted item exists just outside a page edge. The probe
    /// reuses the bounded reader, so an edge that already sits below the
    /// trimmed window still reports the true adjacency.
    fn has_adjacent(
        snapshot: &HistorySnapshot,
        session: &str,
        root: &str,
        edge: i64,
        direction: ScanDirection,
        internal: bool,
    ) -> Result<bool> {
        let probe = match direction {
            ScanDirection::Older => Self::item_page(
                snapshot,
                session,
                Some(root),
                Some(edge),
                None,
                1,
                internal,
                false,
                false,
            )?,
            ScanDirection::Newer => Self::item_page(
                snapshot,
                session,
                Some(root),
                None,
                Some(edge),
                1,
                internal,
                false,
                false,
            )?,
        };
        Ok(probe.more || !probe.items.is_empty())
    }
    fn project_scanned(
        items: Vec<ThreadHistoryItem>,
        session: &str,
        internal: bool,
        summary: bool,
    ) -> Result<Vec<Value>> {
        items
            .into_iter()
            .map(|item| {
                let ordinal = i64::try_from(item.rollout_ordinal)?;
                let raw = if summary {
                    serde_json::to_string(&item_preview(&item.item_json))?
                } else {
                    serde_json::to_string(&item.item_json)?
                };
                Self::item(raw, ordinal, session, internal)
            })
            .collect()
    }
    fn turn(conn: &Connection, session: &str, turn: &str) -> Result<Option<Value>> {
        let row=conn.query_row("SELECT a.root_turn_id,a.user_round,CASE WHEN t.status='aborted' THEN COALESCE(json_extract(t.error_json,'$.status'),a.status,'aborted') WHEN t.status IN ('completed','failed') THEN t.status ELSE a.status END,a.client_message_id,a.created_at_ms,a.updated_at_ms,t.error_json,a.control_json FROM queue.canonical_turn_admissions a LEFT JOIN state.canonical_threads d ON d.thread_id=a.thread_id LEFT JOIN thread_turns t ON t.rollout_id=d.rollout_id AND t.turn_id=a.turn_id WHERE a.thread_id=?1 AND a.turn_id=?2",params![session,turn],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,i64>(4)?,r.get::<_,i64>(5)?,r.get::<_,Option<String>>(6)?,r.get::<_,Option<String>>(7)?))).optional()?;
        row.map(|(root,round,status,client,created,updated,error,control)|->Result<Value>{
            let control:Value=control.as_deref().map(serde_json::from_str).transpose()?.unwrap_or_else(||json!({}));
            Ok(json!({"turn_id":turn,"root_turn_id":root,"user_turn_index":round,"user_round":round,"status":status,"client_message_id":client,"summary":"",
                "payload":error.as_deref().map(serde_json::from_str::<Value>).transpose()?.unwrap_or_else(||json!({})),
                "queued_input":if status=="queued"{control["queued_input"].clone()}else{Value::Null},"stop_reason":control["stop_reason"],
                "trigger_kind":if root==turn{"user"}else{"continuation"},"created_time":created as f64/1000.0,"updated_time":updated as f64/1000.0}))
        }).transpose()
    }
    fn turns(
        conn: &Connection,
        session: &str,
        before: Option<i64>,
        after: Option<i64>,
        limit: i64,
    ) -> Result<Vec<Value>> {
        use super::thread_view_projection as p;
        let order = if after.is_some() { "ASC" } else { "DESC" };
        let mut stmt=conn.prepare(&format!("SELECT turn_id FROM queue.canonical_turn_admissions WHERE thread_id=?1 AND turn_id=root_turn_id AND (?2 IS NULL OR user_round<?2) AND (?3 IS NULL OR user_round>?3) ORDER BY user_round {order} LIMIT ?4"))?;
        let ids = stmt
            .query_map(params![session, before, after, limit.clamp(1, 201)], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut turns = ids
            .into_iter()
            .map(|id| {
                Self::turn(conn, session, &id)?
                    .ok_or_else(|| anyhow!("turn disappeared from snapshot"))
            })
            .collect::<Result<Vec<_>>>()?;
        turns.retain(|turn| !p::is_withdrawn_queue_turn(turn));
        Ok(turns)
    }
    /// The timeline is a bounded timing rail independent of ledger pagination:
    /// the newest 1024 visible items, metadata only, re-sorted ascending. The
    /// row count cap is the byte bound; previews already carry the small timing
    /// scalars verbatim.
    fn fill_trajectory_timeline(
        conn: &Connection,
        rollout: Option<&str>,
        root: Option<&str>,
        page: &mut ThreadViewPage,
    ) -> Result<()> {
        let Some(rollout) = rollout else {
            return Ok(());
        };
        let mut stmt = conn.prepare(
            "SELECT rollout_ordinal, preview_json FROM thread_items \
             WHERE rollout_id=?1 AND (?2 IS NULL OR COALESCE(root_turn_id,turn_id)=?2) \
             AND visible=1 ORDER BY rollout_ordinal DESC LIMIT 1025",
        )?;
        let rows = stmt
            .query_map(params![rollout, root], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        page.timeline_has_more = rows.len() > 1024;
        for (ordinal, preview) in rows.into_iter().take(1024) {
            let preview: Value = serde_json::from_str(&preview)?;
            let wrapped = preview["payload"].get("item_id").is_some()
                && preview["payload"]
                    .get("payload")
                    .is_some_and(Value::is_object);
            let payload = if wrapped {
                &preview["payload"]["payload"]
            } else {
                &preview["payload"]
            };
            let timing = |keys: &[&str]| {
                keys.iter()
                    .find_map(|key| payload.get(*key).and_then(Value::as_f64))
            };
            page.timeline.push(TrajectoryTimelineRow {
                created_seq: ordinal + 1,
                kind: payload
                    .get("kind")
                    .and_then(Value::as_str)
                    .or_else(|| preview.get("kind").and_then(Value::as_str))
                    .unwrap_or("configuration")
                    .to_owned(),
                status: payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed")
                    .to_owned(),
                started_at: timing(&["started_at", "start_time", "created_at"]).unwrap_or(0.0),
                completed_at: timing(&["completed_at", "end_time", "finished_at"]),
            });
        }
        page.timeline.reverse();
        Ok(())
    }

    /// Full-domain ruler data, independent of the ledger window and of the
    /// bounded 1024-row timing rail.  Three bounded reads produce: global
    /// ordinal/time bounds, a fixed 512-bucket histogram, and real user-round
    /// markers.  Every thread size therefore gets the same coordinate system.
    fn fill_trajectory_axis(
        conn: &Connection,
        session: &str,
        rollout: Option<&str>,
        root: Option<&str>,
        page: &mut ThreadViewPage,
    ) -> Result<()> {
        let Some(rollout) = rollout else {
            return Ok(());
        };
        const BUCKETS: i64 = 512;
        let scope =
            "rollout_id=?1 AND (?2 IS NULL OR COALESCE(root_turn_id,turn_id)=?2) AND visible=1";
        let bounds: (Option<i64>, Option<i64>, i64, Option<i64>, Option<i64>) = conn.query_row(
            &format!(
                "SELECT MIN(rollout_ordinal), MAX(rollout_ordinal), COUNT(*), \
                 MIN(created_at_ms), MAX(created_at_ms) FROM thread_items WHERE {scope}"
            ),
            params![rollout, root],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        let (min_ordinal, max_ordinal, total, min_time, max_time) = bounds;
        let Some(min_ordinal) = min_ordinal else {
            return Ok(());
        };
        let max_ordinal = max_ordinal.unwrap_or(min_ordinal);
        let seq_start = min_ordinal + 1;
        let seq_end = max_ordinal + 2;
        let span = (seq_end - seq_start).max(1);
        let bucket_width = (span + BUCKETS - 1) / BUCKETS;
        let time_start = min_time.unwrap_or(0) as f64;
        let time_end = (max_time.unwrap_or(min_time.unwrap_or(0)) as f64).max(time_start + 1.0);

        let mut stmt = conn.prepare(&format!(
            "SELECT CAST((rollout_ordinal - ?3) * {BUCKETS} / ?4 AS INTEGER), COUNT(*), \
             SUM(CASE WHEN item_type IN ('user_message','system_message','context','compaction', \
               'context_message','queue','plan','approval','terminal','note','status','system_prompt') \
               THEN 1 ELSE 0 END), \
             SUM(CASE WHEN item_type IN ('assistant_message','model_call','agent_message','reasoning') \
               THEN 1 ELSE 0 END), \
             SUM(CASE WHEN item_type IN ('tool_call','tool_result','subagent_run','subagent', \
               'subagent_message') THEN 1 ELSE 0 END), \
             SUM(CASE WHEN preview_json LIKE '%\"failed\"%' THEN 1 ELSE 0 END), \
             MIN(created_at_ms), MAX(created_at_ms) \
             FROM thread_items WHERE {scope} GROUP BY 1 ORDER BY 1"
        ))?;
        let rows = stmt.query_map(params![rollout, root, min_ordinal, span], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                r.get::<_, Option<i64>>(7)?.unwrap_or(0),
            ))
        })?;
        page.tiles.clear();
        for row in rows {
            let (bucket, count, input, model, tool, failed, start, end) = row?;
            page.tiles.push(TrajectoryTile {
                bucket,
                count,
                failed,
                running: 0,
                start: start as f64,
                end: end.max(start) as f64,
                input_count: input,
                model_count: model,
                tool_count: tool,
            });
        }
        page.tile_level = 0;

        let mut turns_stmt = conn.prepare(
            "SELECT a.user_round, MIN(i.rollout_ordinal), MIN(i.created_at_ms) \
             FROM queue.canonical_turn_admissions a \
             JOIN thread_items i ON i.rollout_id=?1 AND i.visible=1 \
               AND COALESCE(i.root_turn_id,i.turn_id)=a.turn_id \
               AND (?2 IS NULL OR COALESCE(i.root_turn_id,i.turn_id)=?2) \
             WHERE a.thread_id=?3 AND a.turn_id=a.root_turn_id \
             GROUP BY a.user_round ORDER BY a.user_round LIMIT 4096",
        )?;
        let turn_rows = turns_stmt.query_map(params![rollout, root, session], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })?;
        let mut turns = Vec::new();
        for row in turn_rows {
            let (round, ordinal, time) = row?;
            turns.push(TrajectoryAxisTurn {
                round,
                seq: ordinal.unwrap_or(min_ordinal) + 1,
                time_ms: time.unwrap_or(0) as f64,
            });
        }
        page.axis = ThreadViewAxis {
            seq_start,
            seq_end,
            time_start_ms: time_start,
            time_end_ms: time_end,
            total_events: total,
            bucket_width,
            turns,
            complete: true,
        };
        Ok(())
    }

    fn chat_row(
        &self,
        snapshot: &HistorySnapshot,
        session: &str,
        turn: &Value,
        seq: i64,
    ) -> Result<ChatViewRow> {
        use super::thread_view_projection as p;
        let conn: &Connection = snapshot;
        let root = turn["root_turn_id"].as_str().unwrap_or_default();
        let round = turn["user_turn_index"].as_i64().unwrap_or(0);
        let mut row = p::new_chat(
            root,
            round,
            turn["client_message_id"].as_str().map(str::to_owned),
            turn["status"].as_str().unwrap_or(""),
            turn["created_time"].as_f64().unwrap_or(0.0),
            turn["updated_time"].as_f64().unwrap_or(0.0),
        );
        let latest = conn.query_row("SELECT turn_id FROM queue.canonical_turn_admissions WHERE thread_id=?1 AND root_turn_id=?2 ORDER BY created_at_ms DESC,rowid DESC LIMIT 1",params![session,root],|r|r.get::<_,String>(0)).optional()?;
        let head = latest
            .as_deref()
            .map(|id| Self::turn(conn, session, id))
            .transpose()?
            .flatten();
        let head = head.as_ref().unwrap_or(turn);
        row.status = head["status"].as_str().unwrap_or("").into();
        row.execution_turn_id = head["turn_id"].as_str().unwrap_or(root).into();
        // The executor settles a failure by writing its code and sentence into
        // the turn record. Project both so a restored failed turn can explain
        // itself instead of only reading "执行失败".
        if matches!(row.status.as_str(), "failed" | "rejected") {
            row.assistant.failure = ThreadFailureView::from_payload(&head["payload"]);
        }
        let control:Option<String>=conn.query_row("SELECT control_json FROM queue.canonical_turn_admissions WHERE thread_id=?1 AND turn_id=?2",params![session,row.execution_turn_id],|r|r.get(0)).optional()?.flatten();
        if let Some(control) = control {
            let control: Value = serde_json::from_str(&control)?;
            if row.status == "queued" {
                row.queued_input = control
                    .get("queued_input")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()?;
            }
            row.stop_reason = control["stop_reason"].as_str().map(str::to_owned);
        }
        row.revision = seq;
        // Accepted input remains queue control state until execution starts.
        let pending: Option<String> = conn.query_row("SELECT input_json FROM queue.canonical_turn_admissions WHERE thread_id=?1 AND turn_id=?2", params![session,root],|r|r.get(0)).optional()?.flatten();
        if let Some(pending) = pending {
            let body: Value = serde_json::from_str(&pending)?;
            let text = message_content_text(&body["content"]).unwrap_or_default();
            row.user = p::message(&format!("{root}:user"), &text, 1);
            row.user.body = None;
            if let Some(a) = body["attachments"].as_array() {
                row.user.attachments = p::user_attachments(a);
            }
        }
        let Some(rollout) = snapshot.rollout.clone() else {
            return Ok(row);
        };
        // The owning root's earliest record boundary. Every canonical re-read
        // below starts there, so a trimmed turn never depends on how far away
        // its nearest sparse anchor happens to be.
        let start_hint = turn_scan_hint(conn, &rollout, root)?;
        let summary = super::thread_chat_summary::read(conn, &rollout, root)?;
        // Every referenced display item is resolved once. Items that already
        // left the bounded active window are re-read from the canonical rollout
        // instead of silently rendering an empty message card. Chat cards show
        // bounded full bodies, so the few referenced items per turn are
        // hydrated from their verified canonical body and fall back to the
        // card-grade preview when the source is unreadable or unusually large.
        let mut wanted: Vec<&str> = Vec::new();
        for id in [
            summary.user_item_id.as_deref(),
            summary.assistant_item_id.as_deref(),
            summary.question_panel_item_id.as_deref(),
            summary.plan_item_id.as_deref(),
            summary.reasoning_item_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if !wanted.contains(&id) {
                wanted.push(id);
            }
        }
        let mut loaded: HashMap<String, (String, i64)> = HashMap::new();
        {
            let mut bodies = ItemBodyReader::for_connection(snapshot)?;
            for id in &wanted {
                if let Some((preview, ordinal, reference)) =
                    Self::window_item(snapshot, &rollout, id)?
                {
                    let raw = Self::hydrate(&mut bodies, &reference, ordinal, id, preview)?;
                    loaded.insert((*id).to_owned(), (raw, ordinal));
                }
            }
        }
        if wanted.iter().any(|id| !loaded.contains_key(*id)) {
            let (low, high) = Self::turn_ordinal_range(conn, &rollout, root)?;
            // Anything at or above the window floor still owns an index row, so
            // only the trimmed range below it needs a canonical re-read.
            let edge = Self::window_floor(conn, &rollout)?.min(high.saturating_add(1));
            let accept = |item: &ThreadHistoryItem| -> bool {
                item.root_turn_id.as_deref().or(item.turn_id.as_deref()) == Some(root)
                    && wanted.iter().any(|id| item.item_id == *id)
            };
            if let Some(id) = summary
                .user_item_id
                .as_deref()
                .filter(|id| !loaded.contains_key(*id))
            {
                // User input opens the owned range; probe forward from the turn
                // start so a long turn need not be walked in full for it.
                let scanned = scan_lineage(
                    &snapshot.root,
                    snapshot,
                    &snapshot.segments,
                    &rollout,
                    ScanDirection::Newer,
                    Some(low.saturating_sub(1)),
                    Some(low),
                    Some(edge),
                    1,
                    start_hint,
                    &|item: &ThreadHistoryItem| accept(item) && item.item_id == id,
                )?;
                Self::cache_scanned(&mut loaded, scanned.items)?;
            }
            if wanted.iter().any(|id| !loaded.contains_key(*id)) {
                // Remaining card items (answer tail, plan, panel, reasoning)
                // live at or near the owned turn's upper bound. Walking back
                // from that bound keeps the re-read inside one anchor interval
                // plus the turn itself instead of crossing every newer turn.
                let scanned = scan_lineage(
                    &snapshot.root,
                    snapshot,
                    &snapshot.segments,
                    &rollout,
                    ScanDirection::Older,
                    Some(high.saturating_add(1)),
                    Some(low),
                    None,
                    usize::try_from(ANCHOR_INTERVAL)?,
                    start_hint,
                    &accept,
                )?;
                Self::cache_scanned(&mut loaded, scanned.items)?;
            }
        }
        for (kind, id) in [
            ("user_message", summary.user_item_id.as_deref()),
            ("assistant_message", summary.assistant_item_id.as_deref()),
            ("question_panel", summary.question_panel_item_id.as_deref()),
            ("plan", summary.plan_item_id.as_deref()),
        ] {
            let Some(id) = id else { continue };
            let Some((raw, ordinal)) = loaded.remove(id) else {
                continue;
            };
            let item = Self::item(raw, ordinal, session, false)?;
            let body = &item["payload"];
            if kind == "question_panel" {
                row.assistant.question_panel = p::extract_question_panel(body);
                continue;
            }
            if kind == "plan" {
                row.plan = p::plan(body, item["item_id"].as_str().unwrap_or(""), 1, ordinal + 1);
                continue;
            }
            let text = message_content_text(&body["content"]).unwrap_or_default();
            let mut message = p::message(item["item_id"].as_str().unwrap_or(""), &text, 1);
            if let Some(body_ref) = message.body.as_mut() {
                body_ref.bytes =
                    body["_content_bytes"].as_u64().unwrap_or(text.len() as u64) as usize;
            }
            message.created_seq = ordinal + 1;
            message.durable_seq = seq;
            message.content_offset = body["_content_utf16"]
                .as_u64()
                .unwrap_or(message.content.encode_utf16().count() as u64)
                as usize;
            if kind == "user_message" {
                if let Some(a) = body["attachments"].as_array() {
                    message.attachments = p::user_attachments(a);
                }
                row.user = message;
            } else {
                p::set_reasoning(&mut message, body);
                message.reasoning_offset = body["_reasoning_utf16"]
                    .as_u64()
                    .unwrap_or(message.reasoning_offset as u64)
                    as usize;
                if let Some(vote) = self
                    .metadata
                    .get_meta(&format!("thread_feedback:{session}:{}", message.item_id))?
                {
                    message.feedback = Some(json!({"vote":vote}));
                }
                message.stats = p::finite_stats(body);
                // The preferred location is assistant meta, but a completed
                // tool result can be the only durable owner when the model
                // item was committed before the question-panel hand-off.
                message.question_panel = p::extract_question_panel(body);
                row.assistant = message;
            }
        }
        // A running turn (or a tool-only turn that never produced an answer)
        // owns no summary assistant item, but its newest assistant round
        // already carries the turn stopwatch. Publish only the bounded stats
        // so the process bar can show the elapsed time during the run; the
        // intermediate prose must never become the reply body.
        if summary.assistant_item_id.is_none() {
            let mut latest_assistant = conn
                .query_row(
                    "SELECT preview_json,rollout_ordinal FROM thread_items
                     WHERE rollout_id=?1 AND COALESCE(root_turn_id,turn_id)=?2 AND visible=1
                       AND item_type='assistant_message'
                     ORDER BY rollout_ordinal DESC LIMIT 1",
                    params![rollout, root],
                    |record| Ok((record.get::<_, String>(0)?, record.get::<_, i64>(1)?)),
                )
                .optional()?;
            if latest_assistant.is_none() {
                let (low, high) = Self::turn_ordinal_range(conn, &rollout, root)?;
                let scanned = scan_lineage(
                    &snapshot.root,
                    snapshot,
                    &snapshot.segments,
                    &rollout,
                    ScanDirection::Older,
                    Some(high.saturating_add(1)),
                    Some(low),
                    None,
                    1,
                    start_hint,
                    &|item: &ThreadHistoryItem| {
                        item.root_turn_id.as_deref().or(item.turn_id.as_deref()) == Some(root)
                            && item_is_visible(&item.item_json)
                            && item.item_type == "assistant_message"
                    },
                )?;
                for item in scanned.items {
                    let ordinal = i64::try_from(item.rollout_ordinal)?;
                    latest_assistant = Some((
                        serde_json::to_string(&item_preview(&item.item_json))?,
                        ordinal,
                    ));
                    break;
                }
            }
            if let Some((raw, ordinal)) = latest_assistant {
                let item = Self::item(raw, ordinal, session, false)?;
                row.assistant.stats = p::finite_stats(&item["payload"]);
            }
        }
        // Older/live writers may not be able to revise the already-completed
        // assistant item with meta.panel. Recover the bounded panel directly
        // from the latest visible question-panel tool result so the composer
        // still gets an independent interaction surface after reload.
        if row.assistant.question_panel.is_none() {
            let mut statement = conn.prepare(
                "SELECT preview_json,rollout_ordinal FROM thread_items
                 WHERE rollout_id=?1 AND COALESCE(root_turn_id,turn_id)=?2
                   AND visible=1 AND item_type IN ('tool_call','tool_result','question_panel')
                 ORDER BY rollout_ordinal DESC LIMIT 64",
            )?;
            let rows = statement.query_map(params![rollout, root], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row_value in rows {
                let (raw, ordinal) = row_value?;
                let item = Self::item(raw, ordinal, session, false)?;
                if let Some(panel) = p::extract_question_panel(&item["payload"]) {
                    row.assistant.question_panel = Some(panel);
                    break;
                }
            }
        }
        if row.assistant.question_panel.is_none() {
            // The panel may live below the trimmed window; walk the owners of
            // the owned turn directly in the canonical rollout. A turn that
            // still owns window rows cannot hide a panel from the query above,
            // so the canonical pass only runs for trimmed turns.
            let (low, high) = Self::turn_ordinal_range(conn, &rollout, root)?;
            if low < Self::window_floor(conn, &rollout)? {
                let scanned = scan_lineage(
                    &snapshot.root,
                    snapshot,
                    &snapshot.segments,
                    &rollout,
                    ScanDirection::Older,
                    Some(high.saturating_add(1)),
                    Some(low),
                    None,
                    64,
                    start_hint,
                    &|item: &ThreadHistoryItem| {
                        item.root_turn_id.as_deref().or(item.turn_id.as_deref()) == Some(root)
                            && item_is_visible(&item.item_json)
                            && matches!(
                                item.item_type.as_str(),
                                "tool_call" | "tool_result" | "question_panel"
                            )
                    },
                )?;
                // Newest-first: the latest visible panel wins.
                for item in scanned.items {
                    let ordinal = i64::try_from(item.rollout_ordinal)?;
                    let preview = serde_json::to_string(&item_preview(&item.item_json))?;
                    let projected = Self::item(preview, ordinal, session, false)?;
                    if let Some(panel) = p::extract_question_panel(&projected["payload"]) {
                        row.assistant.question_panel = Some(panel);
                        break;
                    }
                }
            }
        }
        if let Some(id) = summary
            .reasoning_item_id
            .as_ref()
            .filter(|id| **id != row.assistant.item_id)
        {
            // The thinking tail shown in the bubble is longer than the
            // card-grade preview; the verified body is already hydrated above.
            if let Some((raw, _)) = loaded.remove(id) {
                let item: Value = serde_json::from_str(&raw)?;
                let payload = item.get("payload").unwrap_or(&item);
                let body = if payload.get("item_id").is_some() {
                    payload.get("payload").unwrap_or(payload)
                } else {
                    payload
                };
                p::set_reasoning(&mut row.assistant, body);
            }
        }
        row.reasoning_count = summary.reasoning_count;
        row.reasoning_item_id = summary.reasoning_item_id.unwrap_or_default();
        row.workflow_count = summary.workflow_count;
        row.process_count =
            Some((summary.process_count - i64::from(summary.assistant_process_text)).max(0));
        row.workspace_change_seq = summary.workspace_change_seq;
        row.subagents = summary.subagents;
        let mut activity = conn.query_row(
            "SELECT preview_json,rollout_ordinal FROM thread_items WHERE rollout_id=?1
             AND COALESCE(root_turn_id,turn_id)=?2 AND visible=1 ORDER BY rollout_ordinal DESC LIMIT 1",
            params![rollout,root],
            |record| Ok((record.get::<_,String>(0)?,record.get::<_,i64>(1)?)),
        ).optional()?;
        if activity.is_none() {
            // The newest visible item of an early turn lives only in the
            // canonical rollout once the window trimmed it.
            let (low, high) = Self::turn_ordinal_range(conn, &rollout, root)?;
            let scanned = scan_lineage(
                &snapshot.root,
                snapshot,
                &snapshot.segments,
                &rollout,
                ScanDirection::Older,
                Some(high.saturating_add(1)),
                Some(low),
                None,
                1,
                start_hint,
                &|item: &ThreadHistoryItem| {
                    item.root_turn_id.as_deref().or(item.turn_id.as_deref()) == Some(root)
                        && item_is_visible(&item.item_json)
                },
            )?;
            for item in scanned.items {
                let ordinal = i64::try_from(item.rollout_ordinal)?;
                activity = Some((
                    serde_json::to_string(&item_preview(&item.item_json))?,
                    ordinal,
                ));
                break;
            }
        }
        if let Some((raw, ordinal)) = activity {
            p::set_completed_activity(&mut row, &Self::item(raw, ordinal, session, false)?);
        }
        p::settle_question_panel(&mut row);
        Ok(row)
    }
}

impl ThreadLogStore for CanonicalThreadLog<'_> {
    fn thread_view_window(
        &self,
        u: &str,
        s: &str,
        k: &str,
        b: Option<i64>,
        a: Option<i64>,
        root: Option<&str>,
        limit: usize,
    ) -> Result<ThreadViewPage> {
        if b.is_some() && a.is_some() {
            bail!("before and after are mutually exclusive");
        }
        let conn = self.connection_for(Some(s), Some(u))?;
        let rollout = Self::rollout(&conn, s)?;
        let seq = Self::position(&conn, rollout.as_deref())?;
        let latest = conn
            .query_row(
                "SELECT latest_user_round FROM queue.canonical_thread_owners WHERE thread_id=?1",
                [s],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let mut page = ThreadViewPage {
            session_id: s.into(),
            epoch: 1,
            view_seq: seq,
            projection_state: "ready".into(),
            latest_round: latest,
            thread_empty: Some(latest == 0),
            ..Default::default()
        };
        if let Some(head) = Self::execution_head(&conn, s, seq)? {
            page.runtime_status = head.runtime_status;
            page.status_turn_id = head.status_turn_id;
            page.active_turn_id = head.active_turn_id;
        }
        if k == "chat" {
            let limit = limit.clamp(1, CHAT_PAGE_MAX);
            let mut turns = Self::turns(&conn, s, b, a, limit as i64 + 1)?;
            page.has_more = turns.len() > limit;
            turns.truncate(limit);
            for turn in turns {
                page.chat.push(self.chat_row(&conn, s, &turn, seq)?);
            }
            page.chat.sort_by_key(|row| row.user_round);
            page.next_before = page.chat.first().map(|r| r.user_round);
            page.next_after = page.chat.last().map(|r| r.user_round);
            page.has_newer = page.next_after.is_some_and(|n| n < latest);
        } else {
            let limit = limit.clamp(1, TRAJECTORY_PAGE_MAX);
            let items = Self::item_page(&conn, s, root, b, a, limit as i64, false, false, true)?;
            // `item_page` scans newest-first (DESC) without a forward cursor and
            // oldest-first (ASC) with one.  Its `limit + 1` sentinel therefore
            // means "older rows remain" in the first case but "newer rows
            // remain" in the second.  Folding both into `has_more` left
            // `has_newer` permanently false, so a refresh that could not fit
            // every new record in one page never lit the TUI's newer badge and
            // the remaining pages were never fetched.  The Postgres window
            // already computes this edge with an EXISTS query; mirror it here.
            if a.is_some() {
                page.has_newer = items.more;
            } else {
                page.has_more = items.more;
            }
            for item in items.items {
                let payload = &item["payload"];
                // The `/compact` assistant marker is a chat reply, not a model
                // step: its stats cover the whole compaction request and would
                // become a single outsized histogram bar. The compaction event
                // row already describes the same operation.
                if super::thread_view_projection::is_manual_compaction_marker(
                    item["kind"].as_str().unwrap_or(""),
                    payload,
                ) {
                    continue;
                }
                let id = item["item_id"].as_str().unwrap_or("");
                let turn = item["turn_id"].as_str().unwrap_or("");
                let root = item["root_turn_id"].as_str().unwrap_or(turn);
                let round = self
                    .admissions()?
                    .turn(s, turn)?
                    .and_then(|v| v["user_turn_index"].as_i64())
                    .unwrap_or(0);
                page.trajectory
                    .push(super::thread_view_projection::trajectory(
                        payload,
                        id,
                        turn,
                        root,
                        round,
                        item["item_index"].as_i64().unwrap_or(0),
                        item["created_seq"].as_i64().unwrap_or(0),
                        1,
                        item["kind"].as_str().unwrap_or(""),
                        item["status"].as_str().unwrap_or("completed"),
                        item["created_time"].as_f64().unwrap_or(0.0),
                        item["updated_time"].as_f64().unwrap_or(0.0),
                    ));
            }
            page.trajectory.sort_by_key(|r| r.item_index);
            page.next_before = page.trajectory.first().map(|r| r.item_index);
            page.next_after = page.trajectory.last().map(|r| r.item_index);
            Self::fill_trajectory_timeline(&conn, rollout.as_deref(), root, &mut page)?;
            // The full-domain histogram is stable across ledger pages, so it is
            // computed on the initial read (and on a refresh) only.  A failed
            // aggregate must degrade to the local fallback, never break the
            // ledger itself.
            if b.is_none() && a.is_none() {
                if let Err(error) =
                    Self::fill_trajectory_axis(&conn, s, rollout.as_deref(), root, &mut page)
                {
                    tracing::warn!(error = %error, "trajectory axis aggregate read failed");
                }
            }
        }
        Ok(page)
    }
    fn thread_view_page(
        &self,
        u: &str,
        s: &str,
        k: &str,
        b: Option<i64>,
        l: usize,
    ) -> Result<ThreadViewPage> {
        self.thread_view_window(u, s, k, b, None, None, l)
    }
    fn thread_view_trajectory_page(
        &self,
        u: &str,
        s: &str,
        b: Option<i64>,
        r: Option<&str>,
        l: usize,
    ) -> Result<ThreadViewPage> {
        self.thread_view_window(u, s, "trajectory", b, None, r, l)
    }
    fn thread_view_changes(&self, u: &str, s: &str, after: i64) -> Result<ThreadViewChanges> {
        let page = self.thread_view_page(u, s, "chat", None, CHAT_PAGE_MAX)?;
        Ok(ThreadViewChanges {
            runtime_status: page.runtime_status,
            status_turn_id: page.status_turn_id,
            active_turn_id: page.active_turn_id,
            epoch: page.epoch,
            view_seq: page.view_seq,
            reset_required: after > page.view_seq,
            // Control state can change without adding a history record.
            // Callers invoke this only on a committed edge notification.
            rows: page.chat,
        })
    }
    fn thread_body_page(
        &self,
        u: &str,
        s: &str,
        id: &str,
        revision: i64,
        cursor: i64,
    ) -> Result<ThreadBodyPage> {
        // Completed canonical items are immutable.  The transport still
        // carries a revision for clients that cache body pages, but there is
        // no mutable body version to invalidate here.  Accept any nonnegative
        // compatibility cursor and return the canonical revision below.
        if revision < 0 {
            bail!("invalid body revision");
        }
        let (item_id, field) = id
            .rsplit_once('|')
            .ok_or_else(|| anyhow!("invalid body identity"))?;
        let item = self
            .get_thread_item(u, s, item_id, false)?
            .ok_or_else(|| anyhow!("item not found"))?;
        // The stored payload only points at the tool schema (`schema_ref`);
        // resolve it once here, on the lazy read, so the detail view can show
        // the contract without every row repeating kilobytes of JSON Schema.
        let mut payload = item["payload"].clone();
        crate::storage::thread_view_projection::attach_tool_schema(&mut payload);
        let body = &payload;
        let text = if field == "detail" {
            serde_json::to_string_pretty(body)?
        } else if field == "reasoning" {
            body.get("reasoning")
                .or_else(|| body.get("reasoning_content"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        } else if field == "content" {
            message_content_text(&body["content"]).unwrap_or_default()
        } else {
            bail!("unknown body field");
        };
        let mut start = usize::try_from(cursor).map_err(|_| anyhow!("invalid body cursor"))?;
        if start > text.len() || !text.is_char_boundary(start) {
            bail!("invalid body cursor");
        }
        let mut chunks = Vec::with_capacity(8);
        for _ in 0..8 {
            if start == text.len() {
                break;
            }
            let mut end = (start + BODY_CHUNK_BYTES).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            chunks.push(text[start..end].to_owned());
            start = end;
        }
        Ok(ThreadBodyPage {
            body_id: id.into(),
            revision: 1,
            chunks,
            next_cursor: (start < text.len()).then_some(start as i64),
            has_more: start < text.len(),
        })
    }
    fn thread_view_search(&self, u: &str, s: &str, q: &str) -> Result<ThreadSearchPage> {
        self.check(u, s)?;
        let conn = self.connection(Some(s))?;
        let Some(rollout) = Self::rollout(&conn, s)? else {
            return Ok(ThreadSearchPage::default());
        };
        if q.trim().is_empty() {
            return Ok(ThreadSearchPage::default());
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(300);
        let mut stmt=conn.prepare(&format!("SELECT item_id,rollout_ordinal,{ITEM_BODY_COLUMNS} FROM thread_items WHERE rollout_id=?1 AND {VISIBLE} ORDER BY rollout_ordinal DESC LIMIT 8193"))?;
        let mut rows = stmt.query([rollout])?;
        let mut bodies = ItemBodyReader::for_connection(&conn)?;
        let mut hits = Vec::new();
        let mut bytes = 0usize;
        let mut scanned = 0usize;
        let mut more = false;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let ordinal: i64 = row.get(1)?;
            let reference = ItemBodyRef::from_row(row, 2)?;
            if scanned >= 8192
                || bytes.saturating_add(reference.item_bytes) > 64 * 1024 * 1024
                || std::time::Instant::now() > deadline
            {
                more = true;
                break;
            }
            scanned += 1;
            bytes += reference.item_bytes;
            let raw = bodies.read(&reference, u64::try_from(ordinal)?, &id)?;
            let item = Self::item(serde_json::to_string(&raw)?, ordinal, s, false)?;
            let content = message_content_text(&item["payload"]["content"]).unwrap_or_default();
            if content.contains(q) {
                hits.push(ThreadSearchHit {
                    body: BodyRef {
                        body_id: format!("{id}|content"),
                        revision: 1,
                        bytes: content.len(),
                    },
                    item_id: id,
                    cursor: ordinal,
                    snippet: preview(&content, 256),
                });
                if hits.len() > 20 {
                    more = true;
                    break;
                }
            }
        }
        hits.truncate(20);
        Ok(ThreadSearchPage {
            hits,
            has_more: more,
        })
    }
    fn rebuild_thread_view_page(&self, u: &str, s: &str, _a: i64) -> Result<(i64, bool)> {
        self.check(u, s)?;
        let outcome = wait(self.threads.recover(&ThreadId::new(s)?))??;
        Ok((
            outcome.persisted_through.end_ordinal_exclusive as i64,
            outcome.projection_pending,
        ))
    }
    fn pending_thread_view_rebuilds(&self) -> Result<Vec<(String, String, i64)>> {
        Ok(vec![])
    }
    fn load_subagent_context(&self, u: &str, s: &str, turns: i64) -> Result<Vec<Value>> {
        self.check(u, s)?;
        let conn = self.connection(Some(s))?;
        let Some(rollout) = Self::rollout(&conn, s)? else {
            return Ok(vec![]);
        };
        // A user round can contain several model actions. Select the newest
        // root turns first, then retain bounded completed visible messages
        // from those turns, keeping the quoted context faithful to the thread.
        let roots = conn
            .prepare(
                "SELECT root_turn_id FROM queue.canonical_turn_admissions
                 WHERE thread_id=?1 AND turn_id=root_turn_id
                 ORDER BY user_round DESC, created_at_ms DESC, rowid DESC
                 LIMIT ?2",
            )?
            .query_map(params![s, turns.clamp(1, 16)], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if roots.is_empty() {
            return Ok(vec![]);
        }
        let mut messages = Vec::new();
        let mut statement = conn.prepare(
            "SELECT preview_json FROM thread_items
             WHERE rollout_id=?1
               AND COALESCE(root_turn_id, turn_id) IN (SELECT value FROM json_each(?2))
               AND visible=1
               AND item_type IN ('user_message', 'assistant_message', 'agent_message')
             ORDER BY rollout_ordinal DESC
             LIMIT 257",
        )?;
        let roots = serde_json::to_string(&roots)?;
        let rows = statement.query_map(params![rollout, roots], |row| row.get::<_, String>(0))?;
        for raw in rows {
            let item = Self::item(raw?, 0, s, false)?;
            let mut body = item["payload"].clone();
            body["turn_id"] = item["turn_id"].clone();
            body["root_turn_id"] = item["root_turn_id"].clone();
            body["kind"] = item["kind"].clone();
            if body["role"].is_null() {
                body["role"] = json!(if item["kind"] == "user_message" {
                    "user"
                } else {
                    "assistant"
                });
            }
            if let Some(content) = body["content"].as_str() {
                let truncated = body["_content_bytes"]
                    .as_u64()
                    .is_some_and(|bytes| bytes > content.len() as u64);
                let content = preview(content, 8192);
                if truncated {
                    body["truncated"] = json!(true);
                }
                body["content"] = json!(content);
            }
            messages.push(body);
        }
        messages.reverse();
        Ok(messages)
    }
    fn fork_thread_log(&self, u: &str, s: &str, t: &str, round: i64) -> Result<()> {
        self.check(u, s)?;
        self.check(u, t)?;
        let turn = self
            .admissions()?
            .find_turn(s, round)?
            .ok_or_else(|| anyhow!("source round not found"))?;
        wait(self.threads.fork_through_turn(
            &ThreadId::new(s)?,
            &ThreadId::new(t)?,
            &TurnId::new(turn)?,
        ))??;
        Ok(())
    }
    fn load_thread_context_items(
        &self,
        u: &str,
        s: &str,
        limit: i64,
        internal: bool,
    ) -> Result<Vec<Value>> {
        self.check(u, s)?;
        // This is durable completed-item history for transcript, export and
        // legacy callers.  It must never be substituted with model context:
        // a Compacted record deliberately expands to its replacement context
        // there and would hide the persisted compaction summary/item metadata.
        // `internal` only controls whether completed hidden items may appear.
        let conn = self.connection(Some(s))?;
        let mut items = Self::items(
            &conn,
            s,
            None,
            None,
            None,
            if limit <= 0 { 500 } else { limit },
            internal,
            true,
        )?;
        items.reverse();
        items
            .into_iter()
            .map(|item| {
                let mut body = item["payload"].clone();
                for key in [
                    "item_id",
                    "turn_id",
                    "root_turn_id",
                    "kind",
                    "status",
                    "created_seq",
                    "created_time",
                    "revision",
                ] {
                    body[key] = item[key].clone();
                }
                if body["role"].is_null() {
                    body["role"] = json!(match item["kind"].as_str() {
                        Some("user_message") => "user",
                        Some("assistant_message" | "agent_message") => "assistant",
                        // 工具结果记录的规范 kind 是 `tool_call`（`event_type` 才是
                        // `tool_result`）；压缩摘要行是 `system_message`。
                        Some("tool_result" | "tool_call") => "tool",
                        Some("system_message") => "system",
                        _ => bail!("completed chat item has no message role"),
                    });
                }
                Ok(body)
            })
            .collect()
    }
    fn load_thread_execution_context(
        &self,
        u: &str,
        s: &str,
        turn: &str,
        limit: i64,
    ) -> Result<Vec<Value>> {
        self.check(u, s)?;
        let id = ThreadId::new(s)?;
        let exclude = if turn.is_empty() {
            None
        } else {
            Some(TurnId::new(turn)?)
        };
        let mut messages = match wait(self.threads.model_messages(&id, exclude.as_ref()))? {
            Ok(m) => m,
            Err(ThreadStoreError::NotFound { .. }) => vec![],
            Err(e) => return Err(e.into()),
        };
        if limit > 0 && messages.len() > limit as usize {
            messages.drain(..messages.len() - limit as usize);
        }
        Ok(messages)
    }
    fn latest_compaction_checkpoint(
        &self,
        u: &str,
        s: &str,
    ) -> Result<Option<LatestCompactionCheckpoint>> {
        self.check(u, s)?;
        match wait(
            self.threads
                .latest_compaction_checkpoint(&ThreadId::new(s)?),
        )? {
            Ok(checkpoint) => Ok(checkpoint),
            // A thread without a rollout has no committed checkpoint.
            Err(ThreadStoreError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
    fn list_thread_visible_messages(
        &self,
        u: &str,
        s: &str,
        b: Option<i64>,
        l: i64,
    ) -> Result<Vec<Value>> {
        self.check(u, s)?;
        let conn = self.connection(Some(s))?;
        Self::items(&conn, s, None, b.map(|n| n - 1), None, l, false, true)?
            .into_iter()
            .map(|item| {
                let mut body = item["payload"].clone();
                for key in [
                    "item_id",
                    "turn_id",
                    "kind",
                    "status",
                    "created_seq",
                    "created_time",
                    "revision",
                ] {
                    body[key] = item[key].clone();
                }
                if body["role"].is_null() {
                    body["role"] = json!(if item["kind"] == "user_message" {
                        "user"
                    } else {
                        "assistant"
                    });
                }
                Ok(body)
            })
            .collect()
    }
    fn find_thread_turn_id(&self, u: &str, s: &str, round: i64) -> Result<Option<String>> {
        self.check(u, s)?;
        self.admissions()?.find_turn(s, round)
    }
    fn accept_thread_turn(&self, u: &str, s: &str, input: &Value) -> Result<Value> {
        self.admissions()?.accept(u, s, input)
    }
    fn update_thread_turn(
        &self,
        u: &str,
        s: &str,
        t: &str,
        status: &str,
        _summary: &str,
        payload: &Value,
    ) -> Result<bool> {
        self.check(u, s)?;
        let admissions = self.admissions()?;
        let previous = admissions
            .turn(s, t)?
            .ok_or_else(|| anyhow!("turn not found"))?;
        if !super::thread_admission::can_settle_inquiry(&previous, payload) {
            return Ok(false);
        }
        if !super::thread_admission::TurnAdmissions::can_transition(
            previous["status"].as_str().unwrap_or(""),
            status,
        ) {
            return Ok(false);
        }
        let terminal = matches!(
            status,
            "completed" | "failed" | "cancelled" | "interrupted" | "rejected"
        );
        let conn = self.connection(Some(s))?;
        let exists = Self::rollout(&conn, s)?.is_some();
        drop(conn);
        if terminal && exists {
            wait(self.threads.materialize_turn(
                u,
                &ThreadId::new(s)?,
                &TurnId::new(t)?,
                "",
                false,
            ))??;
            let now = chrono::Utc::now().timestamp_millis();
            let event = if status == "completed" {
                CanonicalEvent::TurnCompleted {
                    turn_id: TurnId::new(t)?,
                    completed_at_ms: now,
                }
            } else {
                CanonicalEvent::TurnAborted {
                    turn_id: TurnId::new(t)?,
                    aborted_at_ms: now,
                    error: Some(json!({"status":status,"details":payload})),
                }
            };
            wait(
                self.threads
                    .append_canonical(&ThreadId::new(s)?, vec![CanonicalRecord::Event(event)]),
            )??;
        }
        admissions.update_with_control(s, t, status, terminal && exists, payload)
    }
    fn list_thread_turn_ids_by_status(
        &self,
        u: &str,
        s: &str,
        status: &str,
        l: usize,
    ) -> Result<Vec<String>> {
        self.check(u, s)?;
        self.admissions()?.ids_by_status(s, status, l)
    }
    fn append_thread_item(&self, u: &str, p: &Value) -> Result<()> {
        self.commit_thread_item(u, p).map(|_| ())
    }
    fn commit_thread_item(&self, u: &str, p: &Value) -> Result<Option<Value>> {
        let s = p["session_id"]
            .as_str()
            .ok_or_else(|| anyhow!("missing thread"))?;
        self.check(u, s)?;
        if p["status"]
            .as_str()
            .is_some_and(|s| !matches!(s, "completed" | "failed" | "cancelled"))
        {
            return Ok(None);
        }
        let snapshot = self.connection(Some(s))?;
        if Self::rollout(&snapshot, s)?.is_none() {
            bail!("thread instructions must be frozen before appending history");
        }
        let thread = ThreadId::new(s)?;
        let turn = TurnId::new(
            p["turn_id"]
                .as_str()
                .ok_or_else(|| anyhow!("missing turn"))?,
        )?;
        wait(self.threads.begin_turn(u, &thread, &turn, ""))??;
        let id = ItemId::new(
            p["item_id"]
                .as_str()
                .ok_or_else(|| anyhow!("missing item"))?,
        )?;
        if wait(self.threads.read_item(&thread, &id))?.is_ok() {
            return Ok(None);
        }
        let kind = match p["kind"].as_str().unwrap_or("") {
            "user_message" => CanonicalItemKind::UserMessage,
            "assistant_message" => CanonicalItemKind::AssistantMessage,
            "tool_call" => CanonicalItemKind::ToolCall,
            "tool_message" | "tool_result" => CanonicalItemKind::ToolResult,
            "plan" => CanonicalItemKind::Plan,
            _ => CanonicalItemKind::Configuration,
        };
        let root = self
            .admissions()?
            .turn(s, turn.as_str())?
            .and_then(|v| v["root_turn_id"].as_str().map(str::to_owned))
            .map(TurnId::new)
            .transpose()?;
        let outcome = wait(self.threads.append_canonical(
            &thread,
            vec![CanonicalRecord::Event(CanonicalEvent::ItemCompleted(
                CanonicalItem {
                    item_id: id.clone(),
                    turn_id: turn.clone(),
                    root_turn_id: root,
                    created_at_ms: chrono::Utc::now().timestamp_millis(),
                    kind,
                    payload: p.clone(),
                    display_output: None,
                    display_output_truncated: false,
                },
            ))],
        ))??;
        Ok(Some(
            json!({"change_type":"item_upsert","turn_id":turn,"item_id":id,"revision":1,"cursor":outcome.persisted_through.end_ordinal_exclusive}),
        ))
    }
    fn list_thread_turns(&self, u: &str, s: &str, b: Option<i64>, l: i64) -> Result<Vec<Value>> {
        self.check(u, s)?;
        let snapshot = self.connection(Some(s))?;
        Self::turns(&snapshot, s, b, None, l)
    }
    fn get_thread_log_counts(&self, u: &str, s: &str, internal: bool) -> Result<(i64, i64)> {
        self.check(u, s)?;
        let conn = self.connection(Some(s))?;
        let rollout = Self::rollout(&conn, s)?;
        let turns=conn.query_row("SELECT COUNT(*) FROM queue.canonical_turn_admissions WHERE thread_id=?1 AND turn_id=root_turn_id",[s],|r|r.get(0))?;
        let items = conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM thread_items WHERE rollout_id=?1 {}",
                if internal {
                    String::new()
                } else {
                    format!("AND {VISIBLE}")
                }
            ),
            [rollout],
            |r| r.get(0),
        )?;
        Ok((turns, items))
    }
    fn latest_thread_user_round_by_session(&self, s: &str) -> Result<i64> {
        self.admissions()?.latest_round(s)
    }
    fn thread_first_user_questions(
        &self,
        session_ids: &[String],
    ) -> Result<HashMap<String, String>> {
        let mut sessions = session_ids
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .take(2000)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        sessions.sort_unstable();
        sessions.dedup();
        if sessions.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.connection(None)?;
        let mut output = HashMap::new();
        for chunk in sessions.chunks(200) {
            let values = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT d.thread_id,(
                    SELECT i.preview_json FROM thread_items i
                    WHERE i.rollout_id=d.rollout_id AND i.item_type='user_message' AND i.visible=1
                    ORDER BY i.rollout_ordinal ASC LIMIT 1)
                 FROM state.canonical_threads d WHERE d.thread_id IN ({values})"
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?;
            for row in rows {
                let (session, preview) = row?;
                if let Some(text) = preview.as_deref().and_then(first_user_question_text) {
                    output.insert(session, text);
                }
            }
        }
        Ok(output)
    }
    fn thread_latest_speed_totals(
        &self,
        session_ids: &[String],
    ) -> Result<HashMap<String, wunder_core::storage_records::ThreadSpeedTotals>> {
        let mut sessions = session_ids
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .take(5000)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        sessions.sort_unstable();
        sessions.dedup();
        if sessions.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.connection(None)?;
        let mut output = HashMap::new();
        for chunk in sessions.chunks(200) {
            let values = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT d.thread_id,(
                    SELECT i.preview_json FROM thread_items i
                    WHERE i.rollout_id=d.rollout_id AND i.item_type='assistant_message' AND i.visible=1
                    ORDER BY i.rollout_ordinal DESC LIMIT 1)
                 FROM state.canonical_threads d WHERE d.thread_id IN ({values})"
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?;
            for row in rows {
                let (session, preview) = row?;
                if let Some(totals) = preview
                    .as_deref()
                    .and_then(super::thread_speed::speed_totals_from_assistant_preview)
                {
                    output.insert(session, totals);
                }
            }
        }
        Ok(output)
    }
    /// Turn tails for a whole page of threads in a bounded number of reads.
    ///
    /// The per-thread version opened a queue connection for every ownership
    /// check and then rebuilt each thread's newest turn as a full JSON view:
    /// roughly eight statements per row, so a hundred-row thread list cost
    /// hundreds of round trips and dominated first paint on a hard disk. The
    /// three queries below reproduce exactly the same fields — owner gate,
    /// newest input round and status, newest execution head, change watermark —
    /// for every requested thread at once.
    fn thread_turn_tails(
        &self,
        u: &str,
        sessions: &[String],
    ) -> Result<HashMap<String, ThreadTurnTail>> {
        let mut ids: Vec<String> = sessions
            .iter()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .take(1000)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.connection(None)?;
        // One shared expression for the durable status of an admission row; it
        // must stay in step with `Self::turn`, which reads the same columns.
        const STATUS: &str = "CASE WHEN t.status='aborted' THEN COALESCE(json_extract(t.error_json,'$.status'),a.status,'aborted') \
             WHEN t.status IN ('completed','failed') THEN t.status ELSE a.status END";
        let mut output: HashMap<String, ThreadTurnTail> = HashMap::new();
        for chunk in ids.chunks(150) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            // Ownership gate: the old loop skipped a thread whose recorded
            // owner was somebody else. A thread with no owner row at all also
            // produced nothing (its turns are absent), so filtering on a
            // conflicting owner keeps the visible result identical.
            let sql = format!(
                "SELECT thread_id FROM queue.canonical_thread_owners \
                 WHERE thread_id IN ({placeholders}) AND user_id<>?"
            );
            let mut params: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
            params.push(&u);
            let mut statement = conn.prepare(&sql)?;
            let mut denied = std::collections::HashSet::new();
            for row in statement.query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(0)
            })? {
                denied.insert(row?);
            }
            // `check_owner` also rejects a thread that exists but lost its
            // owner row; keep that verdict so a corrupt directory cannot leak
            // through the bulk read.
            let sql = format!(
                "SELECT thread_id FROM queue.canonical_thread_owners WHERE thread_id IN ({placeholders})"
            );
            let mut statement = conn.prepare(&sql)?;
            let mut owned = std::collections::HashSet::new();
            for row in statement.query_map(
                rusqlite::params_from_iter(chunk.iter().map(|id| id.as_str())),
                |row| row.get::<_, String>(0),
            )? {
                owned.insert(row?);
            }
            let orphans: Vec<&String> = chunk
                .iter()
                .filter(|id| !owned.contains(*id) && !denied.contains(*id))
                .collect();
            if !orphans.is_empty() {
                let sql = format!(
                    "SELECT thread_id FROM state.canonical_threads WHERE thread_id IN ({})",
                    vec!["?"; orphans.len()].join(",")
                );
                let mut statement = conn.prepare(&sql)?;
                for row in statement.query_map(
                    rusqlite::params_from_iter(orphans.iter().map(|id| id.as_str())),
                    |row| row.get::<_, String>(0),
                )? {
                    denied.insert(row?);
                }
            }
            let readable: Vec<&String> = chunk.iter().filter(|id| !denied.contains(*id)).collect();
            if readable.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; readable.len()].join(",");
            // Newest input round per thread, with its durable status and the
            // change watermark of the same thread's rollout.
            let sql = format!(
                "SELECT a.thread_id, a.user_round, {STATUS}, COALESCE(p.next_rollout_ordinal, 0) \
                 FROM queue.canonical_turn_admissions a \
                 LEFT JOIN state.canonical_threads d ON d.thread_id=a.thread_id \
                 LEFT JOIN thread_turns t ON t.rollout_id=d.rollout_id AND t.turn_id=a.turn_id \
                 LEFT JOIN thread_history_projection_state p ON p.rollout_id=d.rollout_id \
                 WHERE a.thread_id IN ({placeholders}) AND a.turn_id=a.root_turn_id \
                   AND a.user_round=(SELECT MAX(b.user_round) FROM queue.canonical_turn_admissions b \
                                     WHERE b.thread_id=a.thread_id AND b.turn_id=b.root_turn_id)"
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(
                rusqlite::params_from_iter(readable.iter().map(|id| id.as_str())),
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )?;
            let mut found = 0usize;
            for row in rows {
                let (session, round, status, seq) = row?;
                found += 1;
                output.insert(
                    session.clone(),
                    ThreadTurnTail {
                        session_id: session,
                        user_round: round,
                        turn_status: status,
                        change_seq: seq,
                        ..Default::default()
                    },
                );
            }
            if found == 0 {
                continue;
            }
            // Execution head per thread, matching `Self::execution_head`: a
            // newer *queued* input must not mask an in-flight turn. Only
            // `queued` is deprioritized; other statuses keep recency order so
            // a completed inquiry continuation still replaces its older
            // `waiting_input` head.
            let sql = format!(
                "SELECT thread_id, turn_id, status FROM ( \
                   SELECT a.thread_id AS thread_id, a.turn_id AS turn_id, {STATUS} AS status, \
                          ROW_NUMBER() OVER (PARTITION BY a.thread_id \
                                             ORDER BY CASE WHEN {STATUS}='queued' THEN 1 ELSE 0 END, \
                                                       a.created_at_ms DESC, a.rowid DESC) AS rn \
                   FROM queue.canonical_turn_admissions a \
                   LEFT JOIN state.canonical_threads d ON d.thread_id=a.thread_id \
                   LEFT JOIN thread_turns t ON t.rollout_id=d.rollout_id AND t.turn_id=a.turn_id \
                   WHERE a.thread_id IN ({placeholders}) \
                 ) WHERE rn=1"
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(
                rusqlite::params_from_iter(readable.iter().map(|id| id.as_str())),
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )?;
            for row in rows {
                let (session, turn_id, status) = row?;
                if let Some(tail) = output.get_mut(&session) {
                    let running = super::thread_view_projection::is_running(&status) != 0;
                    tail.runtime_head = Some(ThreadExecutionHead {
                        active_turn_id: if running {
                            turn_id.clone()
                        } else {
                            String::new()
                        },
                        status_turn_id: turn_id,
                        runtime_status: status,
                        epoch: 1,
                        view_seq: tail.change_seq,
                    });
                }
            }
        }
        Ok(output)
    }
    fn get_thread_turn(
        &self,
        u: &str,
        s: &str,
        t: &str,
        a: i64,
        l: i64,
        internal: bool,
    ) -> Result<Option<Value>> {
        self.get_thread_turn_page(u, s, t, None, Some(a), l, internal)
    }
    fn get_thread_turn_page(
        &self,
        u: &str,
        s: &str,
        t: &str,
        b: Option<i64>,
        a: Option<i64>,
        l: i64,
        internal: bool,
    ) -> Result<Option<Value>> {
        self.check(u, s)?;
        if b.is_some() && a.is_some() {
            bail!("before and after are mutually exclusive");
        }
        let conn = self.connection(Some(s))?;
        let Some(mut turn) = Self::turn(&conn, s, t)? else {
            return Ok(None);
        };
        let limit = l.clamp(1, 500);
        let page = Self::item_page(
            &conn,
            s,
            Some(t),
            b,
            a.or_else(|| b.is_none().then_some(-1)),
            limit,
            internal,
            false,
            false,
        )?;
        let desc = b.is_some();
        let more = page.more;
        let mut items = page.items;
        items.sort_by_key(|i| i["item_index"].as_i64().unwrap_or(0));
        let first = items.first().and_then(|i| i["item_index"].as_i64());
        let last = items.last().and_then(|i| i["item_index"].as_i64());
        // Pagination edges can sit below the trimmed window, so adjacency is
        // probed through the same bounded reader instead of a window-only
        // EXISTS that would hide every earlier item.
        let older = match first {
            Some(_) if more && desc => true,
            Some(first) => Self::has_adjacent(&conn, s, t, first, ScanDirection::Older, internal)?,
            None => false,
        };
        let newer = match last {
            Some(_) if more && !desc => true,
            Some(last) => Self::has_adjacent(&conn, s, t, last, ScanDirection::Newer, internal)?,
            None => false,
        };
        turn["next_before"] = items
            .first()
            .map(|i| i["item_index"].clone())
            .unwrap_or(Value::Null);
        turn["next_after"] = items
            .last()
            .map(|i| i["item_index"].clone())
            .unwrap_or(Value::Null);
        turn["has_older"] = json!(older);
        turn["has_newer"] = json!(newer);
        turn["has_more"] = json!((if desc { older } else { newer }) && !items.is_empty());
        turn["items"] = json!(items);
        Ok(Some(turn))
    }
    fn get_thread_item(&self, u: &str, s: &str, id: &str, internal: bool) -> Result<Option<Value>> {
        self.check(u, s)?;
        let snapshot = self.connection(Some(s))?;
        let Some(rollout) = snapshot.rollout.clone() else {
            return Ok(None);
        };
        let mut bodies = ItemBodyReader::for_connection(&snapshot)?;
        // A single item read may target a turn that already left the active
        // window; keep the same verified-body path and re-read the canonical
        // rollout through its sparse anchors instead of returning "not found".
        let located = match Self::window_item(&snapshot, &rollout, id)? {
            Some((preview, ordinal, reference)) => {
                let raw = Self::hydrate(&mut bodies, &reference, ordinal, id, preview)?;
                Some((raw, ordinal))
            }
            None => {
                find_item_via_anchor(&snapshot, &snapshot.root, &snapshot.segments, &rollout, id)?
                    .map(|found| -> Result<(String, i64)> {
                        Ok((
                            serde_json::to_string(&found.item_json)?,
                            i64::try_from(found.rollout_ordinal)?,
                        ))
                    })
                    .transpose()?
            }
        };
        let mut result = match located {
            Some((raw, ordinal)) => {
                if !internal {
                    // The window lookup selects by identity alone, so re-apply
                    // the display visibility contract to the re-read item.
                    let value: Value = serde_json::from_str(&raw)?;
                    if !item_is_visible(&value) {
                        return Ok(None);
                    }
                }
                Some(Self::item(raw, ordinal, s, internal)?)
            }
            None => None,
        };
        if let Some(item) = result.as_mut() {
            if let Some(vote) = self
                .metadata
                .get_meta(&format!("thread_feedback:{s}:{id}"))?
            {
                item["payload"]["feedback"] = json!({"vote":vote});
            }
        }
        Ok(result)
    }
    fn set_thread_item_feedback(
        &self,
        u: &str,
        s: &str,
        id: &str,
        vote: &str,
    ) -> Result<Option<Value>> {
        self.get_thread_item(u, s, id, false)?
            .ok_or_else(|| anyhow!("item not found"))?;
        let key = format!("thread_feedback:{s}:{id}");
        if !self
            .metadata
            .compare_and_swap_meta(&key, None, Some(vote))?
        {
            return Ok(None);
        }
        Ok(Some(json!({"item_id":id,"vote":vote})))
    }
    fn list_thread_changes(&self, u: &str, s: &str, a: i64, l: i64) -> Result<Vec<Value>> {
        self.check(u, s)?;
        self.list_thread_changes_by_session(s, a, l)
    }
    fn list_thread_changes_by_session(&self, s: &str, after: i64, l: i64) -> Result<Vec<Value>> {
        let conn = self.connection(Some(s))?;
        let Some(rollout) = Self::rollout(&conn, s)? else {
            return Ok(vec![]);
        };
        let latest = Self::position(&conn, Some(&rollout))?;
        if after > latest {
            return Ok(vec![
                json!({"change_type":"snapshot_required","change_seq":latest}),
            ]);
        }
        self.threads.history_store().scoped(&rollout,wait(self.threads.lineage_segments(&ThreadId::new(s)?))??.into_iter().map(|s|HistorySegment{rollout_id:s.rollout_id.to_string(),start_ordinal:s.start_ordinal,end_ordinal:s.end.map(|p|p.end_ordinal_exclusive)}).collect()).forward_visible_events(&rollout,if after<=0{None}else{Some((after-1) as u64)},l.clamp(1,200) as usize)?.into_iter().map(|event| {
            (|| {
            let seq=event.ordinal+1;let(kind,turn,id,payload)=match event.kind{
                ThreadHistoryEventKind::ItemCompleted(item)=>{let id=item.item_id.clone();let turn=item.turn_id.clone().unwrap_or_default();("item_upsert",turn,Some(id),Self::item(serde_json::to_string(&item.item_json)?,event.ordinal as i64,s,false)?)},
                ThreadHistoryEventKind::TurnStarted(turn)=>{let id=turn.turn_id;let mut p=Self::turn(&conn,s,&id)?.unwrap_or(json!({"turn_id":id,"root_turn_id":turn.root_turn_id}));p["status"]=json!("running");p["started_time"]=json!(turn.started_at_ms as f64/1000.0);("turn_upsert",id,None,p)},
                ThreadHistoryEventKind::TurnFinished(turn)=>{let id=turn.turn_id;let mut p=Self::turn(&conn,s,&id)?.unwrap_or(json!({"turn_id":id,"root_turn_id":turn.root_turn_id,"status":turn.status}));p["completed_time"]=json!(turn.completed_at_ms.map(|ms|ms as f64/1000.0));("turn_status",id,None,p)}
            };Ok(json!({"change_seq":seq,"change_type":kind,"turn_id":turn,"item_id":id,"revision":1,"payload":payload}))
            })()
        }).collect()
    }
    fn latest_thread_change_seq_by_session(&self, s: &str) -> Result<i64> {
        let conn = self.connection(Some(s))?;
        Self::position(&conn, Self::rollout(&conn, s)?.as_deref())
    }
    fn thread_snapshot(&self, u: &str, s: &str) -> Result<Value> {
        self.thread_snapshot_window(u, s, &ThreadSnapshotWindow::default())
    }
    fn thread_snapshot_window(&self, u: &str, s: &str, w: &ThreadSnapshotWindow) -> Result<Value> {
        self.check(u, s)?;
        let conn = self.connection(Some(s))?;
        let rollout = Self::rollout(&conn, s)?;
        let seq = Self::position(&conn, rollout.as_deref())?;
        let mut turns = Self::turns(
            &conn,
            s,
            w.before_turn_index,
            None,
            w.max_turns.min(200) as i64 + 1,
        )?;
        let max_turns = w.max_turns.clamp(1, 200);
        // Bound one inspection page, not the readable thread: a 500-item ceiling
        // made older user turns unreachable from the admin trajectory view.
        let max_items = w.max_items.clamp(1, 20_000);
        let item_bytes_cap = 16 * 1024 * 1024;
        let mut more = turns.len() > max_turns;
        turns.truncate(max_turns);
        // Page over WHOLE turns: an unaffordable turn goes to the next window
        // instead of being split, so a page never renders a turn that stops
        // mid-step. The newest turn is always emitted to keep paging moving.
        let mut kept_turns: Vec<Value> = Vec::new();
        let mut items = Vec::new();
        let mut item_bytes = 0usize;
        for turn in turns.clone() {
            let id = turn["turn_id"].as_str().unwrap_or("");
            let remaining = max_items.saturating_sub(items.len());
            if remaining == 0 {
                more = true;
                break;
            }
            let page = Self::item_page(
                &conn,
                s,
                Some(id),
                None,
                None,
                remaining as i64,
                false,
                false,
                false,
            )?;
            let complete = !page.more;
            if !complete && !kept_turns.is_empty() {
                more = true;
                break;
            }
            let page_bytes = page
                .items
                .iter()
                .map(|item| serde_json::to_vec(item).map(|raw| raw.len()))
                .collect::<std::result::Result<Vec<_>, _>>()?
                .into_iter()
                .sum::<usize>();
            if item_bytes.saturating_add(page_bytes) > item_bytes_cap && !kept_turns.is_empty() {
                more = true;
                break;
            }
            item_bytes = item_bytes.saturating_add(page_bytes);
            let mut turn = turn;
            if !complete {
                turn["items_truncated"] = json!(true);
                more = true;
            }
            kept_turns.push(turn);
            items.extend(page.items);
        }
        turns = kept_turns;
        turns.reverse();
        items.sort_by_key(|i| i["item_index"].as_i64().unwrap_or(0));
        let total: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM thread_items WHERE rollout_id=?1 AND {VISIBLE}"),
            [rollout],
            |r| r.get(0),
        )?;
        // `truncated` keeps its recovery meaning (this snapshot dropped data);
        // `has_older` is the paging signal, so it must not stay true once the
        // cursor reached the oldest turn.
        let truncated = more || total > items.len() as i64;
        Ok(
            json!({"cursor":seq,"window_start_turn_index":turns.first().map(|t|&t["user_turn_index"]),"window_end_turn_index":turns.last().map(|t|&t["user_turn_index"]),"turns":turns,"item_total":total,"items":items,"truncated":truncated,"has_older":more}),
        )
    }
    fn delete_thread_log_by_session(&self, u: &str, s: &str) -> Result<i64> {
        self.check(u, s)?;
        let thread = ThreadId::new(s)?;
        let count = if wait(self.threads.deletion_pending(&thread))?? {
            0
        } else {
            self.get_thread_log_counts(u, s, true)?.1
        };
        wait(self.threads.delete_thread(&thread))??;
        Ok(count)
    }
}
