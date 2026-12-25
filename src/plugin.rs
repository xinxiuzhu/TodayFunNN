//! 插件生命周期装配、共享运行态、指令即帮助（自动二级菜单卡）与免前缀纯 🦌 自动监听入口。

use std::sync::Arc;

use nuono_host_ext::PluginDescriptorHostExt;
use nuono_plugin::PluginMessageListener;
use nuono_plugin::api::{ButtonAction, ButtonOne};
use nuono_plugin::help::brand::NUONO_BRAND_WORDMARK_SVG;
use nuono_plugin::help::{
    AutoHelpConfig, HelpAppearance, HelpColumns, HelpIcon, HelpIconSet, HelpItem, HelpSection,
    HelpTheme, PluginHelp, format_prefixed_trigger,
};
use nuono_plugin::prelude::*;

use crate::config::TodayFunConfig;
use crate::deer_check::{self, DeerStore};
use crate::group_daily::{self, DailyReportCache, GroupDailyStore, GroupMessageCollector};
use crate::migrations::{PLUGIN_TABLES, plugin_storage_declaration};
use crate::what_to_eat::{self, MealStore, OnlineMenuCache};

const ICON_PLUGIN: &[u8] = include_bytes!("../assets/icons/plugin.svg");
const ICON_CHECKIN: &[u8] = include_bytes!("../assets/icons/checkin.svg");
const ICON_CALENDAR: &[u8] = include_bytes!("../assets/icons/calendar.svg");
const ICON_RETRO: &[u8] = include_bytes!("../assets/icons/retro.svg");
const ICON_EAT: &[u8] = include_bytes!("../assets/icons/eat.svg");
const ICON_REROLL: &[u8] = include_bytes!("../assets/icons/reroll.svg");
const ICON_MENU: &[u8] = include_bytes!("../assets/icons/menu.svg");
const ICON_DAILY: &[u8] = include_bytes!("../assets/icons/daily.svg");
const ICON_SUBSCRIBE: &[u8] = include_bytes!("../assets/icons/subscribe.svg");
const ICON_UNSUBSCRIBE: &[u8] = include_bytes!("../assets/icons/unsubscribe.svg");

/// TodayFunNN 插件声明入口。
#[derive(Debug, Default)]
pub struct TodayFunNN;

/// 挂载后的共享业务状态。
pub struct AppState {
    pub ctx: PluginContext,
    pub config: LiveConfig<TodayFunConfig>,
    pub deer_store: DeerStore,
    pub meal_store: MealStore,
    pub group_daily_store: GroupDailyStore,
    pub group_daily_cache: DailyReportCache,
    pub online_menu_cache: OnlineMenuCache,
    pub daily_in_flight: std::sync::Mutex<std::collections::HashSet<String>>,
}

struct MountedTodayFun {
    state: Arc<AppState>,
}

fn help_icons() -> HelpIconSet {
    HelpIconSet::new()
        .svg("checkin", ICON_CHECKIN)
        .svg("calendar", ICON_CALENDAR)
        .svg("retro", ICON_RETRO)
        .svg("eat", ICON_EAT)
        .svg("reroll", ICON_REROLL)
        .svg("menu", ICON_MENU)
        .svg("daily", ICON_DAILY)
        .svg("subscribe", ICON_SUBSCRIBE)
        .svg("unsubscribe", ICON_UNSUBSCRIBE)
}

#[async_trait]
impl Plugin for TodayFunNN {
    fn describe(&self) -> PluginDescriptor {
        PluginDescriptor::new(
            "TodayFunNN",
            env!("CARGO_PKG_VERSION"),
            "今日系列功能合集：今日群聊日报、鹿打卡、今日吃什么",
        )
        .display_name("今日系列")
        .prefix(["今日", "今天"])
        .help(
            PluginHelp::new("帮助")
                .summary("今日群聊 AI 日报、鹿打卡月度日历与今日吃什么")
                .category("娱乐")
                .icon(HelpIcon::svg(ICON_PLUGIN)),
        )
        .area(PluginArea::All)
        .min_permission(PermissionLevel::Everyone)
        .auto_listen(true)
        .message_listener(
            PluginMessageListener::new("直接发送纯 🦌 表情快速完成鹿打卡（无需指令前缀）")
                .with_text_pattern(r"^🦌+$")
                .expect("静态鹿打卡监听正则必然合法"),
        )
        .config::<TodayFunConfig>()
        .subscription_topic(
            nuono_plugin::SubscriptionTopicSpec::group_toggle(
                "group-daily",
                "今日群聊日报",
                "每日定时汇总本群热点话题与活跃排行并推送日报长图",
            )
            .schedule_hint("按插件推送时间（北京时间）每日自动推送"),
        )
        .host_extensions(|ext| ext.storage_declaration(plugin_storage_declaration()))
        .database_tables(PLUGIN_TABLES.iter().copied())
    }

