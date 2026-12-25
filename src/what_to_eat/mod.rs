//! 今日吃什么业务：当日固定推荐菜品、限量重抽与查看当前菜单。

mod menu;
mod store;

use std::sync::Arc;

use chrono::NaiveDate;
use nuono_plugin::prelude::*;

use crate::common::{bot_scope, sender_display_name, today_local};
use crate::plugin::AppState;

pub use menu::{OnlineMenuCache, builtin_menu, meal_kcal, pick_meal_index};
pub use store::MealStore;

/// 构造今日吃什么指令分组。
pub fn commands(state: Arc<AppState>) -> CommandGroup<Arc<AppState>> {
    CommandGroup::with_state(state)
        .group("今日吃什么")
        .command_with("吃什么", what_to_eat_today, |c| {
            c.display_name("今日吃什么")
                .aliases(["吃什么？", "吃什么?"])
                .match_type(TriggerType::FullMatch)
                .description("随机推荐今天吃什么，当天结果固定")
                .usage("吃什么")
                .icon("eat")
                .help_tag("常用")
        })
        .command_with("换个吃的", reroll_meal, |c| {
            c.display_name("重抽菜品")
                .aliases(["换一个吃的", "换菜"])
                .match_type(TriggerType::FullMatch)
                .description("重抽今日推荐，受每日重抽次数上限约束")
                .usage("换个吃的")
                .icon("reroll")
        })
        .command_with("菜单", show_menu, |c| {
            c.display_name("查看菜单")
                .aliases(["吃什么菜单"])
                .match_type(TriggerType::FullMatch)
                .description("查看当前生效的菜品列表")
                .usage("菜单")
                .icon("menu")
        })
}

/// 按「自定义菜单 > 在线菜单 > 内置词库」优先级获取当前生效菜单。
async fn resolve_menu(state: &AppState, today: NaiveDate) -> NuonoResult<Vec<String>> {
    let config = state.config.snapshot()?;
    let custom: Vec<String> = config
        .meal_menu
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect();
    if !custom.is_empty() {
        return Ok(custom);
    }

    let url = config.meal_menu_url.trim();
    if !url.is_empty() {
        let online = state
            .online_menu_cache
            .fetch(state.ctx.http(), url, today)
            .await;
        if !online.is_empty() {
            return Ok(online);
        }
    }

    Ok(builtin_menu().to_vec())
}

fn format_meal_reply(user_name: &str, meal: &str, rerolls: u32, limit: u32) -> String {
    let mut lines = vec![format!("🍽 {user_name} 今天就吃：{meal}")];
    if let Some(kcal) = meal_kcal(meal) {
        lines.push(format!("热量预估：约 {kcal} 大卡"));
    }
    if limit > 0 {
        let remaining = limit.saturating_sub(rerolls);
        lines.push(format!(
            "今日剩余重抽：{remaining} 次（发「今日换个吃的」）"
        ));
    }
    lines.join("\n")
}

async fn what_to_eat_today(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    SenderId(user_id): SenderId,
    event: EventSnapshot,
) -> CommandResult {
    let today = today_local();
    let menu = resolve_menu(&state, today).await?;
    if menu.is_empty() {
        bot.send("菜单是空的，请在配置里添加菜品~").await?;
        return Ok(());
    }

    let raw_event = event.as_event();
    let scope = bot_scope(&raw_event);
    let rerolls = state.meal_store.rerolls(&scope, &user_id, today).await?;
    let day = today.format("%Y-%m-%d").to_string();
    let index = pick_meal_index(&scope, &user_id, &day, rerolls, menu.len());
    let limit = state.config.snapshot()?.meal_reroll_limit;
    let display_name = sender_display_name(&raw_event, &user_id);

    bot.send(format_meal_reply(
        &display_name,
        &menu[index],
        rerolls,
        limit,
    ))
    .await?;
    Ok(())
}

async fn reroll_meal(
    bot: Bot,
    CmdState(state): CmdState<Arc<AppState>>,
    SenderId(user_id): SenderId,
    event: EventSnapshot,
) -> CommandResult {
    let limit = state.config.snapshot()?.meal_reroll_limit;
    if limit == 0 {
        bot.send("重抽已关闭，今天就吃这个啦~").await?;
        return Ok(());
    }

    let today = today_local();
    let menu = resolve_menu(&state, today).await?;
    if menu.is_empty() {
        bot.send("菜单是空的，请在配置里添加菜品~").await?;
        return Ok(());
    }

    let raw_event = event.as_event();
    let scope = bot_scope(&raw_event);
    let current = state.meal_store.rerolls(&scope, &user_id, today).await?;
    if current >= limit {
        bot.send(format!("今天的 {current} 次重抽机会用完啦，明天再来~"))
            .await?;
        return Ok(());
    }

    let updated = state
        .meal_store
        .increment_reroll(&scope, &user_id, today)
        .await?;
    let day = today.format("%Y-%m-%d").to_string();
    let index = pick_meal_index(&scope, &user_id, &day, updated, menu.len());
    let display_name = sender_display_name(&raw_event, &user_id);

    bot.send(format_meal_reply(
        &display_name,
        &menu[index],
        updated,
        limit,
    ))
    .await?;
    Ok(())
}

async fn show_menu(bot: Bot, CmdState(state): CmdState<Arc<AppState>>) -> CommandResult {
    let menu = resolve_menu(&state, today_local()).await?;
    let items = menu.join("、");
    bot.send(format!("当前菜单（{} 道）：\n{items}", menu.len()))
        .await?;
    Ok(())
}
