//! 今日群聊消息记录与统计查询，保留最近 7 天数据并自动清理过期历史。

use std::collections::HashMap;

use chrono::{Duration, FixedOffset, NaiveDate, TimeZone, Utc};
use nuono_plugin::db::{Database, PluginSqlValue};
use nuono_plugin::prelude::*;
use serde::Deserialize;
use tokio::sync::Mutex;

const CLEANUP_META_KEY: &str = "group_daily_last_cleanup_date";
const RETENTION_DAYS: i64 = 7;
const MAX_STORED_TEXT_CHARS: usize = 320;
const MAX_PROMPT_MESSAGES: usize = 400;
const TOP_MEMBER_LIMIT: usize = 5;

/// 写入数据库的一条群聊消息记录。
#[derive(Debug, Clone)]
pub struct NewGroupMessage {
    pub bot_scope: String,
    pub group_id: String,
    pub user_id: String,
    pub sender_name: String,
    pub text_content: String,
    pub has_text: bool,
    pub has_media: bool,
    pub created_at_ms: i64,
}

/// 当日发言排行榜条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMember {
    pub user_id: String,
    pub display_name: String,
    pub message_count: u64,
}

/// 供 AI 总结读取的单条发言。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedMessage {
    pub user_id: String,
    pub sender_name: String,
    pub text_content: String,
    pub created_at_ms: i64,
}

/// 某一群聊在指定日期的统计与发言快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaySnapshot {
    pub date: NaiveDate,
    pub total_messages: u64,
    pub text_messages: u64,
    pub media_messages: u64,
    pub active_members: u64,
    pub top_members: Vec<ActiveMember>,
    pub messages: Vec<RecordedMessage>,
    pub first_message_at_ms: Option<i64>,
    pub last_message_at_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct MetaValueRow {
    value: String,
}

#[derive(Debug, Deserialize)]
struct DayMessageRow {
    user_id: String,
    sender_name: String,
    text_content: String,
    has_text: i64,
    has_media: i64,
    created_at_ms: i64,
}

/// 返回北京时间（UTC+8）固定时区偏移。
#[must_use]
pub fn beijing_offset() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).expect("UTC+8 时区偏移必然合法")
}

/// 返回北京时间当前日期。
#[must_use]
pub fn today_beijing() -> NaiveDate {
    Utc::now().with_timezone(&beijing_offset()).date_naive()
}

/// 将 UTC 毫秒时间戳转换为北京时间日期。
#[must_use]
pub fn date_beijing_from_ms(ts_ms: i64) -> NaiveDate {
    let dt = Utc
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Utc::now);
    dt.with_timezone(&beijing_offset()).date_naive()
}

/// 将 UTC 毫秒时间戳格式化为北京时间 `HH:MM`。
#[must_use]
pub fn format_beijing_hhmm(ts_ms: i64) -> String {
    let dt = Utc
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Utc::now);
    dt.with_timezone(&beijing_offset())
        .format("%H:%M")
        .to_string()
}

fn sanitize_stored_text(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed = filtered.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut result = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= MAX_STORED_TEXT_CHARS {
            result.push('…');
            break;
        }
        result.push(ch);
    }
    result
}

/// 群聊日报数据库访问层。
pub struct GroupDailyStore {
    db: Database,
    cleaned_day: Mutex<String>,
}