    async fn mount(&self, ctx: PluginContext) -> NuonoResult<MountedPlugin> {
        let config = ctx.live_config::<TodayFunConfig>()?;
        let db = ctx.db().clone();
        let state = Arc::new(AppState {
            ctx: ctx.clone(),
            config: config.clone(),
            deer_store: DeerStore::new(db.clone()),
            meal_store: MealStore::new(db.clone()),
            group_daily_store: GroupDailyStore::new(db),
            group_daily_cache: DailyReportCache::new(),
            online_menu_cache: OnlineMenuCache::new(),
            daily_in_flight: std::sync::Mutex::new(std::collections::HashSet::new()),
        });

        let help_config = build_auto_help_config(config);

        Ok(MountedPlugin::new()
            .with_group(group_daily::commands(state.clone()))
            .with_group(deer_check::commands(state.clone()))
            .with_group(what_to_eat::commands(state.clone()))
            .with_auto_help(ctx, help_config)
            .with_lifecycle(MountedTodayFun { state }))
    }
}

pub(crate) fn build_auto_help_config(config: LiveConfig<TodayFunConfig>) -> AutoHelpConfig {
    AutoHelpConfig::new("今日系列")
        .trigger("帮助")
        .aliases(["help"])
        .default_prefix("今日")
        .subtitle("今日群聊 AI 日报 · 鹿打卡月度日历 · 今日吃什么")
        .theme(HelpTheme::amber())
        .appearance(HelpAppearance::Light)
        .columns(HelpColumns::Grid(3))
        .icons(help_icons())
        .extra_section(
            HelpSection::new("免前缀快捷触发")
                .subtitle("在群聊或私聊直接发送即可生效")
                .columns(HelpColumns::Single)
                .item(
                    HelpItem::new("单发或连发鹿表情", "纯表情快速鹿打卡")
                        .description("免前缀直接发送 1 个或多个鹿表情，自动累加打卡并生成本月日历图")
                        .tag("免前缀")
                        .icon(HelpIcon::svg(ICON_CHECKIN)),
                ),
        )
        .dynamic_note(move || {
            let snap = config.snapshot().ok()?;
            let (hour, minute) = group_daily::parse_push_time(&snap.group_daily_push_time);
            Some(format!(
                "当前「换个吃的」每日重抽上限 {} 次；订阅群聊日报默认每天 {:02}:{:02}（北京时间）自动推送。",
                snap.meal_reroll_limit, hour, minute
            ))
        })
        .buttons(|prefix| {
            let p = (!prefix.trim().is_empty()).then_some(prefix);
            vec![
                ButtonOne::new("今日群聊", format_prefixed_trigger(p, "群聊"))
                    .with_action(ButtonAction::Command),
                ButtonOne::new("鹿打卡", format_prefixed_trigger(p, "鹿"))
                    .with_action(ButtonAction::Command),
                ButtonOne::new("月度日历", format_prefixed_trigger(p, "鹿日历"))
                    .with_action(ButtonAction::Command),
                ButtonOne::new("吃什么", format_prefixed_trigger(p, "吃什么"))
                    .with_action(ButtonAction::Command),
            ]
        })
        .footer(format!("TodayFunNN v{}", env!("CARGO_PKG_VERSION")))
        .footer_logo(HelpIcon::svg(NUONO_BRAND_WORDMARK_SVG))
}

#[async_trait]
impl MountedLifecycle for MountedTodayFun {
    async fn on_enable(&mut self) -> NuonoResult<()> {
        self.state
            .ctx
            .event_bus()
            .subscribe(Arc::new(GroupMessageCollector::new(self.state.clone())));
        group_daily::start_daily_push_schedule(self.state.clone())?;
        Ok(())
    }

    async fn on_message_listen(&self, event: &Event) -> NuonoResult<PluginResponse> {
        deer_check::handle_bare_deer_message(&self.state, event).await
    }
}
