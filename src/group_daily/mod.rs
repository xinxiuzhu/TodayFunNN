//! 今日群聊日报业务：群消息轻量采集、宿主大模型摘要、纯 Rust 日报长图绘制与定时推送订阅。

mod collector;
mod render;
mod store;
mod summary;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{NaiveDate, Timelike, Utc};
use nuono_canvas::{DecodeLimits, Image};
use nuono_plugin::domain::{IdentityKind, IdentityRef, IdentityScheme, Platform};
use nuono_plugin::prelude::*;
use nuono_plugin::schedule::Schedule;
use nuono_plugin::{
    CursorMatch, DeliveryFailurePolicy, PluginHttpClient, RuntimeBotRoute, RuntimeTargetKind,
    UserAvatar, UserAvatarRequest,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::common::bot_scope;
use crate::plugin::AppState;

pub use collector::GroupMessageCollector;
#[cfg(test)]
pub use render::{DailyReportCardData, render_daily_report};
#[cfg(not(test))]
use render::{DailyReportCardData, render_daily_report};
#[cfg(not(test))]
use store::ActiveMember;
#[cfg(test)]
pub use store::{ActiveMember, DaySnapshot};
pub use store::{GroupDailyStore, beijing_offset, today_beijing};
use summary::summarize_group_day;
#[cfg(test)]
pub use summary::{DailySummary, DailyTopic, parse_summary_json};

const SUBSCRIPTION_TOPIC: &str = "group-daily";
const AVATAR_MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHED_GROUPS: usize = 64;

#[derive(Debug, Clone)]
struct CachedGroupReport {
    date: NaiveDate,
    text_messages: u64,
    generated_at: Instant,
    manual_runs: u32,
    image_bytes: Vec<u8>,
}

/// 群聊日报进程内缓存与防刷费冷却账本。
///
/// 按 `(bot_scope, group_id)` 缓存当日最新渲染图，在冷却期内、无新增文本发言或达到
/// 每日 AI 刷新上限时直接复用缓存图，避免反复触发大模型扣费。
#[derive(Debug, Default)]
pub struct DailyReportCache {
    entries: std::sync::Mutex<HashMap<String, CachedGroupReport>>,
}

impl DailyReportCache {
    /// 创建空的群聊日报缓存。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 检查是否应直接复用缓存图；仅当需要调用大模型刷新时返回 `None`。
    fn try_reuse(
        &self,
        key: &str,
        date: NaiveDate,
        current_text_messages: u64,
        cooldown_mins: u32,
        daily_limit: u32,
        is_scheduled: bool,
    ) -> Option<Vec<u8>> {
        let guard = self.entries.lock().unwrap_or_else(|err| err.into_inner());
        let entry = guard.get(key)?;
        if entry.date != date {
            return None;
        }
        // 自上次生成后没有任何新增文本发言，直接秒发缓存图（定时推送同样省去重复调用）。
        if current_text_messages <= entry.text_messages {
            return Some(entry.image_bytes.clone());
        }
        if is_scheduled {
            return None;
        }
        // 手动触发时：仍在冷却期内或已达到单群每日 AI 刷新上限，直接复用最新缓存图。
        if cooldown_mins > 0
            && entry.generated_at.elapsed() < Duration::from_secs(u64::from(cooldown_mins) * 60)
        {
            return Some(entry.image_bytes.clone());
        }
        if daily_limit > 0 && entry.manual_runs >= daily_limit {
            return Some(entry.image_bytes.clone());
        }
        None
    }

    /// 写入新生成的日报图片并更新当日手动生成计数，同时淘汰过期或超量条目。
    fn store(
        &self,
        key: String,
        date: NaiveDate,
        text_messages: u64,
        image_bytes: Vec<u8>,
        is_scheduled: bool,
    ) {
        let mut guard = self.entries.lock().unwrap_or_else(|err| err.into_inner());
        guard.retain(|_, item| item.date == date);
        let prev_runs = guard
            .get(&key)
            .filter(|item| item.date == date)
            .map_or(0, |item| item.manual_runs);
        let manual_runs = if is_scheduled {
            prev_runs
        } else {
            prev_runs.saturating_add(1)
        };
        if !guard.contains_key(&key)
            && guard.len() >= MAX_CACHED_GROUPS
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, item)| item.generated_at)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        guard.insert(
            key,
            CachedGroupReport {
                date,
                text_messages,
                generated_at: Instant::now(),
                manual_runs,
                image_bytes,
            },
        );
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DailySubscriptionPayload {
    #[serde(default)]
    bot_scope: String,
    #[serde(default)]
    group_id: String,
}

/// 构造今日群聊指令分组（统一走插件「今日 / 今天」前缀）。
pub fn commands(state: Arc<AppState>) -> CommandGroup<Arc<AppState>> {
    CommandGroup::with_state(state)
        .group("今日群聊")
        .command_with("群聊", generate_group_daily_cmd, |c| {
            c.display_name("今日群聊日报")
                .aliases(["群聊日报", "日报"])
                .match_type(TriggerType::FullMatch)
                .description("汇总本群今日发言并生成日报长图")
                .usage("群聊")
                .icon("daily")
                .help_tag("常用")
        })
        .command_with("群聊订阅", subscribe_group_daily, |c| {
            c.display_name("订阅每日群报")
                .aliases(["订阅群聊", "日报订阅", "订阅日报"])
                .match_type(TriggerType::FullMatch)
                .permission(PermissionLevel::GroupAdmin)
                .description("开启本群每日定时自动推送群聊日报")
                .usage("群聊订阅")
                .icon("subscribe")
        })
        .command_with("群聊退订", unsubscribe_group_daily, |c| {
            c.display_name("退订每日群报")
                .aliases(["退订群聊", "日报退订", "退订日报"])
                .match_type(TriggerType::FullMatch)
                .permission(PermissionLevel::GroupAdmin)
                .description("关闭本群每日定时自动推送群聊日报")
                .usage("群聊退订")
                .icon("unsubscribe")
        })
}

/// 解析 `HH:MM` 格式的每日推送时间，非法时回退默认 `22:00`。
#[must_use]
pub fn parse_push_time(raw: &str) -> (u32, u32) {
    let trimmed = raw.trim();
    if let Some((hour_str, min_str)) = trimmed.split_once(':')
        && let (Ok(hour), Ok(minute)) = (
            hour_str.trim().parse::<u32>(),
            min_str.trim().parse::<u32>(),
        )
        && hour < 24
        && minute < 60
    {
        return (hour, minute);
    }
    (22, 0)
}

/// 在 `MountedLifecycle::on_enable` 中启动每日定时推送巡检任务。
///
/// 采用每分钟巡检并与热更新配置中的北京时间 `HH:MM` 比对，确保后台修改推送时间后即时生效。
pub fn start_daily_push_schedule(state: Arc<AppState>) -> NuonoResult<()> {
    let Some(host_bot) = state.ctx.bot().cloned() else {
        return Ok(());
    };
    let pushed_state: Arc<Mutex<(String, HashSet<String>)>> =
        Arc::new(Mutex::new((String::new(), HashSet::new())));

    let task_state = state.clone();
    state
        .ctx
        .schedule(
            "今日群聊定时推送",
            Schedule::every(Duration::from_secs(60))
                .map_err(|err| NuonoError::Internal(format!("注册今日群聊定时任务失败: {err}")))?,
            move || {
                let state = task_state.clone();
                let bot = host_bot.clone();
                let pushed_state = pushed_state.clone();
                async move {
                    let config = state.config.snapshot()?;
                    if !config.group_daily_enabled {
                        return Ok(());
                    }
                    let now_bj = Utc::now().with_timezone(&beijing_offset());
                    let (target_hour, target_minute) =
                        parse_push_time(&config.group_daily_push_time);
                    if now_bj.hour() != target_hour || now_bj.minute() != target_minute {
                        return Ok(());
                    }

                    let today = now_bj.date_naive();
                    let today_key = today.format("%Y-%m-%d").to_string();
                    let subs = state
                        .ctx
                        .subscriptions()
                        .deliverable(SUBSCRIPTION_TOPIC)
                        .await?;
                    if subs.is_empty() {
                        return Ok(());
                    }

                    for record in subs {
                        if record.delivery_cursor.as_deref() == Some(today_key.as_str()) {
                            continue;
                        }
                        let Some(resolved_target) = record.resolved_target.as_ref() else {
                            continue;
                        };
                        let payload = record
                            .data_as::<DailySubscriptionPayload>()
                            .unwrap_or_default();
                        let route = resolved_target.route();
                        let group_id = if payload.group_id.trim().is_empty() {
                            record.target.native_target_id.clone()
                        } else {
                            payload.group_id
                        };
                        let scope = if payload.bot_scope.trim().is_empty() {
                            route.bot_self_id.clone()
                        } else {
                            payload.bot_scope
                        };

                        let dedup_key = format!("{}:{}", record.id, group_id);
                        {
                            let mut guard = pushed_state.lock().await;
                            if guard.0 != today_key {
                                guard.0.clone_from(&today_key);
                                guard.1.clear();
                            }
                            if !guard.1.insert(dedup_key) {
                                continue;
                            }
                        }

                        match build_group_daily_image(
                            &state,
                            &bot,
                            Some(route),
                            &scope,
                            &group_id,
                            today,
                            &config,
                            true,
                        )
                        .await
                        {
                            Ok(ReportOutcome::Ready(bytes)) => {
                                match bot.send_image_routed(resolved_target, bytes).await {
                                    Ok(_) => {
                                        let expected_cursor = match record.delivery_cursor.clone() {
                                            Some(prev) => CursorMatch::Exact(prev),
                                            None => CursorMatch::Unset,
                                        };
                                        let _ = state
                                            .ctx
                                            .subscriptions()
                                            .mark_delivered(
                                                record.id,
                                                record.revision,
                                                expected_cursor,
                                                Some(today_key.as_str()),
                                            )
                                            .await;
                                    }
                                    Err(err) => {
                                        let err_text = err.to_string();
                                        let _ = state
                                            .ctx
                                            .subscriptions()
                                            .mark_failed(
                                                record.id,
                                                record.revision,
                                                &err_text,
                                                DeliveryFailurePolicy::default_circuit_breaker(),
                                            )
                                            .await;
                                        nuono_plugin::tracing::warn!(
                                            group_id = %group_id,
                                            error = %err,
                                            "定时推送今日群聊日报图片失败"
                                        );
                                    }
                                }
                            }
                            Ok(ReportOutcome::NotEnoughMessages { .. }) => {
                                nuono_plugin::tracing::debug!(
                                    group_id = %group_id,
                                    "今日群聊发言不足最低条数，跳过自动推送"
                                );
                            }
                            Err(err) => {
                                nuono_plugin::tracing::warn!(
                                    group_id = %group_id,
                                    error = %err,
                                    "定时生成今日群聊日报失败"
                                );
                            }
                        }
                    }
                    Ok(())
                }
            },
        )
        .map_err(|err| NuonoError::Internal(format!("启动今日群聊定时任务失败: {err}")))?;
    Ok(())
}

enum ReportOutcome {
    Ready(Vec<u8>),
    NotEnoughMessages { text_count: u64, min_required: u32 },
}

/// 防止同一群聊同时并发生成多份日报的 RAII 占位守卫。
struct InFlightGroupGuard<'a> {
    set: &'a std::sync::Mutex<HashSet<String>>,
    key: String,
}

