//! 跨业务模块共用的身份隔离、日期与昵称读取工具。

use chrono::{Local, NaiveDate};
use nuono_plugin::prelude::*;

/// 从事件中生成稳定的机器人隔离作用域，避免不同平台或实例的用户 ID 互相串号。
#[must_use]
pub fn bot_scope(event: &Event<'_>) -> String {
    if let Some(route) = event.route() {
        let platform = route.platform.trim();
        let instance = route.instance_id.trim();
        let bot_id = route.bot_self_id.trim();
        return format!("{platform}:{instance}:{bot_id}");
    }
    let platform = event.platform().trim();
    let self_id = event
        .bot_self_id()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| {
            let numeric = event.self_id();
            if numeric > 0 {
                numeric.to_string()
            } else {
                "default".to_owned()
            }
        });
    if platform.is_empty() {
        format!("default:{self_id}")
    } else {
        format!("{platform}:{self_id}")
    }
}

/// 读取发送者展示名，优先取群名片，其次取昵称，缺失时回退用户 ID。
#[must_use]
pub fn sender_display_name(event: &Event<'_>, fallback_user_id: &str) -> String {
    let card = event
        .sender()
        .and_then(|sender| sender.get("card"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|card| !card.is_empty());
    if let Some(card) = card {
        return card.to_owned();
    }
    let nick = event.sender_nick().trim();
    if !nick.is_empty() {
        return nick.to_owned();
    }
    fallback_user_id.to_owned()
}

/// 返回服务器本地时区的今天日期。
#[must_use]
pub fn today_local() -> NaiveDate {
    Local::now().date_naive()
}
