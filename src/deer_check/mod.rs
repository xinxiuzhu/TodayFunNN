//! 鹿打卡业务：每日打卡、补签、月度日历图渲染与免前缀纯 🦌 表情监听。

mod calendar;
mod store;

use std::sync::Arc;

use chrono::{Datelike, NaiveDate};
use nuono_plugin::media::ImageSource;
use nuono_plugin::prelude::*;

use crate::common::{bot_scope, sender_display_name, today_local};
use crate::plugin::AppState;

pub use calendar::{days_in_month, render_deer_calendar};
pub use store::DeerStore;

/// 构造鹿打卡指令分组（统一走插件「今日 / 今天」前缀）。
pub fn commands(state: Arc<AppState>) -> CommandGroup<Arc<AppState>> {
    CommandGroup::with_state(state)
        .group("鹿打卡")
        .command_with("鹿", deer_checkin_once, |c| {
            c.display_name("今日鹿打卡")
                .aliases(["鹿打卡"])
                .match_type(TriggerType::FullMatch)
                .description("记录今日鹿打卡一次并回复本月日历图")
                .usage("鹿")
                .icon("checkin")
                .help_tag("常用")
        })
        .command_with(r"^🦌+$", deer_checkin_emoji_prefixed, |c| {
            c.display_name("🦌 打卡")
                .match_type(TriggerType::Regex)
                .description("带前缀发送一个或多个 🦌 累加打卡并返回本月日历图")
                .usage("🦌🦌")
                .hide_from_help()
        })
        .command_with("鹿日历", deer_calendar, |c| {
            c.display_name("月度日历")
                .aliases(["🦌日历", "日历"])
                .match_type(TriggerType::FullMatch)
                .description("查询本月打卡日历，不记录打卡")
                .usage("鹿日历")
                .icon("calendar")
        })
        .command_with("鹿补签", deer_retro_checkin, |c| {
            c.display_name("补签打卡")
                .aliases(["🦌补签"])
                .description("为本月指定日期补签，例如：今日鹿补签 1 5")
                .usage("鹿补签 <日期> <次数>")
                .icon("retro")
        })
}

/// 统计纯 🦌 表情消息中的表情数量；混入其他字符时返回 0。
#[must_use]
pub fn count_pure_deer_emojis(text: &str) -> u32 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let mut count = 0_u32;
    for ch in trimmed.chars() {
        if ch != '🦌' {
            return 0;
        }
        count = count.saturating_add(1);
    }
    count
}

/// 处理免前缀的纯 `🦌` 自动监听消息。
pub async fn handle_bare_deer_message(
    state: &AppState,
    event: &Event<'_>,
) -> NuonoResult<PluginResponse> {
    let count = count_pure_deer_emojis(event.text());
    if count == 0 {
        return Ok(PluginResponse::Continue);
    }
    let Some(user_id) = event.user_id_str().filter(|id| !id.trim().is_empty()) else {
        return Ok(PluginResponse::Continue);
    };

    let scope = bot_scope(event);
    let display_name = sender_display_name(event, &user_id);
    let today = today_local();
    state
        .deer_store
        .add_checkin(&scope, &user_id, today, count, today)
        .await?;

    let image_bytes = render_month_image(state, &scope, &user_id, &display_name, today)
        .await?
        .ok_or_else(|| NuonoError::Internal("打卡写入后未查询到本月记录".into()))?;

    if let Some(host_bot) = state.ctx.bot()
        && let Ok(target) = event.message_target()
    {
        host_bot.send_image_routed(&target, image_bytes).await?;
        return Ok(PluginResponse::Stop);
    }

    let segment = ImageSource::bytes(image_bytes)
        .into_segment()
        .await
        .map_err(|err| NuonoError::Internal(format!("编码日历图消息段失败: {err}")))?;
    Ok(event.reply(vec![segment]))
}