impl<'a> InFlightGroupGuard<'a> {
    fn try_acquire(set: &'a std::sync::Mutex<HashSet<String>>, key: String) -> Option<Self> {
        let mut guard = set.lock().unwrap_or_else(|err| err.into_inner());
        if guard.insert(key.clone()) {
            Some(Self { set, key })
        } else {
            None
        }
    }
}

impl Drop for InFlightGroupGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.set.lock().unwrap_or_else(|err| err.into_inner());
        guard.remove(&self.key);
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_group_daily_image(
    state: &AppState,
    bot: &Bot,
    route: Option<&RuntimeBotRoute>,
    scope: &str,
    group_id: &str,
    date: NaiveDate,
    config: &crate::config::TodayFunConfig,
    is_scheduled: bool,
) -> NuonoResult<ReportOutcome> {
    let today = today_beijing();
    let snapshot = state
        .group_daily_store
        .day_snapshot(scope, group_id, date, today)
        .await?;

    let min_messages = config.group_daily_min_messages;
    if snapshot.text_messages < u64::from(min_messages) || snapshot.messages.is_empty() {
        return Ok(ReportOutcome::NotEnoughMessages {
            text_count: snapshot.text_messages,
            min_required: min_messages,
        });
    }

    let cache_key = format!("{scope}:{group_id}");
    if let Some(cached) = state.group_daily_cache.try_reuse(
        &cache_key,
        date,
        snapshot.text_messages,
        config.group_daily_cooldown_mins,
        config.group_daily_daily_limit,
        is_scheduled,
    ) {
        return Ok(ReportOutcome::Ready(cached));
    }

    let group_name = resolve_group_name(bot, route, group_id).await;
    let summary = summarize_group_day(state.ctx.llm(), &group_name, &snapshot).await?;
    let avatars = fetch_top_avatars(bot, route, &snapshot.top_members, state.ctx.http()).await;

    let date_label = date.format("%Y-%m-%d").to_string();
    let end_hhmm = if date == today {
        Utc::now()
            .with_timezone(&beijing_offset())
            .format("%H:%M")
            .to_string()
    } else {
        "23:59".to_owned()
    };
    let time_range_label = format!("00:00–{end_hhmm} (北京时间)");
    let subtitle = if !group_id.is_empty() && group_id.chars().all(|ch| ch.is_ascii_digit()) {
        format!("群号 {group_id} · 每日精选")
    } else {
        "每日群聊精选".to_owned()
    };
    let output_settings = state.ctx.image_output_settings().await?;
    let text_messages_count = snapshot.text_messages;

    let bytes = state
        .ctx
        .render("today-fun-group-daily", move || {
            let data = DailyReportCardData {
                group_name: &group_name,
                subtitle: &subtitle,
                date_label: &date_label,
                time_range_label: &time_range_label,
                snapshot: &snapshot,
                summary: &summary,
                avatars: &avatars,
            };
            let image = render_daily_report(&data)?;
            nuono_plugin::image_output::encode(&image, &output_settings)
                .map_err(|err| anyhow::anyhow!("编码群聊日报图片失败: {err}"))
        })
        .await
        .map_err(|err| NuonoError::Internal(format!("渲染今日群聊日报失败: {err}")))?;

    state.group_daily_cache.store(
        cache_key,
        date,
        text_messages_count,
        bytes.clone(),
        is_scheduled,
    );

    Ok(ReportOutcome::Ready(bytes))
}