impl GroupDailyStore {
    /// 创建基于宿主数据库的群聊消息存储。
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self {
            db,
            cleaned_day: Mutex::new(String::new()),
        }
    }

    /// 每天首次触发时清理超过 7 天的历史群聊记录。
    pub async fn ensure_retention_cleaned(&self, today: NaiveDate) -> NuonoResult<()> {
        let current_day = today.format("%Y-%m-%d").to_string();
        let mut guard = self.cleaned_day.lock().await;
        if guard.as_str() == current_day {
            return Ok(());
        }

        let saved: Option<MetaValueRow> = self
            .db
            .query_optional_as(
                "SELECT value FROM today_fun_nn_deer_meta WHERE key = $1",
                vec![PluginSqlValue::Text(CLEANUP_META_KEY.to_owned())],
            )
            .await?;

        if saved.as_ref().is_some_and(|row| row.value == current_day) {
            guard.clear();
            guard.push_str(&current_day);
            return Ok(());
        }

        let cutoff = (today - Duration::days(RETENTION_DAYS))
            .format("%Y-%m-%d")
            .to_string();
        let tx = self.db.begin().await?;
        tx.execute(
            "DELETE FROM today_fun_nn_group_messages WHERE message_date < $1",
            vec![PluginSqlValue::Text(cutoff.clone())],
        )
        .await?;
        tx.execute(
            "INSERT INTO today_fun_nn_deer_meta (key, value) VALUES ($1, $2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            vec![
                PluginSqlValue::Text(CLEANUP_META_KEY.to_owned()),
                PluginSqlValue::Text(current_day.clone()),
            ],
        )
        .await?;
        tx.commit().await?;

        nuono_plugin::tracing::info!(
            cutoff = %cutoff,
            "今日群聊历史消息保留清理完成"
        );
        guard.clear();
        guard.push_str(&current_day);
        Ok(())
    }

    /// 写入一条群聊消息记录。
    pub async fn record_message(&self, msg: NewGroupMessage, today: NaiveDate) -> NuonoResult<()> {
        self.ensure_retention_cleaned(today).await?;
        let message_date = date_beijing_from_ms(msg.created_at_ms)
            .format("%Y-%m-%d")
            .to_string();
        let text_content = sanitize_stored_text(&msg.text_content);
        let sender_name = sanitize_stored_text(&msg.sender_name);
        let has_text = i64::from(msg.has_text && !text_content.is_empty());
        let has_media = i64::from(msg.has_media);

        self.db
            .execute(
                "INSERT INTO today_fun_nn_group_messages \
                 (bot_scope, group_id, message_date, user_id, sender_name, text_content, has_text, has_media, created_at_ms) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                vec![
                    PluginSqlValue::Text(msg.bot_scope),
                    PluginSqlValue::Text(msg.group_id),
                    PluginSqlValue::Text(message_date),
                    PluginSqlValue::Text(msg.user_id),
                    PluginSqlValue::Text(sender_name),
                    PluginSqlValue::Text(text_content),
                    PluginSqlValue::Integer(has_text),
                    PluginSqlValue::Integer(has_media),
                    PluginSqlValue::Integer(msg.created_at_ms),
                ],
            )
            .await?;
        Ok(())
    }

    /// 汇总指定群聊在某一天的统计数据、Top 5 活跃成员与文本发言样本。
    pub async fn day_snapshot(
        &self,
        bot_scope: &str,
        group_id: &str,
        date: NaiveDate,
        today: NaiveDate,
    ) -> NuonoResult<DaySnapshot> {
        self.ensure_retention_cleaned(today).await?;
        let day = date.format("%Y-%m-%d").to_string();

        // 单次查询当日原始记录并在内存中聚合，避免 SQLite 与 PostgreSQL 对聚合列类型的差异。
        let rows: Vec<DayMessageRow> = self
            .db
            .query_as(
                "SELECT user_id, sender_name, text_content, has_text, has_media, created_at_ms \
                 FROM today_fun_nn_group_messages \
                 WHERE bot_scope = $1 AND group_id = $2 AND message_date = $3 \
                 ORDER BY id ASC",
                vec![
                    PluginSqlValue::Text(bot_scope.to_owned()),
                    PluginSqlValue::Text(group_id.to_owned()),
                    PluginSqlValue::Text(day),
                ],
            )
            .await?;

        if rows.is_empty() {
            return Ok(DaySnapshot {
                date,
                total_messages: 0,
                text_messages: 0,
                media_messages: 0,
                active_members: 0,
                top_members: Vec::new(),
                messages: Vec::new(),
                first_message_at_ms: None,
                last_message_at_ms: None,
            });
        }

        let mut total_messages = 0_u64;
        let mut text_messages = 0_u64;
        let mut media_messages = 0_u64;
        let mut first_at: Option<i64> = None;
        let mut last_at: Option<i64> = None;
        let mut member_stats: HashMap<String, (u64, String)> = HashMap::new();
        let mut text_samples = Vec::new();

        for row in rows {
            total_messages = total_messages.saturating_add(1);
            if row.has_text > 0 {
                text_messages = text_messages.saturating_add(1);
            }
            if row.has_media > 0 {
                media_messages = media_messages.saturating_add(1);
            }
            first_at = Some(first_at.map_or(row.created_at_ms, |v| v.min(row.created_at_ms)));
            last_at = Some(last_at.map_or(row.created_at_ms, |v| v.max(row.created_at_ms)));

            let entry = member_stats
                .entry(row.user_id.clone())
                .or_insert_with(|| (0, row.user_id.clone()));
            entry.0 = entry.0.saturating_add(1);
            if !row.sender_name.trim().is_empty() {
                entry.1.clone_from(&row.sender_name);
            }

            if row.has_text > 0 && !row.text_content.trim().is_empty() {
                text_samples.push(RecordedMessage {
                    user_id: row.user_id,
                    sender_name: row.sender_name,
                    text_content: row.text_content,
                    created_at_ms: row.created_at_ms,
                });
            }
        }

        let active_members = member_stats.len() as u64;
        let mut top_members: Vec<ActiveMember> = member_stats
            .into_iter()
            .map(|(user_id, (message_count, display_name))| ActiveMember {
                user_id,
                display_name,
                message_count,
            })
            .collect();
        top_members.sort_by(|a, b| {
            b.message_count
                .cmp(&a.message_count)
                .then_with(|| a.user_id.cmp(&b.user_id))
        });
        top_members.truncate(TOP_MEMBER_LIMIT);

        // 仅保留最近最多 400 条文本消息供大模型分析，保持顺序为时间升序。
        let messages = if text_samples.len() > MAX_PROMPT_MESSAGES {
            text_samples.split_off(text_samples.len() - MAX_PROMPT_MESSAGES)
        } else {
            text_samples
        };

        Ok(DaySnapshot {
            date,
            total_messages,
            text_messages,
            media_messages,
            active_members,
            top_members,
            messages,
            first_message_at_ms: first_at,
            last_message_at_ms: last_at,
        })
    }
}