async fn render_month_image(
    state: &AppState,
    scope: &str,
    user_id: &str,
    display_name: &str,
    today: NaiveDate,
) -> NuonoResult<Option<Vec<u8>>> {
    let records = state
        .deer_store
        .month_records(scope, user_id, today.year(), today.month(), today)
        .await?;
    if records.is_empty() {
        return Ok(None);
    }

    let output_settings = state.ctx.image_output_settings().await?;
    let user_name = display_name.to_owned();
    let year = today.year();
    let month = today.month();
    let bytes = state
        .ctx
        .render("today-fun-deer-calendar", move || {
            let image = render_deer_calendar(year, month, &user_name, &records, today)?;
            nuono_plugin::image_output::encode(&image, &output_settings)
                .map_err(|err| anyhow::anyhow!("编码日历图失败: {err}"))
        })
        .await
        .map_err(|err| NuonoError::Internal(format!("渲染鹿打卡日历失败: {err}")))?;
    Ok(Some(bytes))
}

async fn send_current_calendar(
    bot: &Bot,
    state: &AppState,
    event: &Event<'_>,
    user_id: &str,
) -> CommandResult {
    let scope = bot_scope(event);
    let display_name = sender_display_name(event, user_id);
    let today = today_local();
    match render_month_image(state, &scope, user_id, &display_name, today).await? {
        Some(bytes) => {
            bot.send_image(bytes).await?;
        }
        None => {
            bot.send("您本月还没有打卡记录哦，发送「🦌」或「今日鹿」开始第一次打卡吧！")
                .await?;
        }
    }
    Ok(())
}

async fn deer_checkin_once(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    SenderId(user_id): SenderId,
    event: EventSnapshot,
) -> CommandResult {
    let raw_event = event.as_event();
    let scope = bot_scope(&raw_event);
    let today = today_local();
    state
        .deer_store
        .add_checkin(&scope, &user_id, today, 1, today)
        .await?;
    send_current_calendar(&bot, &state, &raw_event, &user_id).await
}

async fn deer_checkin_emoji_prefixed(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    SenderId(user_id): SenderId,
    match_data: MatchData,
    event: EventSnapshot,
) -> CommandResult {
    let count = count_pure_deer_emojis(&match_data.full_match).max(1);
    let raw_event = event.as_event();
    let scope = bot_scope(&raw_event);
    let today = today_local();
    state
        .deer_store
        .add_checkin(&scope, &user_id, today, count, today)
        .await?;
    send_current_calendar(&bot, &state, &raw_event, &user_id).await
}

async fn deer_calendar(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    SenderId(user_id): SenderId,
    event: EventSnapshot,
) -> CommandResult {
    send_current_calendar(&bot, &state, &event.as_event(), &user_id).await
}

async fn deer_retro_checkin(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    SenderId(user_id): SenderId,
    Args(args): Args,
    event: EventSnapshot,
) -> CommandResult {
    let [day_raw, count_raw] = args.as_slice() else {
        return Err(CommandRejection::reply(
            "用法：今日鹿补签 <日期> <次数>（例如：今日鹿补签 1 5）",
        ));
    };
    let Ok(day_num) = day_raw.parse::<u32>() else {
        return Err(CommandRejection::reply("日期必须是正整数哦！"));
    };
    let Ok(deer_count) = count_raw.parse::<u32>() else {
        return Err(CommandRejection::reply("补签次数必须是大于 0 的整数哦！"));
    };
    if deer_count == 0 {
        return Err(CommandRejection::reply("补签次数必须是大于 0 的整数哦！"));
    }

    let today = today_local();
    let max_days = days_in_month(today.year(), today.month());
    if !(1..=max_days).contains(&day_num) {
        return Err(CommandRejection::reply(format!(
            "日期无效！本月（{}月）只有 {max_days} 天。",
            today.month()
        )));
    }
    if day_num > today.day() {
        return Err(CommandRejection::reply("抱歉，不能对未来进行补签哦！"));
    }

    let Some(target_date) = NaiveDate::from_ymd_opt(today.year(), today.month(), day_num) else {
        return Err(CommandRejection::reply("日期无效，请重新输入。"));
    };

    let raw_event = event.as_event();
    let scope = bot_scope(&raw_event);
    state
        .deer_store
        .add_checkin(&scope, &user_id, target_date, deer_count, today)
        .await?;

    bot.send(format!(
        "补签成功！已为 {}月{day_num}日 增加了 {deer_count} 个鹿。",
        today.month()
    ))
    .await?;
    send_current_calendar(&bot, &state, &raw_event, &user_id).await
}
