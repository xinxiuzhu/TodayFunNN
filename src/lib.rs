//! TodayFunNN：面向 Nuono 框架的「今日系列」功能合集插件。
//!
//! 包含三个独立业务模块：
//! - `deer_check`：鹿打卡（打卡/补签、月度自动清理与纯 Rust 月历绘制）；
//! - `what_to_eat`：今日吃什么（内置词库/在线菜单、确定性选菜与限量重抽）；
//! - `group_daily`：今日群聊（群消息轻量采集、宿主大模型摘要与纯 Rust 日报长图绘制）。

mod common;
mod config;
mod deer_check;
mod group_daily;
mod migrations;
mod plugin;
mod what_to_eat;

#[cfg(test)]
mod tests;

pub use config::TodayFunConfig;
pub use plugin::TodayFunNN;

nuono_plugin::register_plugin!(TodayFunNN);
