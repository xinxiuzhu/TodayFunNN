use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{Datelike, NaiveDate, Utc};
use nuono_plugin::llm::{PluginLlmPort, PluginLlmRequest, PluginLlmResponse};
use nuono_plugin::prelude::*;
use nuono_plugin::serde_json::json;
use nuono_plugin::{BusEvent, EventType};
use nuono_plugin_test::{TestBot, TestHost, group_event, private_event};

use crate::deer_check::{DeerStore, count_pure_deer_emojis, days_in_month, render_deer_calendar};
use crate::group_daily::{
    ActiveMember, DailyReportCardData, DailySummary, DailyTopic, DaySnapshot, parse_push_time,
    parse_summary_json, render_daily_report,
};
use crate::what_to_eat::{builtin_menu, meal_kcal, pick_meal_index};
use crate::{TodayFunConfig, TodayFunNN, nuono_create_plugin};

fn group_msg(group_id: i64, user_id: i64, text: &str) -> Value {
    let mut ev = group_event(group_id, user_id, text);
    ev["self_id"] = json!(10000);
    ev["sender"] = json!({"user_id": user_id, "nickname": format!("群友{user_id}"), "card": ""});
    ev["route"] = json!({
        "platform": "OneBot v11",
        "instance_id": "test-bot",
        "bot_self_id": "10000"
    });
    ev
}

fn private_msg(user_id: i64, text: &str) -> Value {
    let mut ev = private_event(user_id, text);
    ev["self_id"] = json!(10000);
    ev["sender"] = json!({"user_id": user_id, "nickname": format!("好友{user_id}")});
    ev["route"] = json!({
        "platform": "OneBot v11",
        "instance_id": "test-bot",
        "bot_self_id": "10000"
    });
    ev
}

#[test]
fn plugin_descriptor_and_config_schema_are_valid() {
    let plugin = nuono_create_plugin();
    let desc = plugin.describe();
    assert_eq!(desc.id, "TodayFunNN");
    assert_eq!(desc.version, env!("CARGO_PKG_VERSION"));
    let policy = desc.effective_service_policy();
    assert_eq!(policy.prefix, ["今日", "今天"]);
    assert_eq!(policy.auto_listen_enabled, Some(true));
    let help = desc.help.as_ref().expect("TodayFunNN 必须声明一级帮助入口");
    assert_eq!(help.entry.as_deref(), Some("帮助"));
    assert_eq!(help.category.as_deref(), Some("娱乐"));
    assert!(help.icon.is_some());
    help.validate().unwrap();
    assert_eq!(desc.subscription_topics.len(), 1);
    assert_eq!(desc.subscription_topics[0].topic, "group-daily");
    assert_eq!(desc.subscription_topics[0].title, "今日群聊日报");

    let storage = desc.effective_storage_declaration().unwrap();
    assert_eq!(storage.versions.len(), 6);
    assert!(
        !storage
            .manifest
            .sqlite_schema
            .contains("today_fun_nn_wife_records")
    );
    assert!(
        storage
            .manifest
            .sqlite_schema
            .contains("today_fun_nn_group_messages")
    );

    nuono_plugin::config_validation::validate_config_fields(&desc.config_fields).unwrap();
    let defaults = TodayFunConfig::from_value(&json!({})).unwrap();
    assert!(defaults.meal_menu.is_empty());
    assert!(defaults.meal_menu_url.is_empty());
    assert_eq!(defaults.meal_reroll_limit, 1);
    assert!(defaults.group_daily_enabled);
    assert_eq!(defaults.group_daily_push_time, "22:00");
    assert_eq!(defaults.group_daily_min_messages, 5);
    assert_eq!(defaults.group_daily_cooldown_mins, 30);
    assert_eq!(defaults.group_daily_daily_limit, 6);

    // 校验根目录插件 Logo（icon.svg）可被正常光栅化
    let logo =
        nuono_canvas::SvgIcon::from_viewbox_padded(include_bytes!("../icon.svg"), 256, 256, 0.0)
            .expect("插件根目录 icon.svg 必须合法");
    assert_eq!(logo.width(), 256);
    assert_eq!(logo.height(), 256);
}

