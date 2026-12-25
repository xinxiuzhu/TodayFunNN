//! 插件业务配置声明，统一管理今日吃什么与今日群聊日报的可调参数。

use serde::Serialize;

/// 插件运行期配置，字段顺序与分组直接对应管理后台表单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, nuono_plugin::ConfigSchema)]
pub struct TodayFunConfig {
    /// 自定义菜单，留空时优先使用在线菜单或内置词库。
    #[config(
        default = Vec::new(),
        label = "自定义菜单",
        description = "今天吃什么优先从这个列表里选，留空则使用在线菜单或内置 300+ 道词库",
        section = "今日吃什么",
        editor = "tags",
        group_scoped
    )]
    pub meal_menu: Vec<String>,

    /// 返回 JSON 字符串数组的在线菜单地址。
    #[config(
        default = "",
        label = "在线菜单接口",
        description = "返回 JSON 字符串数组的接口地址，每天拉取一次，失败自动回退内置词库；留空不启用",
        section = "今日吃什么",
        placeholder = "https://example.com/menu.json",
        group_scoped
    )]
    pub meal_menu_url: String,

    /// 每日允许重抽的次数，0 表示关闭重抽。
    #[config(
        default = 1,
        label = "每日重抽上限",
        description = "「换个吃的」每天可用的次数，0 为关闭重抽",
        section = "今日吃什么",
        min = 0,
        max = 5,
        unit = "次",
        step = 1.0,
        group_scoped
    )]
    pub meal_reroll_limit: u32,

    /// 是否记录并允许生成本群的今日群聊日报。
    #[config(
        default = true,
        label = "开启今日群聊",
        description = "开启后自动轻量记录本群当日发言并支持生成群聊日报（历史记录自动保留 7 天）",
        section = "今日群聊",
        group_scoped
    )]
    pub group_daily_enabled: bool,

    /// 订阅群每日自动推送群聊日报的时间（北京时间 HH:MM，全局统一生效）。
    #[config(
        default = "22:00",
        label = "每日推送时间",
        description = "订阅群自动发送群聊日报的北京时间（全局统一，24 小时制 HH:MM，例如 22:00）",
        section = "今日群聊",
        placeholder = "22:00"
    )]
    pub group_daily_push_time: String,

    /// 生成一份群聊日报所需的最低有效文本发言条数。
    #[config(
        default = 5,
        label = "最低发言条数",
        description = "当日有效文本发言低于该条数时不生成日报，避免冷清时段误触发模型调用",
        section = "今日群聊",
        min = 1,
        max = 500,
        unit = "条",
        step = 1.0,
        group_scoped
    )]
    pub group_daily_min_messages: u32,

    /// 同一群聊两次调用 AI 重新生成日报的最小冷却分钟数。
    #[config(
        default = 30,
        label = "生成冷却时间",
        description = "冷却期内或无新文本发言时直接复用上次缓存图，不重复调用大模型（0 为仅无新发言时复用）",
        section = "今日群聊",
        min = 0,
        max = 1440,
        unit = "分钟",
        step = 1.0,
        group_scoped
    )]
    pub group_daily_cooldown_mins: u32,

    /// 单个群聊每天最多手动触发 AI 生成日报的次数，达到上限后直接发最新缓存图。
    #[config(
        default = 6,
        label = "每日 AI 刷新上限",
        description = "单群每天最多手动调用 AI 刷新日报的次数，达到后仅发最新缓存图防刷费（0 为不限制；定时推送不受此限）",
        section = "今日群聊",
        min = 0,
        max = 100,
        unit = "次",
        step = 1.0,
        group_scoped
    )]
    pub group_daily_daily_limit: u32,
}