async fn resolve_group_name(bot: &Bot, route: Option<&RuntimeBotRoute>, group_id: &str) -> String {
    if let Some(route) = route
        && is_onebot_platform(&route.platform)
        && let Ok(gid) = group_id.parse::<i64>()
        && let Ok(resp) = tokio::time::timeout(
            Duration::from_secs(4),
            bot.call_routed(
                route,
                nuono_plugin::serde_json::json!({
                    "action": "get_group_info",
                    "params": { "group_id": gid, "no_cache": false }
                }),
            ),
        )
        .await
        && let Ok(value) = resp
        && let Some(name) = extract_group_name(&value)
    {
        return name;
    }
    format!("群聊 {group_id}")
}

fn extract_group_name(value: &Value) -> Option<String> {
    let direct = value
        .get("group_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(name) = direct {
        return Some(name.to_owned());
    }
    value
        .get("data")
        .and_then(|data| data.get("group_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn is_onebot_platform(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "onebot" | "onebot v11")
}

fn parse_route_platform(raw: &str) -> Platform {
    if is_onebot_platform(raw) {
        Platform::OneBot
    } else {
        Platform::parse(raw)
    }
}

async fn fetch_top_avatars(
    bot: &Bot,
    route: Option<&RuntimeBotRoute>,
    top_members: &[ActiveMember],
    http: &PluginHttpClient,
) -> HashMap<String, Image> {
    let mut avatars = HashMap::new();
    let Some(route) = route else {
        return avatars;
    };
    let platform = parse_route_platform(&route.platform);
    let scheme = if matches!(platform, Platform::OneBot) {
        IdentityScheme::Numeric
    } else {
        IdentityScheme::Native
    };
    let limits = DecodeLimits::new()
        .max_bytes(AVATAR_MAX_BYTES)
        .max_dimensions(2048, 2048);

    for member in top_members {
        let Ok(identity) = IdentityRef::new(
            platform.clone(),
            IdentityKind::User,
            scheme.clone(),
            member.user_id.clone(),
            None::<String>,
        ) else {
            continue;
        };
        let req = UserAvatarRequest {
            identity,
            size: 100,
            max_bytes: AVATAR_MAX_BYTES,
            source_hint: None,
        };
        if let Ok(Ok(UserAvatar::Available { image, .. })) = tokio::time::timeout(
            Duration::from_secs(4),
            bot.read_user_avatar(route, &req, http),
        )
        .await
            && let Ok(decoded) = Image::decode_with_limits(&image.bytes, limits)
        {
            avatars.insert(member.user_id.clone(), decoded);
        }
    }
    avatars
}

async fn generate_group_daily_cmd(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    event: EventSnapshot,
) -> CommandResult {
    let raw_event = event.as_event();
    if !raw_event.is_group() {
        return Err(CommandRejection::reply("「今日群聊」只能在群聊中使用哦~"));
    }
    let Some(group_id) = raw_event.group_id_str().filter(|id| !id.trim().is_empty()) else {
        return Err(CommandRejection::reply(
            "未能识别当前群聊标识，请稍后重试。",
        ));
    };

    let config = state.config.snapshot()?;
    if !config.group_daily_enabled {
        return Err(CommandRejection::reply(
            "本群尚未开启「今日群聊」功能，管理员可在管理后台配置中打开。",
        ));
    }

    let scope = bot_scope(&raw_event);
    let in_flight_key = format!("{scope}:{group_id}");
    let Some(_in_flight) = InFlightGroupGuard::try_acquire(&state.daily_in_flight, in_flight_key)
    else {
        return Err(CommandRejection::reply(
            "本群今日日报正在生成中，请稍候片刻~",
        ));
    };

    let route = raw_event.route();
    let today = today_beijing();
    match build_group_daily_image(
        &state,
        &bot,
        route.as_ref(),
        &scope,
        &group_id,
        today,
        &config,
        false,
    )
    .await
    {
        Ok(ReportOutcome::Ready(bytes)) => {
            bot.send_image(bytes).await?;
            Ok(())
        }
        Ok(ReportOutcome::NotEnoughMessages {
            text_count,
            min_required,
        }) => {
            bot.send(format!(
                "今天本群仅记录到 {text_count} 条有效文本发言（至少需要 {min_required} 条），等大家多聊几句再来生成今日群聊日报吧~"
            ))
            .await?;
            Ok(())
        }
        Err(NuonoError::PermissionDenied(msg)) | Err(NuonoError::NotFound(msg)) => {
            Err(CommandRejection::reply(msg))
        }
        Err(err) => Err(CommandRejection::reply(format!(
            "生成今日群聊日报失败：{err}"
        ))),
    }
}

async fn subscribe_group_daily(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    event: EventSnapshot,
) -> CommandResult {
    let raw_event = event.as_event();
    if !raw_event.is_group() {
        return Err(CommandRejection::reply(
            "请在需要推送日报的群聊中发送订阅指令。",
        ));
    }
    let Some(group_id) = raw_event.group_id_str().filter(|id| !id.trim().is_empty()) else {
        return Err(CommandRejection::reply("未能识别当前群聊标识。"));
    };
    let target = raw_event.message_target()?;
    if !matches!(target.kind(), RuntimeTargetKind::Group { .. }) {
        return Err(CommandRejection::reply(
            "当前会话不是群聊，无法订阅群聊日报。",
        ));
    }

    let payload = DailySubscriptionPayload {
        bot_scope: bot_scope(&raw_event),
        group_id,
    };
    state
        .ctx
        .subscriptions()
        .subscribe_group(SUBSCRIPTION_TOPIC, &raw_event, &payload)
        .await?;

    let push_time = state
        .config
        .snapshot()
        .map(|cfg| {
            let (h, m) = parse_push_time(&cfg.group_daily_push_time);
            format!("{h:02}:{m:02}")
        })
        .unwrap_or_else(|_| "22:00".to_owned());

    bot.send(format!(
        "已开启本群每日群聊日报推送！每天北京时间 {push_time} 自动生成并发送，也可随时发送「今日群聊」手动查看。"
    ))
    .await?;
    Ok(())
}

async fn unsubscribe_group_daily(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    event: EventSnapshot,
) -> CommandResult {
    let raw_event = event.as_event();
    if !raw_event.is_group() {
        return Err(CommandRejection::reply("请在对应群聊中发送退订指令。"));
    }
    let removed = state
        .ctx
        .subscriptions()
        .unsubscribe_group(SUBSCRIPTION_TOPIC, &raw_event)
        .await?;
    if removed {
        bot.send("已关闭本群每日群聊日报定时推送（仍可随时手动发送「今日群聊」生成）。")
            .await?;
    } else {
        bot.send("本群原本尚未订阅每日群聊日报推送。").await?;
    }
    Ok(())
}