#[test]
fn auto_listener_matches_only_bare_deer_emojis() {
    let listener = TodayFunNN.describe().message_listener.unwrap();
    assert!(listener.matches(&Event::new(&group_msg(100, 1, "🦌"))));
    assert!(listener.matches(&Event::new(&group_msg(100, 1, "🦌🦌🦌"))));
    assert!(!listener.matches(&Event::new(&group_msg(100, 1, "🦌日历"))));
    assert!(!listener.matches(&Event::new(&group_msg(100, 1, "今日🦌"))));
    assert!(!listener.matches(&Event::new(&group_msg(100, 1, "今天吃什么"))));
    assert_eq!(count_pure_deer_emojis("🦌🦌"), 2);
    assert_eq!(count_pure_deer_emojis("🦌abc"), 0);
}

#[tokio::test]
async fn overview_help_and_dropped_wife_table_are_consistent() {
    let host = TestHost::with_sqlite().await.unwrap();
    let mounted = host.mount(&TodayFunNN, json!({})).await.unwrap();
    let bot = TestBot::new().in_group(100);

    let outcome = mounted
        .dispatch(
            &bot,
            &group_msg(100, 1001, "今日帮助"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(outcome.matched && outcome.is_ok());

    let actions = bot.actions();
    assert_eq!(actions.len(), 1);
    // OneBot v11 默认不引用原消息，且不支持原生按钮时只发纯帮助卡片图片，不拼多余「可选操作」文字。
    assert_eq!(actions[0]["reply_current"], false);
    let segments = actions[0]["params"]["message"].as_array().unwrap();
    assert_eq!(
        segments.len(),
        1,
        "有图时应仅发送纯图片消息段: {segments:?}"
    );
    let image_seg = &segments[0];
    assert_eq!(image_seg["type"], "image");
    let first_data_uri = image_seg["data"]["file"].as_str().unwrap().to_owned();
    assert!(first_data_uri.starts_with("base64://"));

    // 验证具备正常权限时，指令即帮助自动包含「今日群聊」「鹿打卡」「今日吃什么」与「免前缀快捷触发」四个分区。
    let state = std::sync::Arc::new(crate::plugin::AppState {
        ctx: mounted.context().clone(),
        config: mounted.context().live_config::<TodayFunConfig>().unwrap(),
        deer_store: DeerStore::new(mounted.context().db().clone()),
        meal_store: crate::what_to_eat::MealStore::new(mounted.context().db().clone()),
        group_daily_store: crate::group_daily::GroupDailyStore::new(mounted.context().db().clone()),
        group_daily_cache: crate::group_daily::DailyReportCache::new(),
        online_menu_cache: crate::what_to_eat::OnlineMenuCache::new(),
        daily_in_flight: std::sync::Mutex::new(std::collections::HashSet::new()),
    });
    let mut cmds = Vec::new();
    cmds.extend(crate::group_daily::commands(state.clone()).build());
    cmds.extend(crate::deer_check::commands(state.clone()).build());
    cmds.extend(crate::what_to_eat::commands(state).build());
    let cfg = crate::plugin::build_auto_help_config(
        mounted.context().live_config::<TodayFunConfig>().unwrap(),
    );
    let card = cfg.build_card(
        &cmds,
        Some("今日"),
        nuono_plugin::ActorPermission::Allowed(PermissionLevel::GroupAdmin),
    );
    let plain = card.to_plain_text();
    assert!(plain.contains("今日群聊"));
    assert!(plain.contains("鹿打卡"));
    assert!(plain.contains("今日吃什么"));
    assert!(!plain.contains("群聊帮助"));
    assert!(!plain.contains("鹿帮助"));
    assert!(!plain.contains("吃什么帮助"));
    let help_img = nuono_plugin::help::render_help_card(&card).unwrap();
    assert!(help_img.width() > 600 && help_img.height() > 600);

    // 切换成「今天」前缀触发时，帮助图内容应动态跟随变为「今天...」，同样只发纯图片。
    bot.clear();
    let alt_outcome = mounted
        .dispatch(
            &bot,
            &group_msg(100, 1001, "今天帮助"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(alt_outcome.matched && alt_outcome.is_ok());
    let alt_actions = bot.actions();
    assert_eq!(alt_actions[0]["reply_current"], false);
    let alt_segments = alt_actions[0]["params"]["message"].as_array().unwrap();
    assert_eq!(
        alt_segments.len(),
        1,
        "有图时应仅发送纯图片消息段: {alt_segments:?}"
    );
    assert_eq!(alt_segments[0]["type"], "image");
    let alt_data_uri = alt_segments[0]["data"]["file"].as_str().unwrap();
    assert!(alt_data_uri.starts_with("base64://"));
    assert_ne!(
        alt_data_uri, first_data_uri,
        "动态切换指令前缀后渲染出的帮助卡片图片必须更新"
    );

    // 原「今日老婆」指令已取消，不应再匹配
    bot.clear();
    let wife_outcome = mounted
        .dispatch(
            &bot,
            &group_msg(100, 1001, "今日老婆"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(!wife_outcome.matched);

    // 第 5 版迁移已清理旧表
    let table_check = mounted
        .context()
        .db()
        .query_rows("SELECT id FROM today_fun_nn_wife_records", vec![])
        .await;
    assert!(table_check.is_err());

    mounted.shutdown().await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn deer_check_supports_bare_emoji_prefixed_commands_and_retro() {
    let host = TestHost::with_sqlite().await.unwrap();
    let mounted = host.mount(&TodayFunNN, json!({})).await.unwrap();
    let bot = TestBot::new().in_private(5001);

    // 首次查日历无记录
    mounted
        .dispatch(
            &bot,
            &private_msg(5001, "今日鹿日历"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(bot.sent_texts()[0].contains("还没有打卡记录"));

    // 免前缀纯 🦌 触发自动监听
    let lifecycle = mounted.mounted().lifecycle.as_ref().unwrap();
    let bare_event = private_msg(5001, "🦌🦌🦌");
    let response = lifecycle
        .on_message_listen(&Event::new(&bare_event))
        .await
        .unwrap();
    let PluginResponse::Reply(action) = response else {
        panic!("免前缀纯 🦌 应直接回复日历图");
    };
    let seg = &action["params"]["message"][0];
    assert_eq!(seg["type"], "image");
    assert!(
        seg["data"]["file"]
            .as_str()
            .unwrap()
            .starts_with("base64://")
    );

    // 带前缀的「今日鹿」正常出图
    bot.clear();
    mounted
        .dispatch(
            &bot,
            &private_msg(5001, "今日鹿"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert_eq!(bot.actions().len(), 1);
    assert_eq!(bot.actions()[0]["params"]["message"][0]["type"], "image");

    // 补签校验：0 次拒绝、未来日期拒绝、本月 1 号成功
    bot.clear();
    mounted
        .dispatch(
            &bot,
            &private_msg(5001, "今日鹿补签 1 0"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(bot.sent_texts()[0].contains("大于 0"));

    bot.clear();
    let today = chrono::Local::now().date_naive();
    let max_days = days_in_month(today.year(), today.month());
    if today.day() < max_days {
        let future_cmd = format!("今日鹿补签 {} 2", today.day() + 1);
        mounted
            .dispatch(
                &bot,
                &private_msg(5001, &future_cmd),
                PermissionLevel::Everyone,
            )
            .await
            .unwrap();
        assert!(bot.sent_texts()[0].contains("未来"));
    }

    bot.clear();
    mounted
        .dispatch(
            &bot,
            &private_msg(5001, "今天鹿补签 1 5"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(bot.sent_texts()[0].contains("补签成功"));
    assert_eq!(bot.actions().len(), 2);

    mounted.shutdown().await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn deer_store_cleans_previous_month_records() {
    let host = TestHost::with_sqlite().await.unwrap();
    let mounted = host.mount(&TodayFunNN, json!({})).await.unwrap();
    let store = DeerStore::new(mounted.context().db().clone());

    let nov_date = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
    let dec_date = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
    store
        .add_checkin("scope", "u1", nov_date, 2, nov_date)
        .await
        .unwrap();
    assert_eq!(
        store
            .month_records("scope", "u1", 2026, 11, nov_date)
            .await
            .unwrap()
            .get(&20),
        Some(&2)
    );

    // 跨入 12 月后自动清理 11 月记录
    store
        .add_checkin("scope", "u1", dec_date, 3, dec_date)
        .await
        .unwrap();
    assert!(
        store
            .month_records("scope", "u1", 2026, 11, dec_date)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .month_records("scope", "u1", 2026, 12, dec_date)
            .await
            .unwrap()
            .get(&2),
        Some(&3)
    );

    mounted.shutdown().await.unwrap();
    host.shutdown().await.unwrap();
}

#[test]
fn deer_calendar_renders_five_and_six_week_months() {
    let mut records = BTreeMap::new();
    records.insert(1, 2);
    records.insert(15, 5);

    // 2026 年 12 月共 5 周
    let img_five = render_deer_calendar(
        2026,
        12,
        "测试群友",
        &records,
        NaiveDate::from_ymd_opt(2026, 12, 8).unwrap(),
    )
    .unwrap();
    assert_eq!(img_five.width(), 700);
    assert_eq!(img_five.height(), 590);

    // 2026 年 11 月 1 日是周日，跨 6 周，自动加高避免遮挡底部总结
    let img_six = render_deer_calendar(
        2026,
        11,
        "测试群友",
        &records,
        NaiveDate::from_ymd_opt(2026, 11, 15).unwrap(),
    )
    .unwrap();
    assert_eq!(img_six.width(), 700);
    assert!(img_six.height() >= 630);
}

#[tokio::test]
async fn what_to_eat_is_deterministic_and_honors_reroll_limit() {
    assert!(builtin_menu().len() >= 300);
    assert_eq!(meal_kcal("兰州拉面"), Some(550));
    assert_eq!(meal_kcal("不存在的菜"), None);

    let first = pick_meal_index("bot1", "u1", "2026-12-08", 0, 28);
    let repeat = pick_meal_index("bot1", "u1", "2026-12-08", 0, 28);
    let rerolled = pick_meal_index("bot1", "u1", "2026-12-08", 1, 28);
    assert_eq!(first, repeat);
    assert_ne!(first, rerolled);

    let host = TestHost::with_sqlite().await.unwrap();
    let mounted = host
        .mount(
            &TodayFunNN,
            json!({
                "meal_menu": ["兰州拉面", "火锅", "寿司"],
                "meal_reroll_limit": 1
            }),
        )
        .await
        .unwrap();
    let bot = TestBot::new().in_private(7001);

    // 含问号的别名与不含问号结果完全一致
    mounted
        .dispatch(
            &bot,
            &private_msg(7001, "今日吃什么"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    mounted
        .dispatch(
            &bot,
            &private_msg(7001, "今天吃什么？"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    let replies = bot.sent_texts();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0], replies[1]);
    assert!(replies[0].contains("热量预估"));

    // 重抽 1 次成功，第 2 次触发上限
    bot.clear();
    mounted
        .dispatch(
            &bot,
            &private_msg(7001, "今日换个吃的"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert_ne!(bot.sent_texts()[0], replies[0]);

    bot.clear();
    mounted
        .dispatch(
            &bot,
            &private_msg(7001, "今天换菜"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(bot.sent_texts()[0].contains("用完啦"));

    // 查看当前菜单
    bot.clear();
    mounted
        .dispatch(
            &bot,
            &private_msg(7001, "今日菜单"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(bot.sent_texts()[0].contains("3 道"));
    assert!(bot.sent_texts()[0].contains("兰州拉面、火锅、寿司"));

    mounted.shutdown().await.unwrap();
    host.shutdown().await.unwrap();
}

struct MockDailyLlm {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl PluginLlmPort for MockDailyLlm {
    async fn complete(&self, _request: PluginLlmRequest) -> NuonoResult<PluginLlmResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let payload = r#"```json
{
  "headline": "群友热议新版本插件架构、群聊日报配色与晚饭菜单选择",
  "topics": [
    {
      "title": "群聊日报纯 Rust 渲染",
      "summary": "多位群友讨论了如何用 nuono-canvas 绘制卡片阴影、柔彩头图与动态测高排版，省去无头浏览器内存开销。",
      "quote": "「纯 Rust 出图速度是真的快」",
      "quote_author": "群友1001"
    },
    {
      "title": "晚饭菜单灵感碰撞",
      "summary": "大家对比了兰州拉面、火锅与烤鱼，最后一致认为直接交给今日吃什么抽签最省心。",
      "quote": "今晚就让机器人决定吧",
      "quote_author": "群友1002"
    }
  ],
  "highlights": [
    "今日群聊复用宿主 AI 模型槽位，无需单独配置 API Key",
    "群聊历史默认保留 7 天并自动清理，轻量不占库",
    "群管理可用「今日群聊订阅」开启每晚定时自动推送"
  ]
}
```"#;
        Ok(PluginLlmResponse::new(payload, "mock-compact-model"))
    }
}

#[test]
fn group_daily_summary_parser_and_push_time_work() {
    assert_eq!(parse_push_time("22:00"), (22, 0));
    assert_eq!(parse_push_time("8:05"), (8, 5));
    assert_eq!(parse_push_time("99:99"), (22, 0));
    assert_eq!(parse_push_time("invalid"), (22, 0));

    let parsed = parse_summary_json(
        r#"前缀提示
```json
{
  "headline": "今日焦点",
  "topics": [
    {"title": "话题一", "summary": "讨论摘要", "quote": "「原话摘录」", "quote_author": "小王"}
  ],
  "highlights": ["要点一", "要点二"]
}
```"#,
    )
    .unwrap();
    assert_eq!(parsed.headline, "今日焦点");
    assert_eq!(parsed.topics.len(), 1);
    assert_eq!(parsed.topics[0].quote, "原话摘录");
    assert_eq!(parsed.topics[0].quote_author, "小王");
    assert_eq!(parsed.highlights, vec!["要点一", "要点二"]);

    // 模型在字符串内输出未转义的换行、制表符、不可见控制字符以及反斜杠后紧跟换行时应能容错解析
    let raw_with_controls = "{\"headline\":\"今日\t热议\x07话题\",\"topics\":[{\"title\":\"话题一\",\"summary\":\"第一行\n第二行\r\n第三行\",\"quote\":\"「含控制符\x1b和\\\n换行的原话」\",\"quote_author\":\"小\x08王\"}],\"highlights\":[\"要点\t一\",\"要点\u{0000}二\"]}";
    let repaired = parse_summary_json(raw_with_controls).unwrap();
    assert_eq!(repaired.headline, "今日 热议话题");
    assert_eq!(repaired.topics.len(), 1);
    assert_eq!(repaired.topics[0].summary, "第一行 第二行 第三行");
    assert_eq!(repaired.topics[0].quote, "含控制符和 换行的原话");
    assert_eq!(repaired.topics[0].quote_author, "小王");
    assert_eq!(repaired.highlights, vec!["要点 一", "要点二"]);
}

#[test]
fn group_daily_card_renders_complete_long_image() {
    let snapshot = DaySnapshot {
        date: NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(),
        total_messages: 186,
        text_messages: 153,
        media_messages: 33,
        active_members: 24,
        top_members: vec![
            ActiveMember {
                user_id: "1".into(),
                display_name: "蠢姆".into(),
                message_count: 28,
            },
            ActiveMember {
                user_id: "2".into(),
                display_name: "Nuono 资深群友".into(),
                message_count: 27,
            },
            ActiveMember {
                user_id: "3".into(),
                display_name: "荧惑".into(),
                message_count: 24,
            },
            ActiveMember {
                user_id: "4".into(),
                display_name: "过客".into(),
                message_count: 22,
            },
            ActiveMember {
                user_id: "5".into(),
                display_name: "sudo /bin/zsh -i".into(),
                message_count: 20,
            },
        ],
        messages: Vec::new(),
        first_message_at_ms: None,
        last_message_at_ms: None,
    };
    let summary = DailySummary {
        headline: "插件架构升级、纯 Rust 渲染性能优化与晚间聚餐话题引热议".into(),
        topics: vec![
            DailyTopic {
                title: "纯 Rust 长图渲染体验".into(),
                summary: "群友实测基于 nuono-canvas 的动态测高排版，确认不依赖无头浏览器也能流畅渲染圆角卡片、渐变头图与矢量图标。".into(),
                quote: "内存占用直接少了一大截，出图秒回".into(),
                quote_author: "sudo /bin/zsh -i".into(),
            },
            DailyTopic {
                title: "宿主大模型槽位复用".into(),
                summary: "大家认为统一在后台模型管理维护凭据更省心，插件直接走整理槽位并计入用量统计非常顺手。".into(),
                quote: "终于不用每个插件各填一套 Key 了".into(),
                quote_author: "荧惑".into(),
            },
            DailyTopic {
                title: "每日定时推送策略".into(),
                summary: "讨论了冷清时段跳过推送与 7 天历史自动清理机制，防止小群刷屏或数据库膨胀。".into(),
                quote: "发够 5 条再出日报这个门槛刚好".into(),
                quote_author: "过客".into(),
            },
        ],
        highlights: vec![
            "今日群聊已并入 TodayFunNN，群内发送「今日群聊」即可出图".into(),
            "群管理员发送「今日群聊订阅」可开启每晚 22:00 自动推送".into(),
            "后台「今日群聊」配置区支持按群自定义推送时间与最低发言条数".into(),
        ],
    };
    let avatars = HashMap::new();
    let data = DailyReportCardData {
        group_name: "Nuono 交流群",
        subtitle: "群号 888888 · 每日精选",
        date_label: "2026-12-24",
        time_range_label: "00:00–21:55 (北京时间)",
        snapshot: &snapshot,
        summary: &summary,
        avatars: &avatars,
    };
    let image = render_daily_report(&data).unwrap();
    assert_eq!(image.width(), 780);
    assert!(image.height() >= 1100);
    let png = image.encode_png().unwrap();
    assert!(png.starts_with(b"\x89PNG"));
}

#[tokio::test]
async fn group_daily_collects_summarizes_renders_and_subscribes() {
    let llm_calls = Arc::new(AtomicUsize::new(0));
    let host = TestHost::with_sqlite()
        .await
        .unwrap()
        .with_llm(MockDailyLlm {
            calls: llm_calls.clone(),
        });
    let mounted = host
        .mount(
            &TodayFunNN,
            json!({
                "group_daily_enabled": true,
                "group_daily_min_messages": 3,
                "group_daily_cooldown_mins": 30,
                "group_daily_daily_limit": 2
            }),
        )
        .await
        .unwrap();

    // 私聊调用应提示仅限群聊
    let private_bot = TestBot::new().in_private(1001);
    mounted
        .dispatch(
            &private_bot,
            &private_msg(1001, "今日群聊"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(private_bot.sent_texts()[0].contains("只能在群聊中使用"));

    // 通过 EventBus 模拟当日群聊消息入库（含文本与图片）
    let now_secs = Utc::now().timestamp();
    let samples = [
        (1001, "纯 Rust 出图速度是真的快", false),
        (1002, "今晚就让机器人决定吃什么吧", false),
        (1001, "看看今天群聊日报长啥样", true),
        (1003, "这个配色确实舒服", false),
    ];
    for (offset, (uid, text, with_image)) in samples.iter().enumerate() {
        let mut ev = group_msg(9001, *uid, text);
        ev["time"] = json!(now_secs + offset as i64);
        if *with_image {
            ev["message"] = json!([
                {"type": "text", "data": {"text": text}},
                {"type": "image", "data": {"file": "demo.png"}}
            ]);
        }
        mounted
            .context()
            .event_bus()
            .publish(BusEvent::new(EventType::MessageReceived, 10000, ev))
            .await;
    }

    // 只有纯图片消息、有效文本不足时应友好提示真实文本条数
    let media_bot = TestBot::new().in_group(9002);
    let mut img_only = group_msg(9002, 2001, "");
    img_only["time"] = json!(now_secs);
    img_only["message"] = json!([{"type": "image", "data": {"file": "only.png"}}]);
    mounted
        .context()
        .event_bus()
        .publish(BusEvent::new(EventType::MessageReceived, 10000, img_only))
        .await;
    mounted
        .dispatch(
            &media_bot,
            &group_msg(9002, 2001, "今日群聊"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(media_bot.sent_texts()[0].contains("仅记录到 0 条有效文本发言"));

    // 群内触发「今日群聊」生成日报长图
    let bot = TestBot::new().in_group(9001);
    let outcome = mounted
        .dispatch(
            &bot,
            &group_msg(9001, 1001, "今日群聊"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    assert!(outcome.matched && outcome.is_ok());
    let actions = bot.actions();
    assert_eq!(actions.len(), 1);
    let segments = actions[0]["params"]["message"].as_array().unwrap();
    assert_eq!(
        segments[0]["type"], "image",
        "期望返回群聊日报图片，实际返回: {segments:?}"
    );
    assert!(
        segments[0]["data"]["file"]
            .as_str()
            .unwrap()
            .starts_with("base64://")
    );
    assert_eq!(llm_calls.load(Ordering::SeqCst), 1);

    // 冷却期内即使群里又有新发言，重复触发「今日群聊」也直接复用缓存图，不再扣费调用大模型
    let mut extra_ev = group_msg(9001, 1004, "我也来刷一次今日群聊试试");
    extra_ev["time"] = json!(now_secs + 10);
    mounted
        .context()
        .event_bus()
        .publish(BusEvent::new(EventType::MessageReceived, 10000, extra_ev))
        .await;
    bot.clear();
    mounted
        .dispatch(
            &bot,
            &group_msg(9001, 1004, "今日群聊"),
            PermissionLevel::Everyone,
        )
        .await
        .unwrap();
    let cached_actions = bot.actions();
    let cached_segments = cached_actions[0]["params"]["message"].as_array().unwrap();
    assert_eq!(cached_segments[0]["type"], "image");
    assert_eq!(
        llm_calls.load(Ordering::SeqCst),
        1,
        "冷却期内重复触发不应再次调用大模型"
    );

    // 验证即使冷却设为 0、新消息不断进来，达到单群每日 AI 刷新上限后也绝不再调大模型
    let limit_calls = Arc::new(AtomicUsize::new(0));
    let limit_host = TestHost::with_sqlite()
        .await
        .unwrap()
        .with_llm(MockDailyLlm {
            calls: limit_calls.clone(),
        });
    let limit_mounted = limit_host
        .mount(
            &TodayFunNN,
            json!({
                "group_daily_enabled": true,
                "group_daily_min_messages": 1,
                "group_daily_cooldown_mins": 0,
                "group_daily_daily_limit": 1
            }),
        )
        .await
        .unwrap();
    let limit_bot = TestBot::new().in_group(9003);
    for idx in 0..2_i64 {
        let mut ev = group_msg(9003, 3001 + idx, "测试每日刷新上限");
        ev["time"] = json!(now_secs + idx);
        limit_mounted
            .context()
            .event_bus()
            .publish(BusEvent::new(EventType::MessageReceived, 10000, ev))
            .await;
        limit_bot.clear();
        limit_mounted
            .dispatch(
                &limit_bot,
                &group_msg(9003, 3001 + idx, "今日群聊"),
                PermissionLevel::Everyone,
            )
            .await
            .unwrap();
        let acts = limit_bot.actions();
        assert_eq!(acts[0]["params"]["message"][0]["type"], "image");
    }
    assert_eq!(
        limit_calls.load(Ordering::SeqCst),
        1,
        "达到每日 AI 刷新上限后应复用缓存图，不再调模型"
    );
    limit_mounted.shutdown().await.unwrap();
    limit_host.shutdown().await.unwrap();

    // 群管理订阅与退订定时推送
    bot.clear();
    mounted
        .dispatch(
            &bot,
            &group_msg(9001, 1001, "今日群聊订阅"),
            PermissionLevel::GroupAdmin,
        )
        .await
        .unwrap();
    assert!(bot.sent_texts()[0].contains("已开启本群每日群聊日报推送"));
    let subs = mounted
        .context()
        .subscriptions()
        .deliverable("group-daily")
        .await
        .unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].target.native_target_id, "9001");
    assert!(subs[0].resolved_target.is_some());

    bot.clear();
    mounted
        .dispatch(
            &bot,
            &group_msg(9001, 1001, "今日群聊退订"),
            PermissionLevel::GroupAdmin,
        )
        .await
        .unwrap();
    assert!(bot.sent_texts()[0].contains("已关闭本群每日群聊日报定时推送"));
    assert!(
        mounted
            .context()
            .subscriptions()
            .deliverable("group-daily")
            .await
            .unwrap()
            .is_empty()
    );

    mounted.shutdown().await.unwrap();
    host.shutdown().await.unwrap();
}
