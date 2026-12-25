//! 基于宿主 EventBus 的群聊消息轻量采集器。
//!
//! 只监听未被其他插件指令阻断的真实群聊消息，提取清洗后的纯文本与媒体标记写入本地表。

use std::sync::Arc;

use chrono::Utc;
use nuono_plugin::core::event_bus::{EventHandler, EventResult};
use nuono_plugin::domain::MessageSegment;
use nuono_plugin::prelude::*;
use nuono_plugin::{BusEvent, EventType};

use crate::common::{bot_scope, sender_display_name};
use crate::group_daily::store::{NewGroupMessage, today_beijing};
use crate::plugin::AppState;

/// 订阅 `EventType::MessageReceived` 并轻量落库当日群聊发言。
pub struct GroupMessageCollector {
    state: Arc<AppState>,
}

impl GroupMessageCollector {
    /// 创建绑定插件运行状态的群消息采集器。
    #[must_use]
    pub fn new(state: Arc<AppState>) -> Self {
        Self { state }
    }
}

/// 从规范化消息段中提取可统计的纯文本与是否包含媒体/富内容标记。
pub fn extract_text_and_media(event: &Event<'_>) -> (String, bool) {
    let segments = event.message_segments();
    if segments.is_empty() {
        let raw = event.text().trim();
        let has_cq_media = raw.contains("[CQ:image")
            || raw.contains("[CQ:video")
            || raw.contains("[CQ:record")
            || raw.contains("[CQ:file")
            || raw.contains("[CQ:forward")
            || raw.contains("[CQ:json")
            || raw.contains("[CQ:share");
        return (strip_cq_codes(raw), has_cq_media);
    }

    let mut text_parts = Vec::new();
    let mut has_media = false;
    for segment in segments {
        match segment {
            MessageSegment::Text { text } => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    text_parts.push(trimmed.to_owned());
                }
            }
            MessageSegment::Image { .. }
            | MessageSegment::File { .. }
            | MessageSegment::Record { .. }
            | MessageSegment::Video { .. }
            | MessageSegment::Node { .. } => {
                has_media = true;
            }
            MessageSegment::Unknown { kind, .. }
                if matches!(
                    kind.as_str(),
                    "json" | "share" | "forward" | "mface" | "marketface" | "xml"
                ) =>
            {
                has_media = true;
            }
            _ => {}
        }
    }

    (text_parts.join(" "), has_media)
}

fn strip_cq_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("[CQ:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find(']') {
            rest = &after[end + 1..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

fn event_timestamp_ms(event: &Event<'_>) -> i64 {
    if let Some(ts) = event.raw().get("time").and_then(Value::as_i64)
        && ts > 0
    {
        return if ts > 1_000_000_000_000 {
            ts
        } else {
            ts.saturating_mul(1000)
        };
    }
    Utc::now().timestamp_millis()
}

#[async_trait]
impl EventHandler for GroupMessageCollector {
    fn event_types(&self) -> Vec<EventType> {
        vec![EventType::MessageReceived]
    }

    async fn handle(&self, bus_event: &BusEvent) -> anyhow::Result<EventResult> {
        let enabled = self
            .state
            .config
            .snapshot()
            .map(|cfg| cfg.group_daily_enabled)
            .unwrap_or(true);
        if !enabled {
            return Ok(EventResult::Continue);
        }

        let event = Event::new(&bus_event.data);
        if event.post_type() != "message" || !event.is_group() {
            return Ok(EventResult::Continue);
        }
        let Some(group_id) = event.group_id_str().filter(|id| !id.trim().is_empty()) else {
            return Ok(EventResult::Continue);
        };
        let Some(user_id) = event.user_id_str().filter(|id| !id.trim().is_empty()) else {
            return Ok(EventResult::Continue);
        };
        if event.bot_self_id().as_deref() == Some(user_id.as_str()) {
            return Ok(EventResult::Continue);
        }

        let (text_content, has_media) = extract_text_and_media(&event);
        let has_text = !text_content.trim().is_empty();
        if !has_text && !has_media {
            return Ok(EventResult::Continue);
        }

        let msg = NewGroupMessage {
            bot_scope: bot_scope(&event),
            group_id,
            sender_name: sender_display_name(&event, &user_id),
            user_id,
            text_content,
            has_text,
            has_media,
            created_at_ms: event_timestamp_ms(&event),
        };
        if let Err(err) = self
            .state
            .group_daily_store
            .record_message(msg, today_beijing())
            .await
        {
            nuono_plugin::tracing::warn!(error = %err, "记录今日群聊消息失败");
        }
        Ok(EventResult::Continue)
    }
}
